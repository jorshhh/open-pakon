//! PSI 3's PFD stage (Kodak Ansel `AnsPfdCapabilityImpl`, `ImaPfdOp<short>`): the AutoTone LUT on a
//! smooth, edge-preserving "pedestal" of the neutral, with the fine texture (neutral minus
//! pedestal) added back unchanged. Premium Color Path renders a frame through PFD when its
//! AutoTone aggressiveness is high (`exportAutoTone`, `FUN_10106f30`, Pakon's mode 2 sets "pfd").
//!
//! - The op (`FUN_100aa3c0`) splits each pixel (`FUN_100aac50`) into a neutral
//!   `n = ((R + G + B) * 0x5555 + 0x8000) >> 16` and two colour differences (`2G - R - B` over 4,
//!   `B - R` over 2, rounded to the nearest, except that a whole number under 0 goes down by 1),
//!   runs the pedestal filter on the neutral (`FUN_10161ed0`), sets the neutral to `lut[pedestal] + texture`, and goes back to R, G, B (`FUN_100aa980`),
//!   each clamped to 0..4095.
//! - Pyramid (`FUN_1024ea10`): per level a 2x2 block mean to `(n + 1) / 2 + 1` (`FUN_10297300`,
//!   the blocks offset by one pixel), the detail is the level minus its 9-3-3-1 expansion
//!   (`FUN_10296ff0`); the last level is the base.
//! - Reconstruction (`FUN_1024d8b0`) from the base up. A control signal per pixel
//!   (`FUN_10296bb0`): the 3x3 box gradient of the current picture against the level's gradient
//!   threshold, raised where the coarser level was flat; 128 is flat, 0 an edge, a table in
//!   between. The coarse levels (`nBaseFilterPasses`) blend the base toward its Gaussian blur by
//!   the control (`FUN_102963e0`); the fine levels scale their detail by `128 - control`
//!   (`FUN_10296760`), so noise in flat areas is dropped from the pedestal (and kept in the texture).
//!
//! Settings: `pfd-CN-35-default.dpi` (`pfd.map`, source type 1). The op has `FUN_10127dd0` fit them
//! to the picture's size (fewer levels for a small one), but on a copy that it drops: the filter
//! always runs all 8 levels. Checked on the real DLL's 72 Premium pictures (`tests/psi3_real.rs`).

use rayon::prelude::*;

pub const N: usize = 4096;

/// The file's settings.
#[derive(Clone, Debug)]
pub struct Pfd {
    pub n_levels: usize,
    pub pedestal_sigma: f64,
    pub gradient_thresholds: Vec<i32>,
    pub residual_threshold_factor: f64,
    pub control_signal_threshold: i32,
    pub control_signal_gain: f64,
    pub n_base_filter_passes: i32,
}

impl Default for Pfd {
    fn default() -> Pfd {
        Pfd {
            n_levels: 8,
            pedestal_sigma: 0.9,
            gradient_thresholds: vec![82, 82, 74, 65, 57, 49, 49],
            residual_threshold_factor: 0.8,
            control_signal_threshold: 60,
            control_signal_gain: 1.4,
            n_base_filter_passes: 1,
        }
    }
}

/// The control signal between the gradient's threshold and 4x it (`DAT_1069d290`, index 100..=400:
/// the gradient's square in percent of the threshold's).
const RAMP: [u8; 301] = [
    128, 127, 127, 126, 125, 125, 124, 124, 123, 122, 122, 121, 121, 120, 119, 119, 118, 118, 117, 116, 116, 115, 115, 114, 113, 113, 112, 112, 111,
    111, 110, 109, 109, 108, 108, 107, 107, 106, 106, 105, 105, 104, 103, 103, 102, 102, 101, 101, 100, 100, 99, 99, 98, 98, 97, 97, 96, 96, 95, 95,
    94, 94, 93, 93, 92, 92, 91, 91, 90, 90, 89, 89, 88, 88, 87, 87, 86, 86, 85, 85, 84, 84, 83, 83, 82, 82, 81, 81, 80, 80, 80, 79, 79, 78, 78, 77,
    77, 76, 76, 75, 75, 75, 74, 74, 73, 73, 72, 72, 71, 71, 71, 70, 70, 69, 69, 68, 68, 67, 67, 67, 66, 66, 65, 65, 64, 64, 64, 63, 63, 62, 62, 61,
    61, 61, 60, 60, 59, 59, 59, 58, 58, 57, 57, 56, 56, 56, 55, 55, 54, 54, 54, 53, 53, 52, 52, 52, 51, 51, 50, 50, 50, 49, 49, 48, 48, 48, 47, 47,
    46, 46, 46, 45, 45, 45, 44, 44, 43, 43, 43, 42, 42, 41, 41, 41, 40, 40, 40, 39, 39, 38, 38, 38, 37, 37, 37, 36, 36, 35, 35, 35, 34, 34, 34, 33,
    33, 32, 32, 32, 31, 31, 31, 30, 30, 30, 29, 29, 28, 28, 28, 27, 27, 27, 26, 26, 26, 25, 25, 25, 24, 24, 23, 23, 23, 22, 22, 22, 21, 21, 21, 20,
    20, 20, 19, 19, 19, 18, 18, 18, 17, 17, 17, 16, 16, 16, 15, 15, 14, 14, 14, 13, 13, 13, 12, 12, 12, 11, 11, 11, 10, 10, 10, 9, 9, 9, 8, 8, 8, 7,
    7, 7, 6, 6, 6, 5, 5, 5, 5, 4, 4, 4, 3, 3, 3, 2, 2, 2, 1, 1, 1, 0, 0,
];

/// A 16-bit plane, row-major.
#[derive(Clone, Debug, PartialEq)]
pub struct Plane {
    pub w: usize,
    pub h: usize,
    pub d: Vec<i16>,
}

impl Plane {
    pub fn new(w: usize, h: usize) -> Plane {
        Plane { w, h, d: vec![0; w * h] }
    }
    #[inline]
    fn at(&self, x: usize, y: usize) -> i32 {
        self.d[y * self.w + x] as i32
    }
}

/// The size a level reduces to.
fn reduced(n: usize) -> usize {
    n.div_ceil(2) + 1
}

/// The two input indices each reduced index averages (`FUN_10296f30` / `FUN_10297300`): 0 and 1,
/// then 2o - 1 and 2o, the last two ending at the input's end.
fn pairs(n: usize) -> Vec<(usize, usize)> {
    let no = reduced(n);
    let last = n - 1;
    let mut p = Vec::with_capacity(no);
    p.push((0, 1.min(last)));
    for o in 1..no.saturating_sub(2) {
        p.push(((2 * o - 1).min(last), (2 * o).min(last)));
    }
    let q = (2 * no) as isize - 5 - (n & 1) as isize;
    for k in 0..2 {
        let a = (q + k).clamp(0, last as isize) as usize;
        p.push((a, (a + 1).min(last)));
    }
    p.truncate(no);
    p
}

fn reduce(p: &Plane) -> Plane {
    let (cx, cy) = (pairs(p.w), pairs(p.h));
    let mut o = Plane::new(cx.len(), cy.len());
    let w = o.w;
    o.d.par_chunks_mut(w).zip(cy.par_iter()).for_each(|(row, &(y0, y1))| {
        for (v, &(x0, x1)) in row.iter_mut().zip(&cx) {
            *v = ((p.at(x0, y0) + p.at(x1, y0) + p.at(x0, y1) + p.at(x1, y1) + 2) >> 2) as i16;
        }
    });
    o
}

/// 9-3-3-1 bilinear expansion to `w` x `h` (`FUN_10296ff0`): the coarse picture needs at least
/// `w / 2 + 2` columns and `h / 2 + 2` rows.
fn expand(c: &Plane, w: usize, h: usize) -> Plane {
    let mut o = Plane::new(w, h);
    o.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let (i, dy) = (y >> 1, y & 1);
        for (x, v) in row.iter_mut().enumerate() {
            let (j, dx) = (x >> 1, x & 1);
            let a = c.at(j, i);
            let b = c.at(j, i + 1);
            let cc = c.at(j + 1, i);
            let d = c.at(j + 1, i + 1);
            let s = match (dy, dx) {
                (0, 0) => 9 * a + 3 * b + 3 * cc + d,
                (1, 0) => 9 * b + 3 * a + 3 * d + cc,
                (0, _) => 9 * cc + 3 * a + 3 * d + b,
                _ => 9 * d + 3 * b + 3 * cc + a,
            };
            *v = ((s + 8) >> 4) as i16;
        }
    });
    o
}

fn add(a: &mut Plane, b: &Plane) {
    a.d.par_iter_mut().zip(b.d.par_iter()).for_each(|(a, &b)| *a = a.wrapping_add(b));
}

/// Index mirrored at the edges: -1 -> 0, n -> n - 1.
#[inline]
fn mirror(i: isize, n: usize) -> usize {
    if i < 0 {
        ((-1 - i) as usize).min(n - 1)
    } else if i as usize >= n {
        (2 * n - 1).saturating_sub(i as usize)
    } else {
        i as usize
    }
}

/// `FUN_10127920`: the Gaussian's width, `1 - 2 * trunc(-3 sigma)`.
fn kernel_size(sigma: f64) -> usize {
    (1 - 2 * (sigma * -3.0) as i32).max(1) as usize
}

/// Index reflected at the edges without repeating them: -1 -> 1, n -> n - 2. Under three pixels, where that
/// leads out at the other end, it stops there.
#[inline]
fn reflect(i: isize, n: usize) -> usize {
    if i < 0 {
        ((-i) as usize).min(n - 1)
    } else if i as usize >= n {
        (2 * n - 2).saturating_sub(i as usize)
    } else {
        i as usize
    }
}

/// The blur's weights are whole numbers over `1 << BLUR_SHIFT`.
const BLUR_SHIFT: u32 = 14;

/// The Gaussian of `sigma` in whole numbers. At PFD's own sigma, 0.9, the rounded weights add up to
/// exactly 1; the DLL's correction for a sigma where they do not (0.7: 16385) is not ported.
fn blur_weights(sigma: f64) -> Vec<i32> {
    let k = kernel_size(sigma);
    let r = (k / 2) as i32;
    let t: Vec<f64> = (0..k as i32).map(|i| (-((i - r).pow(2) as f64) / (2.0 * sigma * sigma)).exp()).collect();
    let s: f64 = t.iter().sum();
    t.iter().map(|v| (v / s * f64::from(1 << BLUR_SHIFT)).round() as i32).collect()
}

/// The Gaussian blur (`FUN_102b4cb0`): columns, then rows, each a sum of whole numbers
/// (`0x10164f30`, `0x10164f90`), rounded and shifted back.
pub fn blur(p: &Plane, sigma: f64) -> Plane {
    let t = blur_weights(sigma);
    let r = (t.len() / 2) as isize;
    let round = |s: i32| (s + (1 << (BLUR_SHIFT - 1))) >> BLUR_SHIFT;
    let (w, h) = (p.w, p.h);
    let mut tmp = vec![0i32; w * h];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, v) in row.iter_mut().enumerate() {
            *v = round(t.iter().enumerate().map(|(i, k)| k * p.at(x, reflect(y as isize + i as isize - r, h))).sum());
        }
    });
    let mut o = Plane::new(w, h);
    o.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, v) in row.iter_mut().enumerate() {
            *v = round(t.iter().enumerate().map(|(i, k)| k * tmp[y * w + reflect(x as isize + i as isize - r, w)]).sum()) as i16;
        }
    });
    o
}

impl Pfd {
    /// The first level whose detail is filtered (below it the base is): `nLevels - passes - 1`,
    /// kept when the level count drops (`FUN_10127dd0` / `FUN_1024d8b0`).
    fn base_start(&self, levels: usize) -> usize {
        let l0 = self.n_levels as i32;
        let p0 = self.n_base_filter_passes;
        if p0 == -1 {
            return 0;
        }
        let p = if 0 < p0 && p0 < l0 { (levels as i32 - (l0 - p0 - 1) - 1).max(0) } else { p0 };
        (levels as i32 - p - 1).max(0) as usize
    }

    /// Per level 0..levels-1 (`FUN_1024d8b0`'s prologue; the coarsest detail level takes the vector's first).
    fn thresholds(&self, levels: usize, start: usize) -> Vec<i32> {
        let g = &self.gradient_thresholds;
        assert!(!g.is_empty(), "PFD needs at least one gradient threshold");
        (0..levels - 1)
            .map(|i| {
                let v = if i == levels - 2 { g[0] } else { g[i.min(g.len() - 1)] };
                if i < start {
                    (v as f64 * self.residual_threshold_factor) as i32
                } else {
                    v
                }
            })
            .collect()
    }

    /// `FUN_10296bb0`: the control signal of `cur` into `ctrl` (cur's size). With `prev` (the coarser
    /// level's signal) and `raise`, the threshold goes up where that was flatter than the setting.
    fn control(&self, cur: &Plane, prev: Option<&Plane>, thr: i32, raise: bool, ctrl: &mut Plane) {
        let raise = raise && prev.is_some();
        if raise {
            *ctrl = expand(prev.unwrap(), cur.w, cur.h);
        }
        let mut tbl = [thr; 129];
        if raise {
            let at = (self.control_signal_threshold * 128 + 50) / 100;
            for (i, t) in tbl.iter_mut().enumerate() {
                let d = i as i32 - at;
                if d > 0 {
                    *t += (d as f64 * self.control_signal_gain) as i32;
                }
            }
        }
        let mut k = (kernel_size(self.pedestal_sigma) as i32) / 2 + 1;
        if k & 1 == 0 {
            k += 1;
        }
        let k = k.min(7);
        let r = (k / 2) as isize;
        let k4 = k * k * 4;
        let (w, h) = (cur.w, cur.h);
        ctrl.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, c) in row.iter_mut().enumerate() {
                let t = tbl[(*c as usize).min(128)];
                let mut lim = t * t * k4;
                let (l, rt) = (mirror(x as isize - r, w), mirror(x as isize + r, w));
                let (up, dn) = (mirror(y as isize - r, h), mirror(y as isize + r, h));
                let mut gx = 0;
                let mut gy = 0;
                for i in -r..=r {
                    let yy = mirror(y as isize + i, h);
                    gx += cur.at(l, yy) - cur.at(rt, yy);
                    let xx = mirror(x as isize + i, w);
                    gy += cur.at(xx, up) - cur.at(xx, dn);
                }
                let mut g = gx * gx + gy * gy;
                *c = if g <= lim {
                    128
                } else if g >= 4 * lim {
                    0
                } else {
                    if lim >= 1_000_000 {
                        g >>= 10;
                        lim >>= 10;
                    }
                    RAMP[((g * 100 + (lim >> 1)) / lim - 100).clamp(0, 300) as usize] as i16
                };
            }
        });
    }

    /// The pedestal of a 12-bit neutral (`FUN_10161ed0` up to the texture), clamped to 0..4095.
    pub fn pedestal(&self, n: &Plane) -> Plane {
        let levels = self.n_levels;
        if levels < 2 {
            return n.clone();
        }
        // Pyramid: details 0..levels-2, the base last.
        let mut pyr = Vec::with_capacity(levels);
        let mut cur = n.clone();
        for _ in 0..levels - 1 {
            let down = reduce(&cur);
            let up = expand(&down, cur.w, cur.h);
            cur.d.par_iter_mut().zip(up.d.par_iter()).for_each(|(a, &b)| *a = a.wrapping_sub(b));
            pyr.push(std::mem::replace(&mut cur, down));
        }
        let start = self.base_start(levels);
        let thr = self.thresholds(levels, start);
        let sigma = self.pedestal_sigma;
        let base_filter = |cur: &mut Plane, ctrl: &Plane| {
            let b = blur(cur, sigma);
            cur.d.par_iter_mut().zip(b.d.par_iter().zip(ctrl.d.par_iter())).for_each(|(v, (&b, &c))| {
                let c = c as i32;
                *v = ((*v as i32 * (128 - c) + b as i32 * c) >> 7) as i16;
            });
        };
        let mut prev: Option<Plane> = None;
        let mut ctrl: Option<Plane> = None;
        let mut raise = false;
        let mut level = levels as isize - 2;
        // Base levels: the base blended toward its blur, then the detail added unfiltered.
        while level >= start as isize {
            let lv = level as usize;
            prev = ctrl.take();
            let mut c = Plane::new(cur.w, cur.h);
            self.control(&cur, prev.as_ref(), thr[lv], raise, &mut c);
            base_filter(&mut cur, &c);
            ctrl = Some(c);
            let mut d = std::mem::replace(&mut pyr[lv], Plane::new(0, 0));
            let up = expand(&cur, d.w, d.h);
            add(&mut d, &up);
            cur = d;
            raise = true;
            level -= 1;
        }
        let mut fresh = false;
        if (levels as isize - 2) < start as isize {
            if level >= 0 {
                prev = ctrl.take();
                ctrl = Some(Plane::new(cur.w, cur.h));
            }
        } else {
            // One more base pass at the last base level, its signal kept for the first detail level.
            prev = ctrl.take();
            let mut c = Plane::new(cur.w, cur.h);
            self.control(&cur, prev.as_ref(), thr[start], true, &mut c);
            base_filter(&mut cur, &c);
            ctrl = Some(c);
            fresh = true;
            raise = true;
        }
        // Detail levels: the detail scaled by 128 - control.
        while level >= 0 {
            let lv = level as usize;
            let mut c = ctrl.take().unwrap_or_else(|| Plane::new(cur.w, cur.h));
            if !fresh {
                self.control(&cur, prev.as_ref(), thr[lv], raise, &mut c);
            }
            let mut d = std::mem::replace(&mut pyr[lv], Plane::new(0, 0));
            let up = expand(&cur, d.w, d.h);
            let fine = expand(&c, d.w, d.h);
            d.d.par_iter_mut().zip(fine.d.par_iter()).for_each(|(v, &c)| *v = (((128 - c as i32) * *v as i32) >> 7) as i16);
            add(&mut d, &up);
            cur = d;
            prev = Some(c);
            ctrl = Some(fine);
            fresh = false;
            raise = true;
            level -= 1;
        }
        cur.d.par_iter_mut().for_each(|v| *v = (*v).clamp(0, 4095));
        cur
    }

    /// The op on interleaved 12-bit RGB (`w` x `h`): the LUT on the pedestal, the texture and the
    /// colour differences kept.
    pub fn apply(&self, rgb: &mut [i32], w: usize, h: usize, lut: &[i16; N]) {
        let n = Plane { w, h, d: rgb.par_chunks_exact(3).map(|p| neutral(p[0], p[1], p[2]) as i16).collect() };
        let ped = self.pedestal(&n);
        rgb.par_chunks_exact_mut(3).zip(n.d.par_iter().zip(ped.d.par_iter())).for_each(|(px, (&n, &p))| {
            let (c1, c2) = colour(px[0], px[1], px[2]);
            let tex = n.wrapping_sub(p) as i32;
            let nn = lut[p.clamp(0, 4095) as usize] as i32 + tex;
            px.copy_from_slice(&inverse(nn, c1, c2));
        });
    }
}

#[inline]
fn neutral(r: i32, g: i32, b: i32) -> i32 {
    ((r + g + b) * 0x5555 + 0x8000) >> 16
}

/// `FUN_100aac50`'s colour differences.
#[inline]
fn colour(r: i32, g: i32, b: i32) -> (i32, i32) {
    let x = 2 * g - r - b;
    let y = b - r;
    (if x < 0 { (x - 2) >> 2 } else { (x + 2) >> 2 }, if y < 0 { (y - 1) >> 1 } else { (y + 1) >> 1 })
}

/// `FUN_100aa980`: back to R, G, B, clamped to 0..4095.
#[inline]
fn inverse(n: i32, c1: i32, c2: i32) -> [i32; 3] {
    let t = if c1 < 0 { c1 * 0x15554 - 0x8000 } else { c1 * 0x15554 + 0x8000 };
    let r = n - (t >> 17) - c2;
    let g = n + (t >> 16);
    let b = n - (t >> 17) + c2;
    [r, g, b].map(|v| v.clamp(0, 4095))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(w: usize, h: usize, f: impl Fn(usize, usize) -> i32) -> Plane {
        Plane { w, h, d: (0..w * h).map(|i| f(i % w, i / w) as i16).collect() }
    }

    #[test]
    fn reduce_pairs_follow_the_dll() {
        assert_eq!(pairs(8), vec![(0, 1), (1, 2), (3, 4), (5, 6), (6, 7)]);
        assert_eq!(pairs(7), vec![(0, 1), (1, 2), (3, 4), (4, 5), (5, 6)]);
        assert_eq!(pairs(9), vec![(0, 1), (1, 2), (3, 4), (5, 6), (6, 7), (7, 8)]);
    }

    #[test]
    fn pyramid_levels_and_thresholds() {
        let p = Pfd::default();
        assert_eq!(kernel_size(0.9), 5);
        assert_eq!(blur_weights(0.9), vec![617, 3931, 7288, 3931, 617]); // read from the running DLL
        assert_eq!(p.base_start(8), 6);
        assert_eq!(p.thresholds(8, 6), vec![65, 65, 59, 52, 45, 39, 82]);
    }

    /// Too small for the pyramid, but no panic: an even picture stays as it is.
    #[test]
    fn tiny_pictures() {
        for (w, h) in [(1, 1), (1, 100), (2, 2), (2, 100), (100, 2), (3, 1), (3, 3), (4, 2)] {
            let even = ramp(w, h, |_, _| 1500);
            assert_eq!(Pfd::default().pedestal(&even), even, "{w} x {h}");
            let p = Pfd::default().pedestal(&ramp(w, h, |x, y| 1000 + 37 * ((x + y) % 9) as i32));
            assert_eq!((p.w, p.h), (w, h));
        }
    }

    #[test]
    fn colour_round_trip() {
        for px in [[1000, 1200, 1400], [3000, 500, 2000], [0, 4095, 17]] {
            let n = neutral(px[0], px[1], px[2]);
            let (c1, c2) = colour(px[0], px[1], px[2]);
            let o = inverse(n, c1, c2);
            for c in 0..3 {
                // The colour differences are kept to a quarter and a half: up to 3 off.
                assert!((o[c] - px[c]).abs() <= 3, "{px:?} -> {o:?}");
            }
        }
    }

    // The two tests below use pictures large enough that the coarsest of the 8 levels is still far
    // finer than the picture. (On a small one the DLL's pedestal drifts from a ramp, and ours with it:
    // `pakon-oem`'s `rust_pedestal_matches_the_dll`.)
    #[test]
    fn flat_and_smooth_pictures_pass_through() {
        let p = Pfd::default();
        let flat = ramp(160, 120, |_, _| 1500);
        assert_eq!(p.pedestal(&flat), flat);
        // A gentle ramp keeps its shape away from the borders (the pyramid's blocks are uneven there).
        let (w, h) = (1280, 960);
        let r = ramp(w, h, |x, y| 1000 + x as i32 + y as i32);
        let ped = p.pedestal(&r);
        let worst = (0..r.d.len())
            .filter(|i| (256..1024).contains(&(i % w)) && (256..704).contains(&(i / w)))
            .map(|i| (ped.d[i] - r.d[i]).abs())
            .max()
            .unwrap();
        assert!(worst <= 4, "ramp moved by {worst}");
    }

    #[test]
    fn noise_goes_to_the_texture_and_edges_stay() {
        let p = Pfd::default();
        // A step at x = 640 with +-20 checkerboard noise.
        let (w, h) = (1280, 960);
        let img = ramp(w, h, |x, y| if x < 640 { 1000 } else { 2500 } + if (x + y) % 2 == 0 { 20 } else { -20 });
        let ped = p.pedestal(&img);
        let row = &ped.d[480 * w..481 * w];
        // Flat areas: the pedestal near the clean level.
        assert!((row[240] as i32 - 1000).abs() <= 6, "left {}", row[240]);
        assert!((row[1040] as i32 - 2500).abs() <= 6, "right {}", row[1040]);
        // The edge stays sharp: two pixels either side keep their levels.
        assert!((row[637] as i32) < 1100 && (row[642] as i32) > 2400, "edge {:?}", &row[636..644]);
    }

    #[test]
    fn identity_lut_keeps_the_picture() {
        let p = Pfd::default();
        let (w, h) = (96, 80);
        let mut rgb: Vec<i32> = (0..w * h).flat_map(|i| {
            let (x, y) = ((i % w) as i32, (i / w) as i32);
            [1000 + 10 * x, 1500 + 7 * y + if (x + y) % 2 == 0 { 15 } else { -15 }, 2000 - 5 * x]
        }).collect();
        let orig = rgb.clone();
        let id: [i16; N] = std::array::from_fn(|i| i as i16);
        p.apply(&mut rgb, w, h, &id);
        let worst = rgb.iter().zip(&orig).map(|(a, b)| (a - b).abs()).max().unwrap();
        // Only the colour differences' rounding (see `colour_round_trip`).
        assert!(worst <= 3, "identity moved a channel by {worst}");
    }
}
