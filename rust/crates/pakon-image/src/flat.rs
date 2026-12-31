//! Per-column flat field (TLB.dll FUN_1001f550 + the per-line pass; port of
//! `find_flat_field`, `flat_row_layout`, `load_flat_field`,
//! `apply_flat_field` in `tools/pakon_image.py`).
//!
//! The OEM corrects every scan line per column: `(raw - dark[c]) * gain[c]`,
//! `gain[c] = 64000 / ((bright[c] - dark[c]) - black drift)`, so every column
//! reads 64000 through the empty gate. Applied in the raw 16-bit domain,
//! keeping the ~300 black. Before the gain it takes off the smear, a share of
//! the line before it.

use std::path::{Path, PathBuf};

use ndarray::{Array2, Array3, Axis};
use rayon::prelude::*;
use serde::Deserialize;

use crate::RAW_BLACK;

/// The fields of a flat field (a sidecar's `flat` section, an archive's
/// `flatfield*.json`) the pipeline reads.
#[derive(Debug, Clone, Deserialize)]
pub struct FlatJson {
    pub line_px: usize,
    pub px0: usize,
    /// The dark pixels before the scan window, as recorded. Older files have 20 (scaled with the width),
    /// more than the sensor has ([`optical_black`]).
    pub black_px: usize,
    pub dark: Vec<Vec<f64>>,
    pub bright: Vec<Vec<f64>>,
    /// What comes off `dark` before it is subtracted, so that its lowest column reads 300, as
    /// `TLB.dll` does with an IR lane. Older files and scans with IR off have none.
    #[serde(default)]
    pub dark_shift: Option<Vec<f64>>,
    #[serde(default)]
    pub film: Option<String>,
    #[serde(default)]
    pub duties: Option<Vec<f64>>,
    #[serde(default)]
    pub scan_duties: Option<Vec<f64>>,
    #[serde(default)]
    pub row_samples: Option<usize>,
    #[serde(default)]
    pub ir_lane: Option<bool>,
    /// The resolution base (4, 8 or 16).
    #[serde(default)]
    pub base: Option<u32>,
    /// The scanner's model, "F-135" or "F-135+" (scans made with releases up to 1.4.1 have none).
    #[serde(default)]
    pub model: Option<String>,
}

impl FlatJson {
    pub fn read(path: impl AsRef<Path>) -> Result<FlatJson, String> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// The raw's own flat field: the `flat` section of its sidecar.
fn own_flat(raw: &Path) -> Option<Result<FlatJson, String>> {
    let v = pakon_sidecar::get(raw, pakon_sidecar::Section::Flat)?;
    Some(serde_json::from_value(v).map_err(|e| format!("{}: flat: {e}", pakon_sidecar::path(raw).display())))
}

/// The flat field for a raw and where it came from: its own (the `flat`
/// section of `<raw>.json`), else `flatfield.json` / `flatfield-base8.json`
/// / `flatfield-base4.json` in the EEPROM archive, taken only if it covers
/// `width` columns (when given).
pub fn find_flat_field(raw: &Path, eeprom_dir: Option<&Path>, width: Option<usize>) -> Option<(PathBuf, FlatJson)> {
    match own_flat(raw) {
        Some(Ok(f)) => return Some((pakon_sidecar::path(raw), f)),
        Some(Err(e)) => eprintln!("flat field not used: {e}"),
        None => {}
    }
    let dir = eeprom_dir?;
    ["flatfield.json", "flatfield-base8.json", "flatfield-base4.json"].iter().map(|n| dir.join(n)).find_map(|p| {
        let f = FlatJson::read(&p).ok()?;
        width.is_none_or(|w| f.line_px.checked_sub(f.px0) == Some(w)).then_some((p, f))
    })
}

/// (row_samples, ir_lane) recorded in the raw's own flat field: the stride
/// alone is ambiguous (F-135 Base 8 + IR and F-135+ Base 16 are both 6000).
pub fn flat_row_layout(raw: &Path) -> Option<(usize, bool)> {
    let f = own_flat(raw)?.ok()?;
    Some((f.row_samples?, f.ir_lane.unwrap_or(true)))
}

/// Per scan column: dark level, gain and smear, `(width, 3)` each.
#[derive(Debug, Clone, PartialEq)]
pub struct Flat {
    pub dark: Array2<f32>,
    pub gain: Array2<f32>,
    /// The share of the previous line's mean level to take off, 0.16 fixed point.
    pub smear: Array2<u16>,
}

/// `TLB.dll`'s smear table for one channel: `s` at the first column, falling
/// evenly to 0 at the last when the scan has an IR lane (PSI 3 `0x1001fa6e`,
/// PSI 2.4 `0x1001f38e`), `s` in every column without one. In floating point, as there: the last column is 1
/// where the step rounds down.
fn smear_table(s: u16, width: usize, ir_lane: bool) -> Vec<u16> {
    let step = if ir_lane && width > 1 { s as f64 / (width - 1) as f64 } else { 0.0 };
    (0..width).map(|x| s - (x as f64 * step) as u16).collect()
}

/// The smear coefficient (0.16 fixed point): how much the black pixels rise
/// with the light on, as a share of the light. `TLB.dll` drops 700 and up.
fn smear(drift: f64, light: f64) -> u16 {
    let v = 65536.0 * drift / light;
    if (1.0..700.0).contains(&v) { v as u16 } else { 0 }
}

/// Mean of a short f64 slice (calibration tables).
fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

/// The most pixels at the start of a line of `width` scan pixels that no light reaches, as `TLB.dll`
/// `CalibrateLEDs` averages them: 6, or 3 at Base 4 (dual-tap).
fn optical_black(width: usize) -> usize {
    if width <= 1000 { 3 } else { 6 }
}

/// The flat field for scan columns `0..width`. A slide scan runs its LEDs
/// brighter than the calibration, so its gain is scaled by calibration duty
/// / scan duty per channel; other films keep the OEM behaviour. The black
/// drift is that of the optically black pixels, however many `ff` names.
pub fn load_flat_field(ff: &FlatJson, width: usize) -> Result<Flat, String> {
    flat_field(ff, width, ff.black_px.min(optical_black(width)))
}

/// [`load_flat_field`] with the black drift over the line's first `nb` pixels.
pub fn flat_field(ff: &FlatJson, width: usize, nb: usize) -> Result<Flat, String> {
    let (lp, px0) = (ff.line_px, ff.px0);
    if lp.checked_sub(px0) != Some(width) {
        return Err(format!("flat field covers {} columns, the scan has {width}", lp as i64 - px0 as i64));
    }
    if ff.dark.len() < 3 || ff.bright.len() < 3 || (0..3).any(|c| ff.dark[c].len() != lp || ff.bright[c].len() != lp) {
        return Err(format!("flat field tables are not 3 x {lp}"));
    }
    if !(1..=lp).contains(&nb) {
        return Err(format!("flat field with {nb} black pixels in a line of {lp}"));
    }
    let mut scale = [1.0f64; 3];
    if ff.film.as_deref() == Some("slide") {
        if let (Some(cal), Some(scan)) = (&ff.duties, &ff.scan_duties) {
            if cal.len() >= 3 && scan.len() >= 3 && cal[..3].iter().chain(&scan[..3]).all(|&v| v > 0.0) {
                scale = std::array::from_fn(|c| cal[c] / scan[c]);
            }
        }
    }
    let mut dark = Array2::<f32>::zeros((width, 3));
    let mut gain = Array2::<f32>::zeros((width, 3));
    let mut smears = Array2::<u16>::zeros((width, 3));
    for c in 0..3 {
        let (d, b) = (&ff.dark[c], &ff.bright[c]);
        let drift = mean(&b[..nb]) - mean(&d[..nb]);
        // only the subtracted table is shifted, not the gain's or the smear's
        let shift = ff.dark_shift.as_ref().and_then(|s| s.get(c)).copied().unwrap_or(0.0);
        for x in 0..width {
            let i = px0 + x;
            let den = (b[i] - d[i]) - drift;
            let g = if den > 0.0 { 64000.0 / den.max(1e-9) } else { 0.0 };
            let g = g.min(0x3FFFF as f64 / 65536.0) * scale[c];
            dark[(x, c)] = (d[i] - shift) as f32;
            gain[(x, c)] = g as f32;
        }
        let table = smear_table(smear(drift, mean(&b[px0..]) - mean(&d[px0..])), width, ff.ir_lane.unwrap_or(true));
        // the level it is a share of comes out `scale` times lower on a slide
        smears.column_mut(c).iter_mut().zip(table).for_each(|(o, v)| *o = (v as f64 / scale[c]) as u16);
    }
    Ok(Flat { dark, gain, smear: smears })
}

/// One line in place: `black + (raw - dark - smear) * gain`, clipped to
/// 0..65535, rounded (the same f32 steps as numpy). `level` is the mean of the
/// line before per channel, 64000 for the open gate; returns this line's.
fn correct_line(line: &mut [u16], flat: &Flat, level: [u32; 3]) -> [u32; 3] {
    let (dark, gain) = (flat.dark.as_slice().expect("standard layout"), flat.gain.as_slice().expect("standard layout"));
    let smear = flat.smear.as_slice().expect("standard layout");
    let mut sum = [0u64; 3];
    for (((v, d), g), s) in line.chunks_exact_mut(3).zip(dark.chunks_exact(3)).zip(gain.chunks_exact(3)).zip(smear.chunks_exact(3)) {
        for c in 0..3 {
            let x = (v[c] as f32 - d[c] - ((level[c] * s[c] as u32) >> 16) as f32) * g[c] + RAW_BLACK;
            v[c] = (x.clamp(0.0, 65535.0) + 0.5) as u16;
            sum[c] += (v[c] as u64).saturating_sub(RAW_BLACK as u64);
        }
    }
    sum.map(|t| (t / (line.len() / 3) as u64) as u32)
}

/// In place on (rows, width, 3). Each line needs the level of the one before,
/// from 0 at the start of the scan. The smear is at most 1% of that level, so
/// what a block of lines starts from is settled within [`LEAD_IN`] lines and
/// the blocks can run side by side.
pub fn apply_flat_field(rgb: &mut Array3<u16>, flat: &Flat) {
    const BLOCK: usize = 512;
    const LEAD_IN: usize = 8;
    let row = rgb.len_of(Axis(1)) * 3;
    if row == 0 {
        return;
    }
    let px = rgb.as_slice_mut().expect("standard layout");
    let starts: Vec<[u32; 3]> = (0..px.len().div_ceil(row * BLOCK))
        .into_par_iter()
        .map(|b| {
            let end = b * BLOCK;
            let mut lead = px[end.saturating_sub(LEAD_IN) * row..end * row].to_vec();
            lead.chunks_exact_mut(row).fold([0; 3], |level, line| correct_line(line, flat, level))
        })
        .collect();
    px.par_chunks_mut(row * BLOCK).zip(starts).for_each(|(block, start)| {
        block.chunks_exact_mut(row).fold(start, |level, line| correct_line(line, flat, level));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line like serial 17157's: 9 black pixels, then the ramp up to the light.
    fn line(width: usize, px0: usize, black_px: usize) -> FlatJson {
        let lp = width + px0;
        let bright = |p: usize| if p < 9 { 388.0 } else { (12000.0 + 1500.0 * (p - 9) as f64).min(60300.0) };
        serde_json::from_value(serde_json::json!({
            "line_px": lp, "px0": px0, "black_px": black_px,
            "dark": vec![vec![310.0; lp]; 3],
            "bright": vec![(0..lp).map(bright).collect::<Vec<_>>(); 3],
        }))
        .unwrap()
    }

    #[test]
    fn the_drift_is_the_black_pixels_not_the_ramp() {
        // drift 78 at every base, whether the file says 20 (older ones), 6 or 3
        for (width, px0, recorded) in [(2000, 62, 20), (2000, 62, 6), (1500, 46, 15), (1500, 46, 6), (1000, 31, 10), (1000, 31, 3)] {
            let f = load_flat_field(&line(width, px0, recorded), width).unwrap();
            assert_eq!(f.gain[(width / 2, 0)], (64000.0f64 / (60300.0 - 310.0 - 78.0)) as f32, "{width} px, {recorded} recorded");
        }
        // over 20 pixels it takes in the ramp
        assert!(flat_field(&line(2000, 62, 20), 2000, 20).unwrap().gain[(1000, 0)] > 1.2);
    }

    #[test]
    fn the_smear_is_the_dlls_ramp() {
        // F-135+ 17157, red: 87 at the first column, 0 at the last
        let t = smear_table(87, 2000, true);
        assert_eq!((t[0], t[1], t[22], t[23], t[1000], t[1998]), (87, 87, 87, 86, 44, 1));
        assert!(t[1999] <= 1 && t.windows(2).all(|w| w[0] >= w[1]));
        assert_eq!(smear_table(87, 2000, false), vec![87; 2000], "one value without an IR lane");
        assert_eq!(smear_table(0, 1000, true), vec![0; 1000]);
        // drift 79 on 60000: 86.29; none below 1 or from 700 up
        assert_eq!(smear(79.0, 60000.0), 86);
        assert_eq!((smear(0.5, 60000.0), smear(-9.0, 60000.0), smear(640.0, 60000.0), smear(641.0, 60000.0)), (0, 0, 699, 0));
    }

    #[test]
    fn the_smear_comes_from_the_tables() {
        // drift 78 on a mean light a little under 60300 - 310
        let mut ff = line(2000, 62, 20);
        let c41 = load_flat_field(&ff, 2000).unwrap();
        assert_eq!((c41.smear[(0, 0)], c41.smear[(1000, 0)], c41.smear[(1998, 0)]), (85, 43, 1));
        ff.ir_lane = Some(false);
        assert!(load_flat_field(&ff, 2000).unwrap().smear.iter().all(|&s| s == 85));
        // a slide scanned at twice the calibration's light: half the gain, twice the share
        (ff.film, ff.duties, ff.scan_duties) = (Some("slide".into()), Some(vec![100.0; 3]), Some(vec![200.0; 3]));
        let slide = load_flat_field(&ff, 2000).unwrap();
        assert_eq!((slide.gain[(9, 1)], slide.smear[(9, 1)]), (c41.gain[(9, 1)] / 2.0, 170));
    }

    #[test]
    fn the_dark_shift_moves_only_the_subtracted_table() {
        let mut ff = line(2000, 62, 6);
        let old = load_flat_field(&ff, 2000).unwrap();
        ff.dark_shift = Some(vec![6.0, 27.7, -0.8]);
        let new = load_flat_field(&ff, 2000).unwrap();
        assert_eq!((&new.gain, &new.smear), (&old.gain, &old.smear));
        assert_eq!([new.dark[(9, 0)], new.dark[(9, 1)], new.dark[(9, 2)]], [304.0, 282.3, 310.8]);
    }

    #[test]
    fn the_smear_follows_the_line_before() {
        let flat = Flat { dark: Array2::from_elem((4, 3), 300.0), gain: Array2::ones((4, 3)), smear: Array2::from_shape_fn((4, 3), |(x, _)| [600, 400, 200, 0][x]) };
        let mut rgb = Array3::from_shape_fn((3, 4, 3), |(y, _, _)| [50300u16, 300, 20300][y]);
        apply_flat_field(&mut rgb, &flat);
        let row = |y: usize| (0..4).map(|x| rgb[(y, x, 0)]).collect::<Vec<_>>();
        // nothing before the first line; 50000 * 600 >> 16 = 457 after it; the black line leaves 0
        assert_eq!(row(0), [50300; 4]);
        assert_eq!(row(1), [0, 0, 148, 300]);
        assert_eq!(row(2), [20300; 4]);
    }

    #[test]
    fn blocks_of_lines_give_what_one_line_after_another_gives() {
        let (h, w) = (1700, 40);
        let flat = Flat {
            dark: Array2::from_elem((w, 3), 310.5),
            gain: Array2::from_shape_fn((w, 3), |(x, c)| 1.0 + (x + c) as f32 * 0.01),
            smear: Array2::from_shape_fn((w, 3), |(x, _)| 699 - (x * 699 / (w - 1)) as u16),
        };
        // levels that jump from line to line, the hardest case for a block's start
        let raw = Array3::from_shape_fn((h, w, 3), |(y, x, c)| ((y * 7919 + x * 104729 + c * 31) % 45000 + if y % 3 == 0 { 0 } else { 12000 }) as u16);
        let mut want = raw.clone();
        want.as_slice_mut().unwrap().chunks_exact_mut(w * 3).fold([0; 3], |l, line| correct_line(line, &flat, l));
        let mut got = raw;
        apply_flat_field(&mut got, &flat);
        assert_eq!(got, want);
    }

    #[test]
    fn the_open_gate_comes_out_level() {
        let ff = line(2000, 62, 20);
        let f = load_flat_field(&ff, 2000).unwrap();
        let mut gate = Array3::from_shape_fn((1, 2000, 3), |(_, x, c)| ff.bright[c][62 + x] as u16);
        apply_flat_field(&mut gate, &f);
        // 64000 over black, and what the black drifted by
        assert!(gate.iter().all(|&v| (64300..64500).contains(&v)));
    }

    /// Without black pixels, or with more than the line has, there is no drift to measure.
    #[test]
    fn black_pixels_have_to_be_in_the_line() {
        let mut ff = line(2000, 28, 0);
        assert!(load_flat_field(&ff, 2000).is_err());
        assert!(flat_field(&ff, 2000, 3000).is_err());
        ff.black_px = 6;
        assert!(load_flat_field(&ff, 2000).is_ok());
        assert!(load_flat_field(&line(2, 0, 6), 2).is_err());
    }
}
