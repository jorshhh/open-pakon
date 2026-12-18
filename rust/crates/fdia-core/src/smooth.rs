//! float_render._dequantize on one 1-D float64 table: a moving average of n entries with the edge values
//! held (np.pad mode "edge", np.convolve "valid" with the kernel ones(n)/n), clamped to within 0.5 of every
//! stored entry (np.clip(avg, t - 0.5, t + 0.5)). Python is the reference.
//!
//! The summation order is numpy's: np.convolve calls correlate, whose inner loop is a plain sequential
//! accumulation with the products fused (clang contracts `sum += a * b` on arm64). Measured against
//! np.convolve on real and random tables (n = 9): the sequential fma chain `s = fma(x_j, 1/n, s)` for
//! j = 0..n-1 matches bit for bit; plain round-then-add, sum-then-multiply and 2- and 4-accumulator
//! splits do not. Odd n only: for even n, np.convolve's output is one entry longer than the table
//! (Python raises for tables of 2 or more entries), so Python keeps those.

/// np.clip's order: minimum(maximum(a, lo), hi), NaN propagating as numpy does.
fn clip_np(a: f64, lo: f64, hi: f64) -> f64 {
    let m = if a.is_nan() || a >= lo { a } else { lo };
    if m.is_nan() || m <= hi { m } else { hi }
}

/// _dequantize(t, n) for odd n >= 1. Errors on an empty table (np.pad raises there) and on even n.
pub fn dequantize(t: &[f64], n: usize) -> Result<Vec<f64>, String> {
    if n == 0 || n.is_multiple_of(2) { return Err(format!("smooth: n must be odd, got {n}")); }
    if t.is_empty() { return Err("smooth: empty table (np.pad cannot extend an empty axis)".into()); }
    let h = (n / 2) as isize;
    let c = 1.0 / n as f64;                                     // np.ones(n) / n: every kernel entry is 1/n
    let last = t.len() as isize - 1;
    let mut out = Vec::with_capacity(t.len());
    for i in 0..t.len() {
        let mut s = 0.0f64;
        for j in 0..n {
            let k = (i as isize + j as isize - h).clamp(0, last) as usize;   // edge padding
            s = t[k].mul_add(c, s);                                         // numpy's dot: fused, sequential
        }
        out.push(clip_np(s, t[i] - 0.5, t[i] + 0.5));
    }
    Ok(out)
}

/// dequantize on little-endian f64 bytes in and out.
pub fn dequantize_le(t: &[u8], n: usize) -> Result<Vec<u8>, String> {
    if !t.len().is_multiple_of(8) { return Err("smooth: table must be f64".into()); }
    let v: Vec<f64> = t.as_chunks::<8>().0.iter().map(|c| f64::from_le_bytes(*c)).collect();
    Ok(dequantize(&v, n)?.into_iter().flat_map(f64::to_le_bytes).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_table_is_unchanged() {
        let t = vec![7.0; 20];
        for v in dequantize(&t, 9).unwrap() { assert!((v - 7.0).abs() < 1e-12); }
    }

    #[test]
    fn single_entry_and_short_tables() {
        assert_eq!(dequantize(&[3.25], 9).unwrap(), vec![3.25]);
        assert_eq!(dequantize(&[1.0, 2.0], 9).unwrap().len(), 2);
    }

    #[test]
    fn even_n_and_empty_are_errors() {
        assert!(dequantize(&[1.0, 2.0, 3.0], 4).is_err());
        assert!(dequantize(&[], 9).is_err());
    }

    #[test]
    fn stays_within_half_of_each_entry() {
        let t: Vec<f64> = (0..300).map(|i| ((i * 37) % 101) as f64).collect();
        for (a, b) in dequantize(&t, 9).unwrap().iter().zip(&t) {
            assert!((a - b).abs() <= 0.5);
        }
    }
}
