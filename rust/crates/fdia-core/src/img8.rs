//! The face detector's 8-bit input (task F2), as fdia/classstage/conv.py and own_faces.make_img8:
//! - `arg4`: conv.arg4_from_lattice (histogram of the 3N lattice samples, thr = trunc(3N/100 + 0.5), levels 4095 down
//!   until the count reaches thr, arg4 = trunc(sum(level * count) / thr));
//! - `conv`: conv.conv (t = ((P - W) * 10.0) / 6.0, v = clip(a4 - t, 0, 4095), LUT[trunc(v)]);
//! - `make_img8`: own_faces.make_img8 (thin.lattice of the post image, arg4, conv with white (130, 350, 423)).
//!
//! The 4096-byte conv LUT is Fuji data and comes in as bytes (fuji_bytes.blob("conv_lut")).

use crate::uo_comp::{post_lattice, Post};

type R<T> = Result<T, String>;

/// own_faces.make_img8's white
pub const WHITE: [f64; 3] = [130.0, 350.0, 423.0];

/// conv.arg4_from_lattice(pix) -> (arg4, thr). A code outside 0..4095 is an error: numpy raises on a negative one, and on
/// codes above 4095 its three histograms can differ in length (np.stack raises); the caller runs Python then.
pub fn arg4(pix: &[[i64; 3]]) -> R<(f64, i64)> {
    let mut h = vec![[0i64; 3]; 4096];
    for p in pix {
        for c in 0..3 {
            let v = p[c];
            if !(0..4096).contains(&v) { return Err(format!("lattice code {} outside 0..4095", v)); }
            h[v as usize][c] += 1;
        }
    }
    let tot = 3 * pix.len() as i64;
    let thr = (tot as f64 / 100.0 + 0.5) as i64;
    let (mut s, mut acc) = (0i64, 0i64);
    for lv in (0..4096usize).rev() {
        for c in 0..3 { s += h[lv][c]; acc += lv as i64 * h[lv][c]; }
        if s >= thr { break; }
    }
    if thr == 0 { return Ok((0.0, 0)); }
    if acc >= 1 << 53 { return Err("arg4 sum too large".into()); }
    Ok(((acc as f64 / thr as f64).trunc(), thr))
}

/// conv.conv(img, white, a4) on an (..., 3) image of codes (u16), lut = the 4096-byte conv LUT -> u8 per value
pub fn conv(img: &[u16], white: [f64; 3], a4: f64, lut: &[u8]) -> R<Vec<u8>> {
    if lut.len() != 4096 { return Err("conv LUT must be 4096 bytes".into()); }
    if !img.len().is_multiple_of(3) { return Err("image is not (..., 3)".into()); }
    Ok(img.iter().enumerate().map(|(i, &p)| {
        let t = (p as f64 - white[i % 3]) * 10.0 / 6.0;
        let v = (a4 - t).clamp(0.0, 4095.0);
        lut[v as usize]
    }).collect())
}

/// own_faces.make_img8(post): the detector input (h, w, 3) u8 from a post image (h, w, 3) u16
pub fn make_img8(post: Post, lut: &[u8]) -> R<Vec<u8>> {
    let (px, _, _) = post_lattice(post)?;
    let (a4, _) = arg4(&px)?;
    conv(post.img, WHITE, a4, lut)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arg4_small() {
        assert_eq!(arg4(&[]).unwrap(), (0.0, 0));
        // 34 pixels: 3N = 102, thr = 1; the top level is 4095
        let mut p = vec![[10, 20, 30]; 33];
        p.push([4095, 0, 0]);
        assert_eq!(arg4(&p).unwrap(), (4095.0, 1));
        assert!(arg4(&[[-1, 0, 0]]).is_err());
        assert!(arg4(&[[4096, 0, 0]]).is_err());
    }
    #[test]
    fn conv_clip() {
        let lut: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
        // a4 - t below 0 -> lut[0]; above 4095 -> lut[4095]
        assert_eq!(conv(&[65535, 0, 0], WHITE, 0.0, &lut).unwrap(), vec![lut[0], lut[(350.0f64 * 10.0 / 6.0) as usize], lut[(423.0f64 * 10.0 / 6.0) as usize]]);
    }
}
