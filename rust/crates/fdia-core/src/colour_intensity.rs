//! Colour-intensity adjustment on 8-bit RGB using standard 3D trilinear interpolation on a
//! 17x17x17 AZA saturation LUT (grid step 16 across 0..255).
//!
//! For each pixel `(r, g, b)`:
//! - Trilinearly interpolate the 17^3 AZA cube per channel using 4-bit fractional weights
//!   (`w1 = c & 0xF`, `w0 = 16 - w1`), normalized by `16^3 = 4096` with half-up rounding
//!   `((sum + 2048) >> 12) & 0xFF`.
//! - Blend: `dsat = if e2 < 0 { e2 * 0.25 } else { e2 * 0.5 }`,
//!   `out[c] = trunc((aza[c] - 128) * dsat + p[c]).clamp(0, 255) as u8`.

const GRID: usize = 17;
const PLANE: usize = GRID * GRID * GRID; // 4913

/// Standard 3D trilinear interpolation on a 17x17x17 cube (R fastest, then G, then B) with
/// 4-bit fractional coordinates (`0..=15`, grid spacing 16), rounded half-up to 8-bit.
#[inline]
fn trilinear_17(lut: &[i64], r: u8, g: u8, b: u8) -> [i64; 3] {
    let (ir, ig, ib) = ((r >> 4) as usize, (g >> 4) as usize, (b >> 4) as usize);
    let (fr, fg, fb) = ((r & 0xF) as i64, (g & 0xF) as i64, (b & 0xF) as i64);
    let wr = [16 - fr, fr];
    let wg = [16 - fg, fg];
    let wb = [16 - fb, fb];

    let mut out = [0i64; 3];
    for c in 0..3 {
        let ch_base = c * PLANE;
        let mut acc = 0i64;
        for db in 0..2 {
            let b_off = (ib + db) * GRID * GRID;
            for dg in 0..2 {
                let bg_off = ch_base + b_off + (ig + dg) * GRID + ir;
                let w_bg = wb[db] * wg[dg];
                acc += w_bg * wr[0] * lut[bg_off];
                acc += w_bg * wr[1] * lut[bg_off + 1];
            }
        }
        out[c] = ((acc + 2048) >> 12) & 0xFF;
    }
    out
}

/// Apply colour intensity `e2` to `n * 3` 8-bit RGB pixels using the `3 * 4913` AZA LUT.
pub fn colour_intensity(img: &[u8], lut: &[i64], e2: f64) -> Result<Vec<u8>, String> {
    if !img.len().is_multiple_of(3) {
        return Err("colour_intensity: img must be n*3".into());
    }
    if lut.len() != 3 * PLANE {
        return Err(format!("colour_intensity: AZA must have {} entries, got {}", 3 * PLANE, lut.len()));
    }
    let mut dsat = e2 * 0.5;
    if dsat < 0.0 {
        dsat *= 0.5;
    }
    let mut out = Vec::with_capacity(img.len());
    for px in img.as_chunks::<3>().0.iter() {
        let aza = trilinear_17(lut, px[0], px[1], px[2]);
        for c in 0..3 {
            let v = ((aza[c] - 128) as f64) * dsat + (px[c] as f64);
            out.push(v.trunc().clamp(0.0, 255.0) as u8);
        }
    }
    Ok(out)
}

/// `colour_intensity` with the AZA table as little-endian `i64` bytes.
pub fn colour_intensity_le(img: &[u8], lut: &[u8], e2: f64) -> Result<Vec<u8>, String> {
    if !lut.len().is_multiple_of(8) {
        return Err("colour_intensity: AZA must be i64".into());
    }
    let l: Vec<i64> = lut.as_chunks::<8>().0.iter().map(|c| i64::from_le_bytes(*c)).collect();
    colour_intensity(img, &l, e2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_control_is_identity() {
        let lut: Vec<i64> = (0..3 * PLANE as i64).map(|i| (i * 37) % 256).collect();
        let img = [0u8, 255, 16, 1, 127, 128, 200, 3, 250];
        assert_eq!(colour_intensity(&img, &lut, 0.0).unwrap(), img.to_vec());
    }

    #[test]
    fn flat_table_gives_no_change_at_128() {
        let lut = vec![128i64; 3 * PLANE];
        let img = [0u8, 255, 16, 77, 128, 9];
        assert_eq!(colour_intensity(&img, &lut, 9.0).unwrap(), img.to_vec());
    }

    #[test]
    fn negative_control_halves_twice() {
        let lut = vec![130i64; 3 * PLANE];
        assert_eq!(colour_intensity(&[10, 10, 10], &lut, -2.0).unwrap(), vec![9, 9, 9]);
    }
}
