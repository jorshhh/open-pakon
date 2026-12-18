//! Port of fdia/chain/sharpness_np.py `sharpness_ymix_float` (the float twin of `sharpness_ymix`, which sharp.rs ports).
//! Python is the reference: keep this in step with it.
//!
//! Float32 codes in (0..1023, not necessarily integers), float32 out. Everything inside is float64, as in Python
//! (`src10.astype(np.float64)`); the output is rounded to f32 once, at the end (numpy's `astype(np.float32)` or the
//! band assignment into a float32 array, both round to nearest even).
//!
//! What the float version does instead of the integer one (each line is one step of sharp.rs):
//! - `_lpf9`: `>> 8` becomes `/ 256.0` (exact, no floor), vertical then horizontal as before.
//! - `_lpf3`: vertical `>> 4` becomes `/ 16.0`; the horizontal pass is unshifted as before.
//! - `y_hp9`, `y_hp3`: `>> 2` becomes `* 0.25` (exact).
//! - the orientation classifier (`_classify_5x5`) is still integer, fed `rint(hp9)` (round half to even) as int32.
//!   This is the only rounding left, and it only selects the orientation; the edge sums below use the unrounded hp9.
//! - `e_dir`: the integer `& 0xFFFF` mask is gone; `e_tex` is the same sum of |y_hp9| without a mask.
//! - table lookups `th_c[l9 >> 2]`, `th_y[l9 >> 2]`, `ym_fin[i5]`, `ym_med[i5]`, `g_fin[i6]`, `g_med[i6]` become
//!   `float_render.lut_interp` (linear, clamped) at `l9 / 4.0`, `i5` and `i6` (float_misc::Lut, the same code as
//!   lut_float).
//! - `fine`: `(g * (x >> 6)) >> 4` becomes `(lut(g_fin) / 16.0) * (x / 64.0)`; `med`: `(g * (x >> 6)) >> 6` becomes
//!   `(lut(g_med) / 64.0) * (x / 64.0)`.
//! - the clips to 0..511 (`i5`, `i6`) and to clip_lo..clip_hi (`fine`) and 0..1023 (output) stay, on floats; the
//!   integer result is not truncated anywhere.
//! - the output is float64 inside, rounded to float32 once at the end (no `as u16`).
//!
//! No summation over an axis and no matmul: the sums in the edge energy are the sequential `+=` over the 10 taps, as in
//! Python. numpy elementwise arithmetic does not fuse, and neither does Rust, so each product and sum below rounds as
//! written. The row bands are the same as sharp.rs (BAND_HALO = 16 in Python); the caller gives this function one band.

use crate::float_misc::Lut;
use crate::sharp::{classify, Plane};

fn get_i16(p: &[u8], off: usize) -> f64 {
    i16::from_le_bytes([p[off], p[off + 1]]) as f64
}

/// numpy's np.maximum on two non-NaN floats: the first unless it is smaller.
fn np_max(a: f64, b: f64) -> f64 {
    if a >= b { a } else { b }
}

/// np.clip(x, lo, hi) on a non-NaN float: minimum(maximum(x, lo), hi).
fn clip(x: f64, lo: f64, hi: f64) -> f64 {
    let t = if x < lo { lo } else { x };
    if t > hi { hi } else { t }
}

/// `_lpf9_f`: 9-tap separable symmetric LPF on one plane (h*w, row-major), weights w = (w0..w4), each pass / 256.0.
fn lpf9_f(x: &[f64], h: usize, w: usize, wt: [f64; 5]) -> Vec<f64> {
    let at = |r: usize, c: usize| x[r * w + c];
    let mut v = x.to_vec();
    if h > 8 {
        for r in 4..h - 4 {
            for c in 0..w {
                v[r * w + c] = (at(r, c) * wt[0]
                    + (at(r - 1, c) + at(r + 1, c)) * wt[1]
                    + (at(r - 2, c) + at(r + 2, c)) * wt[2]
                    + (at(r - 3, c) + at(r + 3, c)) * wt[3]
                    + (at(r - 4, c) + at(r + 4, c)) * wt[4])
                    / 256.0;
            }
        }
    }
    let mut out = v.clone();
    if w > 8 && h > 4 {
        let s = |r: usize, c: usize| v[r * w + c];
        for r in 2..h - 2 {
            for c in 4..w - 4 {
                out[r * w + c] = (s(r, c) * wt[0]
                    + (s(r, c - 1) + s(r, c + 1)) * wt[1]
                    + (s(r, c - 2) + s(r, c + 2)) * wt[2]
                    + (s(r, c - 3) + s(r, c + 3)) * wt[3]
                    + (s(r, c - 4) + s(r, c + 4)) * wt[4])
                    / 256.0;
            }
        }
    }
    out
}

/// `_lpf3_f`: 3-tap separable LPF on one plane; horizontal unshifted, vertical / 16.0.
fn lpf3_f(ch: &[f64], h: usize, w: usize, w0: f64, w1: f64) -> Vec<f64> {
    let at = |r: usize, c: usize| ch[r * w + c];
    let mut hh = ch.to_vec();
    if w > 8 {
        for r in 0..h {
            for c in 4..w - 4 {
                hh[r * w + c] = w0 * at(r, c) + w1 * (at(r, c - 1) + at(r, c + 1));
            }
        }
    }
    let mut v = hh.clone();
    if h > 2 && w > 8 {
        let hz = |r: usize, c: usize| hh[r * w + c];
        for r in 1..h - 1 {
            for c in 4..w - 4 {
                v[r * w + c] = (w0 * hz(r, c) + w1 * (hz(r - 1, c) + hz(r + 1, c))) / 16.0;
            }
        }
    }
    v
}

/// `sharpness_ymix_float` for one band: `src` is h*w*3 f32 codes (row-major, interleaved RGB), `level` the operator
/// level. Returns h*w*3 f32. Images of 12 rows or columns or fewer are returned as they are (as Python does).
pub fn ymix_float(src: &[f32], h: usize, w: usize, level: i64, t: crate::sharp::Tables) -> Result<Vec<f32>, String> {
    if src.len() != h * w * 3 {
        return Err(format!("ValueError: cannot reshape array of size {} into shape ({h},{w},3)", src.len()));
    }
    let n = h * w;
    let mut orig: Vec<Vec<f64>> = (0..3).map(|c| (0..n).map(|i| src[i * 3 + c] as f64).collect()).collect();
    if h <= 12 || w <= 12 {
        return Ok(src.to_vec());
    }
    let p = crate::sharp::param_for(level, t)?;
    let w9 = [0, 1, 2, 3, 4].map(|i| get_i16(&p, 0x26b8 + 2 * i));
    let q_lut = &p[0..0x800];
    let dir_lut = &p[0x7ff..0x7ff + 55 * 55];
    let raw = |j: usize, o: usize, k: usize| p[0x13d0 + j * 80 + o * 10 + k] as i8 as isize - 4;
    let (w3_0, w3_1) = (get_i16(&p, 0x26ce), get_i16(&p, 0x26d0));
    let (clip_lo, clip_hi) = (get_i16(&p, 0x26d8), get_i16(&p, 0x26da));
    let u8_tab = |off: usize| -> Vec<f64> { p[off..off + 512].iter().map(|&b| b as f64).collect() };
    let i16_tab = |off: usize| -> Result<Lut, String> { Lut::new((0..256).map(|i| get_i16(&p, off + 2 * i)).collect()) };

    let lp9: Vec<Vec<f64>> = orig.iter().map(|x| lpf9_f(x, h, w, w9)).collect();
    let lp3: Vec<Vec<f64>> = orig.iter().map(|x| lpf3_f(x, h, w, w3_0, w3_1)).collect();
    let hp9: Vec<Vec<f64>> = (0..3).map(|c| (0..n).map(|i| orig[c][i] - lp9[c][i]).collect()).collect();
    let hp3: Vec<Vec<f64>> = (0..3).map(|c| (0..n).map(|i| orig[c][i] - lp3[c][i]).collect()).collect();
    // y_hp = (R + 2*G + B) * 0.25, in float: the integer `>> 2`
    let lum = |q: &[Vec<f64>]| -> Vec<f64> { (0..n).map(|i| (q[0][i] + 2.0 * q[1][i] + q[2][i]) * 0.25).collect() };
    let y9 = lum(&hp9);
    let y3 = lum(&hp3);

    let ym_med = Lut::new(u8_tab(0x21b0))?;
    let ym_fin = Lut::new(u8_tab(0x23b0))?;
    let th_y = i16_tab(0x2cdc)?;
    let dx_y = |k: usize| raw(4, 0, k);
    let dy_y = |k: usize| raw(5, 0, k);

    for c in 0..3 {
        // orientation: the integer classifier on rint(hp9), round half to even
        let plane = Plane { h, w, d: hp9[c].iter().map(|v| v.round_ties_even() as i32).collect() };
        let ori = classify(&plane, q_lut, dir_lut);
        let th_c = i16_tab(0x26dc + c * 0x200)?;
        let g_med = Lut::new(u8_tab(0x15b0 + c * 0x200))?;
        let g_fin = Lut::new(u8_tab(0x1bb0 + c * 0x200))?;
        let hc = &hp9[c];
        for r in 4..h - 4 {
            for col in 4..w - 4 {
                let i = r * w + col;
                let o = ori[i] as usize;
                let (mut ap, mut an, mut et) = (0.0f64, 0.0f64, 0.0f64);
                for k in 0..10 {
                    let at = |jr: usize, jc: usize, oo: usize| {
                        ((r as isize + raw(jr, oo, k)) as usize) * w + (col as isize + raw(jc, oo, k)) as usize
                    };
                    ap += hc[at(1, 0, o)];
                    an += hc[at(3, 2, o)];
                    let ty = ((r as isize + dy_y(k)) as usize) * w + (col as isize + dx_y(k)) as usize;
                    et += y9[ty].abs();
                }
                let e_dir = (ap - an).abs();
                let l9 = lp9[c][i];
                let or_ = orig[c][i];
                let h3 = hp3[c][i];
                let q = l9 / 4.0;
                let i5 = clip(e_dir - th_c.at(q), 0.0, 511.0);
                let i6 = clip(np_max(et - th_y.at(q), i5), 0.0, 511.0);
                let wf = ym_fin.at(i5);
                let wm = ym_med.at(i5);
                let (yh9, yh3) = (y9[i], y3[i]);
                let fine = clip(g_fin.at(i6) / 16.0 * ((yh3 * (64.0 - wf) + wf * h3) / 64.0), clip_lo, clip_hi);
                let med = g_med.at(i6) / 64.0 * (((yh9 - yh3) * (64.0 - wm) + wm * ((or_ - h3) - l9)) / 64.0);
                orig[c][i] = clip(l9 + h3 + med + fine, 0.0, 1023.0);
            }
        }
    }
    // `orig` now holds the output planes (the borders kept their input values, as Python's out = orig.copy())
    let mut res = vec![0f32; n * 3];
    for i in 0..n {
        for c in 0..3 {
            res[i * 3 + c] = orig[c][i] as f32;
        }
    }
    Ok(res)
}

/// ymix_float on little-endian f32 bytes: h*w*3 f32 in, the same layout out. One band, as Python's sharpness_ymix_float.
pub fn ymix_float_le(src: &[u8], h: i64, w: i64, level: i64, t: crate::sharp::Tables) -> Result<Vec<u8>, String> {
    if !src.len().is_multiple_of(4) {
        return Err("sharp_float: src must be f32".into());
    }
    let xs: Vec<f32> = src.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let out = ymix_float(&xs, h as usize, w as usize, level, t)?;
    Ok(out.iter().flat_map(|v| v.to_le_bytes()).collect())
}
