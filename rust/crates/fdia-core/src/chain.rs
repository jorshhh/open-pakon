//! gui/engine._chain (one band): the integer pixel chain of the 8-bit render, copied exactly. Python is the reference.
//!
//! post-NegaInput 12-bit codes -> in_c pivot -> front-end matrix and gain -> FILM_END table A (f64) -> post matrix
//! -> round -> COEF chain table B (ints). Every rounding is numpy's: floor(v + 0.5), clip 0..4095. The two matrices
//! use chain_float's `matmul`, which copies Accelerate's rounding on (n,3) @ (3,3) for the band it is given, so the
//! caller must band exactly as Python does (fdia/chain/par.py).

use crate::chain_float::matmul;

pub struct Chain {
    /// FILM_END + DENSITY + CONTRAST table per channel (engine.tables' A), any length, indexed by 12-bit code.
    pub a: [Vec<f64>; 3],
    /// COEF chain table per channel (engine.tables' Bpre), indexed by 12-bit code.
    pub b: [Vec<i32>; 3],
    /// in_c pivot (the frame's mid-tone mean) and x[23]; None when x[23] == 1.
    pub mid: Option<([f64; 3], f64)>,
    /// front-end matrix (row-major) and gain; None when both are identity.
    pub fe: Option<([f64; 9], [f64; 3])>,
    /// post matrix (row-major); None when identity.
    pub m: Option<[f64; 9]>,
}

fn round_clip(v: f64) -> f64 { (v + 0.5).floor().clamp(0.0, 4095.0) }

/// One band: x n*3 i32 post-NegaInput codes -> n*3 i32 (values from B).
pub fn chain_codes(x: &[i32], p: &Chain) -> Result<Vec<i32>, String> {
    if !x.len().is_multiple_of(3) { return Err("chain: x must be n*3".into()); }
    let mut v: Vec<f64> = x.iter().map(|&e| e as f64).collect();
    if let Some((mid, x23)) = p.mid {
        for (i, e) in v.iter_mut().enumerate() { let c = mid[i % 3]; *e = round_clip(c + x23 * (*e - c)); }
    }
    if let Some((fm, fg)) = &p.fe {
        matmul(&mut v, fm);
        for (i, e) in v.iter_mut().enumerate() { *e = round_clip(*e * fg[i % 3]); }
    }
    for (i, e) in v.iter_mut().enumerate() {
        let t = &p.a[i % 3];
        if !(*e >= 0.0 && (*e as usize) < t.len()) { return Err(format!("chain: code {} outside table A", e)); }
        *e = t[*e as usize];
    }
    if let Some(m) = &p.m { matmul(&mut v, m); }
    v.iter().enumerate().map(|(i, &e)| {
        let t = &p.b[i % 3]; let k = round_clip(e) as usize;
        t.get(k).copied().ok_or_else(|| format!("chain: code {} outside table B", k))
    }).collect()
}

/// chain_codes on little-endian i32 bytes in and out (the interface of the other stages).
pub fn chain(x: &[u8], p: &Chain) -> Result<Vec<u8>, String> {
    if !x.len().is_multiple_of(12) { return Err("chain: x must be n*3 i32".into()); }
    let xs: Vec<i32> = x.as_chunks::<4>().0.iter().map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    Ok(chain_codes(&xs, p)?.into_iter().flat_map(i32::to_le_bytes).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_tables_pass_codes_through() {
        let id: Vec<f64> = (0..4096).map(|i| i as f64).collect();
        let idb: Vec<i32> = (0..4096).collect();
        let p = Chain { a: [id.clone(), id.clone(), id], b: [idb.clone(), idb.clone(), idb], mid: None, fe: None, m: None };
        assert_eq!(chain_codes(&[0, 1, 4095, 7, 2048, 3], &p).unwrap(), vec![0, 1, 4095, 7, 2048, 3]);
        assert!(chain_codes(&[0, 0, 4096], &p).is_err());
    }
}
