//! PSI 2.4's scene balance (Kodak KCDFS, `oem/psi24/PakonIMAu.dll`): an earlier build of the same Ansel
//! code as PSI 3's SBA ([`super::sba`]), with one parameter set for every film. What differs:
//!
//! - its parameters are `kcdfs.su`'s, and a frame's neutral is not limited;
//! - its sample cells have the picture's proportions (PSI 3 swaps their height and width);
//! - it is told the pictures' format, so the density model reads other statistics, some with other weights
//!   ([`Format`]);
//! - every frame takes the roll's film base as its own;
//! - the SCP stage always pivots on zero, at full correction;
//! - a roll is balanced in batches of 40 frames.

use std::path::{Path, PathBuf};

use ndarray::{Array3, ArrayView3, Axis};

use super::fos::Fos;
use super::sba::{decode, Balance, Cells, Film, Format, Frame, GRID_H, GRID_W};
use super::scp::{self, ScpLuts, ScpParams};
use super::sfs;

/// `oem/psi24/KCDFS` under the repo.
pub fn kcdfs_dir(repo: &Path) -> PathBuf {
    repo.join("oem").join("psi24").join("KCDFS")
}

/// Per-frame RPD shifts (R, G, B) and, when that stage ran, the roll's SCP LUTs.
pub struct KcdfsRollResult {
    pub shifts: Vec<[f32; 3]>,
    pub scp_luts: Option<ScpLuts>,
}

/// The most frames balanced together (`TLB.dll` 0x10034870).
const BATCH: usize = 40;

/// The SCP stage's parameters (`CiColorCorrectionKcdfs`, 0x10001410).
const SCP: ScpParams =
    ScpParams { use_scp: true, offset_option: 2, visual_weighting: true, modify_dmin: true, proportional_correction: 1.0, slope_delta_threshold: 0.199 };

/// `kcdfs.su`'s values for `key`: a line of `key: values`.
fn values<'a>(su: &'a str, key: &str) -> Result<Vec<&'a str>, String> {
    let line = su.lines().find_map(|l| l.trim().strip_prefix(key)?.strip_prefix(':'));
    Ok(line.ok_or_else(|| format!("kcdfs.su: no {key}"))?.split_whitespace().collect())
}

fn shorts<const N: usize>(su: &str, key: &str) -> Result<[i16; N], String> {
    let v: Vec<i16> = values(su, key)?.iter().map_while(|x| x.parse().ok()).collect();
    v.get(..N).and_then(|v| v.try_into().ok()).ok_or_else(|| format!("kcdfs.su: {key}: not {N} numbers"))
}

/// The film `kcdfs.su` describes (`SbuReadSetupFile`, `FUN_10226710`).
fn film(su: &str) -> Result<Film, String> {
    let one = |key: &str| shorts::<1>(su, key).map(|v| v[0]);
    Ok(Film {
        fpo: shorts::<3>(su, "fpo")?.map(|v| v as i32 + 1550),
        aim: shorts(su, "fpa")?,
        under: shorts(su, "neu")?,
        over: shorts(su, "neo")?,
        class: one("pcls")?,
        colour: one("cmm")?,
        limits: None,
        balance_point: 2685, // 1550 on the N axis
        min_dmin: [0; 3],
        min_frames: 1,
        max_frames: BATCH as i16,
        far: None,
        model: [one("pcwf")? / 10, one("ix_pcwf")? / 10, one("nonFlashAdj")? / 10],
        fogged: None,
    })
}

/// PSI 2.4's scene balance.
pub struct Kcdfs {
    balance: Balance,
}

impl Kcdfs {
    /// `dir`: `oem/psi24/KCDFS`. Its density model is PSI 3's, read from `oem/ansel/sba`.
    pub fn new(dir: &Path) -> Result<Kcdfs, String> {
        let read = |p: PathBuf| std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()));
        let text = |name: &str| read(dir.join(name)).map(|b| String::from_utf8_lossy(&b).into_owned());
        let su = text("kcdfs.su")?;
        let sat_def = values(&su, "sat_def")?;
        let [file, rows, cols] = sat_def[..] else { return Err("kcdfs.su: sat_def: not a file and a size".into()) };
        if (rows, cols) != ("50", "83") {
            return Err(format!("kcdfs.su: sat_def: a {rows} x {cols} table"));
        }
        let weights = sfs::weights(&text(file.rsplit(['/', '\\']).next().unwrap_or(file))?)?;
        let pcode = decode(&read(dir.join("../../ansel/sba/Pcode/pcode-dls_1.7"))?)?;
        Ok(Kcdfs { balance: Balance::of(film(&su)?, pcode, weights, Format::Negative35)? })
    }

    /// Pass 1 for one frame. `img`: (rows, cols, 3) 12-bit RPD; a portrait one lies turned 90 degrees
    /// counterclockwise.
    #[doc(hidden)]
    pub fn pass1(&self, img: ArrayView3<i16>, dmin: [i16; 3]) -> Result<Frame, String> {
        let img = if img.dim().0 < img.dim().1 {
            img
        } else {
            let mut turned = img.permuted_axes([1, 0, 2]);
            turned.invert_axis(Axis(1));
            turned
        };
        let (rows, cols, _) = img.dim();
        let pitch = [rows / GRID_H, cols / GRID_W];
        let spare = [rows - pitch[0] * GRID_H, cols - pitch[1] * GRID_W];
        // It counts the columns from the right.
        self.balance.pass1_on(img, &Cells { origin: [spare[0] / 2, spare[1] - spare[1] / 2], pitch, size: pitch }, dmin)
    }

    fn pass1_all(&self, imgs: &[Array3<i16>], dmin: [i16; 3]) -> Result<Vec<Frame>, String> {
        imgs.iter().map(|f| self.pass1(f.view(), dmin)).collect()
    }

    /// The roll's grey axis from its frames.
    #[doc(hidden)]
    pub fn fos(&self, frames: &[Frame]) -> Result<Fos, String> {
        self.balance.fos(frames)
    }

    /// Pass 2 for one frame: its RPD shift.
    #[doc(hidden)]
    pub fn pass2(&self, f: &mut Frame, fos: &Fos) -> Result<[i16; 3], String> {
        self.balance.pass2(f, fos)
    }

    /// The shifts of `frames` balanced against `roll` (none: against each other, in batches), its film base
    /// `dmin`; with `scp_pass`, on the roll straightened along its grey axis.
    pub fn balance(&self, frames: &[Array3<i16>], roll: Option<&[Array3<i16>]>, dmin: [i16; 3], scp_pass: bool) -> Result<KcdfsRollResult, String> {
        if frames.is_empty() {
            return Ok(KcdfsRollResult { shifts: Vec::new(), scp_luts: None });
        }
        let roll = roll.filter(|r| !r.is_empty());
        let first = roll.unwrap_or(frames);
        let first = &first[..first.len().min(BATCH)];
        let luts = if scp_pass {
            let fos = self.fos(&self.pass1_all(first, dmin)?)?;
            Some(scp::build(fos.axis_words(), fos.dmin, &SCP)?)
        } else {
            None
        };
        let straighten = |imgs: &[Array3<i16>]| -> Vec<Array3<i16>> {
            imgs.iter().map(|f| luts.as_ref().map_or_else(|| f.clone(), |l| scp::apply(f.view(), l))).collect()
        };
        let dmin = luts.as_ref().map_or(dmin, |l| std::array::from_fn(|c| l[c][dmin[c].clamp(0, 4095) as usize] as i16));

        let mut shifts = Vec::with_capacity(frames.len());
        let mut batch = |frames: &[Array3<i16>], roll: Option<&[Array3<i16>]>| -> Result<(), String> {
            let mut frames = self.pass1_all(&straighten(frames), dmin)?;
            let fos = match roll {
                Some(r) => self.fos(&self.pass1_all(&straighten(r), dmin)?)?,
                None => self.fos(&frames)?,
            };
            for f in &mut frames {
                shifts.push(self.pass2(f, &fos)?.map(f32::from));
            }
            Ok(())
        };
        match roll {
            Some(_) => batch(frames, Some(first))?,
            None => frames.chunks(BATCH).try_for_each(|b| batch(b, None))?,
        }
        Ok(KcdfsRollResult { shifts, scp_luts: luts })
    }
}

/// Estimate roll film-base Dmin (12-bit RPD) from the roll's analysis
/// thumbnails when no leader Dmin was measured (e.g. pre-cropped TLX `.raw`
/// folders). Per channel, takes the 0.5th percentile across all roll frames,
/// which tracks the unexposed film base without being pulled down by isolated
/// dead pixels.
pub fn estimate_roll_dmin(frames: &[Array3<i16>]) -> [i16; 3] {
    if frames.is_empty() {
        return [0, 0, 0];
    }
    let mut hists = [[0u32; 4096]; 3];
    let mut total = 0usize;
    for im in frames {
        if let Some(sl) = im.as_slice() {
            for px in sl.chunks_exact(3) {
                hists[0][px[0].clamp(0, 4095) as usize] += 1;
                hists[1][px[1].clamp(0, 4095) as usize] += 1;
                hists[2][px[2].clamp(0, 4095) as usize] += 1;
            }
            total += sl.len() / 3;
        } else {
            for px in im.lanes(Axis(2)) {
                hists[0][px[0].clamp(0, 4095) as usize] += 1;
                hists[1][px[1].clamp(0, 4095) as usize] += 1;
                hists[2][px[2].clamp(0, 4095) as usize] += 1;
                total += 1;
            }
        }
    }
    if total == 0 {
        return [0, 0, 0];
    }
    let idx = total / 200; // 0.5th percentile
    std::array::from_fn(|c| {
        let mut acc = 0usize;
        for (v, &cnt) in hists[c].iter().enumerate() {
            acc += cnt as usize;
            if acc > idx {
                return v as i16;
            }
        }
        4095
    })
}

/// PSI 2.4's balance of `frames` (analysis images, 12-bit RPD) against `roll` (the whole roll's; default the
/// frames), with the SCP stage. `dir`: `oem/psi24/KCDFS`; `dmin`: the roll's film base, estimated if unknown.
pub fn roll_balance(dir: &Path, frames: &[Array3<i16>], roll: Option<&[Array3<i16>]>, dmin: Option<[i64; 3]>) -> Result<KcdfsRollResult, String> {
    let dmin = match dmin {
        Some(d) => d.map(|v| v.clamp(0, 4095) as i16),
        None => estimate_roll_dmin(roll.filter(|r| !r.is_empty()).unwrap_or(frames)),
    };
    Kcdfs::new(dir)?.balance(frames, roll, dmin, true)
}
