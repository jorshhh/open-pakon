//! PSI 3's Citras stage (`ImaI16CitrasOp`, PakonIMAu.dll): a tone LUT applied to a blurred,
//! edge-aware neutral "pedestal" instead of to each pixel, so the tone changes while local
//! detail is kept (`docs/IMAGING.md`, "Citras").
//!
//! The steps, each from the DLL ([C] unless marked):
//! 1. neutral `N = (R + G + B + 1) / 3` (`FUN_10168800`);
//! 2. pad right / bottom to a multiple of the block, MIRROR (reflect, edge not repeated), then
//!    average each 8x8 block, rounded half away from zero (`ImaBlockAverageOp`, `FUN_10154ea0`);
//! 3. pad by the kernel's half width (MIRROR) and blur with a normalized Gaussian of `1 + 2 *
//!    trunc(3 sigma)` taps, sigma 8.25 in block units (`FUN_10168d90`); the convolution's
//!    rounding is not traced [INF: double sums, rounded once];
//! 4. avoidance per block: the squared differences to the right and lower neighbours, looked up in
//!    a table that is 100 % up to a low threshold, falls on a raised cosine to `minAvoidance` (70)
//!    at a high one, and stays there (`FUN_10168f30`); the last row and column get `minAvoidance`;
//! 5. both upsampled to full size by centred linear interpolation, integer, extrapolated at the
//!    ends (`FUN_10154300`; the 8-bit avoidance with the same arithmetic [INF]);
//! 6. `idx = N - (avoid * (N - P) + 50) / 100`, and each channel gets `T[idx] - idx`, clamped to
//!    0..4095 (`FUN_10168360`, `FUN_10167bf0`).

/// The operand's defaults (`AnsCitrasOperand`, constants at 0x1058f458); no data file changes them.
#[derive(Debug, Clone, Copy)]
pub struct Citras {
    pub sigma: f64,
    pub block: usize,
    pub min_avoidance: u8,
    pub max_gradient: i32,
    /// -1: derived from `high`.
    pub low_gradient: i32,
    /// -1: derived from sigma.
    pub high_gradient: i32,
}

impl Default for Citras {
    fn default() -> Citras {
        Citras { sigma: 8.25, block: 8, min_avoidance: 70, max_gradient: 4095, low_gradient: -1, high_gradient: -1 }
    }
}

/// `x` reflected into `0..n` without repeating the edge (`ImaPadOp` MIRROR: period `2n - 2`).
fn mirror(x: i64, n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    let m = 2 * (n as i64 - 1);
    let t = x.rem_euclid(m);
    (if t < n as i64 { t } else { m - t }) as usize
}

/// C's `(int)` of a double: toward zero.
fn trunc(v: f64) -> i32 {
    v.trunc() as i32
}

impl Citras {
    /// Half the Gaussian's taps: `trunc(3 sigma)`.
    fn radius(&self) -> usize {
        trunc(3.0 * self.sigma).max(0) as usize
    }

    /// The normalized Gaussian, `2 * radius + 1` taps.
    fn kernel(&self) -> Vec<f64> {
        let r = self.radius() as i64;
        let k: Vec<f64> = (-r..=r).map(|i| (-((i * i) as f64) / (2.0 * self.sigma * self.sigma)).exp()).collect();
        let s: f64 = k.iter().sum();
        k.into_iter().map(|v| v / s).collect()
    }

    /// The avoidance (percent) for each squared gradient `0..=max_gradient`.
    pub fn avoidance_table(&self) -> Vec<u8> {
        let max = self.max_gradient.max(0);
        let mut high = if self.high_gradient < 0 { trunc(8057.2168125 / (self.sigma * self.sigma)) } else { self.high_gradient };
        high = if high < 1 { 1 } else { high.min(max) };
        let mut low = if self.low_gradient < 0 { trunc(high as f64 * 0.1273 - 18.0) } else { self.low_gradient };
        if low < 0 {
            low = 0;
        }
        let min_a = self.min_avoidance;
        let mut t = vec![min_a; max as usize + 1];
        let mut i = 0;
        while i <= low && i <= max {
            t[i as usize] = 100;
            i += 1;
        }
        if low != high {
            let amp = (100 - min_a as i32) as f64 * 0.5;
            let step = std::f64::consts::PI / (high - low) as f64;
            while i < high {
                t[i as usize] = trunc(((i - low) as f64 * step).cos().mul_add(amp, amp) + min_a as f64 + 0.5) as u8;
                i += 1;
            }
        }
        t
    }

    /// The change `T[idx] - idx` for each pixel of the neutral `n` (`w` x `h`, row-major), `lut` the
    /// 4096-entry tone LUT on 12-bit RPD.
    pub fn delta(&self, n: &[i16], w: usize, h: usize, lut: &[i16; 4096]) -> Vec<i16> {
        assert_eq!(n.len(), w * h);
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let b = self.block.max(1);
        let (wl, hl) = (w.div_ceil(b), h.div_ceil(b));

        // Block average over the image padded (MIRROR) to whole blocks.
        let area = (b * b) as i64;
        let mut low = vec![0i16; wl * hl];
        for by in 0..hl {
            for bx in 0..wl {
                let mut s = 0i64;
                for y in by * b..(by + 1) * b {
                    let row = mirror(y as i64, h) * w;
                    for x in bx * b..(bx + 1) * b {
                        s += n[row + mirror(x as i64, w)] as i64;
                    }
                }
                let s = if s < 0 { s - area / 2 } else { s + area / 2 };
                low[by * wl + bx] = (s / area) as i16;
            }
        }

        // Gaussian on the MIRROR-padded block image, rows then columns.
        let k = self.kernel();
        let r = self.radius() as i64;
        let mut rows = vec![0f64; wl * hl];
        for y in 0..hl {
            for x in 0..wl {
                rows[y * wl + x] =
                    k.iter().enumerate().map(|(j, kv)| kv * low[y * wl + mirror(x as i64 + j as i64 - r, wl)] as f64).sum();
            }
        }
        let mut ped = vec![0i16; wl * hl];
        for y in 0..hl {
            for x in 0..wl {
                let v: f64 = k.iter().enumerate().map(|(j, kv)| kv * rows[mirror(y as i64 + j as i64 - r, hl) * wl + x]).sum();
                ped[y * wl + x] = v.round() as i16;
            }
        }

        // Avoidance from the pedestal's squared gradient.
        let table = self.avoidance_table();
        let gmax = self.max_gradient.max(0) as i64;
        let mut avoid = vec![self.min_avoidance; wl * hl];
        for y in 0..hl.saturating_sub(1) {
            for x in 0..wl - 1 {
                let p = ped[y * wl + x] as i64;
                let (dx, dy) = (p - ped[y * wl + x + 1] as i64, p - ped[(y + 1) * wl + x] as i64);
                avoid[y * wl + x] = table[(dx * dx + dy * dy).min(gmax) as usize];
            }
        }

        // Both to full size; the upsampled pictures cover whole blocks, the image is their top-left part.
        let ped_full = upsample(&ped.iter().map(|&v| v as i32).collect::<Vec<_>>(), wl, hl, b);
        let avoid_full = upsample(&avoid.iter().map(|&v| v as i32).collect::<Vec<_>>(), wl, hl, b);
        let wf = wl * b;
        let mut out = vec![0i16; w * h];
        for y in 0..h {
            for x in 0..w {
                let nv = n[y * w + x] as i32;
                let (p, a) = (ped_full[y * wf + x], avoid_full[y * wf + x]);
                let idx = (nv - (a * (nv - p) + 50) / 100).clamp(0, 4095) as usize;
                out[y * w + x] = (lut[idx] as i32 - idx as i32) as i16;
            }
        }
        out
    }
}

/// One line of `n` samples to `n * f` (`FUN_10154300`, `f` even): centred linear interpolation,
/// the two half-blocks at the ends extrapolated, integer, `/ 2f` toward zero. Written backwards
/// from the last sample, as the DLL does.
fn upsample_line(s: &[i32], f: usize, out: &mut [i32]) {
    let n = s.len();
    debug_assert_eq!(out.len(), n * f);
    if n < 2 {
        out.fill(s.first().copied().unwrap_or(0));
        return;
    }
    let (f, half, two_f) = (f as i32, (f / 2) as i32, 2 * f as i32);
    let mut prev = s[n - 2];
    let mut d = (prev - s[n - 1]) * 2;
    let mut acc = s[n - 1] * two_f - d * half - d / 2 + f;
    let mut o = out.len();
    let mut emit = |acc: &mut i32, d: i32, count: i32, o: &mut usize| {
        for _ in 0..count {
            *acc += d;
            *o -= 1;
            out[*o] = *acc / two_f;
        }
    };
    emit(&mut acc, d, half + f, &mut o);
    for k in 1..=n - 2 {
        let s1 = s[n - 2 - k];
        let nd = (s1 - prev) * 2;
        acc += (d - nd) / 2;
        d = nd;
        emit(&mut acc, d, f, &mut o);
        prev = s1;
    }
    emit(&mut acc, d, half, &mut o);
}

/// `img` (`w` x `h`) to `w * f` x `h * f`: rows, then columns (`FUN_10155290`).
fn upsample(img: &[i32], w: usize, h: usize, f: usize) -> Vec<i32> {
    let wf = w * f;
    if f % 2 == 1 {
        // The DLL has a separate odd-factor path (`FUN_10154110`); Citras only uses 8.
        unimplemented!("odd Citras block size");
    }
    let mut rows = vec![0i32; wf * h];
    for y in 0..h {
        upsample_line(&img[y * w..(y + 1) * w], f, &mut rows[y * wf..(y + 1) * wf]);
    }
    let hf = h * f;
    let mut out = vec![0i32; wf * hf];
    let mut col = vec![0i32; h];
    let mut col_out = vec![0i32; hf];
    for x in 0..wf {
        for y in 0..h {
            col[y] = rows[y * wf + x];
        }
        upsample_line(&col, f, &mut col_out);
        for y in 0..hf {
            out[y * wf + x] = col_out[y];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_reflects_without_repeating_the_edge() {
        let v: Vec<usize> = (-3..8).map(|x| mirror(x, 5)).collect();
        assert_eq!(v, [3, 2, 1, 0, 1, 2, 3, 4, 3, 2, 1]);
    }

    #[test]
    fn default_avoidance_table() {
        let t = Citras::default().avoidance_table();
        // high = trunc(8057.2168125 / 8.25^2) = 118, low = max(0, trunc(118 * 0.1273 - 18)) = 0
        assert_eq!(t.len(), 4096);
        assert_eq!(t[0], 100);
        assert_eq!(t[1], 100);
        assert_eq!(t[59], 85); // mid-way: 70 + 15 * (cos(pi/2) + 1) = 85
        assert_eq!(t[117], 70);
        assert!(t[118..].iter().all(|&a| a == 70));
        assert!(t.windows(2).all(|p| p[0] >= p[1]));
    }

    #[test]
    fn upsample_keeps_constants_and_ramps() {
        let mut out = vec![0; 32];
        upsample_line(&[500, 500, 500, 500], 8, &mut out);
        assert!(out.iter().all(|&v| v == 500));
        // a ramp of 80 per block is 10 per pixel, centred on each block
        upsample_line(&[0, 80, 160, 240], 8, &mut out);
        let want: Vec<i32> = (0..32).map(|i| i * 10 - 35).collect();
        for (o, w) in out.iter().zip(&want) {
            assert!((o - w).abs() <= 1, "{out:?}");
        }
    }

    #[test]
    fn identity_lut_changes_nothing() {
        let lut: [i16; 4096] = std::array::from_fn(|i| i as i16);
        let (w, h) = (37, 29);
        let n: Vec<i16> = (0..w * h).map(|i| ((i * 37) % 4096) as i16).collect();
        assert!(Citras::default().delta(&n, w, h, &lut).iter().all(|&d| d == 0));
    }

    #[test]
    fn flat_picture_takes_the_lut_at_its_level() {
        let lut: [i16; 4096] = std::array::from_fn(|i| (i as i16 / 2) + 300);
        let (w, h) = (64, 40);
        let n = vec![1600i16; w * h];
        let d = Citras::default().delta(&n, w, h, &lut);
        assert!(d.iter().all(|&v| v == 1100 - 1600));
    }

    #[test]
    fn detail_is_kept_where_the_neutral_is_flat_around_it() {
        // a contrast-halving LUT about 2000; a one-pixel bump of +40 on a flat field keeps its full
        // height (the pedestal under it hardly moves), where a point LUT would halve it.
        let lut: [i16; 4096] = std::array::from_fn(|i| ((i as i32 - 2000) / 2 + 2000) as i16);
        let (w, h) = (96, 96);
        let mut n = vec![2400i16; w * h];
        n[48 * w + 48] += 40;
        let d = Citras::default().delta(&n, w, h, &lut);
        let out = |i: usize| n[i] as i32 + d[i] as i32;
        let bump = out(48 * w + 48) - out(48 * w + 40);
        assert!((38..=40).contains(&bump), "bump {bump}");
        assert_eq!(out(10 * w + 10), 2200);
    }
}
