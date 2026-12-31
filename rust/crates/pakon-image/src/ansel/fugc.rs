//! PSI 3's FUGC (film under-exposure gamma correction): a curve per frame and channel that steepens the thin
//! end of the scale, near the film base (`AnsFugcCapabilityImpl`, `FUN_101fc370`; LUT `FUN_101f82c0`). It
//! follows the scene balance and comes before the lens falloff.
//!
//! `fugc-rgb-lutMap.map` gives every film `NoShift_fugc-generic0225.lut`. The curve is laid so that its
//! `aTableDmin` falls on the frame's film base, moved by the shift the frame got. A film base far from
//! `aFilmAimDmin` in any channel (under a fifth of it or over twice) is not believed, and the aim is used.

use std::path::{Path, PathBuf};

use ndarray::{Array3, ArrayView3};

use super::dpi::{first, num, read_dpi};

/// A frame's curves, R, G, B, over the 12-bit code after the balance.
pub type Curves = [[u16; 4096]; 3];

/// `oem/ansel/fugc` under the repo.
pub fn fugc_dir(repo: &Path) -> PathBuf {
    repo.join("oem/ansel/fugc")
}

pub struct Fugc {
    /// The curve, one for all three channels (as shipped).
    table: Vec<i32>,
    table_dmin: i32,
    aim_dmin: [i32; 3],
}

impl Fugc {
    /// `dir`: `oem/ansel/fugc`.
    pub fn read(dir: &Path) -> Result<Fugc, String> {
        let params = read_dpi(&dir.join("fugc-defaultParams.dpi"))?;
        for key in ["lowRangeMultiplier", "midRangeMultiplier", "highRangeMultiplier"] {
            if num(&params, key)? != 0.0 {
                return Err(format!("FUGC {key} other than 0 is not ported"));
            }
        }
        if first(&params, "mode")? != "RGB" {
            return Err("only FUGC mode RGB is ported".into());
        }
        let path = dir.join("NoShift_fugc-generic0225.lut");
        let lut = read_dpi(&path)?;
        let triple = |d: &super::dpi::Dpi, key: &str| -> Result<[i32; 3], String> {
            let v = d.get(&key.to_ascii_lowercase()).ok_or_else(|| format!("{key} missing"))?;
            let v: Vec<i32> = v.iter().map(|x| x.parse().map_err(|_| format!("{key}: {x:?}"))).collect::<Result<_, _>>()?;
            v.try_into().map_err(|_| format!("{key}: not three numbers"))
        };
        let dmin = triple(&lut, "aTableDmin")?;
        let text: String = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?.iter().map(|&b| b as char).collect();
        let mut table = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| l.starts_with(|c: char| c.is_ascii_digit())) {
            let row: Vec<i32> = line.split_whitespace().map(|x| x.parse().map_err(|_| format!("{}: row {line:?}", path.display()))).collect::<Result<_, _>>()?;
            match row[..] {
                [i, r, g, b] if i as usize == table.len() && r == g && g == b => table.push(r),
                _ => return Err(format!("{}: row {line:?}", path.display())),
            }
        }
        if table.is_empty() || dmin != [dmin[0]; 3] {
            return Err(format!("{}: no curve, or one per channel", path.display()));
        }
        Ok(Fugc { table, table_dmin: dmin[0], aim_dmin: triple(&params, "aFilmAimDmin")? })
    }

    /// The curves of a frame of film base `dmin` (RPD, as its balance took it) and shift `shift` (skin included).
    pub fn curves(&self, dmin: [i16; 3], shift: [i16; 3]) -> Box<Curves> {
        let far = |c: usize| {
            let (d, aim) = (dmin[c] as f64, self.aim_dmin[c] as f64);
            d < 0.2 * aim || d > 2.0 * aim
        };
        let base = if (0..3).any(far) { self.aim_dmin } else { dmin.map(i32::from) };
        let mut out: Box<Curves> = Box::new([[0; 4096]; 3]);
        for (c, curve) in out.iter_mut().enumerate() {
            let at = base[c] - self.table_dmin + shift[c] as i32;
            for (i, v) in curve.iter_mut().enumerate() {
                *v = self.value(i as i32, at);
            }
        }
        out
    }

    /// The curve at code `i`, its start laid at `at`.
    fn value(&self, i: i32, at: i32) -> u16 {
        let j = i - at;
        if at > 4095 || j >= 4096 {
            return i as u16;
        }
        // Past the last row it goes on at slope 1.
        let last = self.table.len() as i32 - 1;
        let v = if j < 0 { 0 } else { self.table[j.min(last) as usize] + (j - last).max(0) };
        (v + at).clamp(0, 4095) as u16
    }
}

/// The picture the tone analysis (CNA) is given: `img`, an analysis image after the SCP LUTs, with the frame's
/// `shift`, FUGC and lens falloff in it. As in the DLL, red's curve goes to all three channels, and the falloff
/// is `fall(x, y)`. The noise reduction is only in the render, not here.
pub fn analysis_picture(img: ArrayView3<i16>, shift: [i16; 3], curves: Option<&Curves>, fall: impl Fn(usize, usize) -> i32) -> Array3<i16> {
    let mut out = img.to_owned();
    for ((y, x, c), v) in out.indexed_iter_mut() {
        let i = (*v as i32 + shift[c] as i32).clamp(0, 4095);
        let i = curves.map_or(i, |t| t[0][i as usize] as i32);
        *v = (i + fall(x, y)).min(4095) as i16;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shipped() -> Fugc {
        Fugc::read(&fugc_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."))).unwrap()
    }

    /// A film base under a fifth of the aim, or over twice it, gives way to the aim; exactly at either it stands.
    #[test]
    fn the_film_base_may_be_a_fifth_to_twice_the_aim() {
        let f = shipped();
        let aim = f.curves([500, 1000, 1000], [0; 3]);
        for (dmin, stands) in [([100, 200, 200], true), ([99, 200, 200], false), ([1000, 2000, 2000], true), ([1000, 2001, 2000], false)] {
            assert_eq!(f.curves(dmin, [0; 3]) != aim, stands, "{dmin:?}");
        }
    }

    #[test]
    fn curve_follows_the_film_base_and_the_shift() {
        let f = shipped();
        assert_eq!((f.table.len(), f.table_dmin, f.aim_dmin), (3201, 500, [500, 1000, 1000]));
        let c = f.curves([600, 1100, 1050], [100, -50, 0]);
        // each channel's curve is the table, moved
        for (ch, at) in [(0, 200), (1, 550), (2, 550)] {
            for j in [300usize, 500, 800, 2000, 3200] {
                assert_eq!(c[ch][j + at] as i32, f.table[j] + at as i32, "channel {ch} at {j}");
            }
            assert_eq!(c[ch][0] as usize, at);
        }
        // the slope past the table is 1
        assert_eq!(f.curves([500, 1000, 1000], [0; 3])[0][3700], 3699);
    }

    #[test]
    fn film_base_far_from_the_aim_is_not_believed() {
        let f = shipped();
        let aim = f.curves([500, 1000, 1000], [7, 8, 9]);
        assert_eq!(f.curves([99, 1000, 1000], [7, 8, 9]), aim);
        assert_eq!(f.curves([500, 1000, 2001], [7, 8, 9]), aim);
        assert_ne!(f.curves([500, 1000, 2000], [7, 8, 9]), aim);
    }

    #[test]
    fn curve_off_the_scale_changes_nothing() {
        let c = shipped().curves([500, 1000, 1000], [4096, 0, 0]);
        assert!(c[0].iter().enumerate().all(|(i, &v)| v as usize == i));
    }
}
