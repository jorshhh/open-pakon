//! The PSI 2.4 C-41 render after the scene balance: 12-bit RPD (SCP LUT + shifts applied, see
//! `colour::rpd_field`) -> the Kodak CMM (`rpd.pf` combined with `srgb.pf`, with the DLL's own grid and arithmetic) -> 8-bit
//! sRGB -> EnhancedBlackPrinting (Gain and Offset, Gamma, Noise Filter, Black Print; see `ebp`). The real
//! DLL does exactly this; without the EBP stages the renders have ~1.3x too much contrast and a shadow toe.

use std::sync::OnceLock;

use ndarray::Array3;
use rayon::prelude::*;

use crate::ebp::{self, FPlanes, Gamma, HqOptions, Planes};

/// Grid nodes per axis of the Kodak CMM's combined transform.
const N: usize = 31;

/// The grid of the real Kodak CMM's `SpCombineXforms(rpd.pf, srgb.pf)`, as `kodakcms.dll` holds it in memory:
/// 31^3 nodes, one every 100 RPD codes (0..=3000), R-major, interleaved RGB, u16 LE. The values are positions on
/// [`CMM_CURVE`], not sRGB yet: they pass smoothly through the point where sRGB clips to 0.
pub const CMM31_GRID: &[u8] = include_bytes!("../assets/cmm31.u16");

/// The combined transform's output curve (the same for R, G and B): 4096 u16 LE, grid value -> sRGB 0..65535.
pub const CMM_CURVE: &[u8] = include_bytes!("../assets/cmm31_curve.u16");

struct Tables {
    /// Per 12-bit code: grid cell and the 16-bit fraction in it.
    input: Vec<(u32, i32)>,
    /// The grid as the 8-bit evaluator reads it: 12-bit values (the 4th entry pads the node to 8 bytes).
    grid12: Vec<[u16; 4]>,
    /// The curve as the 8-bit evaluator reads it: 16384 steps, 8-bit output.
    curve8: Vec<u8>,
    /// The grid in steps of the curve (0..=4095), for the float path.
    grid_f: Vec<[f32; 4]>,
    /// The curve on a 0..255 scale, last entry repeated.
    curve_f: Vec<f32>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let u16s = |b: &[u8]| -> Vec<u16> { b.as_chunks::<2>().0.iter().map(|&v| u16::from_le_bytes(v)).collect() };
        let (grid, curve) = (u16s(CMM31_GRID), u16s(CMM_CURVE));
        assert_eq!((grid.len(), curve.len()), (3 * N * N * N, 4096), "Kodak CMM tables");
        // `rpd.pf`'s input table (round(x * 65535 / 3000), saturating; the profile stores the exact halves 300 and
        // 700 rounded down, the other halves up) scaled to the grid as the DLL does (0x13950).
        let scale = (((N - 1) << 16) as f32 * (1.0f32 / 65535.0)) as f64;
        let input = (0..4096u32)
            .map(|x| {
                let v = ((x * 65535 + 1500) / 3000 - u32::from(x == 300 || x == 700)).min(65535);
                let t = (v as f64 * scale + 0.5) as u32;
                let cell = t >> 16;
                if cell == N as u32 - 1 { (cell - 1, 0xffff) } else { (cell, (t & 0xffff) as i32) }
            })
            .collect();
        // The curve resampled to 16384 steps and 8 bits, in the DLL's fixed point (0x1000e270).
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
        let nodes = grid.as_chunks::<3>().0;
        Tables {
            input,
            grid12: nodes.iter().map(|n| [0, 1, 2, 3].map(|c| n.get(c).map_or(0, |&v| (v - (v >> 12) + 8) >> 4))).collect(),
            curve8,
            grid_f: nodes.iter().map(|n| [0, 1, 2, 3].map(|c| n.get(c).map_or(0.0, |&v| v as f32 * (4095.0 / 65535.0)))).collect(),
            curve_f: curve.iter().chain(curve.last()).map(|&v| v as f32 / 257.0).collect(),
        }
    })
}

/// Tetrahedral interpolation: the 4 corner nodes of the cell `i`, walked along the axes in order of falling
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

/// The Kodak CMM as the DLL's render evaluates it (`SpEvaluate` output type 1): 12-bit RPD -> 8-bit sRGB, in the
/// evaluator's own integer arithmetic (`kodakcms.dll` 0x1001a930), so bit-exact. Codes above 4095 count as 4095.
#[inline]
pub fn cmm_u8(rpd: [u16; 3]) -> [u8; 3] {
    cmm_u8_in(tables(), rpd)
}

#[inline]
fn cmm_u8_in(t: &Tables, rpd: [u16; 3]) -> [u8; 3] {
    let p = rpd.map(|v| t.input[v.min(4095) as usize]);
    let (n, f) = tetra(p.map(|v| v.0 as usize), p.map(|v| v.1));
    let g = n.map(|k| t.grid12[k]);
    std::array::from_fn(|c| {
        let v = g.map(|q| q[c] as i32);
        let d = (v[1] - v[0]) * f[0] + (v[2] - v[1]) * f[1] + (v[3] - v[2]) * f[2];
        t.curve8[(4 * v[0] + (d >> 14)) as usize]
    })
}

/// The same transform without quantisation, for the HQ path: RPD (0..4095, fractions kept) -> sRGB 0..255.
/// On whole codes it is `SpEvaluate`'s 16-bit output (type 5) / 257 up to that output's rounding.
#[inline]
pub fn cmm_float(rpd: [f32; 3]) -> [f32; 3] {
    cmm_float_in(tables(), rpd)
}

#[inline]
fn cmm_float_in(t: &Tables, rpd: [f32; 3]) -> [f32; 3] {
    let p = rpd.map(|v| (v * 0.01).clamp(0.0, (N - 1) as f32));
    let i = p.map(|v| (v as usize).min(N - 2));
    let (n, f) = tetra(i, std::array::from_fn(|c| p[c] - i[c] as f32));
    let g = n.map(|k| t.grid_f[k]);
    std::array::from_fn(|c| {
        let v = g[0][c] + (g[1][c] - g[0][c]) * f[0] + (g[2][c] - g[1][c]) * f[1] + (g[3][c] - g[2][c]) * f[2];
        let k = (v as usize).min(4095);
        t.curve_f[k] + (t.curve_f[k + 1] - t.curve_f[k]) * (v - k as f32)
    })
}

/// Gamma exponent ceiling passed to the automatic estimator (`Gamma::Auto { cap }`) by the roll
/// renderer and the reference test. It is the DLL's own upper clamp (2.0, `ebp::G_HI`), so the cap
/// changes nothing: the estimator reproduces the DLL's gamma exactly on the bright frames, and the DLL
/// does output gamma above 1 for high-key frames (1.04 and 1.22 on roll A, 1.29 on roll B). It used to
/// be 1.0 (a leftover from an approximate estimator that overshot on subsampled input), which made
/// bright full-resolution frames up to 14 levels too bright. Estimating on a downscaled preview still
/// differs from the full frame (the edge statistic depends on the grain), so previews should reuse the
/// full-resolution decisions.
pub const GAMMA_CAP: f64 = 2.0;

/// The 8-bit sRGB image entering EBP (planar, `level << 4`): RPD field (rows of interleaved f32, 0..4095)
/// rounded to whole codes, as the DLL's are, and through the Kodak CMM ([`cmm_u8`]). On the DLL's own field it
/// equals the real `s0` dumps bit for bit.
pub fn pre_ebp(rpd: &[Vec<f32>]) -> Planes {
    pre_ebp_planes(rpd, None, true, false).0.unwrap()
}

/// [`pre_ebp`] of `base` with `off` added to each channel and clamped to 0..4095 first: the field the
/// R / G / B + brightness sliders make (the last step of `colour::rpd_field`, `(v + off).clamp(0, 4095)`), so
/// equal bit for bit to [`pre_ebp`] of that field, without building it.
pub fn pre_ebp_shifted(base: &[Vec<f32>], off: [f32; 3]) -> Planes {
    pre_ebp_planes(base, Some(off), true, false).0.unwrap()
}

/// The CMM pass over `rpd` (each sample shifted by `off` and clamped first, when given): the 8-bit planes
/// entering EBP when `q8_on` ([`pre_ebp`]), and the same image without any rounding ([`cmm_float`], 0..255
/// scale) when `f_on`, for the HQ path.
fn pre_ebp_planes(rpd: &[Vec<f32>], off: Option<[f32; 3]>, q8_on: bool, f_on: bool) -> (Option<Planes>, Option<FPlanes>) {
    let h = rpd.len();
    let w = if h > 0 { rpd[0].len() / 3 } else { 0 };
    let mut q = q8_on.then(|| Planes::new(w, h));
    let mut f = f_on.then(|| FPlanes { w, h, p: std::array::from_fn(|_| vec![0f32; w * h]) });
    if w == 0 {
        return (q, f);
    }
    let t = tables();
    let mut q_rows: Vec<Option<[&mut [u16]; 3]>> = match q.as_mut() {
        Some(q) => {
            let [r, g, b] = &mut q.p;
            r.chunks_mut(w).zip(g.chunks_mut(w)).zip(b.chunks_mut(w)).map(|((r, g), b)| Some([r, g, b])).collect()
        }
        None => (0..h).map(|_| None).collect(),
    };
    let mut f_rows: Vec<Option<[&mut [f32]; 3]>> = match f.as_mut() {
        Some(f) => {
            let [r, g, b] = &mut f.p;
            r.chunks_mut(w).zip(g.chunks_mut(w)).zip(b.chunks_mut(w)).map(|((r, g), b)| Some([r, g, b])).collect()
        }
        None => (0..h).map(|_| None).collect(),
    };
    q_rows.par_iter_mut().zip(f_rows.par_iter_mut()).enumerate().for_each(|(y, (qrow, frow))| {
        let row = &rpd[y];
        for x in 0..w {
            let mut p = [row[3 * x], row[3 * x + 1], row[3 * x + 2]];
            if let Some(o) = off {
                p = std::array::from_fn(|c| (p[c] + o[c]).clamp(0.0, 4095.0));
            }
            if let Some(qr) = qrow {
                let s8 = cmm_u8_in(t, p.map(|v| (v + 0.5) as u16));
                for c in 0..3 {
                    qr[c][x] = (s8[c] as u16) << 4;
                }
            }
            if let Some(fr) = frow {
                let s = cmm_float_in(t, p);
                for c in 0..3 {
                    fr[c][x] = s[c];
                }
            }
        }
    });
    drop((q_rows, f_rows));
    (q, f)
}

/// RPD field (rows of interleaved f32, 0..4095) -> 8-bit-equivalent 16-bit sRGB (H, W, 3), like
/// `colour::render_oem_scp`'s output. Returns the Gamma exponent used.
pub fn render(rpd: &[Vec<f32>], gamma: Gamma) -> (Array3<u16>, f64) {
    let h = rpd.len();
    let w = if h > 0 { rpd[0].len() / 3 } else { 0 };
    let mut pl = pre_ebp(rpd);
    let used = if w > 0 { ebp::enhanced_black_printing(&mut pl, gamma).1 } else { 1.0 };
    let mut out = Array3::<u16>::zeros((h, w, 3));
    out.axis_iter_mut(ndarray::Axis(0)).into_par_iter().enumerate().for_each(|(y, mut orow)| {
        for x in 0..w {
            for c in 0..3 {
                orow[(x, c)] = (pl.p[c][y * w + x] >> 4).min(255) * 257;
            }
        }
    });
    (out, used)
}

/// High-bit-depth render: same pipeline and decisions as [`render`], but the 8-bit EBP stages run
/// continuously on float planes ([`ebp::hq_apply`]) and nothing is quantised between the CMM and the
/// output. Returns sRGB on a 0..255 float scale plus the Gamma exponent. All parameter decisions come
/// from the exact 8-bit chain (run on the rounded planes).
pub fn render_hq_f32(rpd: &[Vec<f32>], gamma: Gamma) -> (Vec<Vec<f32>>, usize, usize, f64) {
    render_hq_f32_with(rpd, gamma, HqOptions::default())
}

pub fn render_hq_f32_with(rpd: &[Vec<f32>], gamma: Gamma, opts: HqOptions) -> (Vec<Vec<f32>>, usize, usize, f64) {
    let h = rpd.len();
    let w = if h > 0 { rpd[0].len() / 3 } else { 0 };
    if w == 0 {
        return (vec![], 0, h, 1.0);
    }
    let (q, f) = pre_ebp_planes(rpd, None, true, true);
    let (mut q, mut f) = (q.unwrap(), f.unwrap());
    let params = ebp::hq_params(&mut q, gamma);
    drop(q);
    ebp::hq_apply(&mut f, &params, opts);
    let rows: Vec<Vec<f32>> = (0..h)
        .map(|y| {
            let mut row = Vec::with_capacity(3 * w);
            for x in 0..w {
                for c in 0..3 {
                    row.push(f.p[c][y * w + x]);
                }
            }
            row
        })
        .collect();
    (rows, w, h, params.gamma)
}

/// sRGB level of RPD 1550 (the 3.0 contrast pivot, 18 % grey): the Kodak CMM makes [1550; 3]
/// 120.0 / 118.4 / 117.9.
pub const CONTRAST_PIVOT_SRGB: f32 = 118.0;

/// Contrast slider (TLX units, -1000..1000) on a display-referred sRGB level 0..255, after EBP.
/// The DLL's own `ImaContrastOpT` is `110.08 * (v/110.08)^(1 + c/1000)`, which has no white anchor (white
/// 255 drops to 167 at -500, everything above 194 clips at +500). This keeps 0, the pivot and 255 fixed
/// and bends each side with the same exponent `k = 1 + c/1000`: below the pivot `p (v/p)^k`, above it the
/// mirror image from 255. Slope at the pivot is `k` on both sides. It is applied after EBP because
/// Gain & Offset re-stretches the histogram and absorbs about three quarters of an RPD-domain contrast.
pub fn contrast_curve(v: f32, c: i32) -> f32 {
    let k = (1.0 + c as f32 / 1000.0).max(0.05);
    let p = CONTRAST_PIVOT_SRGB;
    let v = v.clamp(0.0, 255.0);
    if v <= p { p * (v / p).powf(k) } else { 255.0 - (255.0 - p) * ((255.0 - v) / (255.0 - p)).powf(k) }
}

/// [`contrast_curve`] on a 16-bit render (`round(f * 257)` values); unchanged when `c == 0`.
pub fn apply_contrast(img: &mut Array3<u16>, c: i32) {
    if c == 0 {
        return;
    }
    let lut: Vec<u16> = (0..=65535u32).map(|v| (contrast_curve(v as f32 / 257.0, c) * 257.0 + 0.5).clamp(0.0, 65535.0) as u16).collect();
    img.as_slice_mut().expect("contiguous").par_iter_mut().for_each(|v| *v = lut[*v as usize]);
}

/// The decisions of the exact 8-bit chain (G&O gain, Gamma, noise level, Black Print mean) for an RPD
/// field, to be applied to another rendering of the same picture with [`render_hq_given`]: previews take
/// them from the full-resolution frame, because the estimators (above all Gamma's edge statistic) depend
/// on the grain, which a shrunk copy no longer has.
pub fn hq_decisions(rpd: &[Vec<f32>], gamma: Gamma) -> ebp::HqParams {
    let mut q = pre_ebp(rpd);
    ebp::hq_params_fast(&mut q, gamma)
}

/// [`hq_decisions`] of `base` shifted by `off` ([`pre_ebp_shifted`]): the decisions for a slider setting
/// from the frame's unshifted field, bit-identical to building the shifted field first.
pub fn hq_decisions_shifted(base: &[Vec<f32>], off: Option<[f32; 3]>, gamma: Gamma) -> ebp::HqParams {
    let mut q = match off {
        Some(o) => pre_ebp_shifted(base, o),
        None => pre_ebp(base),
    };
    ebp::hq_params_fast(&mut q, gamma)
}

/// [`render_hq`] with the decisions given instead of estimated ([`hq_decisions`]).
pub fn render_hq_given(rpd: &[Vec<f32>], params: &ebp::HqParams) -> Array3<u16> {
    render_hq_given_with(rpd, params, HqOptions::default())
}

/// [`render_hq_given`] with the HQ chain's options.
pub fn render_hq_given_with(rpd: &[Vec<f32>], params: &ebp::HqParams, opts: HqOptions) -> Array3<u16> {
    let h = rpd.len();
    let w = if h > 0 { rpd[0].len() / 3 } else { 0 };
    let mut out = Array3::<u16>::zeros((h, w, 3));
    if w == 0 {
        return out;
    }
    // the 8-bit planes are only for making decisions, which are given: the float pass alone
    let mut f = pre_ebp_planes(rpd, None, false, true).1.unwrap();
    ebp::hq_apply(&mut f, params, opts);
    out.axis_iter_mut(ndarray::Axis(0)).into_par_iter().enumerate().for_each(|(y, mut orow)| {
        for x in 0..w {
            for c in 0..3 {
                orow[(x, c)] = (f.p[c][y * w + x] * 257.0 + 0.5).clamp(0.0, 65535.0) as u16;
            }
        }
    });
    out
}

/// 16-bit output of [`render_hq_f32`] (`v * 257`, so 8-bit levels map to the same codes as [`render`]).
pub fn render_hq(rpd: &[Vec<f32>], gamma: Gamma) -> (Array3<u16>, f64) {
    render_hq_with(rpd, gamma, HqOptions::default())
}

/// [`render_hq`] with the HQ chain's options.
pub fn render_hq_with(rpd: &[Vec<f32>], gamma: Gamma, opts: HqOptions) -> (Array3<u16>, f64) {
    let h = rpd.len();
    let w = if h > 0 { rpd[0].len() / 3 } else { 0 };
    let mut out = Array3::<u16>::zeros((h, w, 3));
    if w == 0 {
        return (out, 1.0);
    }
    let (q, f) = pre_ebp_planes(rpd, None, true, true);
    let (mut q, mut f) = (q.unwrap(), f.unwrap());
    let params = ebp::hq_params(&mut q, gamma);
    drop(q);
    ebp::hq_apply(&mut f, &params, opts);
    out.axis_iter_mut(ndarray::Axis(0)).into_par_iter().enumerate().for_each(|(y, mut orow)| {
        for x in 0..w {
            for c in 0..3 {
                orow[(x, c)] = (f.p[c][y * w + x] * 257.0 + 0.5).clamp(0.0, 65535.0) as u16;
            }
        }
    });
    (out, params.gamma)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_curve_keeps_the_anchors() {
        for c in [-1000, -500, -250, 250, 500, 1000] {
            assert!(contrast_curve(0.0, c).abs() < 1e-4 && (contrast_curve(255.0, c) - 255.0).abs() < 1e-3, "{c}");
            assert!((contrast_curve(CONTRAST_PIVOT_SRGB, c) - CONTRAST_PIVOT_SRGB).abs() < 1e-3, "{c}");
            let mut last = -1.0;
            for v in 0..=255 {
                let o = contrast_curve(v as f32, c);
                assert!(o >= last, "monotonic {c} {v}");
                last = o;
            }
        }
        let (lo, hi) = (contrast_curve(40.0, 500), contrast_curve(200.0, 500));
        assert!(lo < 40.0 && hi > 200.0, "more contrast spreads");
        let (lo, hi) = (contrast_curve(40.0, -500), contrast_curve(200.0, -500));
        assert!(lo > 40.0 && hi < 200.0, "less contrast squeezes");
        let mut a = Array3::from_shape_fn((2, 2, 3), |(y, x, c)| (y * 20000 + x * 7000 + c * 100) as u16);
        let b = a.clone();
        apply_contrast(&mut a, 0);
        assert_eq!(a, b);
    }

    /// Colours the real `kodakcms.dll` evaluated (RPD, its u8 output, its 16-bit output): mid-tones, colours with
    /// one channel clipped to 0, and codes above 3000, where the input saturates.
    #[test]
    fn cmm_reproduces_the_real_dll() {
        const REAL: [([u16; 3], [u8; 3], [u16; 3]); 22] = [
            ([2058, 2245, 1507], [249, 226, 90], [64037, 58160, 23070]),
            ([458, 1015, 933], [1, 8, 10], [611, 2585, 2734]),
            ([1378, 1252, 2598], [74, 36, 181], [19064, 9340, 46566]),
            ([1277, 559, 675], [46, 4, 2], [11783, 1466, 611]),
            ([1360, 909, 971], [61, 19, 16], [15812, 4839, 4188]),
            ([2110, 3079, 1935], [247, 254, 223], [63538, 65180, 57346]),
            ([1364, 1592, 1447], [58, 116, 93], [14936, 29724, 23831]),
            ([1274, 366, 1266], [48, 3, 40], [12291, 1237, 10279]),
            ([1000, 699, 1256], [17, 5, 37], [4564, 1695, 9669]),
            ([2080, 2552, 1840], [245, 251, 204], [62867, 64414, 52476]),
            ([1604, 2247, 1566], [119, 209, 122], [30539, 53683, 31443]),
            ([1848, 1600, 2025], [205, 138, 217], [52607, 35390, 55692]),
            ([1103, 2534, 2989], [0, 178, 216], [0, 45814, 55602]),
            ([1018, 707, 3022], [30, 0, 151], [7966, 0, 38804]),
            ([1974, 3010, 616], [239, 190, 0], [61363, 48849, 0]),
            ([2819, 2634, 1075], [255, 202, 0], [65535, 52018, 0]),
            ([2009, 1862, 427], [237, 167, 0], [60863, 42971, 0]),
            ([2099, 1032, 1789], [203, 0, 156], [52211, 0, 39999]),
            ([289, 3011, 1842], [0, 157, 177], [0, 40478, 45491]),
            ([3078, 754, 2571], [207, 0, 180], [53093, 0, 46267]),
            ([3066, 2328, 423], [255, 190, 0], [65535, 48818, 0]),
            ([1705, 2609, 3013], [142, 240, 251], [36397, 61572, 64619]),
        ];
        for (x, b8, b16) in REAL {
            assert_eq!(cmm_u8(x), b8, "{x:?}");
            let f = cmm_float(x.map(f32::from));
            for c in 0..3 {
                // the DLL rounds the position on the curve to 16 bit, which is worth up to 0.094 levels where the
                // curve is steepest (all captured colours, `examples/psi24_tables.rs`)
                assert!((f[c] - b16[c] as f32 / 257.0).abs() < 0.1, "{x:?} ch {c}: {} vs {}", f[c], b16[c] as f32 / 257.0);
            }
        }
    }

    #[test]
    fn cmm_covers_the_whole_input_range() {
        assert_eq!(cmm_u8([4095; 3]), cmm_u8([3000; 3]));
        assert_eq!(cmm_u8([u16::MAX; 3]), cmm_u8([3000; 3]));
        assert_eq!(cmm_float([4095.0; 3]), cmm_float([3000.0; 3]));
        assert_eq!(cmm_u8([3000; 3]), [255, 255, 254], "the DLL's own white");
        assert!(cmm_u8([0; 3]).iter().all(|&v| v < 3));
        cmm_float([f32::NAN; 3]); // must not panic
    }

    #[test]
    fn hq_stays_close_to_the_8bit_path_and_has_no_banding() {
        // smooth gradient with some texture, wide enough to give the stages real work
        let (w, h) = (600usize, 300usize);
        let rpd: Vec<Vec<f32>> = (0..h)
            .map(|y| {
                (0..3 * w)
                    .map(|i| {
                        let (x, c) = (i / 3, i % 3);
                        let t = x as f32 / (w - 1) as f32;
                        let tex = (((x * 7 + y * 13 + c * 5) % 17) as f32 - 8.0) * 3.0;
                        (700.0 + (2900.0 - c as f32 * 150.0) * t + tex).clamp(0.0, 4095.0)
                    })
                    .collect()
            })
            .collect();
        let (a, ga) = render(&rpd, Gamma::Auto { cap: GAMMA_CAP });
        let (b, gb) = render_hq(&rpd, Gamma::Auto { cap: GAMMA_CAP });
        assert!((ga - gb).abs() < 1e-9);
        let (mut mae, mut bias) = (0f64, 0f64);
        for (p, q) in a.iter().zip(b.iter()) {
            let d = (*q as f64 - *p as f64) / 257.0;
            mae += d.abs();
            bias += d;
        }
        let n = a.len() as f64;
        assert!(mae / n < 1.6, "MAE {}", mae / n);
        assert!((bias / n).abs() < 1.2, "bias {}", bias / n);
        // a smooth row must have many more distinct 16-bit values than the 256 of the 8-bit path
        let mut d8: Vec<u16> = (0..w).map(|x| a[(150, x, 1)]).collect();
        let mut d16: Vec<u16> = (0..w).map(|x| b[(150, x, 1)]).collect();
        d8.sort();
        d8.dedup();
        d16.sort();
        d16.dedup();
        assert!(d16.len() > d8.len() + d8.len() / 2, "hq {} vs 8-bit {}", d16.len(), d8.len());
    }

    #[test]
    fn render_of_a_flat_field_is_flat_and_sized() {
        let rpd: Vec<Vec<f32>> = (0..30).map(|_| vec![1500.0f32; 3 * 40]).collect();
        let (o, g) = render(&rpd, Gamma::Fixed(1.0));
        assert_eq!(o.dim(), (30, 40, 3));
        assert!(g == 1.0);
        for c in 0..3 {
            assert!(o.indexed_iter().all(|((_, _, k), &v)| k != c || v == o[(0, 0, c)]), "channel {c} not flat");
        }
    }

    /// Deterministic synthetic RPD fields (fixed xorshift) that between them reach every branch of the stages:
    /// a narrow dark noisy field (knee, Gamma g2, noisy Noise Filter, Black Print), a bright high-contrast one
    /// with sharp edges (Gamma g1 edge statistic) and a smooth full-range one (stage 1 only, flat Noise Filter).
    fn synth(kind: usize) -> Vec<Vec<f32>> {
        let (w, h) = (128usize, 96usize);
        let mut s = 0x9E3779B9u32 ^ (kind as u32).wrapping_mul(0x85EBCA6B);
        let mut rnd = move || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            (s >> 8) as f32 / (1u32 << 24) as f32
        };
        (0..h)
            .map(|y| {
                (0..3 * w)
                    .map(|i| {
                        let (x, c) = (i / 3, i % 3);
                        let v = match kind {
                            0 => 500.0 + 700.0 * (x as f32 / w as f32) + (rnd() - 0.5) * 160.0 + c as f32 * 40.0,
                            1 => {
                                let blk = ((x / 16 + y / 16) % 2) as f32;
                                1500.0 + blk * 1400.0 + (rnd() - 0.5) * 40.0 - c as f32 * 60.0
                            }
                            _ => 300.0 + 2700.0 * ((x + y) as f32 / (w + h) as f32) + c as f32 * 30.0,
                        };
                        v.clamp(0.0, 4095.0)
                    })
                    .collect()
            })
            .collect()
    }

    fn fnv(v: impl Iterator<Item = u16>) -> u64 {
        v.fold(0xcbf29ce484222325u64, |h, x| (h ^ x as u64).wrapping_mul(0x100000001b3))
    }

    /// Guards refactors: the exact and HQ outputs of the synthetic fields, bit for bit. A deliberate change of
    /// the maths has to update these values (and say why). Last change: the DLL's own CMM grid and arithmetic
    /// instead of a 65^3 sampling of it, its rounding in EBP and
    /// the edges of its Noise Filter.
    #[test]
    fn golden_hashes_of_synthetic_fields() {
        const GOLDEN: [(u64, u64); 3] = [
            (0x3670ea04e6772354, 0xcfe502370339934d),
            (0xc858386a18a65dfe, 0x09c89c9784fff262),
            (0x9aeaec87c5a1947c, 0xd1a3426bb110cd7e),
        ];
        let mut got = vec![];
        for kind in 0..3 {
            let rpd = synth(kind);
            let (e, ge) = render(&rpd, Gamma::Auto { cap: 9.0 });
            let (q, gq) = render_hq(&rpd, Gamma::Auto { cap: 9.0 });
            assert_eq!(ge, gq);
            got.push((fnv(e.iter().copied()), fnv(q.iter().copied())));
            eprintln!("kind {kind}: gamma {ge:.4} exact {:016x} hq {:016x}", got[kind].0, got[kind].1);
        }
        assert_eq!(got, GOLDEN);
    }

    /// A fine ramp through many cells and across the point where red clips to 0 has no jumps: red climbs by up to
    /// ~5 levels per RPD code there, so a step of 0.005 codes moves it by ~0.025.
    #[test]
    fn cmm_float_is_continuous() {
        let at = |k: i32| cmm_float([800.0 + k as f32 * 0.005, 2309.7, 2400.3]);
        let (mut worst, mut clipped) = (0f32, false);
        for k in 1..=200_000 {
            let (a, b) = (at(k - 1), at(k));
            clipped |= a[0] == 0.0 && b[0] > 0.0;
            for c in 0..3 {
                worst = worst.max((b[c] - a[c]).abs());
            }
        }
        assert!(clipped, "the ramp crosses the clip edge");
        assert!(worst < 0.04, "step {worst}");
    }

    /// Rendering with the decisions of the same field is the plain render.
    #[test]
    fn render_with_given_decisions_equals_render_hq() {
        for kind in 0..3 {
            let rpd = synth(kind);
            let gm = Gamma::Auto { cap: GAMMA_CAP };
            let mut q = pre_ebp(&rpd);
            let d = ebp::hq_params(&mut q, gm);
            assert_eq!(render_hq_given(&rpd, &d), render_hq(&rpd, gm).0, "field {kind}");
        }
    }

    /// The preview's decisions skip the Noise Filter: gain, Gamma and the noise level are the exact ones,
    /// the Black Print mean within a few levels (it only bites on dark fields), and the render within two levels.
    #[test]
    fn fast_decisions_match_the_exact_ones() {
        let mut darkest = f64::MAX;
        for kind in 0..3 {
            let rpd = synth(kind);
            let gm = Gamma::Auto { cap: GAMMA_CAP };
            let mut q = pre_ebp(&rpd);
            let e = ebp::hq_params(&mut q, gm);
            let f = hq_decisions(&rpd, gm);
            darkest = darkest.min(e.bp_mean);
            assert_eq!(e.gain, f.gain, "field {kind}");
            assert_eq!((e.gamma, e.nv), (f.gamma, f.nv), "field {kind}");
            assert!((e.bp_mean - f.bp_mean).abs() < 3.0, "field {kind}: bp {} vs {}", e.bp_mean, f.bp_mean);
            let worst = render_hq_given(&rpd, &e).iter().zip(render_hq_given(&rpd, &f).iter()).map(|(&a, &b)| a.abs_diff(b)).max().unwrap();
            assert!(worst < 2 * 257, "field {kind}: render differs by {worst}");
        }
        // Black Print's thresholds stop clamping below a mean of ~100: one field must be that dark, or the
        // render check above never sees the mean.
        assert!(darkest < 100.0, "no dark field: darkest bp mean {darkest}");
    }

    #[test]
    fn fast_decisions_are_exact_on_a_frame_too_small_for_the_noise_filter() {
        let planes = || ebp::Planes { w: 2, h: 2, p: [vec![40 << 4, 90 << 4, 200 << 4, 10 << 4], vec![50 << 4, 80 << 4, 190 << 4, 20 << 4], vec![30 << 4, 100 << 4, 210 << 4, 5 << 4]] };
        let gm = Gamma::Auto { cap: GAMMA_CAP };
        let e = ebp::hq_params(&mut planes(), gm);
        let f = ebp::hq_params_fast(&mut planes(), gm);
        assert_eq!((e.gain, e.gamma, e.nv, e.bp_mean), (f.gain, f.gamma, f.nv, f.bp_mean));
        assert_eq!(f.nv, 0.0);
    }

    /// The synthetic fields keep reaching the branches they were made for.
    #[test]
    fn synthetic_fields_cover_the_stage_branches() {
        let mut pl = pre_ebp(&synth(0));
        assert!(ebp::gain_and_offset(&mut pl).knee.is_some(), "narrow field: knee");
        let mut pl = pre_ebp(&synth(2));
        assert!(ebp::gain_and_offset(&mut pl).knee.is_none(), "full-range field: stage 1 only");
        assert!(ebp::estimate_gamma(&pl).gamma > 1.0, "bright field: g1");
        let mut pl = pre_ebp(&synth(0));
        ebp::gain_and_offset(&mut pl);
        assert!(ebp::estimate_gamma(&pl).gamma < 1.0, "dark field: g2");
    }
}
