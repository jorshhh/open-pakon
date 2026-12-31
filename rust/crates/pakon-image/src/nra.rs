//! PSI 3's NRA (noise reduction) stage, ported from `PakonIMAu.dll` (`docs/IMAGING.md`, "NRA").
//!
//! The CN-Enhanced path declares its noise stage with selector 2 (`declareNoise`, `FUN_10111e00`: NRA on,
//! PNR off), and `exportNoise` (`FUN_101124e0`) puts it first in the scene's transform group, so it runs on
//! the 12-bit RPD picture before the SCP LUTs, the scene balance and the lens falloff.
//!
//! - The noise table goes by the film's speed (`noiseTable.map`), which Ansel looks up from the DX code in
//!   `common-ProdCodeTable.dpi` (`FUN_101a2b90`): [`table_for`].
//! - `AnsNraCapabilityImpl::analyze` copies it and, with `bUseFalloff` (default on; no OEM DPI sets it),
//!   ramps each band down below a knee (`FUN_10255c20`): from code 700 / 1000 / 1300 (R / G / B) σ drops by
//!   0.0387 / 0.0370 / 0.0419 per code value until it reaches 0, so the darkest RPD is not filtered.
//! - The NRA DPI (`nra-srcType-speed-negative35-*.dpi`): window 11, `NoiseScale` 1.0; its exposure limits
//!   keep it on for every frame.
//! - `ImaNraOp` (`FUN_10253310`, `FUN_10252ec0`, the MMX `FUN_102530e0`): σ per band = round(scale × table)
//!   as a short LUT over the code value. Each pixel averages itself and those of the 40 others on its
//!   window's four lines through the centre (row, column, both diagonals) that differ from it by less than
//!   σ(centre), both ways strictly; σ = 0 leaves it alone. The mean is the MMX one: sum × 4 × (2³⁰ / n + 1)
//!   >> 32.
//!
//! For the window the picture is mirrored at its edges, the edge pixels themselves not repeated (measured on
//! the DLL's own output, which `tests/psi3_real.rs` compares).

use rayon::prelude::*;
use std::path::Path;

/// Code values per band (`MaxCodeValue` 4095 + 1).
pub const CODES: usize = 4096;
/// `WindowSize` of every OEM NRA DPI.
pub const WINDOW: usize = 11;

/// The falloff's knees (code value) and slopes per band, from `AnsNraCapabilityImpl::analyze`.
const KNEE: [usize; 3] = [700, 1000, 1300];
const SLOPE_BITS: [u32; 3] = [0x3d1e_54ea, 0x3d17_689d, 0x3d2b_b08d];

/// The filter: σ per band over the code value.
pub struct Nra {
    sigma: Box<[[i16; CODES]; 3]>,
    /// (dy, dx) of the window's 40 non-centre pixels, from its top-left corner.
    offsets: Vec<(usize, usize)>,
}

/// A `.tbl` noise table (`Bands = 3`, rows `code r g b` under `NoiseTable =`) -> per-band σ over the code.
pub fn read_table(text: &str) -> Result<Box<[[f32; CODES]; 3]>, String> {
    let mut t = Box::new([[0.0f32; CODES]; 3]);
    let mut seen = 0usize;
    let mut rows = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if !rows {
            if line.to_ascii_lowercase().starts_with("noisetable") {
                rows = true;
            } else if let Some(b) = line.to_ascii_lowercase().strip_prefix("bands") {
                if b.trim_start_matches([' ', '=']).trim() != "3" {
                    return Err(format!("noise table: {line}"));
                }
            }
            continue;
        }
        let v: Vec<&str> = line.split_whitespace().collect();
        if v.len() != 4 {
            return Err(format!("noise table row: {line}"));
        }
        let code: usize = v[0].parse().map_err(|e| format!("noise table code {}: {e}", v[0]))?;
        if code >= CODES {
            return Err(format!("noise table code {code}"));
        }
        for b in 0..3 {
            t[b][code] = v[b + 1].parse().map_err(|e| format!("noise table {}: {e}", v[b + 1]))?;
        }
        seen += 1;
    }
    if seen != CODES {
        return Err(format!("noise table: {seen} rows, not {CODES}"));
    }
    Ok(t)
}

/// `FUN_10255c20`: below each band's knee, σ drops by the slope per code value and stops at 0.
pub fn noise_falloff(t: &mut [[f32; CODES]; 3]) {
    for b in 0..3 {
        let s = f32::from_bits(SLOPE_BITS[b]) as f64;
        let d = &mut t[b];
        let mut v = d[KNEE[b] + 1] as f64;
        for i in (0..=KNEE[b]).rev() {
            v -= s;
            if v < 0.0 {
                d[..=i].fill(0.0);
                break;
            }
            d[i] = v as f32;
        }
    }
}

/// The window's pixels in `FUN_10252ec0`'s order, the centre (its last entry) left out.
fn window(n: usize) -> Vec<(usize, usize)> {
    let h = n / 2;
    let mut o = Vec::with_capacity(4 * n - 4);
    for r in 0..h {
        o.extend([(r, r), (r, h), (r, n - 1 - r)]);
    }
    o.extend((0..n).filter(|&c| c != h).map(|c| (h, c)));
    for r in h + 1..n {
        o.extend([(r, n - 1 - r), (r, h), (r, r)]);
    }
    o
}

/// The noise table for 35 mm colour negative of speed `iso` (0: not known), by `noiseTable.map`.
pub fn table_for(iso: u32) -> &'static str {
    match iso {
        160..=200 => "negative35-0200.tbl",
        400 => "negative35-0400.tbl",
        800..=3200 => "negative35-0800.tbl",
        _ => "negative35-0100.tbl",
    }
}

/// `i`, out of `0..n` by any amount, mirrored back into it about the first and the last.
fn mirrored(i: isize, n: usize) -> usize {
    let period = 2 * (n as isize - 1);
    if period == 0 {
        return 0;
    }
    let i = i.rem_euclid(period);
    i.min(period - i) as usize
}

impl Nra {
    /// The filter from a noise table, with the falloff when `falloff`, σ scaled by `scale`.
    pub fn new(mut table: Box<[[f32; CODES]; 3]>, falloff: bool, scale: f32) -> Nra {
        if falloff {
            noise_falloff(&mut table);
        }
        let mut sigma = Box::new([[0i16; CODES]; 3]);
        for b in 0..3 {
            for i in 0..CODES {
                sigma[b][i] = (scale as f64 * table[b][i] as f64).round_ties_even() as i16;
            }
        }
        Nra { sigma, offsets: window(WINDOW) }
    }

    /// The OEM's filter for 35 mm colour negative of speed `iso` (0: not known), from `noiseTable` under `ansel`.
    pub fn load(ansel: &Path, iso: u32) -> Result<Nra, String> {
        let p = ansel.join("noiseTable").join(table_for(iso));
        let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        Ok(Nra::new(read_table(&text)?, true, 1.0))
    }

    /// σ of band `b` at code value `v`.
    pub fn sigma(&self, b: usize, v: u16) -> i16 {
        self.sigma[b][(v as usize).min(CODES - 1)]
    }

    /// Filters an interleaved (H, W, 3) 12-bit picture in place.
    pub fn apply(&self, rgb: &mut [u16], w: usize, h: usize) {
        assert_eq!(rgb.len(), w * h * 3);
        if w == 0 || h == 0 {
            return;
        }
        let half = WINDOW / 2;
        let pw = w + 2 * half;
        let planes: Vec<Vec<u16>> = (0..3)
            .into_par_iter()
            .map(|b| {
                // the band, mirrored `half` pixels out at its edges
                let mut p = vec![0u16; pw * (h + 2 * half)];
                for (py, prow) in p.chunks_exact_mut(pw).enumerate() {
                    let y = mirrored(py as isize - half as isize, h);
                    for (px, v) in prow.iter_mut().enumerate() {
                        let x = mirrored(px as isize - half as isize, w);
                        *v = rgb[(y * w + x) * 3 + b];
                    }
                }
                p
            })
            .collect();
        let recip: Vec<u64> = (0..self.offsets.len() + 1).map(|i| ((1u64 << 30) / (i as u64 + 1)) + 1).collect();
        rgb.par_chunks_exact_mut(w * 3).enumerate().for_each(|(y, row)| {
            for x in 0..w {
                for b in 0..3 {
                    let p = &planes[b];
                    let c = p[(y + half) * pw + x + half];
                    let s = self.sigma(b, c) as i32;
                    if s == 0 {
                        continue;
                    }
                    let (mut sum, mut n) = (c as u32, 0usize);
                    for &(dy, dx) in &self.offsets {
                        let v = p[(y + dy) * pw + x + dx];
                        let d = v as i32 - c as i32;
                        if d < s && d > -s {
                            sum += v as u32;
                            n += 1;
                        }
                    }
                    row[x * 3 + b] = ((sum as u64 * 4 * recip[n]) >> 32) as u16;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_is_four_lines_through_the_centre() {
        let o = window(11);
        assert_eq!(o.len(), 40);
        let set: std::collections::HashSet<_> = o.iter().copied().collect();
        assert_eq!(set.len(), 40);
        for &(r, c) in &o {
            let (dr, dc) = (r as i32 - 5, c as i32 - 5);
            assert!(dr == 0 || dc == 0 || dr.abs() == dc.abs(), "({r}, {c})");
            assert!((r, c) != (5, 5));
        }
        // FUN_10252ec0's first entries: row 0's diagonal, column and anti-diagonal
        assert_eq!(&o[..3], &[(0, 0), (0, 5), (0, 10)]);
    }

    #[test]
    fn falloff_ramps_to_zero_below_the_knee() {
        let mut t = Box::new([[30.0f32; CODES]; 3]);
        noise_falloff(&mut t);
        assert_eq!(t[0][701], 30.0);
        assert!((t[0][700] - (30.0 - 0.03866)).abs() < 1e-3);
        // 30 / 0.0387 = 776 codes, more than the knee: band R is still 30 - 701 * 0.0387 at code 0 ...
        assert!((t[0][0] - (30.0 - 701.0 * 0.03866)).abs() < 1e-2);
        // ... band B (knee 1300, 0.0419): 30 / 0.0419 = 716 codes, zero below about 584
        assert!(t[2][590] > 0.0 && t[2][580] == 0.0);
        assert_eq!(t[1][2000], 30.0);
    }

    #[test]
    fn mean_of_close_neighbours_only() {
        let mut t = Box::new([[10.0f32; CODES]; 3]);
        t[1] = [0.0; CODES];
        let nra = Nra::new(t, false, 1.0);
        let (w, h) = (21, 21);
        // a flat 1000 picture with a step to 1100 on the right half and noise of +-4 on one pixel
        let mut img = vec![0u16; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                for b in 0..3 {
                    img[(y * w + x) * 3 + b] = if x > 10 { 1100 } else { 1000 };
                }
            }
        }
        img[(10 * w + 5) * 3] = 1004;
        img[(10 * w + 5) * 3 + 1] = 1004;
        let orig = img.clone();
        nra.apply(&mut img, w, h);
        // band R: the bump is averaged with its 40 neighbours at 1000: (1004 + 40 * 1000) / 41
        assert_eq!(img[(10 * w + 5) * 3], (((1004u64 + 40_000) * 4 * ((1 << 30) / 41 + 1)) >> 32) as u16);
        assert_eq!(img[(10 * w + 5) * 3], 1000);
        // band G has σ 0: unchanged
        assert_eq!(img[(10 * w + 5) * 3 + 1], 1004);
        // the step (100 > σ) is kept on both sides
        assert_eq!(img[(10 * w + 10) * 3], 1000);
        assert_eq!(img[(10 * w + 11) * 3], 1100);
        assert_eq!(img[(3 * w + 2) * 3 + 2], orig[(3 * w + 2) * 3 + 2]);
    }

    #[test]
    fn oem_table_loads() {
        let ansel = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../oem/ansel");
        let nra = Nra::load(&ansel, 0).unwrap();
        // negative35-0100.tbl row 2000: 19.917 17.321 23.376
        assert_eq!([nra.sigma(0, 2000), nra.sigma(1, 2000), nra.sigma(2, 2000)], [20, 17, 23]);
        assert_eq!(nra.sigma(0, 0), 0);
    }

    #[test]
    fn noise_table_goes_by_the_film_speed() {
        let ansel = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../oem/ansel");
        for (iso, name) in [(0, "0100"), (100, "0100"), (125, "0100"), (160, "0200"), (200, "0200"), (320, "0100"), (400, "0400"), (640, "0100"), (800, "0800"), (3200, "0800"), (6400, "0100")] {
            assert_eq!(table_for(iso), format!("negative35-{name}.tbl"), "ISO {iso}");
            Nra::load(&ansel, iso).unwrap();
        }
    }

    #[test]
    fn edges_are_mirrored_without_the_edge_pixel() {
        assert_eq!((-3..7).map(|i| mirrored(i, 4)).collect::<Vec<_>>(), [3, 2, 1, 0, 1, 2, 3, 2, 1, 0]);
        assert_eq!((-5..6).map(|i| mirrored(i, 1)).sum::<usize>(), 0);
        // a picture smaller than the window
        let mut img = vec![1000u16; 3 * 3 * 2];
        Nra::new(Box::new([[10.0; CODES]; 3]), false, 1.0).apply(&mut img, 3, 2);
        assert!(img.iter().all(|&v| v == 1000));
    }
}
