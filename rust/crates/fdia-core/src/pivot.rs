//! gui/engine._pivot: the mean of the middle 60 % of the post image, per channel, as float64.
//!
//! Python: post[int(H*.2):int(H*.8), int(W*.2):int(W*.8)].reshape(-1, 3).mean(0, dtype=np.float64).
//! The sum is numpy's pairwise summation (blocks of 8, unrolled to 128, halved above that) over each
//! channel's values in row-major order, then divided by the count once. Post codes are integers below
//! 2^16, so every partial sum is exact in float64 and the order does not change the result; the
//! pairwise code is kept so the match does not rest on that alone.

/// numpy's pairwise_sum over n values, value i given by get(i) (also analysis.rs: frame_final's off.mean()).
pub(crate) fn pairwise_sum(get: &dyn Fn(usize) -> f64, lo: usize, n: usize) -> f64 { pairwise(get, lo, n) }

fn pairwise(get: &dyn Fn(usize) -> f64, lo: usize, n: usize) -> f64 {
    if n < 8 {
        let mut res = 0.0;
        for i in 0..n { res += get(lo + i); }
        res
    } else if n <= 128 {
        let mut r = [0.0f64; 8];
        for (j, rj) in r.iter_mut().enumerate() { *rj = get(lo + j); }
        let mut i = 8;
        while i < n - (n % 8) {
            for (j, rj) in r.iter_mut().enumerate() { *rj += get(lo + i + j); }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        while i < n { res += get(lo + i); i += 1; }
        res
    } else {
        let mut n2 = n / 2;
        n2 -= n2 % 8;
        pairwise(get, lo, n2) + pairwise(get, lo + n2, n - n2)
    }
}

/// post: H*W*3 little-endian-independent u16 codes, row-major (the values, not bytes). Returns the three means.
/// The crop is int(H*0.2):int(H*0.8) rows and int(W*0.2):int(W*0.8) columns, as Python's int() truncates.
/// An empty crop gives NaN, as numpy's mean does.
pub fn pivot(post: &[u16], h: usize, w: usize) -> Result<[f64; 3], String> {
    if post.len() != h * w * 3 { return Err(format!("pivot: post must be {}x{}x3, got {} values", h, w, post.len())); }
    let (r0, r1) = ((h as f64 * 0.2) as usize, (h as f64 * 0.8) as usize);
    let (c0, c1) = ((w as f64 * 0.2) as usize, (w as f64 * 0.8) as usize);
    let (nr, nc) = (r1.saturating_sub(r0), c1.saturating_sub(c0));
    let n = nr * nc;
    if n == 0 { return Ok([f64::NAN; 3]); }
    let mut out = [0.0f64; 3];
    for (ch, o) in out.iter_mut().enumerate() {
        // element k of the cropped, row-major (rows, cols, 3) array for this channel
        let get = |k: usize| -> f64 {
            let (r, c) = (k / nc, k % nc);
            post[((r0 + r) * w + (c0 + c)) * 3 + ch] as f64
        };
        *o = pairwise(&get, 0, n) / n as f64;
    }
    Ok(out)
}

/// float32 post (H*W*3, row-major values): the same crop and mean as `pivot`, for engine.float_render.pivot_of.
/// Python: post[crop].reshape(-1, 3).mean(0, dtype=np.float64). numpy sums each channel of an (N, 3) array
/// along axis 0 sequentially in float64 (not pairwise: pairwise only applies along the contiguous axis), so
/// that order is used here. Each value is widened to f64 before the add, as numpy's cast does.
pub fn pivot_f32(post: &[f32], h: usize, w: usize) -> Result<[f64; 3], String> {
    if post.len() != h * w * 3 { return Err(format!("pivot_f32: post must be {}x{}x3, got {} values", h, w, post.len())); }
    let (r0, r1) = ((h as f64 * 0.2) as usize, (h as f64 * 0.8) as usize);
    let (c0, c1) = ((w as f64 * 0.2) as usize, (w as f64 * 0.8) as usize);
    let (nr, nc) = (r1.saturating_sub(r0), c1.saturating_sub(c0));
    let n = nr * nc;
    if n == 0 { return Ok([f64::NAN; 3]); }
    let mut sum = [0.0f64; 3];
    for r in r0..r1 {
        for c in c0..c1 {
            let base = (r * w + c) * 3;
            for ch in 0..3 { sum[ch] += post[base + ch] as f64; }
        }
    }
    Ok([sum[0] / n as f64, sum[1] / n as f64, sum[2] / n as f64])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn small_exact() {
        // 10x10x3 all 7: crop rows 2..8 (6 rows), cols 2..8 (6 cols): mean 7
        let post = vec![7u16; 10 * 10 * 3];
        assert_eq!(pivot(&post, 10, 10).unwrap(), [7.0, 7.0, 7.0]);
    }
    #[test]
    fn pairwise_matches_sequential_on_integers() {
        for n in [1usize, 7, 8, 9, 127, 128, 129, 1000] {
            let get = |i: usize| ((i * 37) % 65536) as f64;
            let seq: f64 = (0..n).map(get).sum();
            assert_eq!(pairwise(&get, 0, n), seq, "n={}", n);
        }
    }
    #[test]
    fn f32_matches_sequential_numpy_order() {
        // 3x3x3 ramp: crop rows int(0.6)=0..int(2.4)=2 and the same columns, a 2x2 crop
        let post: Vec<f32> = (0..27).map(|i| i as f32 * 0.1).collect();
        let m = pivot_f32(&post, 3, 3).unwrap();
        let mut want = [0.0f64; 3];
        for r in 0..2 { for c in 0..2 { for ch in 0..3 { want[ch] += post[(r * 3 + c) * 3 + ch] as f64; } } }
        for ch in 0..3 { assert_eq!(m[ch], want[ch] / 4.0); }
    }
    #[test]
    fn size_mismatch_is_an_error() {
        assert!(pivot(&[0u16; 5], 1, 2).is_err());
    }
}
