//! fast.Cube.apply (FdiaConvColorCube: 16-bit in, trilinear with 12-bit weights), copied exactly.
//! numpy does this in int32 with wrap-around, so every product and sum here wraps the same way.

fn i32s(b: &[u8]) -> Vec<i32> { b.as_chunks::<4>().0.iter().map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect() }

/// A cube's own tables: k = cells*8*3 (Cube.K), idx and w = 3*1024 (Cube.idx, Cube.w), n1 = grid size - 1.
#[derive(Clone)]
pub struct Cube { k: Vec<i32>, idx: Vec<i32>, w: Vec<i32>, n1: usize, outmax: i32 }

impl Cube {
    pub fn new(k: Vec<i32>, idx: Vec<i32>, w: Vec<i32>, n1: usize, outmax: i32) -> Result<Self, String> {
        if idx.len() != 3 * 1024 || w.len() != 3 * 1024 { return Err("cube: bad buffer sizes".into()); }
        if k.len() != n1 * n1 * n1 * 24 { return Err("cube: K size does not match n1".into()); }
        if idx.iter().any(|&i| i < 0 || i as usize >= n1.max(1)) { return Err("cube: idx outside the grid".into()); }
        Ok(Cube { k, idx, w, n1, outmax })
    }
    /// Little-endian i32 bytes, as Python's Cube._rs holds them.
    pub fn from_bytes(k: &[u8], idx: &[u8], w: &[u8], n1: i64, outmax: i32) -> Result<Self, String> {
        Self::new(i32s(k), i32s(idx), i32s(w), n1 as usize, outmax)
    }
    /// One pixel, codes 0..1023.
    pub fn px(&self, p: [i32; 3]) -> Result<[i32; 3], String> {
        let mut i = [0usize; 3];
        let mut ww = [0i32; 3];
        for c in 0..3 {
            let v = p[c];
            if !(0..1024).contains(&v) { return Err(format!("cube: code {} outside 0..1023", v)); }
            i[c] = self.idx[c * 1024 + v as usize] as usize;
            ww[c] = self.w[c * 1024 + v as usize];
        }
        let (w0, w1, w2) = (ww[0], ww[1], ww[2]);
        let xy = w0.wrapping_mul(w1) >> 12;
        let yz = w1.wrapping_mul(w2) >> 12;
        let xz = w0.wrapping_mul(w2) >> 12;
        let xyz = w2.wrapping_mul(xy) >> 12;
        let m = [1, w0, w1, w2, xy, yz, xz, xyz];
        let base = ((i[0] * self.n1 + i[1]) * self.n1 + i[2]) * 24;
        let mut out = [0i32; 3];
        for c in 0..3 {
            let mut acc = self.k[base + c];
            for t in 1..8 { acc = acc.wrapping_add(self.k[base + t * 3 + c].wrapping_mul(m[t])); }
            out[c] = (acc.wrapping_add(0x800) >> 12).clamp(0, self.outmax);
        }
        Ok(out)
    }
}

/// x: n*3 i32 codes 0..1023 (LE bytes); returns n*3 i32 LE bytes.
pub fn apply(x: &[u8], k: &[u8], idx: &[u8], w: &[u8], n1: i64, outmax: i32) -> Result<Vec<u8>, String> {
    let cube = Cube::from_bytes(k, idx, w, n1, outmax)?;
    let x = i32s(x);
    if !x.len().is_multiple_of(3) { return Err("cube: bad buffer sizes".into()); }
    let mut out = Vec::with_capacity(x.len() * 4);
    for p in x.as_chunks::<3>().0.iter() {
        for v in cube.px([p[0], p[1], p[2]])? { out.extend_from_slice(&v.to_le_bytes()); }
    }
    Ok(out)
}
