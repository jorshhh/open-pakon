//! Scanner front-end: area-average downsampling (`prescan`) and linear-to-density-code conversion
//! (`density_codes`).
//!
//! - `prescan`: downsamples an `h x w x 3` linear RGB image so the long side is at most `long_side`
//!   by taking non-overlapping `f x f` block means with `f = max(1, ceil(max(h, w) / long_side))`
//!   and output dimensions `(h / f, w / f)`.
//! - `density_codes`: converts linear RGB to 12-bit optical density codes at `codes_per_d` codes/D:
//!   `t = max(lin / white, 1e-9)`, `d = -log10(t)`, optional 3x3 calibration matrix around `base`
//!   (`d = base + M * (d - base)`), then `codes = clamp(floor(d * codes_per_d + 0.5), 0, 4095)` as
//!   `u16` (or unrounded `f32` in `density_codes_exact`).

use crate::chain_float::matmul;

/// Area-average `img` (`h * w * 3` f64) into non-overlapping `f x f` blocks so the long side
/// fits within `long_side`. Returns `(means, h2, w2)`.
pub fn prescan(img: &[f64], h: usize, w: usize, long_side: usize) -> Result<(Vec<f64>, usize, usize), String> {
    if img.len() != h * w * 3 {
        return Err(format!("prescan: expected {}x{}x3 values, got {}", h, w, img.len()));
    }
    if long_side == 0 {
        return Err("prescan: long_side must be > 0".into());
    }
    let long = h.max(w);
    let f = long.div_ceil(long_side).max(1);
    let h2 = h / f;
    let w2 = w / f;
    let area = (f * f) as f64;
    let mut out = vec![0.0f64; h2 * w2 * 3];

    for by in 0..h2 {
        let y0 = by * f;
        for bx in 0..w2 {
            let x0 = bx * f;
            let mut sum = [0.0f64; 3];
            for dy in 0..f {
                let row_base = (y0 + dy) * w + x0;
                for dx in 0..f {
                    let idx = (row_base + dx) * 3;
                    sum[0] += img[idx];
                    sum[1] += img[idx + 1];
                    sum[2] += img[idx + 2];
                }
            }
            let dst = (by * w2 + bx) * 3;
            out[dst] = sum[0] / area;
            out[dst + 1] = sum[1] / area;
            out[dst + 2] = sum[2] / area;
        }
    }
    Ok((out, h2, w2))
}

/// Optical density of one row (`w` RGB pixels), scaled by `codes_per_d`, unclipped.
fn row_density_scaled(
    row: &[f64],
    white: &[f64; 3],
    matrix: Option<&[f64; 9]>,
    base: &[f64; 3],
    codes_per_d: f64,
) -> Vec<f64> {
    let mut d = Vec::with_capacity(row.len());
    for px in row.as_chunks::<3>().0.iter() {
        for c in 0..3 {
            let ratio = px[c] / white[c];
            let clamped = if ratio < 1e-9 { 1e-9 } else { ratio };
            d.push(-clamped.log10());
        }
    }
    if let Some(m) = matrix {
        for px in d.as_chunks_mut::<3>().0.iter_mut() {
            px[0] -= base[0];
            px[1] -= base[1];
            px[2] -= base[2];
        }
        matmul(&mut d, m);
        for px in d.as_chunks_mut::<3>().0.iter_mut() {
            px[0] += base[0];
            px[1] += base[1];
            px[2] += base[2];
        }
    }
    for v in &mut d {
        *v *= codes_per_d;
    }
    d
}

fn check_row_count(lin: &[f64], w: usize) -> Result<usize, String> {
    if w == 0 {
        return if lin.is_empty() { Ok(0) } else { Err("density_codes: w is 0".into()) };
    }
    if !lin.len().is_multiple_of(w * 3) {
        return Err(format!("density_codes: {} values is not rows of {}x3", lin.len(), w));
    }
    Ok(lin.len() / (w * 3))
}

/// Convert linear RGB (`rows * w * 3` f64) to rounded 12-bit density codes (`0..=4095`).
pub fn density_codes(
    lin: &[f64],
    w: usize,
    white: [f64; 3],
    codes_per_d: f64,
    matrix: Option<[f64; 9]>,
    base: Option<[f64; 3]>,
) -> Result<Vec<u16>, String> {
    let rows = check_row_count(lin, w)?;
    let b = base.unwrap_or([0.0; 3]);
    let row_len = w * 3;
    let mut out = Vec::with_capacity(lin.len());
    for r in 0..rows {
        let d = row_density_scaled(&lin[r * row_len..(r + 1) * row_len], &white, matrix.as_ref(), &b, codes_per_d);
        out.extend(d.into_iter().map(|v| (v + 0.5).floor().clamp(0.0, 4095.0) as u16));
    }
    Ok(out)
}

/// Convert linear RGB (`rows * w * 3` f64) to unrounded `f32` density codes clipped to `0..=4095`.
pub fn density_codes_exact(
    lin: &[f64],
    w: usize,
    white: [f64; 3],
    codes_per_d: f64,
    matrix: Option<[f64; 9]>,
    base: Option<[f64; 3]>,
) -> Result<Vec<f32>, String> {
    let rows = check_row_count(lin, w)?;
    let b = base.unwrap_or([0.0; 3]);
    let row_len = w * 3;
    let mut out = Vec::with_capacity(lin.len());
    for r in 0..rows {
        let d = row_density_scaled(&lin[r * row_len..(r + 1) * row_len], &white, matrix.as_ref(), &b, codes_per_d);
        out.extend(d.into_iter().map(|v| v.clamp(0.0, 4095.0) as f32));
    }
    Ok(out)
}

/// Precompute the per-channel optical density LUT `-log10(max(to_lin(v) / white[c], 1e-9))`
/// for all 65,536 `u16` sample values (1.5 MB). Exact bit-for-bit match to `row_density_scaled`.
pub fn density_lut(white: [f64; 3], to_lin: impl Fn(u16) -> f64) -> Box<[[f64; 65536]; 3]> {
    let mut lut = vec![[0.0f64; 65536]; 3].into_boxed_slice();
    for v in 0..=65535u16 {
        let lin = to_lin(v);
        let idx = v as usize;
        for c in 0..3 {
            let ratio = lin / white[c];
            let clamped = if ratio < 1e-9 { 1e-9 } else { ratio };
            lut[c][idx] = -clamped.log10();
        }
    }
    lut.try_into().unwrap()
}

/// Optical density of one `u16` RGB row (`w` pixels) via a precomputed [`density_lut`], scaled by `codes_per_d`.
fn row_density_scaled_u16(
    row: &[u16],
    lut: &[[f64; 65536]; 3],
    matrix: Option<&[f64; 9]>,
    base: &[f64; 3],
    codes_per_d: f64,
    d: &mut Vec<f64>,
) {
    d.clear();
    for px in row.as_chunks::<3>().0.iter() {
        d.push(lut[0][px[0] as usize]);
        d.push(lut[1][px[1] as usize]);
        d.push(lut[2][px[2] as usize]);
    }
    if let Some(m) = matrix {
        for px in d.as_chunks_mut::<3>().0.iter_mut() {
            px[0] -= base[0];
            px[1] -= base[1];
            px[2] -= base[2];
        }
        matmul(d, m);
        for px in d.as_chunks_mut::<3>().0.iter_mut() {
            px[0] += base[0];
            px[1] += base[1];
            px[2] += base[2];
        }
    }
    for v in d.iter_mut() {
        *v *= codes_per_d;
    }
}

fn check_row_count_u16(raw: &[u16], w: usize) -> Result<usize, String> {
    if w == 0 {
        return if raw.is_empty() { Ok(0) } else { Err("density_codes: w is 0".into()) };
    }
    if !raw.len().is_multiple_of(w * 3) {
        return Err(format!("density_codes: {} values is not rows of {}x3", raw.len(), w));
    }
    Ok(raw.len() / (w * 3))
}

/// Convert raw `u16` RGB (`rows * w * 3`) to rounded 12-bit density codes (`0..=4095`) using [`density_lut`].
pub fn density_codes_from_u16(
    raw: &[u16],
    w: usize,
    lut: &[[f64; 65536]; 3],
    codes_per_d: f64,
    matrix: Option<[f64; 9]>,
    base: Option<[f64; 3]>,
) -> Result<Vec<u16>, String> {
    let rows = check_row_count_u16(raw, w)?;
    let b = base.unwrap_or([0.0; 3]);
    let row_len = w * 3;
    let mut out = Vec::with_capacity(raw.len());
    let mut d = Vec::with_capacity(row_len);
    for r in 0..rows {
        row_density_scaled_u16(&raw[r * row_len..(r + 1) * row_len], lut, matrix.as_ref(), &b, codes_per_d, &mut d);
        out.extend(d.iter().map(|&v| (v + 0.5).floor().clamp(0.0, 4095.0) as u16));
    }
    Ok(out)
}

/// Convert raw `u16` RGB (`rows * w * 3`) to unrounded `f32` density codes clipped to `0..=4095` using [`density_lut`].
pub fn density_codes_exact_from_u16(
    raw: &[u16],
    w: usize,
    lut: &[[f64; 65536]; 3],
    codes_per_d: f64,
    matrix: Option<[f64; 9]>,
    base: Option<[f64; 3]>,
) -> Result<Vec<f32>, String> {
    let rows = check_row_count_u16(raw, w)?;
    let b = base.unwrap_or([0.0; 3]);
    let row_len = w * 3;
    let mut out = Vec::with_capacity(raw.len());
    let mut d = Vec::with_capacity(row_len);
    for r in 0..rows {
        row_density_scaled_u16(&raw[r * row_len..(r + 1) * row_len], lut, matrix.as_ref(), &b, codes_per_d, &mut d);
        out.extend(d.iter().map(|&v| v.clamp(0.0, 4095.0) as f32));
    }
    Ok(out)
}

/// Prescan to long side 480, then convert to 12-bit density codes at 512 codes/D.
pub fn prescan_codes(
    scan: &[f64],
    h: usize,
    w: usize,
    white: [f64; 3],
    base: [f64; 3],
    matrix: Option<[f64; 9]>,
) -> Result<(Vec<u16>, usize, usize), String> {
    let (p, h2, w2) = prescan(scan, h, w, 480)?;
    Ok((density_codes(&p, w2, white, 512.0, matrix, Some(base))?, h2, w2))
}

/// Per-frame analysis lattice from a raw scan: prescan_codes -> NegaInput post_input -> quincunx lattice.
pub fn frame_lattice(
    scan: &[f64],
    h: usize,
    w: usize,
    white: [f64; 3],
    base: [f64; 3],
    matrix: Option<[f64; 9]>,
    k: &[i64; 9],
    gain: [f64; 3],
) -> Result<(Vec<[i64; 3]>, (i64, i64)), String> {
    let (codes, h2, w2) = prescan_codes(scan, h, w, white, base, matrix)?;
    let post = crate::post_input::post_input(&codes, k, gain)?;
    let l = crate::units::lattice(h2 as i64, w2 as i64, 5)?;
    let px = l
        .ys
        .iter()
        .zip(&l.xs)
        .map(|(&y, &x)| {
            let o = (y as usize * w2 + x as usize) * 3;
            [post[o] as i64, post[o + 1] as i64, post[o + 2] as i64]
        })
        .collect();
    Ok((px, (l.shape.1, l.shape.0)))
}

fn f64s(b: &[u8]) -> Vec<f64> {
    b.as_chunks::<8>().0.iter().map(|c| f64::from_le_bytes(*c)).collect()
}
fn opt9(m: Option<&[u8]>) -> Result<Option<[f64; 9]>, String> {
    match m {
        None => Ok(None),
        Some(b) if b.len() == 72 => Ok(Some(f64s(b).try_into().unwrap())),
        Some(b) => Err(format!("matrix must be 9 f64, got {} bytes", b.len())),
    }
}
fn arr3(b: &[u8], what: &str) -> Result<[f64; 3], String> {
    if b.len() != 24 {
        return Err(format!("{} must be 3 f64, got {} bytes", what, b.len()));
    }
    Ok(f64s(b).try_into().unwrap())
}

/// `prescan` on little-endian f64 bytes; returns `(f64 bytes, h2, w2)`.
pub fn prescan_bytes(img: &[u8], h: usize, w: usize, long_side: usize) -> Result<(Vec<u8>, usize, usize), String> {
    if !img.len().is_multiple_of(8) {
        return Err("prescan: img must be f64".into());
    }
    let (p, h2, w2) = prescan(&f64s(img), h, w, long_side)?;
    Ok((p.into_iter().flat_map(f64::to_le_bytes).collect(), h2, w2))
}

/// `density_codes` on little-endian bytes; returns `u16` bytes, or `f32` bytes when `exact`.
pub fn density_codes_bytes(
    lin: &[u8],
    w: usize,
    white: &[u8],
    cpd: f64,
    matrix: Option<&[u8]>,
    base: Option<&[u8]>,
    exact: bool,
) -> Result<Vec<u8>, String> {
    if !lin.len().is_multiple_of(8) {
        return Err("density_codes: lin must be f64".into());
    }
    let l = f64s(lin);
    let wh = arr3(white, "white")?;
    let m = opt9(matrix)?;
    let b = match base {
        Some(b) => Some(arr3(b, "base")?),
        None => None,
    };
    Ok(if exact {
        density_codes_exact(&l, w, wh, cpd, m, b)?.into_iter().flat_map(f32::to_le_bytes).collect()
    } else {
        density_codes(&l, w, wh, cpd, m, b)?.into_iter().flat_map(u16::to_le_bytes).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prescan_factor_and_crop() {
        // 5x7, long side 3: f = ceil(7/3) = 3 -> 1x2
        let img: Vec<f64> = (0..5 * 7 * 3).map(|v| v as f64).collect();
        let (p, h2, w2) = prescan(&img, 5, 7, 3).unwrap();
        assert_eq!((h2, w2), (1, 2));
        let mut s = 0.0;
        for i in 0..3 {
            for j in 0..3 {
                s += img[(i * 7 + j) * 3];
            }
        }
        assert_eq!(p[0], s / 9.0);
    }

    #[test]
    fn white_is_zero_density() {
        let c = density_codes(&[2.0, 4.0, 8.0], 1, [2.0, 4.0, 8.0], 512.0, None, None).unwrap();
        assert_eq!(c, vec![0, 0, 0]);
        let c = density_codes(&[0.2, 0.0, 8.0], 1, [2.0, 4.0, 8.0], 512.0, None, None).unwrap();
        assert_eq!(c, vec![512, 4095, 0]);
    }

    #[test]
    fn bad_sizes_are_errors() {
        assert!(prescan(&[0.0; 5], 1, 2, 480).is_err());
        assert!(density_codes(&[0.0; 6], 4, [1.0; 3], 512.0, None, None).is_err());
    }

    #[test]
    fn density_lut_matches_f64_bit_for_bit() {
        let to_lin = |v: u16| (((v as f64 - 300.0) / 4.0).clamp(1.0, 16383.0) * 4.0 / 65535.0).max(1e-6);
        let white = [0.42, 0.31, 0.24];
        let base = [0.15, 0.45, 0.72];
        let mat = [1.05, -0.03, -0.02, -0.04, 1.08, -0.04, -0.01, -0.05, 1.06];
        let lut = density_lut(white, to_lin);
        let raw: Vec<u16> = vec![0, 299, 300, 301, 1000, 12345, 32768, 60000, 65535, 400, 8192, 50000];
        let lin: Vec<f64> = raw.iter().map(|&v| to_lin(v)).collect();

        for (m, b) in [(None, None), (Some(mat), Some(base))] {
            let want_u16 = density_codes(&lin, 2, white, 512.0, m, b).unwrap();
            let got_u16 = density_codes_from_u16(&raw, 2, &lut, 512.0, m, b).unwrap();
            assert_eq!(got_u16, want_u16);

            let want_f32 = density_codes_exact(&lin, 2, white, 512.0, m, b).unwrap();
            let got_f32 = density_codes_exact_from_u16(&raw, 2, &lut, 512.0, m, b).unwrap();
            assert_eq!(
                got_f32.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                want_f32.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            );
        }
    }
}
