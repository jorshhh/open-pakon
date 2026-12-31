//! Kodak Ansel ContrastAdjust's slope constraint (`FUN_101d2eb0`), the last step of the AutoTone LUT.
//!
//! `analyzeAutoTone` (`FUN_100fb730`) hands the AutoTone LUT (CNA, then DRA) to ContrastAdjust
//! (`FUN_1010a510` -> `AnsContrastAdjustCapabilityImpl::analyze`, `FUN_101d8240`). With
//! `bConstrainSlope` it limits the LUT's slope: above and below `csFixedIndex` (1550) it fits a
//! least-squares slope to `csNSamples` points in each `csGranularity`-wide window between
//! `csLowerIndex` and `csUpperIndex`, marks the windows whose slope is under the level's minimum or
//! over its maximum, and rebuilds the curve outward from the fixed point with those windows held to
//! the limit. The limits come from `aLower/UpperMin/MaxSlope[level]`, `level` from the user contrast
//! position (UCP) and the aggressiveness: UCP 0 (default) takes entry 1 when the aggressiveness is
//! high (2), else entry 0.
//!
//! The user's contrast (`COMBINE_WITH_SLOPE`, slopes 1.0 / 1.0 about 1550 until `changeContrast`)
//! is then an identity curve after the constrained LUT, so it is left out here.

use std::path::{Path, PathBuf};

use super::dpi::Dpi;
use super::round;

/// `oem/ansel/contrast/contrast-CNEnhanced.dpi` (`contrast.map`: the CN-Enhanced path, metric RPD).
pub fn contrast_dpi(repo: &Path) -> PathBuf {
    repo.join("oem/ansel/contrast/contrast-CNEnhanced.dpi")
}

pub const N: usize = 4096;
/// Entries per slope table (`DAT_10589f14` sets 7; the arrays hold 16).
pub const LEVELS: usize = 7;

/// The constraint's settings: the params constructor's defaults (`FUN_1005dab0`) with the file's values.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub max_value: i16,
    pub constrain: bool,
    pub granularity: i32,
    pub samples: i32,
    pub lower: i16,
    pub fixed: i16,
    pub upper: i16,
    pub lower_min: [f32; LEVELS],
    pub lower_max: [f32; LEVELS],
    pub upper_min: [f32; LEVELS],
    pub upper_max: [f32; LEVELS],
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            max_value: 4095,
            constrain: true,
            granularity: 20,
            samples: 5,
            lower: 51,
            fixed: 1550,
            upper: 3999,
            lower_min: [0.8, 0.3, 0.8, 0.5, 0.4, 0.2, 0.0],
            lower_max: [1.5, 6.0, 1.5, 2.5, 4.0, 6.0, 10.0],
            upper_min: [0.8, 0.5, 0.8, 0.7, 0.6, 0.4, 0.0],
            upper_max: [1.5, 6.0, 1.5, 2.5, 4.0, 6.0, 10.0],
        }
    }
}

impl Settings {
    pub fn from_dpi(dpi: &Dpi) -> Result<Settings, String> {
        let mut s = Settings::default();
        let one = |k: &str| dpi.get(k).and_then(|v| v.first()).map(|v| v.trim().to_string());
        let num =
            |k: &str| -> Result<Option<f64>, String> { one(k).map(|v| v.parse::<f64>().map_err(|e| format!("{k} = {v}: {e}"))).transpose() };
        if let Some(v) = num("maxvalue")? {
            s.max_value = v as i16;
        }
        if let Some(v) = one("bconstrainslope") {
            s.constrain = v.eq_ignore_ascii_case("true") || v == "1";
        }
        if let Some(v) = num("csgranularity")? {
            s.granularity = v as i32;
        }
        if let Some(v) = num("csnsamples")? {
            s.samples = v as i32;
        }
        for (k, f) in [("cslowerindex", &mut s.lower), ("csfixedindex", &mut s.fixed), ("csupperindex", &mut s.upper)] {
            if let Some(v) = num(k)? {
                *f = v as i16;
            }
        }
        for (k, a) in [
            ("alowerminslope", &mut s.lower_min),
            ("alowermaxslope", &mut s.lower_max),
            ("aupperminslope", &mut s.upper_min),
            ("auppermaxslope", &mut s.upper_max),
        ] {
            if let Some(v) = dpi.get(k) {
                let x: Vec<f32> = v.iter().map(|t| t.parse::<f32>().map_err(|e| format!("{k}: {t}: {e}"))).collect::<Result<_, _>>()?;
                if x.len() != LEVELS {
                    return Err(format!("{k}: {} values, want {LEVELS}", x.len()));
                }
                a.copy_from_slice(&x);
            }
        }
        if s.granularity <= 0
            || s.samples <= 0
            || s.granularity < s.samples
            || !(0..N as i16).contains(&s.fixed)
            || s.lower < 0
            || s.upper as usize >= N
        {
            return Err(format!("ContrastAdjust settings out of range: {s:?}"));
        }
        Ok(s)
    }

    /// The table entry `FUN_101d2eb0` uses for a user contrast position and an aggressiveness.
    pub fn level(ucp: u32, aggressiveness: u32) -> usize {
        match ucp {
            1 => 0,
            2 => 2,
            3..=6 => ucp as usize,
            _ => (aggressiveness == 2) as usize,
        }
    }
}

/// What one window's slope is held to.
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Free,
    Min,
    Max,
}

impl Settings {
    /// The AutoTone LUT with its slope held to the level's limits (unchanged without
    /// `bConstrainSlope`), and which limits it hit: lower min, lower max, upper min, upper max.
    pub fn constrain(&self, lut: &[u16; N], ucp: u32, aggressiveness: u32) -> (Box<[u16; N]>, [bool; 4]) {
        let mut hit = [false; 4];
        if !self.constrain {
            return (Box::new(*lut), hit);
        }
        let level = Settings::level(ucp, aggressiveness);
        let (gran, fixed) = (self.granularity as i64, self.fixed as i64);
        // The samples sit centred in the window, `step` apart.
        let step = gran / self.samples as i64;
        let rest = gran - (self.samples as i64 - 1) * step;
        let (first, last) = (rest / 2, gran - rest + rest / 2);
        let at = |i: i64| lut[i.clamp(0, N as i64 - 1) as usize] as i16 as i64;
        let slope = |start: i64| -> f64 {
            let (mut sxy, mut sx, mut sy, mut sxx) = (0f64, 0f64, 0f64, 0f64);
            let mut i = start + first;
            while i <= start + last {
                let v = at(i);
                sxy += (v * i) as f64;
                sx += i as f64;
                sy += v as f64;
                sxx += (i * i) as f64;
                i += step;
            }
            let n = self.samples as f64;
            (sxy - sy * sx / n) / (sxx - sx * sx / n)
        };
        let mut marks = [Mark::Free; N];
        let mut window = |start: i64, lo: f32, hi: f32, hit: &mut [bool]| {
            let s = slope(start);
            let m = if s < lo as f64 {
                hit[0] = true;
                Mark::Min
            } else if s > hi as f64 {
                hit[1] = true;
                Mark::Max
            } else {
                return;
            };
            marks[start.max(0) as usize..(start + gran).min(N as i64) as usize].fill(m);
        };
        let upper = (self.upper_min[level], self.upper_max[level]);
        let lower = (self.lower_min[level], self.lower_max[level]);
        let mut start = fixed;
        while start <= self.upper as i64 {
            window(start, upper.0, upper.1, &mut hit[2..]);
            start += gran;
        }
        let mut start = fixed - gran;
        while start >= self.lower as i64 {
            window(start, lower.0, lower.1, &mut hit[..2]);
            start -= gran;
        }

        // Outward from the fixed point: a held window advances by the limit, a free one follows the
        // LUT, offset by where the last held window left off.
        let mut out = Box::new(*lut);
        let clip = |y: f64| (round(y) as i16).max(0).min(self.max_value) as u16;
        let mut walk = |range: &mut dyn Iterator<Item = usize>, (min, max): (f32, f32), sign: f64| {
            let (mut y, mut off) = (at(fixed) as f64, 0f32);
            for i in range {
                let v = lut[i] as i16 as f64;
                match marks[i] {
                    Mark::Free => y = v + off as f64,
                    m => {
                        y += sign * if m == Mark::Min { min } else { max } as f64;
                        off = (y - v) as f32;
                    }
                }
                out[i] = clip(y);
            }
        };
        walk(&mut (fixed as usize + 1..N), upper, 1.0);
        walk(&mut (0..fixed as usize).rev(), lower, -1.0);
        (out, hit)
    }
}

/// The aggressiveness of a frame's tone (`resolveContrastAggressiveNess`, `FUN_101049d0`): 1 low, 2 high. `lum`,
/// `edge`: CNA's histograms of the neutral and of its edge pixels; `lut`: the tone scale after DRA; `elmo`: CNA's
/// ELMO test, which holds it low. Pakon never sets a user contrast, so ToneHelper's tree decides (`FUN_101db890`,
/// `toneHelper-default.dpi`, `AllOnTree1`; its classes 3 and 4 are high, 2 is low).
///
/// A luma standard deviation of 1.0 or more is class 4, high: every real picture. Under it (a blank frame) the tree
/// asks how far the tone scale moves the pixels ([`work`]). A frame without a single edge pixel has no such measure:
/// the DLL's 0/0 fails every "less than", which ends in class 3, high. The tree has no test on the exposure level,
/// though Ansel hands it that.
pub fn aggressiveness(lum: &[u32], edge: &[u32], lut: &[u16; N], elmo: bool) -> u8 {
    if elmo {
        return 1;
    }
    let m = Measures::new(lum, edge, lut);
    // As the tree's nodes compare: NaN is not less.
    let less = |v: f32, limit: f32| v < limit;
    let high = if !less(m.sigma, 1.0) {
        true
    } else {
        !less(m.edge_total, 57.672)
            && less(m.lum_total, 176.883)
            && (!less(m.edge_low, 39.512) || (!less(m.skew, 1.128) && !less(m.lum_high, 41.908)))
    };
    if high { 2 } else { 1 }
}

/// What ToneHelper's tree asks for (`FUN_101db020`), to the bit: the DLL's x87 works at 53 bits, so its steps are
/// `f64` here, rounded to `f32` where it stores one.
#[derive(Clone, Copy, Debug)]
pub struct Measures {
    /// The luma's standard deviation and skew.
    pub sigma: f32,
    pub skew: f32,
    /// The tone scale's work ([`work`]) on the luma in the high tones, and in all.
    pub lum_high: f32,
    pub lum_total: f32,
    /// Its work on the edge pixels in the low tones, and in all.
    pub edge_low: f32,
    pub edge_total: f32,
}

impl Measures {
    pub fn new(lum: &[u32], edge: &[u32], lut: &[u16; N]) -> Measures {
        let (sigma, skew) = spread(lum);
        let ([_, lum_high, lum_total], [edge_low, _, edge_total]) = (work(lum, lut), work(edge, lut));
        Measures { sigma, skew, lum_high, lum_total, edge_low, edge_total }
    }
}

/// The standard deviation and the skew of a histogram (`FUN_10278730`), 0 where it has none. The bins up to the mean go
/// four at a time, with more roundings than the rest.
fn spread(hist: &[u32]) -> (f32, f32) {
    let n: u32 = hist.iter().sum();
    if n < 2 {
        return (0.0, 0.0);
    }
    let sum = hist.iter().enumerate().map(|(i, &c)| c as f64 * i as f64).sum::<f64>() as f32;
    let mean = 1.0 / n as f64 * sum as f64;
    let mean32 = mean as f32;
    let mut pivot = mean as i64;
    if pivot as f64 > mean32 as f64 {
        pivot -= 1;
    }
    let off = |i: usize| i as f64 - mean32 as f64;

    let (mut square, mut cube) = (0f32, 0f64);
    let mut i = 0;
    while i as i64 + 3 <= pivot {
        let term = |k: usize| {
            // the first and the last of the four take their distance rounded
            let d = if k == 0 || k == 3 { off(i + k) as f32 as f64 } else { off(i + k) };
            let s = hist[i + k] as f64 * d * d;
            (s, s * d)
        };
        let t: [(f64, f64); 4] = std::array::from_fn(term);
        t.iter().for_each(|t| square = (square as f64 + t.0) as f32);
        let two = (t[1].1 + (cube + t[0].1)) as f32;
        let three = (two as f64 + t[2].1) as f32;
        cube = t[3].1 + three as f64;
        i += 4;
    }
    let mut square = square as f64;
    for (i, &c) in hist.iter().enumerate().skip(i) {
        let d = off(i);
        let s = c as f64 * d * d;
        square += s;
        cube += s * d;
    }
    let var = square / (n - 1) as f64;
    if var == 0.0 {
        return (0.0, 0.0);
    }
    let sigma = var.sqrt() as f32;
    (sigma, (cube / (n as f32 as f64 * sigma as f64 * var)) as f32)
}

/// ToneHelper's "work" of a tone scale on a histogram (`FUN_10278df0`): the levels it moves a pixel by, on average
/// over the pixels inside the four tone ranges, as the low and the high range's share and the sum of all four.
/// NaN when no pixel is inside.
fn work(hist: &[u32], lut: &[u16; N]) -> [f32; 3] {
    const RANGES: [std::ops::RangeInclusive<usize>; 4] = [600..=1149, 1150..=1549, 1550..=1849, 1850..=2449];
    let n: u32 = RANGES.iter().map(|r| hist[r.clone()].iter().sum::<u32>()).sum();
    let share = 1.0 / n as f64;
    let [low, mid_low, mid_high, high] =
        RANGES.map(|r| share * r.map(|i| hist[i] as f64 * (lut[i] as f64 - i as f64).abs()).sum::<f64>() as f32 as f64);
    // The two upper shares are added rounded, the two lower ones not.
    let total = (high as f32 as f64 + mid_high as f32 as f64) + (low + mid_low);
    [low as f32, high as f32, total as f32]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cn_enhanced() -> Settings {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../oem/ansel/contrast/contrast-CNEnhanced.dpi");
        Settings::from_dpi(&crate::ansel::dpi::read_dpi(&p).unwrap()).unwrap()
    }

    /// A straight line of `slope` through (1550, 1550), clamped.
    fn line(slope: f64) -> [u16; N] {
        std::array::from_fn(|i| (1550.0 + (i as f64 - 1550.0) * slope).round().clamp(0.0, 4095.0) as u16)
    }

    /// The DLL's own ratings of blank frames (`tests/psi3_real.rs` has them all).
    #[test]
    fn blank_frames() {
        let hist = |v: &[(usize, u32)]| {
            let mut h = vec![0u32; N];
            v.iter().for_each(|&(i, c)| h[i] = c);
            h
        };
        let up: [u16; N] = std::array::from_fn(|i| i as u16 + 25);
        let flat = hist(&[(1676, 23940)]);
        assert_eq!(aggressiveness(&flat, &hist(&[]), &up, false), 2, "no edge at all: high");
        assert_eq!(aggressiveness(&flat, &hist(&[]), &up, true), 1, "ELMO holds it low");
        let noise = hist(&[(1675, 1180), (1676, 21560), (1677, 1200)]);
        assert_eq!(aggressiveness(&noise, &hist(&[(1676, 1300)]), &up, false), 1);
        assert_eq!(aggressiveness(&hist(&[(1600, 50), (1700, 50)]), &hist(&[(1600, 50)]), &up, false), 2, "a picture");
    }

    #[test]
    fn identity_is_left_alone() {
        let (out, hit) = cn_enhanced().constrain(&line(1.0), 0, 2);
        assert_eq!(hit, [false; 4]);
        assert_eq!(*out, line(1.0));
    }

    #[test]
    fn a_flat_curve_is_held_to_the_minimum_slope() {
        // Slope 0.3 everywhere: under 0.45 above the fixed point, over 0.15 below it (level 1).
        let (out, hit) = cn_enhanced().constrain(&line(0.3), 0, 2);
        assert!(hit[2] && !hit[0], "upper min only: {hit:?}");
        assert_eq!(out[1550], 1550);
        let up = (out[2550] as f64 - 1550.0) / 1000.0;
        assert!((0.43..=0.47).contains(&up), "upper slope {up}");
        assert_eq!(out[1000], line(0.3)[1000]);
    }
}
