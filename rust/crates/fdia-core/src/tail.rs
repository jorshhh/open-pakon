//! The 8-bit render's end lookups, gui/engine.render's `band`: STDTONE per channel, the optional chroma
//! matrix (D35 DoPrefHosei: floor(t @ CM^T + 0.5) clipped to 0..1023, Accelerate's rounding, so call it
//! on the same bands as Python), COLOR3D, OUTPUT_3DLUT, to 8-bit. Monotone and the native chroma stay in Python.

use crate::chain_float::matmul;
use crate::cube::Cube;

pub struct Tail {
    /// STDTONE, 1024 entries per channel.
    pub st: [Vec<i64>; 3],
    /// chroma matrix, row-major 3x3, or None.
    pub cm: Option<[f64; 9]>,
    pub c3d: Cube,
    pub out: Cube,
}

/// One band of 10-bit codes (n*3) to n*3 bytes (borrowing STDTONE and cubes).
pub fn apply_codes_ref(x: &[i32], st: &[Vec<i64>; 3], cm: Option<&[f64; 9]>, c3d: &Cube, out_cube: &Cube) -> Result<Vec<u8>, String> {
    if !x.len().is_multiple_of(3) { return Err("tail: x must be n*3".into()); }
    if st.iter().any(|t| t.len() != 1024) { return Err("tail: STDTONE must be 3x1024".into()); }
    let mut t = Vec::with_capacity(x.len());
    for px in x.as_chunks::<3>().0.iter() {
        for c in 0..3 {
            let v = px[c];
            if !(0..1024).contains(&v) { return Err(format!("tail: code {} outside 0..1023", v)); }
            t.push(st[c][v as usize]);
        }
    }
    if let Some(cm) = cm {
        let mut f: Vec<f64> = t.iter().map(|&v| v as f64).collect();
        matmul(&mut f, cm);
        for (d, v) in t.iter_mut().zip(f) { *d = (v + 0.5).floor().clamp(0.0, 1023.0) as i64; }
    }
    let mut out = Vec::with_capacity(x.len());
    for q in t.as_chunks::<3>().0.iter() {
        let a = c3d.px([q[0] as i32, q[1] as i32, q[2] as i32])?;
        out.extend(out_cube.px(a)?.iter().map(|&v| v as u8));
    }
    Ok(out)
}

/// One band of 10-bit codes (n*3) to n*3 bytes.
pub fn apply_codes(x: &[i32], p: &Tail) -> Result<Vec<u8>, String> {
    apply_codes_ref(x, &p.st, p.cm.as_ref(), &p.c3d, &p.out)
}

/// The same with i32 LE bytes in.
pub fn apply(x: &[u8], p: &Tail) -> Result<Vec<u8>, String> {
    let v: Vec<i32> = x.as_chunks::<4>().0.iter().map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    apply_codes(&v, p)
}
