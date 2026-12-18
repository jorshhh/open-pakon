//! float_render.FloatCube.apply: trilinear 3D LUT with fractional f32 weights.
//! Python is the reference; every operation is f32 in the same order. The einsum sum uses fused
//! multiply-add, as numpy 2.x does on arm64 (NEON muladd); on another CPU numpy may differ, and the test says so.

fn f32s(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}
fn i32s(b: &[u8]) -> Vec<i32> {
    b.as_chunks::<4>().0.iter().map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// A FloatCube's tables, parsed once: k cells*8*3 f32, idx/base/inv 3*1024 each (axis-major), n1 = grid size - 1.
#[derive(Clone)]
pub struct Cube {
    k: Vec<f32>,
    idx: Vec<i32>,
    base: Vec<f32>,
    inv: Vec<f32>,
    n1: usize,
    outmax: f32,
}

impl Cube {
    pub fn from_bytes(k: &[u8], idx: &[u8], base: &[u8], inv: &[u8], n1: i64, outmax: f32) -> Result<Cube, String> {
        let (k, idx, base, inv) = (f32s(k), i32s(idx), f32s(base), f32s(inv));
        if idx.len() != 3072 || base.len() != 3072 || inv.len() != 3072 { return Err("axis tables must be 3*1024".into()); }
        if n1 < 1 { return Err("grid must have at least 2 entries per axis".into()); }
        let n1 = n1 as usize;
        if k.len() != n1 * n1 * n1 * 24 { return Err("k has the wrong size".into()); }
        Ok(Cube { k, idx, base, inv, n1, outmax })
    }

    /// One pixel: p is already clipped to 0..1023 (Python does the clip and cast). Returns 3 values clipped to 0..outmax.
    pub fn px(&self, p: [f32; 3]) -> [f32; 3] {
        let n1 = self.n1;
        let mut i = [0usize; 3];
        let mut w = [0f32; 3];
        for a in 0..3 {
            let xi = (p[a] as i32).min(1023) as usize;
            let j = a * 1024 + xi;
            i[a] = self.idx[j] as usize;
            w[a] = ((p[a] - self.base[j]) * self.inv[j]).min(1.0);
        }
        let (w0, w1, w2) = (w[0], w[1], w[2]);
        let basis = [1.0f32, w0, w1, w2, w0 * w1, w1 * w2, w0 * w2, w0 * w1 * w2];
        let row = &self.k[((i[0] * n1 + i[1]) * n1 + i[2]) * 24..][..24];
        let mut o = [0f32; 3];
        for c in 0..3 {
            let mut acc = 0f32;
            for t in 0..8 { acc = row[t * 3 + c].mul_add(basis[t], acc); }   // numpy einsum on arm64: fused multiply-add, k in order
            o[c] = acc.clamp(0.0, self.outmax);
        }
        o
    }
}

/// x: n*3 f32 already clipped to 0..1023 (Python does the clip and cast). k: cells*8*3 f32.
/// idx, base, inv: 3*1024 each (axis-major). Returns n*3 f32 clipped to 0..outmax.
pub fn apply(x: &[u8], k: &[u8], idx: &[u8], base: &[u8], inv: &[u8], n1: i64, outmax: f32) -> Result<Vec<u8>, String> {
    if !x.len().is_multiple_of(12) { return Err("x must be n*3 f32".into()); }
    let cube = Cube::from_bytes(k, idx, base, inv, n1, outmax)?;
    let mut out = Vec::with_capacity(x.len());
    for p in f32s(x).as_chunks::<3>().0.iter() {
        for v in cube.px([p[0], p[1], p[2]]) { out.extend_from_slice(&v.to_le_bytes()); }
    }
    Ok(out)
}
