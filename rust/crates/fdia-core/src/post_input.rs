//! fast.post_input (one band): NegaInput.prf on 12-bit codes, copied exactly. Python is the reference.
//!
//! Python: m = clip((x @ K.T + 4096) >> 13, 0, 4095) in int64, then _coef(m, 0.0, gain):
//! clip(floor(gain * m + 0.0 + 0.5), 0, 4095). The matrix is integer, so it has no rounding to match;
//! the gain step is plain float64 with Python's evaluation order. Pointwise, so any band split gives
//! the same result. K is the int64 matrix from fast.input_matrix_K, row-major: out[c] = sum_j x[j] * K[c][j].

/// x: n*3 u16 codes (row-major, RGB), k: 9 integers row-major, gain: per channel. Returns n*3 u16.
pub fn post_input(x: &[u16], k: &[i64; 9], gain: [f64; 3]) -> Result<Vec<u16>, String> {
    if !x.len().is_multiple_of(3) { return Err(format!("post_input: x must be n*3, got {} values", x.len())); }
    let mut out = Vec::with_capacity(x.len());
    for px in x.as_chunks::<3>().0.iter() {
        for c in 0..3 {
            let s = (px[0] as i64) * k[c * 3] + (px[1] as i64) * k[c * 3 + 1] + (px[2] as i64) * k[c * 3 + 2];
            let m = ((s + 4096) >> 13).clamp(0, 4095);
            let v = ((gain[c] * (m as f64)) + 0.0) + 0.5;
            out.push(v.floor().clamp(0.0, 4095.0) as u16);
        }
    }
    Ok(out)
}

/// post_input on little-endian bytes: x = n*3 u16, k = 9 i64, gain = 3 f64. Returns n*3 u16 LE.
pub fn post_input_bytes(x: &[u8], k: &[u8], gain: &[u8]) -> Result<Vec<u8>, String> {
    if !x.len().is_multiple_of(6) { return Err("post_input: x must be n*3 u16".into()); }
    if k.len() != 72 { return Err("post_input: k must be 9 i64".into()); }
    if gain.len() != 24 { return Err("post_input: gain must be 3 f64".into()); }
    let xs: Vec<u16> = x.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let mut kk = [0i64; 9];
    for (i, c) in k.as_chunks::<8>().0.iter().enumerate() {
        let mut b = [0u8; 8]; b.copy_from_slice(c); kk[i] = i64::from_le_bytes(b);
    }
    let mut g = [0f64; 3];
    for (i, c) in gain.as_chunks::<8>().0.iter().enumerate() {
        let mut b = [0u8; 8]; b.copy_from_slice(c); g[i] = f64::from_le_bytes(b);
    }
    Ok(post_input(&xs, &kk, g)?.into_iter().flat_map(u16::to_le_bytes).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_matrix_unit_gain_passes_codes() {
        // K = 8192 * I: (x*8192 + 4096) >> 13 == x
        let k = [8192, 0, 0, 0, 8192, 0, 0, 0, 8192];
        let x: Vec<u16> = vec![0, 1, 4095, 2048, 7, 4094];
        assert_eq!(post_input(&x, &k, [1.0; 3]).unwrap(), x);
    }
    #[test]
    fn half_gain_ties_round_up() {
        // m = 3 with gain 0.5: 1.5 + 0.5 = 2.0 -> 2
        let k = [8192, 0, 0, 0, 8192, 0, 0, 0, 8192];
        assert_eq!(post_input(&[3, 3, 3], &k, [0.5; 3]).unwrap(), vec![2, 2, 2]);
    }
    #[test]
    fn size_mismatch_is_an_error() {
        assert!(post_input(&[1, 2], &[0; 9], [1.0; 3]).is_err());
    }
}
