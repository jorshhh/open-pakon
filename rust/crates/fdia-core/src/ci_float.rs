//! float_render.colour_intensity_float on one band (render16's colour intensity). Python is the reference.
//!
//! Python gets float32 `res` and widens it to float64 (`flat`). Then, per pixel:
//!   aza = FloatCube(AZA).apply(p)   p clipped to 0..1023 in f64, cast to f32; the cube gives f32 on 0..255 (cube_float::Cube)
//!   term = (aza - 128.0) * dsat     f32: numpy 2 keeps float32 for an array times a Python float, so dsat is rounded to f32
//!   out = clip(p + term, 0, 255)    p + term is f64 (f32 widened), clip in f64, then the store to float32 rounds
//! dsat = float(e2) * 0.5, halved again when negative; Python computes it and hands it over as f64.
//! Pointwise, so the band size does not change the bytes; Python still bands it as before.

use crate::cube_float::Cube;

/// x: n*3 float32 values (the 8-bit scale, one band), aza: the AZA cube on 0..255. Returns n*3 float32.
pub fn apply(x: &[u8], aza: &Cube, dsat: f64) -> Result<Vec<u8>, String> {
    if !x.len().is_multiple_of(12) { return Err("ci_float: x must be n*3 f32".into()); }
    let d = dsat as f32;                                                   // numpy: the Python float becomes float32
    let mut out = Vec::with_capacity(x.len());
    for c in x.as_chunks::<12>().0.iter() {
        let mut p = [0f64; 3];
        for ch in 0..3 {
            p[ch] = f32::from_le_bytes([c[ch * 4], c[ch * 4 + 1], c[ch * 4 + 2], c[ch * 4 + 3]]) as f64;
        }
        let q = [p[0].clamp(0.0, 1023.0) as f32, p[1].clamp(0.0, 1023.0) as f32, p[2].clamp(0.0, 1023.0) as f32];
        let a = aza.px(q);
        for ch in 0..3 {
            let term = (a[ch] - 128.0f32) * d;                             // f32 (aza f32 - 128.0, then * dsat)
            let v = (p[ch] + term as f64).clamp(0.0, 255.0);               // f64 add and clip, then the float32 store
            out.extend_from_slice(&(v as f32).to_le_bytes());
        }
    }
    Ok(out)
}
