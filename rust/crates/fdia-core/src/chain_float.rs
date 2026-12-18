//! float_render.post_input_float and chain_float (one band each). Python is the reference.
//!
//! numpy's (n,3) @ (3,3) float64 goes to Accelerate on this Mac. Its result per row is
//! fma(x2, m2, fma(x1, m1, x0*m0)), except that when n is odd the last row is the plain
//! (x0*m0 + x1*m1) + x2*m2. `matmul` copies that; tests/test_rust_parity.py checks it.

fn f32s(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}
fn f64s(b: &[u8]) -> Vec<f64> {
    b.as_chunks::<8>().0.iter().map(|c| f64::from_le_bytes(*c)).collect()
}
fn clip(v: f64, lo: f64, hi: f64) -> f64 { v.max(lo).min(hi) }

/// rows of v (n*3) times m^T (m row-major 3x3), in place, with Accelerate's rounding.
pub(crate) fn matmul(v: &mut [f64], m: &[f64; 9]) {
    let n = v.len() / 3;
    for r in 0..n {
        let x = [v[r * 3], v[r * 3 + 1], v[r * 3 + 2]];
        let plain = n % 2 == 1 && r == n - 1;
        for j in 0..3 {
            let (a, b, c) = (m[j * 3], m[j * 3 + 1], m[j * 3 + 2]);
            v[r * 3 + j] = if plain { (x[0] * a + x[1] * b) + x[2] * c } else { x[2].mul_add(c, x[1].mul_add(b, x[0] * a)) };
        }
    }
}

/// lut_interp on one value (float_misc.rs has the array version): table t, its diff d (0 appended).
pub(crate) fn lut(t: &[f64], d: &[f64], v: f64) -> f64 {
    let hi = t.len() as f64 - 1.0;
    let v = if v < 0.0 { 0.0 } else if v > hi { hi } else { v };
    let i = v as usize;
    d[i] * (v - i as f64) + t[i]
}
pub(crate) fn diffs(t: &[f64]) -> Vec<f64> {
    let mut d: Vec<f64> = t.windows(2).map(|w| w[1] - w[0]).collect();
    d.push(0.0);
    d
}
fn mat9(b: &[u8]) -> Result<[f64; 9], String> {
    f64s(b).try_into().map_err(|_| "matrix must be 9 f64".to_string())
}

/// post_input_float band (typed f32): x n*3 f32 -> f32( clip(clip(x @ K^T, 0, 4095) * gain, 0, 4095) ).
pub fn post_input_f32(x: &[f32], k: &[f64; 9], gain: [f64; 3]) -> Result<Vec<f32>, String> {
    if !x.len().is_multiple_of(3) { return Err("x must be n*3 f32".into()); }
    let mut v: Vec<f64> = x.iter().map(|&val| val as f64).collect();
    matmul(&mut v, k);
    Ok(v.iter().enumerate().map(|(i, &m)| clip(clip(m, 0.0, 4095.0) * gain[i % 3], 0.0, 4095.0) as f32).collect())
}

/// post_input_float band: x n*3 f32 -> f32( clip(clip(x @ K^T, 0, 4095) * gain, 0, 4095) ).
pub fn post_input(x: &[u8], k: &[u8], gain: [f64; 3]) -> Result<Vec<u8>, String> {
    if !x.len().is_multiple_of(12) { return Err("x must be n*3 f32".into()); }
    let k = mat9(k)?;
    let xf = f32s(x);
    let out = post_input_f32(&xf, &k, gain)?;
    Ok(out.iter().flat_map(|v| v.to_le_bytes()).collect())
}

pub struct Chain {
    pub a: Vec<Vec<f64>>,
    pub b: Vec<Vec<f64>>,
    pub mid: Option<[f64; 3]>,
    pub x23: f64,
    pub fe: Option<([f64; 9], [f64; 3])>,
    pub m: Option<[f64; 9]>,
}

/// chain_float band (typed f32): x n*3 f32 (post-NegaInput codes) -> n*3 f32 10-bit image.
pub fn chain_f32(x: &[f32], p: &Chain) -> Result<Vec<f32>, String> {
    if !x.len().is_multiple_of(3) || p.a.len() != 3 || p.b.len() != 3 { return Err("bad input sizes".into()); }
    let da: Vec<Vec<f64>> = p.a.iter().map(|t| diffs(t)).collect();
    let db: Vec<Vec<f64>> = p.b.iter().map(|t| diffs(t)).collect();
    let mut v: Vec<f64> = x.iter().map(|&val| val as f64).collect();
    if let Some(mid) = p.mid {
        for (i, e) in v.iter_mut().enumerate() { let c = mid[i % 3]; *e = clip(c + p.x23 * (*e - c), 0.0, 4095.0); }
    }
    if let Some((fm, fg)) = &p.fe {
        matmul(&mut v, fm);
        for (i, e) in v.iter_mut().enumerate() { *e = clip(*e * fg[i % 3], 0.0, 4095.0); }
    }
    for (i, e) in v.iter_mut().enumerate() { let c = i % 3; *e = lut(&p.a[c], &da[c], *e); }
    if let Some(m) = &p.m { matmul(&mut v, m); }
    Ok(v.iter().enumerate().map(|(i, &e)| { let c = i % 3; lut(&p.b[c], &db[c], clip(e, 0.0, 4095.0)) as f32 }).collect())
}

/// chain_float band: x n*3 f32 (post-NegaInput codes) -> n*3 f32 10-bit image.
pub fn chain(x: &[u8], p: &Chain) -> Result<Vec<u8>, String> {
    if !x.len().is_multiple_of(12) || p.a.len() != 3 || p.b.len() != 3 { return Err("bad input sizes".into()); }
    let xf = f32s(x);
    let out = chain_f32(&xf, p)?;
    Ok(out.iter().flat_map(|v| v.to_le_bytes()).collect())
}
