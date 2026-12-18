//! float_render.hypertone_float (render16's HYPER_TONE on a float32 image), copied exactly.
//! Python parses the unit block (weights, n, the two filters, TB) and builds the TA table (smoothed or not);
//! this does the rest: luma, the two blurs (float_misc::iir_axis0_f32), d, the sign term, Z, TA/4, add, clip.
//!
//! Numpy facts this copies (numpy 2.5, checked in the session):
//! - np.sign(+0.0) and np.sign(-0.0) are both +0.0, so the sign is taken by comparison (f64::signum(-0.0) is -1);
//! - sign * lut at d = 0 gives -0.0 when the table entry is negative; the sum with Y1 then gives the same bits;
//! - np.clip keeps -0.0 (maximum(-0.0, 0) is -0.0), so the clips here do too;
//! - the integer weights of the unit block meet a float32 array as float32 (NEP 50), so they are cast to f32 first.

use crate::float_misc::{f32s, f64s, iir_axis0_f32, Lut};

pub struct Params {
    pub w: [i32; 3],
    pub n: usize,
    pub f1: (i32, i32),
    pub f2: (i32, i32),
    pub tb: Vec<f64>,
}

/// np.clip(v, 0, hi) for f32 or f64 values, in numpy's order: maximum with lo, then minimum with hi.
fn clip32(v: f32, hi: f32) -> f32 { let v = if v < 0.0 { 0.0 } else { v }; if v > hi { hi } else { v } }
fn clip64(v: f64, hi: f64) -> f64 { let v = if v < 0.0 { 0.0 } else { v }; if v > hi { hi } else { v } }

/// (h, w) -> (w, h)
fn transpose(src: &[f32], rows: usize, cols: usize) -> Vec<f32> {
    let mut t = vec![0f32; src.len()];
    for r in 0..rows { for c in 0..cols { t[c * rows + r] = src[r * cols + c]; } }
    t
}

/// _iir_axis0 on a (rows, cols) array: replicate the last row n times at the end, then the filter; keeps the rows.
fn iir_axis0(x: &[f32], rows: usize, cols: usize, n: usize, p: f32, init_s: f32, g: f32) -> Result<Vec<f32>, String> {
    let mut ext = Vec::with_capacity((rows + n) * cols);
    ext.extend_from_slice(x);
    for _ in 0..n { ext.extend_from_slice(&x[(rows - 1) * cols..rows * cols]); }
    iir_axis0_f32(&ext, rows + n, cols, rows, p, init_s, g)
}

/// _blur_float(Y, n, a, init): a = 0 is the identity. p = a/128, g = 1 - p and init_s = init/128 are Python floats,
/// which the float32 ufuncs cast to f32; the first pass runs along the rows (x), the second along the columns (y).
fn blur(y: &[f32], h: usize, w: usize, n: usize, filt: (i32, i32)) -> Result<Vec<f32>, String> {
    let (a, init) = filt;
    if a == 0 { return Ok(y.to_vec()); }
    let p64 = a as f64 / 128.0;
    let (p, g, init_s) = (p64 as f32, (1.0 - p64) as f32, (init as f64 / 128.0) as f32);
    let yt = transpose(y, h, w);                                  // (w, h): axis 0 is x
    let zt = iir_axis0(&yt, w, h, n, p, init_s, g)?;               // (w, h)
    let z = transpose(&zt, w, h);                                  // (h, w) again
    iir_axis0(&z, h, w, n, p, init_s, g)
}

/// x: h*w*3 float32 10-bit image (row-major, RGB). Returns h*w*3 float32, clipped to 0..1023.
pub fn hypertone_float(x: &[f32], h: usize, w: usize, p: &Params, ta: &[f64]) -> Result<Vec<f32>, String> {
    if h == 0 || w == 0 || x.len() != h * w * 3 { return Err("hypertone_float: bad image size".into()); }
    if p.tb.is_empty() || ta.is_empty() { return Err("hypertone_float: empty table".into()); }
    let n = h * w;
    let wf = [p.w[0] as f32, p.w[1] as f32, p.w[2] as f32];
    // Y = (w0*r + w1*g + w2*b) / 128, float32 throughout (numpy's left-to-right order)
    let y: Vec<f32> = (0..n).map(|i| (wf[0] * x[3 * i] + wf[1] * x[3 * i + 1] + wf[2] * x[3 * i + 2]) / 128.0).collect();
    let y1 = blur(&y, h, w, p.n, p.f1)?;
    let y2 = blur(&y, h, w, p.n, p.f2)?;
    let tb = Lut::new(p.tb.clone())?;
    let ta_l = Lut::new(ta.to_vec())?;
    let mut corr = Vec::with_capacity(n);
    for i in 0..n {
        let d = y1[i] - y2[i];                                    // float32
        let sg = if d > 0.0 { 1.0f64 } else if d < 0.0 { -1.0 } else { 0.0 };   // np.sign: +0.0 at both zeros
        let m = d.abs().min(511.0);                               // np.minimum(np.abs(d), 511.0), float32
        let t = sg * tb.at(m as f64);                             // float32 sign promoted to f64, times the f64 lut
        let z = clip64(y1[i] as f64 - t, 1023.0);                 // float32 promoted to f64; np.clip(., 0, 1023)
        corr.push((ta_l.at(z) / 4.0) as f32);                     // lut_interp(ta, Z) / 4.0, then astype(float32)
    }
    let mut out = Vec::with_capacity(n * 3);
    for i in 0..n {
        for c in 0..3 { out.push(clip32(x[3 * i + c] + corr[i], 1023.0)); }   // x10 + corr, float32, np.clip(., 0, 1023)
    }
    Ok(out)
}

/// Little-endian byte wrapper for the Python side: x f32 bytes, weights, n, the two filters, TB and TA as f64 bytes.
pub fn hypertone_float_le(x: &[u8], h: usize, w: usize, wts: [i32; 3], n: usize, f1: (i32, i32), f2: (i32, i32), tb: &[u8], ta: &[u8]) -> Result<Vec<u8>, String> {
    let p = Params { w: wts, n, f1, f2, tb: f64s(tb) };
    let out = hypertone_float(&f32s(x), h, w, &p, &f64s(ta))?;
    Ok(out.iter().flat_map(|v| v.to_le_bytes()).collect())
}
