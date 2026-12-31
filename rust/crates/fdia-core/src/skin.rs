//! The face detector's pre-stage (task F2), as fdia/face/skin.py (FdiaSetup 0x7e718): the skin mask sampled every
//! `step` pixels, erosion 0x7e6ac (min filter, r = 2) and dilation 0x7e640 (max filter, r = 8), separable, replicated border.

type R<T> = Result<T, String>;

/// skin.step_of(w, h): trunc(min(w, h) / 60.0), at least 1
pub fn step_of(w: usize, h: usize) -> usize { ((w.min(h) as f64 / 60.0) as usize).max(1) }

/// A (rows, cols) u8 mask.
#[derive(Clone, Debug, PartialEq)]
pub struct Mask { pub m: Vec<u8>, pub rows: usize, pub cols: usize }

/// skin.skin_mask(img8 (h, w, 3), flag, step)
pub fn skin_mask(img8: &[u8], w: usize, h: usize, flag: i64, step: Option<usize>) -> R<Mask> {
    if img8.len() != w * h * 3 { return Err("img8 size".into()); }
    let step = step.unwrap_or_else(|| step_of(w, h));
    if step == 0 { return Err("step 0".into()); }
    let rows = if h == 0 { 0 } else { (h - 1) / step };
    let cols = if w == 0 { 0 } else { (w - 1) / step };
    let (lo_rg, hi_rg, lo_gb, hi_gb) = if flag == 1 { (-20, 120, 0, 80) } else { (0, 100, -55, 46) };
    let mut m = Vec::with_capacity(rows * cols);
    for j in 0..rows {
        for i in 0..cols {
            let o = (j * step * w + i * step) * 3;
            let (r, g, b) = (img8[o] as i32, img8[o + 1] as i32, img8[o + 2] as i32);
            let (rg, gb) = (r - g, g - b);
            m.push((rg > lo_rg && rg < hi_rg && gb > lo_gb && gb < hi_gb) as u8);
        }
    }
    Ok(Mask { m, rows, cols })
}

fn rank(a: &Mask, r: usize, max: bool) -> Mask {
    let (rows, cols) = (a.rows, a.cols);
    let f = |x: u8, y: u8| if max { x.max(y) } else { x.min(y) };
    let mut hz = vec![0u8; rows * cols];
    for j in 0..rows {
        for i in 0..cols {
            let mut v = a.m[j * cols + i.saturating_sub(r).min(cols - 1)];
            for d in 1..=2 * r {
                let x = (i + d).saturating_sub(r).min(cols - 1);
                v = f(v, a.m[j * cols + x]);
            }
            hz[j * cols + i] = v;
        }
    }
    let mut out = vec![0u8; rows * cols];
    for j in 0..rows {
        for i in 0..cols {
            let mut v = hz[j.saturating_sub(r).min(rows - 1) * cols + i];
            for d in 1..=2 * r {
                let y = (j + d).saturating_sub(r).min(rows - 1);
                v = f(v, hz[y * cols + i]);
            }
            out[j * cols + i] = v;
        }
    }
    Mask { m: out, rows, cols }
}

/// skin.erode(m, mode): min filter, window (2 mode + 1)^2
pub fn erode(m: &Mask, mode: usize) -> Mask { rank(m, mode, false) }
/// skin.dilate(m, mode): max filter
pub fn dilate(m: &Mask, mode: usize) -> Mask { rank(m, mode, true) }

/// skin.prestage(img8, flag) -> (mask0, eroded (r 2), dilated (r 8))
pub fn prestage(img8: &[u8], w: usize, h: usize, flag: i64) -> R<(Mask, Mask, Mask)> {
    let m0 = skin_mask(img8, w, h, flag, None)?;
    if m0.rows == 0 || m0.cols == 0 { return Err("empty skin mask grid (np.pad raises)".into()); }
    let m1 = erode(&m0, 2);
    let m2 = dilate(&m1, 8);
    Ok((m0, m1, m2))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rank_border() {
        let m = Mask { m: vec![0, 1, 1, 1, 1, 1], rows: 1, cols: 6 };
        assert_eq!(erode(&m, 1).m, vec![0, 0, 1, 1, 1, 1]);
        assert_eq!(dilate(&Mask { m: vec![0, 0, 0, 0, 1], rows: 5, cols: 1 }, 2).m, vec![0, 0, 1, 1, 1]);
        assert_eq!(step_of(375, 250), 4);
    }
}
