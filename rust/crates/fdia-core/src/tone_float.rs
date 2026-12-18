//! engine._tone_float: render16's Hard/Soft gradation on float32 10-bit codes. Python is the reference.
//!
//! numpy 2 keeps float32 for `40 * x[:, 0] + 48 * x[:, 1] + 40 * x[:, 2]` and for `/ 128.0`, so Y is computed in
//! f32, left to right, each product rounded (Rust does not fuse). Y is then widened to f64 for lut_interp (float_misc,
//! the same code as lut_float), divided by 4 in f64, cast to f32, added to x in f32, and clipped to 0..1023 in f32.

use crate::float_misc;

/// x: n*3 f32 codes; l: the 1024 f64 table (tone_lut as float64). Returns n*3 f32.
pub fn tone_float_codes(x: &[f32], l: &[f64]) -> Result<Vec<f32>, String> {
    if !x.len().is_multiple_of(3) { return Err("tone_float: x must be n*3".into()); }
    if l.len() != 1024 { return Err(format!("tone_float: L must have 1024 entries, got {}", l.len())); }
    let mut ybytes = Vec::with_capacity(x.len() / 3 * 8);
    for px in x.as_chunks::<3>().0.iter() {
        let y: f32 = (40.0 * px[0] + 48.0 * px[1] + 40.0 * px[2]) / 128.0;
        ybytes.extend_from_slice(&(y as f64).to_le_bytes());
    }
    let lbytes: Vec<u8> = l.iter().flat_map(|v| v.to_le_bytes()).collect();
    let corr = float_misc::lut_interp(&lbytes, &ybytes)?;
    let mut out = Vec::with_capacity(x.len());
    for (px, c) in x.as_chunks::<3>().0.iter().zip(corr.as_chunks::<8>().0.iter()) {       // one correction per pixel, added to each channel
        let v = f64::from_le_bytes(*c);
        let add = (v / 4.0) as f32;
        for &xc in px { out.push((xc + add).clamp(0.0, 1023.0)); }
    }
    Ok(out)
}

/// tone_float_codes on little-endian bytes in and out: x is n*3 f32, l is 1024 f64; returns n*3 f32.
pub fn tone_float(x: &[u8], l: &[u8]) -> Result<Vec<u8>, String> {
    if !x.len().is_multiple_of(12) { return Err("tone_float: x must be n*3 f32".into()); }
    if l.len() != 8192 { return Err("tone_float: L must be 1024 f64".into()); }
    let xs: Vec<f32> = x.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let ls: Vec<f64> = l.as_chunks::<8>().0.iter().map(|c| f64::from_le_bytes(*c)).collect();
    Ok(tone_float_codes(&xs, &ls)?.into_iter().flat_map(f32::to_le_bytes).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zero_table_adds_nothing() {
        let l = vec![0f64; 1024];
        let x = [0.0f32, 0.5, 1023.0, 1023.0, 1022.75, 3.25];
        assert_eq!(tone_float_codes(&x, &l).unwrap(), x.to_vec());
    }
    #[test]
    fn clips_to_range() {
        let mut l = vec![0f64; 1024];
        l[1023] = 4000.0;   // +1000 per pixel at Y = 1023 (1023 * 128 / 128)
        assert_eq!(tone_float_codes(&[1023.0, 1023.0, 1023.0], &l).unwrap(), vec![1023.0, 1023.0, 1023.0]);
        l[0] = -4000.0;
        assert_eq!(tone_float_codes(&[0.0, 0.0, 0.0], &l).unwrap(), vec![0.0, 0.0, 0.0]);
        assert!(tone_float_codes(&[0.0, 0.0, 0.0], &vec![0f64; 1023]).is_err());
    }
}
