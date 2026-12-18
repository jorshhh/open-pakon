//! The face detector's image pyramid (task F2), as fdia/face/pyramid.py (FdiaSetup 0x8141c resize, 0x7fc78/0x8000c luma,
//! 0x7b7d8 scale nodes with 0x7fa38 bilinear Q10, 0x7f45c 2x2 box halving). Integer maths; `tdiv` truncates (idiv).

type R<T> = Result<T, String>;

/// A grey (h, w) u8 image.
#[derive(Clone, Debug, PartialEq)]
pub struct Grey { pub p: Vec<u8>, pub h: usize, pub w: usize }

fn tdiv(a: i64, b: i64) -> i64 { a / b }   // Rust `/` truncates toward zero, as pyramid.tdiv

/// one 4-tap pass along axis 0 of a (len, inner) i64 array: out[j] = sum_k W[j][k] * a[clamp(idx[j] + d_k)]
fn pass(a: &[i64], len: usize, inner: usize, idx: &[i16], wt: &[[i16; 4]], n: usize) -> R<Vec<i64>> {
    if len == 0 { return Err("resize of an empty axis".into()); }
    if idx.len() < n || wt.len() < n { return Err(format!("resize tables have {} rows, {} needed", idx.len().min(wt.len()), n)); }
    let mut out = vec![0i64; n * inner];
    for j in 0..n {
        let s = idx[j] as i64;
        for (k, d) in [-1i64, 0, 1, 2].into_iter().enumerate() {
            let r = (s + d).clamp(0, len as i64 - 1) as usize;
            let w = wt[j][k] as i64;
            let (o, src) = (&mut out[j * inner..(j + 1) * inner], &a[r * inner..(r + 1) * inner]);
            for (x, &y) in o.iter_mut().zip(src) { *x += w * y; }
        }
    }
    Ok(out)
}

/// pyramid.resize_rgb(src (h, w, 3) u8, W, IDX, outw, outh) -> (outh, outw, 3) u8
pub fn resize_rgb(src: &[u8], w: usize, h: usize, wt: &[[i16; 4]], idx: &[i16], outw: usize, outh: usize) -> R<Vec<u8>> {
    if src.len() != w * h * 3 { return Err("resize source size".into()); }
    // horizontal: transpose to (w, h, 3), pass along w
    let mut t = vec![0i64; w * h * 3];
    for y in 0..h { for x in 0..w { for c in 0..3 { t[(x * h + y) * 3 + c] = src[(y * w + x) * 3 + c] as i64; } } }
    let hp = pass(&t, w, h * 3, idx, wt, outw)?;   // (outw, h, 3)
    let hp: Vec<i64> = hp.into_iter().map(|v| ((((v + 0x20) >> 6) + 0x8000) & 0xffff) - 0x8000).collect();
    // vertical: transpose to (h, outw, 3), pass along h
    let mut t2 = vec![0i64; h * outw * 3];
    for x in 0..outw { for y in 0..h { for c in 0..3 { t2[(y * outw + x) * 3 + c] = hp[(x * h + y) * 3 + c]; } } }
    let v = pass(&t2, h, outw * 3, idx, wt, outh)?;
    Ok(v.into_iter().map(|v| ((v + 0x2000) >> 14).clamp(0, 255) as u8).collect())
}

/// pyramid.luma(rgb) on the first `cols` columns of an (h, w, 3) image
pub fn luma(rgb: &[u8], w: usize, h: usize, cols: usize) -> R<Grey> {
    if rgb.len() != w * h * 3 || cols > w { return Err("luma size".into()); }
    let mut p = Vec::with_capacity(h * cols);
    for y in 0..h {
        for x in 0..cols {
            let o = (y * w + x) * 3;
            let v = (77 * rgb[o] as i64 + 151 * rgb[o + 1] as i64 + 28 * rgb[o + 2] as i64) >> 8;
            p.push(v.clamp(0, 255) as u8);
        }
    }
    Ok(Grey { p, h, w: cols })
}

/// pyramid.bilinear_q10(src, dstw, dsth, scale, cx16, cy16)
pub fn bilinear_q10(src: &Grey, dstw: usize, dsth: usize, scale: i64, cx16: i64, cy16: i64) -> R<Grey> {
    let (srch, srcw) = (src.h as i64, src.w as i64);
    if srch < 2 || srcw < 2 { return Err("bilinear source smaller than 2x2".into()); }
    if scale == 0 { return Err("bilinear scale 0".into()); }
    let cxd = 8 * (dstw as i64 - 1); let cyd = 8 * (dsth as i64 - 1);
    let split = |s: i64| { let i0 = tdiv(s, 16); (i0, tdiv(s << 10, 16) - (i0 << 10)) };
    let xs: Vec<(bool, i64, i64)> = (0..dstw as i64).map(|i| {
        let sx = tdiv((16 * i - cxd) << 10, scale) + cx16;
        let (ix, fx) = split(sx);
        (sx >= 0 && sx <= 16 * srcw - 32, ix.clamp(0, srcw - 2), fx)
    }).collect();
    let mut p = Vec::with_capacity(dstw * dsth);
    let f = |y: i64, x: i64| src.p[(y * srcw + x) as usize] as i64;
    for j in 0..dsth as i64 {
        let sy = tdiv((16 * j - cyd) << 10, scale) + cy16;
        let (iy, fy) = split(sy);
        let oky = sy >= 0 && sy <= 16 * srch - 32;
        let iyc = iy.clamp(0, srch - 2);
        for &(okx, ixc, fx) in &xs {
            if !(oky && okx) { p.push(0); continue; }
            let row1 = f(iyc + 1, ixc) * (1024 - fx) + f(iyc + 1, ixc + 1) * fx;
            let row0 = f(iyc, ixc) * (1024 - fx) + f(iyc, ixc + 1) * fx;
            let t = row1 * fy + row0 * (1024 - fy);
            p.push((t >> 20) as u8);
        }
    }
    Ok(Grey { p, h: dsth, w: dstw })
}

/// pyramid.halve(img): 2x2 box mean (>> 2) on the floor(h/2) x floor(w/2) grid
pub fn halve(a: &Grey) -> Grey {
    let (h2, w2) = (a.h / 2, a.w / 2);
    let mut p = Vec::with_capacity(h2 * w2);
    for j in 0..h2 {
        for i in 0..w2 {
            let g = |y: usize, x: usize| a.p[y * a.w + x] as i64;
            p.push(((g(2 * j, 2 * i) + g(2 * j, 2 * i + 1) + g(2 * j + 1, 2 * i) + g(2 * j + 1, 2 * i + 1)) >> 2) as u8);
        }
    }
    Grey { p, h: h2, w: w2 }
}

/// pyramid.C_SCALE
pub const C_SCALE: f64 = 0.7936;

/// pyramid.level_dims(rows, cols, short0) -> ([(rows, cols); 3], [s0, s1, s2])
pub fn level_dims(rows: i64, cols: i64, short0: i64) -> R<([(i64, i64); 3], [i64; 3])> {
    if rows <= 0 || cols <= 0 { return Err("level_dims of an empty image".into()); }
    let s1 = (short0 as f64 * C_SCALE + 0.5) as i64;
    let s2 = (s1 as f64 * C_SCALE + 0.5) as i64;
    let s = [short0, s1, s2];
    let d = |sk: i64| if cols < rows { ((rows * sk).div_euclid(cols), sk) } else { (sk, (cols * sk).div_euclid(rows)) };
    Ok(([d(s[0]), d(s[1]), d(s[2])], s))
}

/// pyramid.nodes_from_luma(Y, nlev): [node][level] for the three scale nodes
pub fn nodes_from_luma(y: &Grey, nlev: usize) -> R<Vec<Vec<Grey>>> {
    let (dims, s) = level_dims(y.h as i64, y.w as i64, 384)?;
    let mut base = vec![y.clone()];
    for k in 1..3 {
        let (r, c) = dims[k];
        if r < 0 || c < 0 { return Err("negative node size".into()); }
        base.push(bilinear_q10(y, c as usize, r as usize, tdiv(s[k] << 10, s[0]), 8 * (y.w as i64 - 1), 8 * (y.h as i64 - 1))?);
    }
    Ok(base.into_iter().map(|b| {
        let mut lv = vec![b];
        for _ in 1..nlev.max(1) { let n = halve(lv.last().unwrap()); lv.push(n); }
        lv
    }).collect())
}
