//! Kodak Ansel CNA (colour-negative adaptive tone scale), the first step of the AutoTone LUT
//! (`AnsCnaCapabilityImpl`, `FUN_1022ddc0`).
//!
//! A per-picture tone scale from the picture's histogram:
//!
//! 1. the neutral `(R + G + B + 1) / 3` of the picture plus the balance shifts, its histogram, and its
//!    Laplacian;
//! 2. an edge threshold from the Laplacian's own histogram (the point past the centre where its
//!    smoothed curve bends most, times `thresholdMultiplier`), lowered until enough pixels pass; the
//!    histogram of the neutral at those edge pixels;
//! 3. that histogram in `bucketSize` buckets, smoothed, and spread towards a target sigma twice
//!    (`FUN_1022ca80`), once with the dark settings and once with the light ones;
//! 4. a curve matching the histogram to the dark target below the pivot (`FUN_1022c520`) and to the
//!    light one above it (`FUN_1022c630`), its slope held to `minSlope`..`maxSlope`;
//! 5. smoothed, expanded to `histSize` levels (`FUN_1022c740`) and moved to leave the pivot in place.
//!
//! Also the ELMO test: whether more than `elmoCriticalPercent` of the pixels are dark and saturated.

use std::path::{Path, PathBuf};

use ndarray::{ArrayView3, Axis};

use super::dpi::{num, Dpi};
use super::{ftol, round};

/// `oem/ansel/cna/ansel-cna-default-default.dpi` under the repo.
pub fn cna_dpi(repo: &Path) -> PathBuf {
    repo.join("oem/ansel/cna/ansel-cna-default-default.dpi")
}

/// A CNA tone scale: 12-bit neutral in, 12-bit neutral out.
pub type CnaLut = Box<[u16; 4096]>;

/// `AnsCnaParams`, without the shifts.
#[derive(Clone, Debug, PartialEq)]
pub struct Cna {
    pub hist_size: usize,
    pub bucket_size: usize,
    pub min_slope: f32,
    pub max_slope: f32,
    pub blend: f32,
    pub pivot: i16,
    pub min_pivot_percentile: f32,
    pub max_pivot_percentile: f32,
    pub threshold_multiplier: f32,
    pub threshold_reduction: f32,
    pub min_pos_threshold: i16,
    pub min_lap_pixel_ratio: f32,
    pub smoothing_size: f32,
    pub laplacian_sigma: f32,
    pub coarse_sigma: f32,
    pub tone_sigma: f32,
    pub dark_max_gain: f32,
    pub light_max_gain: f32,
    pub dark_mean_sigma: f32,
    pub light_mean_sigma: f32,
    pub min_gauss_sigma: f32,
    pub max_gauss_sigma: f32,
    pub elmo_neutral: i16,
    pub elmo_rgb: [i16; 3],
    pub elmo_saturation: i16,
    pub elmo_critical_percent: f32,
}

/// One picture's analysis.
#[derive(Clone, Debug, PartialEq)]
pub struct CnaResult {
    pub lut: CnaLut,
    /// The histograms of the neutral and of its edge pixels (`histSize` bins), which
    /// `analyzeAutoTone` hands to DRA.
    pub lum: Vec<u32>,
    pub edge: Vec<u32>,
    /// More than `elmoCriticalPercent` of the pixels dark and saturated. `analyzeAutoTone` then caps
    /// the aggressiveness at `elmoAggressiveness` (1, low).
    pub elmo: bool,
}

impl Cna {
    pub fn from_dpi(dpi: &Dpi) -> Result<Cna, String> {
        let short = |k: &str| num(dpi, k).map(|v| v as i16);
        let float = |k: &str| num(dpi, k).map(|v| v as f32);
        let c = Cna {
            hist_size: num(dpi, "histSize")? as usize,
            bucket_size: num(dpi, "bucketSize")? as usize,
            min_slope: float("minSlope")?,
            max_slope: float("maxSlope")?,
            blend: float("blend")?,
            pivot: short("pivot")?,
            min_pivot_percentile: float("minPivotPercentile")?,
            max_pivot_percentile: float("maxPivotPercentile")?,
            threshold_multiplier: float("thresholdMultiplier")?,
            threshold_reduction: float("thresholdReductionFactor")?,
            min_pos_threshold: short("minPosThreshold")?,
            min_lap_pixel_ratio: float("minLapPixelRatio")?,
            smoothing_size: float("smoothingSizeFactor")?,
            laplacian_sigma: float("laplacianHistSmoothingSigma")?,
            coarse_sigma: float("coarseHistSmoothingSigma")?,
            tone_sigma: float("toneScaleSmoothingSigma")?,
            dark_max_gain: float("darkMaxContrastGain")?,
            light_max_gain: float("lightMaxContrastGain")?,
            dark_mean_sigma: float("darkMeanSigma")?,
            light_mean_sigma: float("lightMeanSigma")?,
            min_gauss_sigma: float("minGaussSigma")?,
            max_gauss_sigma: float("maxGaussSigma")?,
            elmo_neutral: short("elmoNeutralLimit")?,
            elmo_rgb: [short("elmoRedLimit")?, short("elmoGreenLimit")?, short("elmoBlueLimit")?],
            elmo_saturation: short("elmoSatThreshold")?,
            elmo_critical_percent: float("elmoCriticalPercent")?,
        };
        if c.hist_size < 4096 || c.bucket_size == 0 || c.hist_size % c.bucket_size != 0 || c.hist_size / c.bucket_size < 4 {
            return Err(format!("CNA histSize {} / bucketSize {} not supported", c.hist_size, c.bucket_size));
        }
        if c.pivot < 0 || c.pivot as usize >= c.hist_size {
            return Err(format!("CNA pivot {} out of range", c.pivot));
        }
        Ok(c)
    }

    /// The tone scale for one picture: `img` (rows, cols, 3) 12-bit RPD, `shifts` the balance
    /// (R, G, B) added to it.
    pub fn analyze(&self, img: ArrayView3<i16>, shifts: [i16; 3]) -> Result<CnaResult, String> {
        let (h, w, c) = img.dim();
        if h < 3 || w < 3 || c != 3 {
            return Err(format!("CNA picture {w}x{h} out of range"));
        }
        let n = self.hist_size;
        let shift: i32 = shifts.iter().map(|&s| s as i32).sum();
        let neutral: Vec<i16> = img
            .lanes(Axis(2))
            .into_iter()
            .map(|p| {
                let v = (p[0] as i32 + p[1] as i32 + p[2] as i32 + 1 + shift) / 3;
                if shift == 0 { v as i16 } else { v.clamp(0, 4095) as i16 }
            })
            .collect();
        if neutral.iter().any(|&v| v < 0 || v as usize >= n) {
            return Err("CNA picture has values outside 12 bits".into());
        }

        // Both histograms leave the outermost pixels out: the Laplacian has none there.
        let mut lum = vec![0u32; n];
        let mut inner = Vec::with_capacity((h - 2) * (w - 2));
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let i = y * w + x;
                let v = neutral[i];
                lum[v as usize] += 1;
                let lap = (neutral[i - w].wrapping_add(neutral[i + w]).wrapping_add(neutral[i - 1]).wrapping_add(neutral[i + 1]))
                    .wrapping_sub(v.wrapping_mul(4));
                inner.push((v, lap));
            }
        }

        let Some((edge, count)) = self.edge_histogram(&inner) else {
            // Hardly any edges: the identity, with the histogram of the last threshold tried.
            let edge = self.edges_above(&inner, self.min_threshold_tried(&inner));
            return Ok(CnaResult { lut: Box::new(std::array::from_fn(|i| i as u16)), lum, edge, elmo: false });
        };

        // The pivot, moved into the picture when too little or too much of it lies below.
        let below: u32 = edge[..=self.pivot as usize].iter().sum();
        let mut fraction = (below as f64 / count as f64) as f32;
        let mut pivot = self.pivot as usize;
        if fraction < self.min_pivot_percentile || fraction > self.max_pivot_percentile {
            fraction = if fraction < self.min_pivot_percentile { self.min_pivot_percentile } else { self.max_pivot_percentile };
            pivot = percentile(edge.iter().map(|&v| v as i32), count as i32, fraction).unwrap_or(pivot);
        }

        let buckets = n / self.bucket_size;
        let pivot = pivot / self.bucket_size;
        let coarse: Vec<f32> = edge.chunks_exact(self.bucket_size).map(|b| b.iter().sum::<u32>() as f32).collect();
        let coarse: Vec<i32> = self.smooth(&coarse, self.coarse_sigma).iter().map(|&v| round(v as f64)).collect();
        let normal = |h: &[i32]| -> Vec<f32> {
            let total = h.iter().sum::<i32>() as f64;
            h.iter().map(|&v| (v as f64 / total) as f32).collect()
        };
        let from = normal(&coarse);
        let bucket = |sigma: f32| (sigma as f64 / self.bucket_size as f64) as f32;

        let mut curve = vec![0f32; buckets];
        curve[pivot] = pivot as f32;
        let (dark, _) = self.spread(&coarse, pivot, bucket(self.dark_mean_sigma), self.dark_max_gain);
        let dark_pivot = percentile(dark.iter().copied(), dark.iter().sum(), fraction).unwrap_or(pivot);
        self.match_histogram(&mut curve, &mut (0..pivot).rev(), -1.0, &from, &normal(&dark), pivot, dark_pivot);
        let (light, widened) = self.spread(&coarse, pivot, bucket(self.light_mean_sigma), self.light_max_gain);
        let light_pivot = percentile(light.iter().copied(), light.iter().sum(), fraction).unwrap_or(dark_pivot);
        self.match_histogram(&mut curve, &mut (pivot + 1..buckets), 1.0, &from, &normal(&light), pivot, light_pivot);

        // Only a picture CNA leaves as wide as it was, or narrows, can fail the ELMO test.
        let elmo = !widened && self.elmo_critical_percent < 100.0 && self.elmo_percent(img) > self.elmo_critical_percent as f64;

        let curve = self.smooth(&curve, self.tone_sigma);
        let full = expand(&curve, n);
        let at_pivot = full[self.pivot as usize] as i32;
        let lut = Box::new(std::array::from_fn(|i| (full[i] as i32 + self.pivot as i32 - at_pivot).clamp(0, 4095) as u16));
        Ok(CnaResult { lut, lum, edge, elmo })
    }

    /// The first edge threshold: the Laplacian histogram, smoothed, and past its centre the bin where
    /// it bends upward most (`FUN_1022c3e0`).
    fn first_threshold(&self, inner: &[(i16, i16)]) -> i32 {
        let n = self.hist_size;
        let half = n / 2;
        let mut hist = vec![0f32; n];
        for &(_, lap) in inner {
            let i = lap as i64 + half as i64;
            if (0..n as i64).contains(&i) {
                hist[i as usize] += 1.0;
            }
        }
        let f = self.smooth(&hist, self.laplacian_sigma);
        let bend = |i: usize| f[i + 2] as f64 + f[i - 2] as f64 - (f[i] as f64 + f[i] as f64);
        let (mut at, mut best) = (half + 1, bend(half + 1));
        for i in half + 2..=n - 3 {
            let b = bend(i);
            if b > best {
                (at, best) = (i, b as f32 as f64);
            }
        }
        round((at - half) as f64 * self.threshold_multiplier as f64)
    }

    /// The threshold after `t`: reduced, by at least 1.
    fn next_threshold(&self, t: i32) -> i32 {
        (round(t as f64 * self.threshold_reduction as f64) as i16 as i32).min(t - 1)
    }

    /// The neutral's histogram over pixels whose Laplacian is past ±`t`.
    fn edges_above(&self, inner: &[(i16, i16)], t: i32) -> Vec<u32> {
        let mut edge = vec![0u32; self.hist_size];
        for &(v, lap) in inner {
            if lap as i32 > t || (lap as i32) < -t {
                edge[v as usize] += 1;
            }
        }
        edge
    }

    /// The edge histogram at the first threshold that passes `minLapPixelRatio` of the pixels, and its
    /// count. None when the threshold falls under `minPosThreshold` first.
    fn edge_histogram(&self, inner: &[(i16, i16)]) -> Option<(Vec<u32>, u32)> {
        let need = round(inner.len() as f64 * self.min_lap_pixel_ratio as f64);
        let mut t = self.first_threshold(inner);
        loop {
            let edge = self.edges_above(inner, t);
            let count: u32 = edge.iter().sum();
            if count as i32 >= need {
                return Some((edge, count));
            }
            t = self.next_threshold(t);
            if t < self.min_pos_threshold as i32 {
                return None;
            }
        }
    }

    /// The last threshold `edge_histogram` tried before giving up.
    fn min_threshold_tried(&self, inner: &[(i16, i16)]) -> i32 {
        let mut t = self.first_threshold(inner);
        loop {
            let next = self.next_threshold(t);
            if next < self.min_pos_threshold as i32 {
                return t;
            }
            t = next;
        }
    }

    /// Gaussian smoothing with the ends repeated (`FUN_1022c8f0`).
    fn smooth(&self, src: &[f32], sigma: f32) -> Vec<f32> {
        let s = sigma as f64;
        let r = round(s * self.smoothing_size as f64).max(0) as usize;
        let scale = -0.5 / (s * s);
        let kernel: Vec<f32> = (-(r as i64)..=r as i64).map(|j| (((j * j) as f64 * scale).exp() * (0.3989423241103187 / s)) as f32).collect();
        let mut padded = Vec::with_capacity(src.len() + 2 * r);
        padded.resize(r, src[0]);
        padded.extend_from_slice(src);
        padded.resize(src.len() + 2 * r, src[src.len() - 1]);
        // The DLL's unrolled order: (acc + k0 x0) + k1 x1 + k2 x2 + k3 x3.
        padded.windows(kernel.len()).map(|x| x.iter().zip(&kernel).fold(0f64, |a, (&x, &k)| a + x as f64 * k as f64) as f32).collect()
    }

    /// `FUN_1022ca80`: the coarse histogram blurred and stretched about the pivot, towards
    /// `mean_sigma` but by no more than `max_gain`. Returns it, and whether its sigma grew.
    fn spread(&self, hist: &[i32], pivot: usize, mean_sigma: f32, max_gain: f32) -> (Vec<i32>, bool) {
        let n = hist.len();
        let (sigma, total) = histogram_sigma(hist);
        let blur = ((sigma.1 * self.blend as f64) as f32).clamp(self.min_gauss_sigma, self.max_gauss_sigma);
        let sigma = sigma.0;
        let r = round(blur as f64 * self.smoothing_size as f64).max(0) as usize;
        let mut wide = vec![0f32; n + 2 * r];
        for (o, &v) in wide[r..].iter_mut().zip(hist) {
            *o = (v as f64 / total as f64) as f32;
        }
        let mut wide = self.smooth(&wide, blur);
        wide.iter_mut().for_each(|v| *v = (total as f64 * *v as f64) as f32);

        // Where the blurred histogram reaches the fraction the original has up to the pivot.
        let below: i32 = hist[..=pivot].iter().sum();
        let mut left = wide.iter().fold(0f64, |a, &v| a + v as f64) * (below as f64 / total as f64);
        let centre = wide
            .iter()
            .position(|&v| {
                left -= v as f64;
                left <= 0.0
            })
            .unwrap_or(wide.len() - 1);

        let own = sigma as f64 * sigma as f64;
        let blurred = ((blur as f64 * blur as f64 + own) / own).sqrt();
        let target = if (sigma as f64) < mean_sigma as f64 / max_gain as f64 { sigma as f64 * max_gain as f64 } else { mean_sigma as f64 };
        let step = (sigma as f64 / target * blurred) as f32;
        let mut pos = centre as f64 - (pivot as i32 + 1) as f64 * step as f64;
        let out = (0..n)
            .map(|_| {
                pos += step as f64;
                let j = (round(pos).max(0) as usize).min(wide.len() - 1);
                round(step as f64 * wide[j] as f64)
            })
            .collect();
        (out, target as f32 >= sigma)
    }

    /// `FUN_1022c520` / `FUN_1022c630`: outward from the pivot, the output position advances by the
    /// ratio of the two histograms (`from` at the input, `to` at the output), held to the slope limits.
    #[allow(clippy::too_many_arguments)]
    fn match_histogram(&self, curve: &mut [f32], range: &mut dyn Iterator<Item = usize>, sign: f64, from: &[f32], to: &[f32], pivot: usize, to_pivot: usize) {
        let last = curve.len() as i32 - 1;
        let offset = to_pivot as i32 - pivot as i32;
        let mut slope = from[pivot] as f64 / to[to_pivot] as f64;
        let mut pos = to_pivot as f32;
        for i in range {
            if slope < self.min_slope as f64 {
                slope = self.min_slope as f64;
            } else if slope > self.max_slope as f64 {
                slope = self.max_slope as f64;
            }
            pos = (pos as f64 + sign * slope) as f32;
            let j = round(pos as f64).clamp(0, last);
            curve[i] = (j - offset).clamp(0, last) as f32;
            let d = to[j as usize];
            slope = if d == 0.0 { 1.0 } else { from[i] as f64 / d as f64 };
        }
    }

    /// The share of pixels (%) that are dark (the neutral under its limit, any channel over its own)
    /// and saturated.
    fn elmo_percent(&self, img: ArrayView3<i16>) -> f64 {
        let sat = self.elmo_saturation as i32 * self.elmo_saturation as i32;
        let [lr, lg, lb] = self.elmo_rgb;
        let hits = img
            .lanes(Axis(2))
            .into_iter()
            .filter(|p| {
                let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
                let gm = ((2 * g + 2 - r - b) / 4) as i16 as i32;
                let ill = ((b - r + 1) / 2) as i16 as i32;
                (p[0] > lr || p[1] > lg || p[2] > lb) && (((g + r + 1 + b) / 3) as i16) < self.elmo_neutral && gm * gm + ill * ill > sat
            })
            .count();
        hits as f64 * 100.0 / (img.len() / 3) as f64
    }
}

/// The index where the running count reaches `fraction` of `total`.
fn percentile(hist: impl Iterator<Item = i32>, total: i32, fraction: f32) -> Option<usize> {
    let mut left = round(total as f64 * fraction as f64);
    hist.enumerate()
        .find(|&(_, v)| {
            left -= v;
            left < 1
        })
        .map(|(i, _)| i)
}

/// A histogram's standard deviation (as the DLL stores it, and at full precision) and its count. The sums
/// go through `float`s in groups of four, as the DLL's unrolled loop does.
fn histogram_sigma(hist: &[i32]) -> ((f32, f64), f32) {
    let n = hist.len();
    let (mut m1, mut m2, mut count) = (0f64, 0f32, 0i32);
    let term = |i: usize| {
        let v = hist[i].wrapping_mul(i as i32);
        (v as f64, v.wrapping_mul(i as i32) as f64)
    };
    let mut i = 0;
    while i + 3 < n {
        let t: [(f64, f64); 4] = std::array::from_fn(|k| term(i + k));
        count += hist[i..i + 4].iter().sum::<i32>();
        let a = (t[1].0 + (m1 + t[0].0)) as f32;
        let a = (t[2].0 + a as f64) as f32;
        m1 = t[3].0 + a as f64;
        let b = (t[2].1 + (t[1].1 + (t[0].1 + m2 as f64))) as f32;
        m2 = (t[3].1 + b as f64) as f32;
        i += 4;
    }
    for i in i..n {
        let t = term(i);
        count += hist[i];
        m1 += t.0;
        m2 = (t.1 + m2 as f64) as f32;
    }
    let total = count as f32;
    let inv = 1.0 / total as f64;
    let mean = m1 * inv;
    let sigma = (inv as f32 as f64 * m2 as f64 - mean * mean).sqrt();
    ((sigma as f32, sigma), total)
}

/// `FUN_1022c740`: the bucket curve (in buckets) as a curve in levels: linear between bucket centres,
/// the first and last segments' slopes carried on to the ends.
fn expand(curve: &[f32], n: usize) -> Vec<i16> {
    let w = n / curve.len();
    let mut out = vec![0i16; n];
    let mut e = w / 2;
    for p in curve.windows(2) {
        let step = (p[1] as f64 - p[0] as f64) as f32;
        let mut v = p[0] as f64 * w as f64;
        for k in 0..w {
            if k > 0 {
                v += step as f64;
            }
            out[e] = ftol(v + 0.5) as i16;
            e += 1;
        }
    }
    let first = w / 2;
    let step = out[first + 1] as f64 - out[first] as f64;
    let mut v = out[first] as f64;
    for i in (0..first).rev() {
        v -= step;
        if v < 0.0 {
            break; // the rest stay 0
        }
        out[i] = round(v) as i16;
    }
    let end = n - w.div_ceil(2);
    let step = out[end - 1] as f64 - out[end - 2] as f64;
    let mut v = out[end - 1] as f64;
    for i in end..n {
        v += step;
        if v > 4095.0 {
            out[i..].fill(4095);
            break;
        }
        out[i] = round(v) as i16;
    }
    out
}
