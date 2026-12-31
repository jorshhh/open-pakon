//! Kodak Ansel DRA (dynamic range adjustment), the second step of the AutoTone LUT.
//!
//! PSI 3's Premium Color Path runs DRA right after CNA in `analyzeAutoTone` (`FUN_100fb730`):
//! `AnsDraCapabilityImpl::analyze` (`FUN_1022b530`) takes CNA's histograms of the neutral and of its
//! edge pixels and CNA's tone scale, and `generateLut` (`FUN_1022ab50`) pushes both histograms through
//! that scale, finds where each one's cumulative count crosses its clip points (`FUN_10228bc0`), blends
//! the two ranges (`FUN_10228cd0`), and maps the blend onto the paper range (`paperMin`..`paperMax`
//! about the fixed point 1550) through the lighting's tone transfer curves (`keepMidPtLut`,
//! `FUN_102290b0`). DRA hands on that curve after CNA's: `lut[i] = dra[cna[i]]`.
//!
//! Pakon's CN modes declare no `lighting` capability, so the scene has no `lighting` value and
//! `AnsSceneContext::find` gives none: lighting 0, the `Normal` curves. Those are identity
//! (`lowNormal.ttc`, `highNormal.ttc`; also the built-in defaults), so no curve is applied here.

use std::path::{Path, PathBuf};

use super::dpi::{flag, num, Dpi};
use super::round;

/// `oem/ansel/dra/ansel-dra-default-default.dpi` under the repo.
pub fn dra_dpi(repo: &Path) -> PathBuf {
    repo.join("oem/ansel/dra/ansel-dra-default-default.dpi")
}

/// `maxValue + 1`: the histograms' and the LUT's length.
pub const N: usize = 4096;

/// `AnsDraParams`, the values `generateLut` reads for lighting 0.
#[derive(Clone, Debug, PartialEq)]
pub struct Dra {
    pub low_fixed: i16,
    pub high_fixed: i16,
    pub paper_min: i16,
    pub paper_max: i16,
    pub bin_factor: usize,
    pub average: bool,
    pub lum_weighting: f32,
    pub edge_weighting: f32,
    pub starting_min_cum_point: f32,
    pub cum_pct_below_min: f32,
    pub starting_max_cum_point: f32,
    pub cum_pct_above_max: f32,
}

impl Dra {
    pub fn from_dpi(dpi: &Dpi) -> Result<Dra, String> {
        let short = |k: &str| num(dpi, k).map(|v| v as i16);
        let float = |k: &str| num(dpi, k).map(|v| v as f32);
        let max = short("maxValue")?;
        let bin = num(dpi, "binFactor")? as i32;
        if max as usize + 1 != N || bin <= 0 || !N.is_multiple_of(bin as usize) {
            return Err(format!("DRA maxValue {max} / binFactor {bin} not supported"));
        }
        let d = Dra {
            low_fixed: short("lowFixedPoint")?,
            high_fixed: short("highFixedPoint")?,
            paper_min: short("paperMin")?,
            paper_max: short("paperMax")?,
            bin_factor: bin as usize,
            average: flag(dpi, "bDoAverage")?,
            lum_weighting: float("lumWeighting")?,
            edge_weighting: float("edgeWeighting")?,
            starting_min_cum_point: float("startingMinCumPoint")?,
            cum_pct_below_min: float("cumPctBelowMin")?,
            starting_max_cum_point: float("startingMaxCumPoint")?,
            cum_pct_above_max: float("cumPctAboveMax")?,
        };
        if d.low_fixed < 0 || d.high_fixed < d.low_fixed || d.high_fixed as usize >= N {
            return Err(format!("DRA fixed points out of range: {d:?}"));
        }
        Ok(d)
    }

    /// DRA after CNA: `lum` and `edge` CNA's histograms of the neutral and of its edge pixels (first
    /// [`N`] bins), `cna` CNA's tone scale. Returns the combined scale `dra[cna[i]]` and the clip
    /// points found, (low, high) on the neutral.
    pub fn lut(&self, lum: &[u32], edge: &[u32], cna: &[u16; N]) -> (Box<[u16; N]>, (i16, i16)) {
        let lum = self.clip_points(&self.binned(lum, cna));
        let edge = self.clip_points(&self.binned(edge, cna));
        let range = if edge.0 < 0 {
            lum
        } else if lum.0 < 0 {
            edge
        } else {
            self.blend(lum, edge)
        };
        let dra = self.keep_mid_point(range);
        (Box::new(cna.map(|c| dra[(c as usize).min(N - 1)])), range)
    }

    /// The histogram pushed through CNA's scale, `binFactor` levels to a bin (`FUN_10228e00`).
    fn binned(&self, hist: &[u32], cna: &[u16; N]) -> Vec<i32> {
        let mut bins = vec![0i32; N / self.bin_factor];
        for (&n, &c) in hist.iter().zip(cna.iter()) {
            bins[(c as usize).min(N - 1) / self.bin_factor] += n as i32;
        }
        bins
    }

    /// `FUN_10228bc0`: from the level where the cumulative count reaches `startingMinCumPoint` %
    /// down to three bins running that each hold at most `cumPctBelowMin` %; the same upward from
    /// `startingMaxCumPoint`.
    fn clip_points(&self, bins: &[i32]) -> (i16, i16) {
        let n = bins.len();
        let mut total = 0i32;
        let cum: Vec<i32> = bins
            .iter()
            .map(|&b| {
                total += b;
                total
            })
            .collect();
        let count = |pct: f32| round(total as f64 * pct as f64 * 0.01f32 as f64);
        let (start_min, below) = (count(self.starting_min_cum_point), count(self.cum_pct_below_min));
        let (start_max, above) = (count(self.starting_max_cum_point), count(self.cum_pct_above_max));
        let quiet = |i: usize, most: i32| (i.saturating_sub(2)..=i).all(|j| bins[j] <= most);

        let mut lo = cum.iter().position(|&c| c >= start_min).unwrap_or(n - 1);
        while lo > 2 && !quiet(lo, below) {
            lo -= 1;
        }
        let mut hi = n - 1;
        while hi > 0 && cum[hi] > start_max {
            hi -= 1;
        }
        while hi + 3 < n && !quiet(hi, above) {
            hi += 1;
        }
        ((self.bin_factor * lo) as i16, (self.bin_factor * hi) as i16)
    }

    /// `FUN_10228cd0`: the neutral's and the edges' clip points into one pair. A pair that straddles a
    /// paper limit has the end inside the paper replaced by the limit.
    fn blend(&self, lum: (i16, i16), edge: (i16, i16)) -> (i16, i16) {
        let (pmin, pmax) = (self.paper_min as i32, self.paper_max as i32);
        if !self.average {
            return (lum.0.min(edge.0).max(self.paper_min), lum.1.max(edge.1).min(self.paper_max));
        }
        let mix = |l: i32, e: i32| round(l as f64 * self.lum_weighting as f64 + e as f64 * self.edge_weighting as f64) as i16;
        let (l, e) = (lum.0 as i32, edge.0 as i32);
        let lo = if (l - pmin).wrapping_mul(e - pmin) >= 0 {
            mix(l, e)
        } else if l < e {
            mix(l, pmin)
        } else {
            mix(pmin, e)
        };
        let (l, e) = (lum.1 as i32, edge.1 as i32);
        let hi = if (l - pmax).wrapping_mul(e - pmax) >= 0 {
            mix(l, e)
        } else if l < e {
            mix(pmax, e)
        } else {
            mix(l, pmax)
        };
        (lo, hi)
    }

    /// `keepMidPtLut` (`FUN_102290b0`) with identity transfer curves: unchanged between the fixed
    /// points, beyond them the picture's range scaled to end at the paper's (never stretched), and
    /// past the range a slope of 1.
    fn keep_mid_point(&self, (lo, hi): (i16, i16)) -> Box<[u16; N]> {
        let max = N as i32 - 1;
        let (lo, hi) = (lo as i32, hi as i32);
        let (low_fixed, high_fixed) = (self.low_fixed as i32, self.high_fixed as i32);
        let mut lut = Box::new([0u16; N]);

        let span = (hi - high_fixed) as f32;
        let hi_out = hi.min(self.paper_max as i32);
        for i in high_fixed + 1..=max {
            let v = if i < hi {
                let x = ((i - high_fixed) as f64 / span as f64) as f32;
                round((hi_out - high_fixed) as f64 * x as f64 + high_fixed as f64) as i16 as i32
            } else {
                i - hi + hi_out
            };
            lut[i as usize] = v.clamp(0, max) as u16;
        }
        for i in low_fixed..=high_fixed {
            lut[i as usize] = i as u16;
        }
        let span = (low_fixed - lo) as f32;
        let lo_out = lo.max(self.paper_min as i32);
        for i in (0..low_fixed).rev() {
            let v = if i >= lo {
                let x = ((i - lo) as f64 / span as f64) as f32;
                round((low_fixed - lo_out) as f64 * x as f64 + lo_out as f64) as i16 as i32
            } else {
                lut[i as usize + 1] as i32 - 1
            };
            lut[i as usize] = v.clamp(0, max) as u16;
        }
        lut
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(lo: usize, hi: usize) -> (Box<[u16; N]>, (i16, i16)) {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../oem/ansel/dra/ansel-dra-default-default.dpi");
        let d = Dra::from_dpi(&crate::ansel::dpi::read_dpi(&p).unwrap()).unwrap();
        let h: Vec<u32> = (0..N).map(|i| if (lo..hi).contains(&i) { 20 } else { 0 }).collect();
        d.lut(&h, &h, &std::array::from_fn(|i| i as u16))
    }

    #[test]
    fn a_range_inside_the_paper_is_left_alone() {
        let (lut, range) = run(1300, 1900);
        assert!(range.0 >= 1200 && range.1 <= 2000, "{range:?}");
        assert!(lut.iter().enumerate().all(|(i, &v)| v as usize == i));
    }

    #[test]
    fn a_wide_range_is_compressed() {
        let (lut, range) = run(800, 2600);
        assert!(range.0 < 1200 && range.1 > 2000, "{range:?}");
        assert_eq!(lut[1550], 1550);
        assert!((1195..=1210).contains(&lut[800]) && (1990..=2005).contains(&lut[2600]), "{} {}", lut[800], lut[2600]);
        assert!(lut.windows(2).all(|w| w[0] <= w[1]));
    }
}
