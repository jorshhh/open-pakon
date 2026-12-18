//! The fit vector's render-side values (fdia/fit/jcommon.py): `fe_params`, `post_matrix`, `pipeline_params`, and the
//! identity checks engine.Session._render8_rs makes on them (`np.allclose`, rtol 1e-5, atol 1e-8).
//!
//! All float64 and no matmul: the matrices only place x's values and set each diagonal to `1 - row.sum()`. The row sum
//! is numpy's add-reduce over three values one of which is the diagonal's 0.0; adding that zero is exact (a -0.0 sum
//! gives the same `1 - s`), so `1 - (a + b)` of the two off-diagonal values is the same bits.

/// x's length that `render_fit` needs (x[23] is in_c).
pub const NX: usize = 24;

fn need(x: &[f64], n: usize, what: &str) -> Result<(), String> {
    if x.len() < n { Err(format!("{}: x has {} values, needs {}", what, x.len(), n)) } else { Ok(()) }
}

/// 3x3 row-major, off-diagonals from x at the given indices ((0,1), (0,2), (1,0), (1,2), (2,0), (2,1)), rows summing to 1.
fn rows_one(o: [f64; 6]) -> [f64; 9] {
    let mut m = [0.0; 9];
    m[1] = o[0]; m[2] = o[1]; m[3] = o[2]; m[5] = o[3]; m[6] = o[4]; m[7] = o[5];
    m[0] = 1.0 - (m[1] + m[2]);
    m[4] = 1.0 - (m[3] + m[5]);
    m[8] = 1.0 - (m[6] + m[7]);
    m
}

/// jcommon.fe_params: (front-end matrix, rows sum 1; gain x[0..3]).
pub fn fe_params(x: &[f64]) -> Result<([f64; 9], [f64; 3]), String> {
    need(x, 9, "fe_params")?;
    Ok((rows_one([x[3], x[4], x[5], x[6], x[7], x[8]]), [x[0], x[1], x[2]]))
}

/// jcommon.post_matrix: the post matrix from x[14..20], rows sum 1.
pub fn post_matrix(x: &[f64]) -> Result<[f64; 9], String> {
    need(x, 20, "post_matrix")?;
    Ok(rows_one([x[14], x[15], x[16], x[17], x[18], x[19]]))
}

/// jcommon.pipeline_params's dict.
#[derive(Clone, Debug, PartialEq)]
pub struct Pipeline {
    pub fe_matrix: [f64; 9],
    pub fe_gain: [f64; 3],
    pub res_a: [f64; 3],
    pub res_b: [f64; 3],
    pub post_matrix: [f64; 9],
}

/// jcommon.pipeline_params.
pub fn pipeline_params(x: &[f64]) -> Result<Pipeline, String> {
    let (fm, fg) = fe_params(x)?;
    need(x, 14, "pipeline_params")?;
    Ok(Pipeline { fe_matrix: fm, fe_gain: fg, res_a: [x[10], 0.0, x[12]], res_b: [x[11], 1.0, x[13]], post_matrix: post_matrix(x)? })
}

/// np.isclose(a, b) for finite b, defaults: |a - b| <= 1e-8 + 1e-5 * |b|, or a == b. NaN is never close.
pub fn isclose(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-8 + 1e-5 * b.abs() || a == b
}

/// np.allclose(a, b) elementwise (same length; b finite).
pub fn allclose(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(&u, &v)| isclose(u, v))
}

pub const EYE: [f64; 9] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];

/// What engine.Session._render8_rs derives from x for render8: (res per channel, x[23], fe or None when
/// np.allclose(fm, eye) and np.allclose(fg, 1), post matrix or None when np.allclose(M, eye)).
pub fn render_fit(x: &[f64]) -> Result<([(f64, f64); 3], f64, Option<([f64; 9], [f64; 3])>, Option<[f64; 9]>), String> {
    need(x, NX, "render_fit")?;
    let pp = pipeline_params(x)?;
    let (fm, fg) = fe_params(x)?;
    let m = post_matrix(x)?;
    let fe_id = allclose(&fm, &EYE) && allclose(&fg, &[1.0; 3]);
    let res = [0, 1, 2].map(|c| (pp.res_a[c], pp.res_b[c]));
    Ok((res, x[23], if fe_id { None } else { Some((fm, fg)) }, if allclose(&m, &EYE) { None } else { Some(m) }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity() {
        let mut x = vec![1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0];
        let (res, x23, fe, m) = render_fit(&x).unwrap();
        assert_eq!(res, [(0.0, 1.0), (0.0, 1.0), (0.0, 1.0)]);
        assert_eq!((x23, fe, m), (1.0, None, None));
        x[3] = 1e-8; assert!(render_fit(&x).unwrap().2.is_none());          // |d| <= atol on the off-diagonal, diag 1 - 1e-8 within 1e-5
        x[3] = 2e-8; assert!(render_fit(&x).unwrap().2.is_some());
        x[3] = 0.0; x[0] = 1.0 + 1.001e-5; assert!(render_fit(&x).unwrap().2.is_some());
        x[0] = f64::NAN; assert!(render_fit(&x).unwrap().2.is_some());
        assert!(render_fit(&x[..23]).is_err());
    }
}
