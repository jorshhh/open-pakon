//! The face detector's input (task F2), as fdia/face/detector_input.py: the cubic kernel LUT 0x82dfc, the 4-tap resize
//! tables 0x8d2bc, the working size (short side 384) and nodes_from_img8 (resize, luma, the three scale nodes x 6 levels).
//! float64 in Python's order: the kernel polynomials left to right, the weight sum ((0 + L0) + L1) + L2, then + L3.

use crate::pyramid::{luma, nodes_from_luma, resize_rgb, Grey};

type R<T> = Result<T, String>;

pub const SHORT: i64 = 384;
pub const CUBIC_A: f64 = -0.75;

/// detector_input.kernel_lut(): 16384 values (4096 on [0, 1), 4096 on [1, 2), 8192 zeros)
pub fn kernel_lut() -> Vec<f64> {
    let a = CUBIC_A;
    let mut v = Vec::with_capacity(16384);
    for k in 0..4096 { let t = k as f64 / 4096.0; v.push((a + 2.0) * t * t * t - (a + 3.0) * t * t + 1.0); }
    for k in 0..4096 { let u = 1.0 + k as f64 / 4096.0; v.push(a * u * u * u - 5.0 * a * u * u + 8.0 * a * u - 4.0 * a); }
    v.resize(16384, 0.0);
    v
}

fn to_i16(x: f64) -> R<i16> {
    if !(-32768.0..32768.0).contains(&x) { return Err(format!("{} outside int16", x)); }
    Ok(x as i16)
}

/// detector_input.resize_tables(n, sc) -> (Q10 weights (n, 4), source index (n)) as int16
pub fn resize_tables(n: usize, sc: f64) -> R<(Vec<[i16; 4]>, Vec<i16>)> {
    let lut = kernel_lut();
    let (mut w, mut ix) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for j in 0..n {
        let pos = j as f64 * (1.0 / sc) + (1.0 - sc) / (sc + sc);
        let fl = pos.floor(); let fr = pos - fl;
        let d = [1.0 + fr, 0.0 + fr, 1.0 - fr, 2.0 - fr];
        let mut l = [0.0f64; 4];
        for k in 0..4 {
            let i = (d[k] * 4096.0).trunc();
            if !(0.0..16384.0).contains(&i) { return Err(format!("kernel index {} outside the LUT", i)); }
            l[k] = lut[i as usize];
        }
        let mut s = ((0.0 + l[0]) + l[1]) + l[2]; s += l[3];
        if s == 0.0 { s = 1.0; }
        let mut row = [0i16; 4];
        for k in 0..4 { row[k] = to_i16((l[k] / s * 1024.0).trunc())?; }
        w.push(row); ix.push(to_i16(fl)?);
    }
    Ok((w, ix))
}

/// detector_input.working_size(h, w) -> (outh, outw, scale)
pub fn working_size(h: usize, w: usize) -> R<(usize, usize, f64)> {
    let sh = h.min(w);
    if sh == 0 { return Err("empty image".into()); }
    let sc = SHORT as f64 / sh as f64;
    let oh = if h > w { (SHORT as f64 * h as f64 / sh as f64) as usize } else { SHORT as usize };
    let ow = if w > h { (SHORT as f64 * w as f64 / sh as f64) as usize } else { SHORT as usize };
    Ok((oh, ow, sc))
}

/// nodes_from_img8's result: the nodes [3][6], the resized rgb (oh, ow, 3) and the luma plane Y (oh, ow & !1)
pub struct Nodes { pub nodes: Vec<Vec<Grey>>, pub rgb: Vec<u8>, pub oh: usize, pub ow: usize, pub y: Grey }

/// detector_input.nodes_from_img8(img8 (h, w, 3) u8)
pub fn nodes_from_img8(img8: &[u8], w: usize, h: usize) -> R<Nodes> {
    let (oh, ow, sc) = working_size(h, w)?;
    let (wt, ix) = resize_tables(oh.max(ow), sc)?;
    let rgb = resize_rgb(img8, w, h, &wt, &ix, ow, oh)?;
    let y = luma(&rgb, ow, oh, ow & !1)?;
    let nodes = nodes_from_luma(&y, 6)?;
    Ok(Nodes { nodes, rgb, oh, ow, y })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tables_sum_to_1024ish() {
        let (w, ix) = resize_tables(400, 384.0 / 250.0).unwrap();
        assert_eq!(w.len(), 400);
        for r in &w { let s: i32 = r.iter().map(|&v| v as i32).sum(); assert!((1020..=1028).contains(&s), "{:?}", r); }
        assert_eq!(ix[0], -1);
        assert_eq!(working_size(250, 375).unwrap(), (384, 576, 384.0 / 250.0));
    }
}
