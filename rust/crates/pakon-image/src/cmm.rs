//! Kodak's CMM (`kodakcms.dll`) combined transform evaluator: 12-bit RPD -> sRGB.
//!
//! `kodakcms.dll` combines `rpd.pf` (plus any abstract profiles such as PSI 3's two `unity.pf` stages) and
//! `srgb.pf` into one 31³ extended-range linear grid (one node every 100 RPD codes, 0..=3000) followed by a
//! 4096-entry sRGB output curve. Because out-of-gamut values stay unclipped in the grid (passing smoothly
//! through the 0-clip edge before the curve is applied), tetrahedral interpolation has no gamut-cliff error.
//!
//! [`Cmm31::eval_u8`] repeats `kodakcms.dll`'s 8-bit integer evaluator (`SpEvaluate` output type 1,
//! `0x1001a930`) bit for bit; [`Cmm31::eval_f32`] evaluates the same grid and curve in floating point for
//! smooth 16-bit output without 8-bit banding.

use std::sync::OnceLock;

/// Grid nodes per axis of the Kodak CMM's combined transform.
const N: usize = 31;

/// PSI 3's combined `SpCombineXforms(rpd.pf, unity.pf, unity.pf, srgb.pf)` grid as `kodakcms.dll` holds it
/// in memory: 31³ nodes, one every 100 RPD codes (0..=3000), R-major, interleaved RGB, u16 LE.
pub const PSI3_CMM31_GRID: &[u8] = include_bytes!("../assets/psi3_cmm31.u16");

/// PSI 3's combined transform output curve (shared by R, G, B): 4096 u16 LE, grid value -> sRGB 0..65535.
pub const PSI3_CMM31_CURVE: &[u8] = include_bytes!("../assets/psi3_cmm31_curve.u16");

/// A Kodak CMM 31³ grid + 4096-entry output curve, ready for both bit-exact 8-bit and smooth float lookups.
pub struct Cmm31 {
    /// Per 12-bit RPD code: grid cell (0..=29) and 16-bit fraction (0..=65535).
    input: Vec<(u32, i32)>,
    /// The 31³ grid as the 8-bit evaluator reads it: 12-bit values (4th lane pads each node to 8 bytes).
    grid12: Vec<[u16; 4]>,
    /// The output curve resampled to 16384 steps and 8 bits, in the DLL's fixed point (`0x1000e270`).
    curve8: Vec<u8>,
    /// The 31³ grid in curve-index units (0.0..=4095.0), for smooth float / 16-bit lookups.
    grid_f: Vec<[f32; 4]>,
    /// The output curve on a 0.0..=1.0 scale, with the last entry repeated for branchless interpolation.
    curve_f: Vec<f32>,
}

impl Cmm31 {
    /// Build from raw `grid` (31³ × 3 u16 LE, R-major interleaved) and `curve` (4096 u16 LE).
    pub fn from_bytes(grid_bytes: &[u8], curve_bytes: &[u8]) -> Self {
        let u16s = |b: &[u8]| -> Vec<u16> { b.chunks_exact(2).map(|v| u16::from_le_bytes([v[0], v[1]])).collect() };
        let (grid, curve) = (u16s(grid_bytes), u16s(curve_bytes));
        assert_eq!((grid.len(), curve.len()), (3 * N * N * N, 4096), "Kodak CMM tables");
        // `rpd.pf`'s input table (`round(x * 65535 / 3000)`, saturating at 3000; exact halves 300 and 700
        // are stored rounded down, other halves up) scaled to the 31-node grid as the DLL does (`0x13950`).
        let scale = (((N - 1) << 16) as f32 * (1.0f32 / 65535.0)) as f64;
        let input = (0..4096u32)
            .map(|x| {
                let v = ((x * 65535 + 1500) / 3000 - u32::from(x == 300 || x == 700)).min(65535);
                let t = (v as f64 * scale + 0.5) as u32;
                let cell = t >> 16;
                if cell == N as u32 - 1 { (cell - 1, 0xffff) } else { (cell, (t & 0xffff) as i32) }
            })
            .collect();
        let step = ((4095u64 << 20) + 16384 / 2) / (16384 - 1);
        let curve8 = (0..16384u64)
            .map(|k| {
                let at = k * step;
                let i = ((at >> 20) as usize).min(4095);
                let (a, b) = (curve[i] as i64, curve[(i + 1).min(4095)] as i64);
                let v = a + (((b - a) * (((at & 0xfffff) as i64 + 16) >> 5) + 0x4000) >> 15);
                ((v * ((255 << 16) / 65535) + 0x8000) >> 16).min(255) as u8
            })
            .collect();
        let nodes = grid.chunks_exact(3);
        Self {
            input,
            grid12: nodes.clone().map(|n| [0, 1, 2, 3].map(|c| n.get(c).map_or(0, |&v| (v - (v >> 12) + 8) >> 4))).collect(),
            curve8,
            grid_f: nodes.map(|n| [0, 1, 2, 3].map(|c| n.get(c).map_or(0.0, |&v| v as f32 * (4095.0 / 65535.0)))).collect(),
            curve_f: curve.iter().chain(curve.last()).map(|&v| v as f32 / 65535.0).collect(),
        }
    }

    /// Exact 8-bit Kodak CMM lookup (`SpEvaluate` output type 1): 12-bit RPD -> 8-bit sRGB.
    /// Codes above 4095 clamp to 4095.
    #[inline]
    pub fn eval_u8(&self, rpd: [u16; 3]) -> [u8; 3] {
        let p = rpd.map(|v| self.input[v.min(4095) as usize]);
        let (n, f) = tetra(p.map(|v| v.0 as usize), p.map(|v| v.1));
        let g = n.map(|k| self.grid12[k]);
        std::array::from_fn(|c| {
            let v = g.map(|q| q[c] as i32);
            let d = (v[1] - v[0]) * f[0] + (v[2] - v[1]) * f[1] + (v[3] - v[2]) * f[2];
            self.curve8[(4 * v[0] + (d >> 14)) as usize]
        })
    }

    /// Smooth floating-point lookup on the same 31³ grid and output curve: 12-bit RPD (0.0..=4095.0) ->
    /// sRGB in `0.0..=1.0` (for 16-bit TIFFs without 8-bit banding).
    #[inline]
    pub fn eval_f32(&self, rpd: [f32; 3]) -> [f32; 3] {
        let p = rpd.map(|v| (v * 0.01).clamp(0.0, (N - 1) as f32));
        let i = p.map(|v| (v as usize).min(N - 2));
        let (n, f) = tetra(i, std::array::from_fn(|c| p[c] - i[c] as f32));
        let g = n.map(|k| self.grid_f[k]);
        std::array::from_fn(|c| {
            let v = g[0][c] + (g[1][c] - g[0][c]) * f[0] + (g[2][c] - g[1][c]) * f[1] + (g[3][c] - g[2][c]) * f[2];
            let k = (v as usize).min(4095);
            self.curve_f[k] + (self.curve_f[k + 1] - self.curve_f[k]) * (v - k as f32)
        })
    }
}

/// PSI 3's default neutral Kodak CMM (`rpd.pf -> unity.pf -> unity.pf -> srgb.pf`).
pub fn psi3() -> &'static Cmm31 {
    static PSI3: OnceLock<Cmm31> = OnceLock::new();
    PSI3.get_or_init(|| Cmm31::from_bytes(PSI3_CMM31_GRID, PSI3_CMM31_CURVE))
}

/// Tetrahedral interpolation: the 4 corner nodes of cell `i`, walked along the axes in order of falling
/// fraction, and the fractions in that order.
#[inline]
fn tetra<T: Copy + PartialOrd>(i: [usize; 3], mut f: [T; 3]) -> ([usize; 4], [T; 3]) {
    let mut s = [N * N, N, 1];
    for (a, b) in [(0, 1), (1, 2), (0, 1)] {
        if f[a] < f[b] {
            f.swap(a, b);
            s.swap(a, b);
        }
    }
    let n0 = (i[0] * N + i[1]) * N + i[2];
    ([n0, n0 + s[0], n0 + s[0] + s[1], n0 + s[0] + s[1] + s[2]], f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn psi3_matches_real_dll_samples() {
        let c = psi3();
        // Real `PIColorAdjustPlanar` outputs captured from PSI 3's `PakonIMAu.dll`, including
        // points that distinguish `rpd -> unity -> unity -> srgb` from omitting `unity.pf`.
        let pinned: [([u16; 3], [u8; 3]); 12] = [
            ([0, 0, 0], [2, 0, 0]),
            ([0, 642, 723], [0, 0, 2]),
            ([0, 1927, 1044], [0, 119, 9]),
            ([482, 0, 1445], [0, 4, 72]),
            ([1360, 3268, 569], [54, 150, 0]),
            ([3059, 1358, 785], [213, 62, 0]),
            ([3412, 3203, 1414], [255, 225, 18]),
            ([2270, 2765, 3563], [254, 255, 255]),
            ([4095, 4095, 4095], [255, 255, 254]),
            ([300, 700, 1500], [0, 9, 84]),
            ([1000, 1500, 2200], [0, 92, 187]),
            ([1550, 1550, 1550], [120, 118, 118]),
        ];
        for (rpd, want) in pinned {
            assert_eq!(c.eval_u8(rpd), want, "eval_u8({rpd:?})");
            let f = c.eval_f32(rpd.map(f32::from));
            for ch in 0..3 {
                let d = (f[ch] * 255.0 - want[ch] as f32).abs();
                assert!(d < 2.5, "eval_f32({rpd:?}) ch {ch}: {:.2} vs {}", f[ch] * 255.0, want[ch]);
            }
        }
        // Saturates above 3000 and clamps codes above 4095.
        assert_eq!(c.eval_u8([3000, 3000, 3000]), c.eval_u8([4095, 4095, 4095]));
        assert_eq!(c.eval_u8([4095, 4095, 4095]), c.eval_u8([9999, 9999, 9999]));

        // Dense 16^3 sweep across 0..=3000: eval_f32 stays tightly aligned with eval_u8 (mean < 0.5, max <= 2.5).
        let (mut sum, mut max_d, mut cnt) = (0.0f64, 0.0f32, 0u64);
        for ri in 0..16u16 {
            for gi in 0..16u16 {
                for bi in 0..16u16 {
                    let p = [ri * 200, gi * 200, bi * 200];
                    let u = c.eval_u8(p);
                    let f = c.eval_f32(p.map(f32::from));
                    for ch in 0..3 {
                        let d = (f[ch] * 255.0 - u[ch] as f32).abs();
                        sum += d as f64;
                        max_d = max_d.max(d);
                        cnt += 1;
                    }
                }
            }
        }
        let mae = sum / cnt as f64;
        assert!(mae < 0.5, "eval_f32 vs eval_u8 MAE too high: {mae:.4}");
        assert!(max_d <= 2.5, "eval_f32 vs eval_u8 max diff too high: {max_d:.2}");

        // Smoothness across 31^3 cell faces (no discontinuity at multiples of 100 RPD codes).
        for step in (100..3000).step_by(100) {
            let a = c.eval_f32([step as f32 - 0.5, 1500.0, 1800.0]);
            let b = c.eval_f32([step as f32 + 0.5, 1500.0, 1800.0]);
            for ch in 0..3 {
                assert!((a[ch] - b[ch]).abs() * 255.0 < 1.5, "seam at {step} ch {ch}: {a:?} vs {b:?}");
            }
        }
    }
}
