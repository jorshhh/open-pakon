//! Kodak's flesh analysis (`AnsFleshCapabilityImpl`, `FUN_10270280` in `PakonIMAu.dll`): an exposure
//! correction from the skin in a picture.
//!
//! Each sample of the balanced analysis image has a probability of being skin, the product of three
//! tables over its lightness R+G+B, R-B and 2G-R-B. The threshold on it is the first valley in the
//! histogram of the probabilities at skin's edges (`FUN_1029ec50`). The skin's mean neutral, weighted
//! towards the middle of the picture, against an aim gives one shift for R, G and B alike.
//!
//! This is what the parameter file PSI 3 ships asks for: one-dimensional tables (`oneDTable`), no region
//! analysis (`useAdvanced`), on the whole analysis image.

use std::path::{Path, PathBuf};

use ndarray::{Array2, ArrayView3};

use super::dpi::{first, flag, num, read_dpi};
use super::ftol;

/// `oem/ansel/flesh` under the repo.
pub fn flesh_dir(repo: &Path) -> PathBuf {
    repo.join("oem/ansel/flesh")
}

/// 1/sqrt(3) as the DLL has it here.
const NEUTRAL: f64 = 0.5773672055427251;

/// One of the three probability tables: 32 steps of `scale` from `offset`.
struct Table {
    offset: f64,
    scale: f64,
    values: Vec<f64>,
}

impl Table {
    fn at(&self, v: i32) -> f64 {
        let v = ftol(v as f64 - self.offset);
        self.values[if v < 0 { 0 } else { (ftol(v as f64 / self.scale) as usize).min(31) }]
    }
}

/// The flesh analysis' parameters.
pub struct Flesh {
    lightness: Table,
    red_blue: Table,
    green_magenta: Table,
    /// Lightness counts too, not only colour.
    use_lightness: bool,
    /// The weight at the edge of the middle part, and the margin left out, as shares.
    axial: f64,
    clip: f64,
    /// The mean is of the neutral (R+G+B)/sqrt(3), not of the sum.
    neutral: bool,
    aim: f64,
    beta_over: f64,
    beta_under: f64,
    least: f64,
    share: f64,
    preference: f64,
    darken_only: bool,
    /// Frames of an exposure level under this get no shift.
    exposure_limit: f32,
}

/// What one flesh analysis found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FleshResult {
    /// The shift to add to the scene balance's R, G, B shifts (equal on all three, or zero).
    pub shift: [i16; 3],
    /// The weighted mean neutral of the skin (fleshNeutralAim when none was found).
    pub mean: f64,
    /// The sum of the skin weights.
    pub weight: f64,
    /// The skin's share of the picture (compared with fleshCountThresh).
    pub fraction: f64,
}

/// A conditional-probability table's text (`size = 32`, then `vals =` and the values).
pub fn read_table(path: &Path) -> Result<Vec<f64>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (mut size, mut values, mut on) = (None, Vec::new(), false);
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let numbers = match line.split_once('=') {
            Some((k, v)) => {
                on = k.trim().eq_ignore_ascii_case("vals");
                if k.trim().eq_ignore_ascii_case("size") {
                    size = v.trim().parse::<usize>().ok();
                }
                v
            }
            None => line,
        };
        if on {
            for x in numbers.split_whitespace() {
                values.push(x.parse::<f64>().map_err(|_| format!("{}: not a number: {x:?}", path.display()))?);
            }
        }
    }
    if size != Some(32) || values.len() != 32 {
        return Err(format!("{}: size {size:?}, {} values, not 32", path.display(), values.len()));
    }
    if let Some(v) = values.iter().find(|v| !(0.0..=1.0).contains(*v)) {
        return Err(format!("{}: {v} is not a probability", path.display()));
    }
    Ok(values)
}

impl Flesh {
    /// `dir` is `oem/ansel/flesh`.
    pub fn read(dir: &Path) -> Result<Flesh, String> {
        let d = read_dpi(&dir.join("FleshDPI/flesh-srcType-metric-default-default.dpi"))?;
        if !flag(&d, "oneDTable")? || flag(&d, "useAdvanced")? || flag(&d, "useSmallAnalysisImage")? {
            return Err("only V1 flesh detection (oneDTable = 1, useAdvanced = 0, useSmallAnalysisImage = 0) is supported".into());
        }
        let read = |name: &str| -> Result<Table, String> {
            Ok(Table {
                offset: num(&d, &format!("{name}off"))?.trunc(),
                scale: num(&d, &format!("{name}scale"))? as f32 as f64,
                values: read_table(&dir.join("CondProbTables").join(first(&d, &format!("{name}CondProbKey"))?))?,
            })
        };
        let f = Flesh {
            lightness: read("l")?,
            red_blue: read("s")?,
            green_magenta: read("t")?,
            use_lightness: !flag(&d, "stOnly")?,
            axial: num(&d, "axialProb")?,
            clip: num(&d, "clipAmount")?,
            neutral: flag(&d, "tSpace")?,
            aim: num(&d, "fleshNeutralAim")?,
            beta_over: num(&d, "frontLitBeta")?,
            beta_under: num(&d, "backLitBeta")?,
            least: num(&d, "fleshCountThresh")?,
            share: num(&d, "percentFleshAdj")?,
            preference: num(&d, "fleshPrefAdj")?,
            darken_only: flag(&d, "darkenOnly")?,
            exposure_limit: num(&d, "exposureLimit")? as f32,
        };
        if !(f.axial > 0.0 && f.axial < 1.0 && (0.0..1.0).contains(&f.clip)) {
            return Err(format!("flesh axialProb {} / clipAmount {} out of range", f.axial, f.clip));
        }
        Ok(f)
    }

    /// Flesh for one picture: `img` (rows, cols, 3) the analysis image the scene balance saw
    /// (12-bit RPD), `sba` the scene balance's (R, G, B) shifts for it and `exposure` its exposure level
    /// ([`super::sba::FrameBalance::exposure`]).
    pub fn analyze(&self, img: ArrayView3<i16>, sba: [i16; 3], exposure: f32) -> Result<FleshResult, String> {
        let (h, w, c) = img.dim();
        if c != 3 || h < 8 || w < 8 {
            return Err(format!("flesh picture {w}x{h}x{c} out of range"));
        }
        let at = |y: usize, x: usize| -> [i32; 3] {
            std::array::from_fn(|c| (img[(y, x, c)].clamp(0, 4095) as i32 + sba[c] as i32).clamp(0, 4095))
        };
        let skin = find(&Array2::from_shape_fn((h, w), |(y, x)| self.probability(at(y, x))));

        // The mean, over the picture less its margins (one row short at the top, one over at the bottom, as
        // the DLL has it).
        let margin = |n: usize| (ftol(n as f64 * self.clip) as usize / 2).saturating_sub(1);
        let (my, mx) = (margin(h), margin(w));
        let (mut sum, mut weight, mut count) = (0.0, 0.0, 0);
        for y in my + 1..=(h - my).min(h - 1) {
            for x in mx..w - mx {
                if skin[(y, x)] {
                    let k = self.weight(y.min(h - my - 1), h) * self.weight(x, w);
                    let k = ftol(k * 1000.0);
                    let [r, g, b] = at(y, x);
                    sum += (k * (r + g + b)) as f64;
                    weight += k as f64;
                    count += 1;
                }
            }
        }
        let mean = match (count, self.neutral) {
            (0, _) => self.aim,
            (_, true) => sum * NEUTRAL / weight,
            (_, false) => sum / weight,
        };
        let off = mean - self.aim;
        let correction = -(off * if off < 0.0 { self.beta_under } else { self.beta_over });
        // The DLL takes each margin from the other side here.
        let fraction = count as f64 / ((w as i32 - 2 * my as i32) * (h as i32 - 2 * mx as i32)) as f64;
        let shift = if fraction < self.least || exposure < self.exposure_limit || self.darken_only && correction > 0.0 {
            0
        } else {
            ftol(ftol(correction * self.share * NEUTRAL) as f64 - self.preference) as i16
        };
        Ok(FleshResult { shift: [shift; 3], mean, weight, fraction })
    }

    /// The weight of row or column `i` of `n` (`FUN_10271bc0`): a bell about the middle.
    fn weight(&self, i: usize, n: usize) -> f64 {
        let width = (1.0 - self.clip) * n as f64 / (self.axial.ln() * -8.0).sqrt();
        let d = (i as f64 - (n / 2) as f64) / width;
        (d * d * -0.5).exp()
    }

    /// The probability that a sample is skin, 0..=255.
    fn probability(&self, [r, g, b]: [i32; 3]) -> i16 {
        let mut p = self.green_magenta.at(2 * g - b - r) * self.red_blue.at(r - b);
        if self.use_lightness {
            p *= self.lightness.at(r + g + b);
        }
        if p < 0.001 {
            return 0;
        }
        ((p as f32 as f64 * 255.0) as f32).clamp(-32768.0, 32767.0) as i16
    }
}

/// The skin in a picture of probabilities (`FUN_1029ec50`, `FUN_102a1500`).
fn find(probability: &Array2<i16>) -> Array2<bool> {
    // The probabilities' histogram, 4 to a bin, at their edges (Sobel; the picture mirrored outside).
    let (h, w) = probability.dim();
    let mirror = |i: usize, d: usize, n: usize| match (i + d).checked_sub(1) {
        None => 1,
        Some(i) if i == n => n - 2,
        Some(i) => i,
    };
    let edges = Array2::from_shape_fn((h, w), |(y, x)| {
        let p = |dy: usize, dx: usize| probability[(mirror(y, dy, h), mirror(x, dx, w))] as i32;
        let across = p(0, 0) + 2 * p(1, 0) + p(2, 0) - p(0, 2) - 2 * p(1, 2) - p(2, 2);
        let down = p(0, 0) + 2 * p(0, 1) + p(0, 2) - p(2, 0) - 2 * p(2, 1) - p(2, 2);
        across.abs() + down.abs() >= 400
    });
    let mut histogram = [0i32; 64];
    for (&p, _) in probability.iter().zip(&settle(&edges)).filter(|(_, &e)| e) {
        histogram[(p / 4) as usize] += 1;
    }

    // Smoothed over 15 bins, then the first bin that is a valley over 5 after a peak.
    let mut smooth: [f32; 64] = std::array::from_fn(|i| {
        let near = &histogram[i.saturating_sub(7)..(i + 8).min(64)];
        (near.iter().sum::<i32>() as f64 / near.len() as f64) as f32
    });
    smooth[..2].fill(0.0);
    let mut peak = false;
    let valley = (2..62).find(|&i| {
        let near = &smooth[i - 2..=i + 2];
        let (under, over) = (near.iter().filter(|&&v| v < smooth[i]).count(), near.iter().filter(|&&v| v > smooth[i]).count());
        peak |= over == 0 && under > 0;
        peak && under == 0 && over > 0
    });
    let threshold = 4 * valley.unwrap_or(64) as i16;
    settle(&probability.mapv(|p| p > threshold))
}

/// A mask with its specks and pinholes gone (`FUN_1029cad0`): a sample stays set if two of its four
/// neighbours are, and an unset one is set if three are. The outermost samples are unset.
fn settle(mask: &Array2<bool>) -> Array2<bool> {
    let (h, w) = mask.dim();
    Array2::from_shape_fn((h, w), |(y, x)| {
        if y == 0 || x == 0 || y == h - 1 || x == w - 1 {
            return false;
        }
        let near = [(y - 1, x), (y + 1, x), (y, x - 1), (y, x + 1)].into_iter().filter(|&i| mask[i]).count();
        near >= if mask[(y, x)] { 2 } else { 3 }
    })
}
