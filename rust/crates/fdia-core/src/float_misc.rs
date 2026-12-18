//! float_render.lut_interp and float_render._iir_axis0 (one band of columns). Python is the reference:
//! separate multiply and add (numpy ufuncs do not fuse), same order, same precision.

pub fn f32s(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}
pub fn f64s(b: &[u8]) -> Vec<f64> {
    b.as_chunks::<8>().0.iter().map(|c| f64::from_le_bytes(*c)).collect()
}

/// A 1D float table read as float_render.lut_interp reads it: d = diff(t) with a 0 appended, x clipped to 0..len-1,
/// i = trunc(x), d[i]*(x-i)+t[i].
pub struct Lut { t: Vec<f64>, d: Vec<f64> }

impl Lut {
    pub fn new(t: Vec<f64>) -> Result<Lut, String> {
        if t.is_empty() { return Err("lut: empty table".into()); }
        let mut d: Vec<f64> = t.windows(2).map(|w| w[1] - w[0]).collect();
        d.push(0.0);
        Ok(Lut { t, d })
    }

    pub fn at(&self, x: f64) -> f64 {
        let hi = self.t.len() as f64 - 1.0;
        let v = if x < 0.0 { 0.0 } else if x > hi { hi } else { x };   // np.clip(x, 0, len-1); -0.0 stays -0.0 as in numpy
        let i = v as usize;
        self.d[i] * (v - i as f64) + self.t[i]
    }
}

/// lut_interp(table, x) on little-endian f64 bytes.
pub fn lut_interp(table: &[u8], x: &[u8]) -> Result<Vec<u8>, String> {
    if !table.len().is_multiple_of(8) || !x.len().is_multiple_of(8) || table.is_empty() { return Err("table and x must be f64".into()); }
    let lut = Lut::new(f64s(table))?;
    let out: Vec<f64> = f64s(x).into_iter().map(|v| lut.at(v)).collect();
    Ok(out.iter().flat_map(|v| v.to_le_bytes()).collect())
}

/// _iir_axis0 on f32 values: `ext` is (rows, cols) row-major (the replicate-extended array), returns (l, cols) f32.
/// Per column: s = x[0]*init_s; forward s = s*p + x[i], f[i] = s*g; then the same backward over f; keep the first l.
pub fn iir_axis0_f32(ext: &[f32], rows: usize, cols: usize, l: usize, p: f32, init_s: f32, g: f32) -> Result<Vec<f32>, String> {
    if ext.len() != rows * cols || l > rows || rows == 0 { return Err("ext has the wrong size".into()); }
    let e = ext;
    let mut f = vec![0f32; rows * cols];
    // forward, row by row so all columns step together (same values as one column at a time)
    let mut s: Vec<f32> = e[..cols].iter().map(|&v| v * init_s).collect();
    for i in 0..rows {
        for c in 0..cols { s[c] = s[c] * p + e[i * cols + c]; f[i * cols + c] = s[c] * g; }
    }
    // backward over f reversed: its first element is f[rows-1]
    let mut out = vec![0f32; rows * cols];
    for c in 0..cols { s[c] = f[(rows - 1) * cols + c] * init_s; }
    for i in (0..rows).rev() {
        for c in 0..cols { s[c] = s[c] * p + f[i * cols + c]; out[i * cols + c] = s[c] * g; }
    }
    out.truncate(l * cols);
    Ok(out)
}

/// _iir_axis0 on one band of columns, little-endian f32 bytes in and out.
pub fn iir_axis0(ext: &[u8], rows: usize, cols: usize, l: usize, p: f32, init_s: f32, g: f32) -> Result<Vec<u8>, String> {
    if ext.len() != rows * cols * 4 { return Err("ext has the wrong size".into()); }
    let out = iir_axis0_f32(&f32s(ext), rows, cols, l, p, init_s, g)?;
    Ok(out.iter().flat_map(|v| v.to_le_bytes()).collect())
}
