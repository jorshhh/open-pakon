//! float_render.finish_float on one band: STDTONE per channel (lut_interp, f64), the optional chroma matrix
//! (`t @ chroma.T` through chain_float::matmul, Accelerate's rounding, so call it on the same bands as Python's
//! run_chunks), clip to 0..1023, then COLOR3D and the output cube (cube_float). Python is the reference.
//! STDTONE is smoothed in Python (smooth_tabs) before it is handed over; this stage takes the table as given.

use crate::chain_float::{diffs, lut, matmul};
use crate::cube_float::Cube;

pub struct Finish {
    /// STDTONE, 1024 f64 entries per channel (already smoothed when smooth_tabs is on).
    pub st: [Vec<f64>; 3],
    /// chroma matrix, row-major 3x3 (chroma[j][k] at j*3+k), or None.
    pub cm: Option<[f64; 9]>,
    pub c3d: Cube,
    pub out: Cube,
}

/// x: n*3 float32 10-bit values, one band. Returns n*3 float32 on the 8-bit scale.
pub fn apply_f32(x: &[f32], st: &[Vec<f64>; 3], cm: Option<&[f64; 9]>, c3d: &Cube, out: &Cube) -> Result<Vec<f32>, String> {
    if !x.len().is_multiple_of(3) { return Err("finish_float: x must be n*3 f32".into()); }
    if st.iter().any(|t| t.len() != 1024) { return Err("finish_float: STDTONE must be 3x1024 f64".into()); }
    let d: Vec<Vec<f64>> = st.iter().map(|t| diffs(t)).collect();
    let mut t: Vec<f64> = Vec::with_capacity(x.len());
    for c in x.as_chunks::<3>().0.iter() {
        for ch in 0..3 {
            t.push(lut(&st[ch], &d[ch], c[ch] as f64));
        }
    }
    if let Some(m) = cm { matmul(&mut t, m); }
    for v in t.iter_mut() { *v = v.clamp(0.0, 1023.0); }                  // np.clip(..., 0, 1023), then the cube's f32 cast
    let mut res = Vec::with_capacity(x.len());
    for q in t.as_chunks::<3>().0.iter() {
        let a = c3d.px([q[0] as f32, q[1] as f32, q[2] as f32]);
        let b = out.px([a[0].clamp(0.0, 1023.0), a[1].clamp(0.0, 1023.0), a[2].clamp(0.0, 1023.0)]);
        res.extend_from_slice(&b);
    }
    Ok(res)
}

/// x: n*3 float32 10-bit values, one band. Returns n*3 float32 on the 8-bit scale.
pub fn apply(x: &[u8], p: &Finish) -> Result<Vec<u8>, String> {
    if !x.len().is_multiple_of(12) { return Err("finish_float: x must be n*3 f32".into()); }
    let xf: Vec<f32> = x.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let res = apply_f32(&xf, &p.st, p.cm.as_ref(), &p.c3d, &p.out)?;
    Ok(res.iter().flat_map(|v| v.to_le_bytes()).collect())
}
