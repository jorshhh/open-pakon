//! Task F4: the face detector's second-stage verifier, a copy of fdia/face/verify.py (FdiaSetup.dll 0x1007cf54 and callees).
//!
//! check_patch rotates a patch (tables of 0x1007cc30), builds the three-level descriptor pyramid (0x10092760, box filters
//! 0x10093918 / 0x100948f4) and runs the 800-stage lookup classifier 0x1007aac0 over every 32x32 window (0x1007b484).
//! Integer arithmetic wraps as numpy's int32 does. The Fuji tables come in as one blob (fdia/face/verify_bytes.py):
//! stage 800x8 i16, thr 800x2 i16, score 800x256 i16, lut64 64 u8, lut256 256 u8, all little-endian.
//! Any case where Python raises (an index out of range) is an Err.

const NST: usize = 800;
const ROT_C: f64 = 0.866;
const ROT_S: f64 = 0.5;

pub struct Tables { stage: Vec<[i16; 8]>, thr: Vec<[i16; 2]>, score: Vec<i16>, lut64: [u8; 64], lut256: [u8; 256] }

pub const BLOB_LEN: usize = NST * 16 + NST * 4 + NST * 512 + 64 + 256;

impl Tables {
    pub fn decode(b: &[u8]) -> Result<Tables, String> {
        if b.len() != BLOB_LEN { return Err(format!("verify blob: {} bytes, want {}", b.len(), BLOB_LEN)); }
        let w = |o: usize| i16::from_le_bytes([b[o], b[o + 1]]);
        let mut o = 0;
        let mut stage = Vec::with_capacity(NST);
        for _ in 0..NST { let mut e = [0i16; 8]; for v in e.iter_mut() { *v = w(o); o += 2; } stage.push(e); }
        let mut thr = Vec::with_capacity(NST);
        for _ in 0..NST { thr.push([w(o), w(o + 2)]); o += 4; }
        let score: Vec<i16> = (0..NST * 256).map(|i| w(o + 2 * i)).collect();
        o += NST * 512;
        let mut lut64 = [0u8; 64]; lut64.copy_from_slice(&b[o..o + 64]); o += 64;
        let mut lut256 = [0u8; 256]; lut256.copy_from_slice(&b[o..o + 256]);
        for e in &stage { if !(1..=3).contains(&e[0]) || !(1..=3).contains(&e[4]) { return Err("verify blob: stage level outside 1..3".into()); } }
        Ok(Tables { stage, thr, score, lut64, lut256 })
    }
}

/// ROT_A (`a`) / ROT_B (`b`) of verify._rot_tables at [8:52, 8:52]: (dx, dy) for iy, ix in -22..22
fn rot(b: bool, r: usize, c: usize) -> (i64, i64) {
    let iy = r as f64 - 22.0; let ix = c as f64 - 22.0;
    if !b { ((ROT_C * ix + ROT_S * iy + ROT_S).trunc() as i64, (ROT_C * iy - ix * ROT_S + ROT_S).trunc() as i64) }
    else { ((ROT_C * ix - ROT_S * iy + ROT_S).trunc() as i64, (ix * ROT_S + ROT_C * iy + ROT_S).trunc() as i64) }
}

/// verify._rotate: 44x44 patch read through the rotation table, clamped, by flat index into buf
pub fn rotate(buf: &[u8], w: usize, h: usize, b: bool) -> Result<Vec<u8>, String> {
    let (h2, w2) = ((h / 2) as i64, (w / 2) as i64);
    let mut o = vec![0u8; 44 * 44];
    for r in 0..44 { for c in 0..44 {
        let (mut dx, mut dy) = rot(b, r, c);
        let ty = h2 + dy; let ty = if ty < 0 { dy = -h2; 0 } else { ty }; if ty > 0x2b { dy = 0x2b - h2; }
        let tx = w2 + dx; let tx = if tx < 0 { dx = -w2; 0 } else { tx }; if tx > 0x2b { dx = 0x2b - w2; }
        let i = (h2 + dy) * w as i64 + (w2 + dx);
        if i < 0 || i as usize >= buf.len() { return Err("rotate: index outside the buffer".into()); }
        o[r * 44 + c] = buf[i as usize];
    } }
    Ok(o)
}

/// one level image (H, W, 2) of descriptor codes
pub struct Level { pub h: usize, pub w: usize, pub d: Vec<[u8; 2]> }

fn box11(a: &[i32], h: usize, w: usize) -> Vec<i32> {
    // clamp-padded 11x11 sum in int64 (exact), then cast to int32
    let cl = |v: i64, n: usize| v.clamp(0, n as i64 - 1) as usize;
    let mut rows = vec![0i64; h * w];
    for y in 0..h { for x in 0..w { let mut s = 0i64; for d in -5..=5i64 { s += a[y * w + cl(x as i64 + d, w)] as i64; } rows[y * w + x] = s; } }
    let mut o = vec![0i32; h * w];
    for y in 0..h { for x in 0..w { let mut s = 0i64; for d in -5..=5i64 { s += rows[cl(y as i64 + d, h) * w + x]; } o[y * w + x] = s as i32; } }
    o
}

/// verify._smooth5 along rows (axis 0, `vert`) or columns (axis 1); borders zero
fn smooth5(a: &[i32], h: usize, w: usize, vert: bool) -> Vec<i32> {
    let mut o = vec![0i32; h * w];
    let n = if vert { h } else { w };
    if n <= 4 { return o; }
    let st = if vert { w } else { 1 };
    for y in 0..h { for x in 0..w {
        let i = if vert { y } else { x };
        if i < 2 || i >= n - 2 { continue; }
        let p = y * w + x;
        let s = a[p - st].wrapping_add(a[p + st]).wrapping_add(a[p].wrapping_mul(3)).wrapping_mul(2);
        o[p] = s.wrapping_sub(a[p - 2 * st].wrapping_add(a[p + 2 * st]));
    } }
    o
}

/// verify.descriptors(img, levels)
pub fn descriptors(img: &[u8], h0: usize, w0: usize, levels: usize) -> Vec<Level> {
    let mut m0: Vec<i32> = img.iter().map(|&v| v as i32).collect();
    let (mut h, mut w) = (h0, w0);
    let mut out = Vec::with_capacity(levels);
    for _ in 0..levels {
        let (hh, ww) = (h, w);
        let mut v2 = vec![0i32; h * w];
        if h > 2 { for y in 1..h - 1 { for x in 0..w {
            v2[y * w + x] = m0[(y - 1) * w + x].wrapping_add(m0[(y + 1) * w + x]).wrapping_sub(m0[y * w + x].wrapping_mul(2));
        } } }
        let mut l1 = m0.clone();
        for x in 0..w { l1[x] = 0; l1[(h - 1) * w + x] = 0; }
        if w > 4 { let s = smooth5(&v2, h, w, false); for y in 1..h.saturating_sub(1) { for x in 2..w - 2 { l1[y * w + x] = s[y * w + x] >> 3; } } }
        let mut m1: Vec<i32> = m0.iter().map(|v| v.wrapping_mul(8)).collect();
        if h > 4 { let s = smooth5(&m0, h, w, true); for y in 2..h - 2 { for x in 0..w { m1[y * w + x] = s[y * w + x]; } } }
        let mut l0 = vec![0i32; h * w];
        if w > 2 { for y in 0..h { for x in 1..w - 1 {
            let p = y * w + x;
            l0[p] = m1[p - 1].wrapping_add(m1[p + 1]).wrapping_sub(m1[p].wrapping_mul(2)) >> 3;
        } } }
        let mut l2 = m0.clone();
        if w > 4 { let s = smooth5(&m1, h, w, false); for y in 0..h { for x in 2..w - 2 { l2[y * w + x] = s[y * w + x] >> 6; } } }
        let sq: Vec<i32> = m0.iter().map(|v| v.wrapping_mul(*v)).collect();
        let (b2, b1) = (box11(&sq, h, w), box11(&m0, h, w));
        let mut d = vec![[0u8; 2]; h * w];
        for p in 0..h * w {
            let b = b1[p] as i64;
            let mut var = ((b2[p] as i64).wrapping_mul(0x79).wrapping_sub(b.wrapping_mul(b))) as i32;
            if var < 0x165725 { var = 0x165724; }
            for (c, l) in [l0[p], l1[p]].into_iter().enumerate() {
                let e = (l as i64).wrapping_mul(l as i64).wrapping_mul(900) as i32;
                let cnt = ((var >> 5) <= e) as u8 + ((var >> 7) <= e) as u8 + ((var >> 9) <= e) as u8;
                d[p][c] = (if l > 0 { 4 } else { 0 }) | cnt;
            }
        }
        out.push(Level { h: hh, w: ww, d });
        let (nh, nw) = (h.div_ceil(2), w.div_ceil(2));
        let mut nm = vec![0i32; nh * nw];
        for y in 0..nh { for x in 0..nw { nm[y * nw + x] = l2[2 * y * w + 2 * x]; } }
        m0 = nm; h = nh; w = nw;
    }
    out
}

/// verify._look for one position
fn look(t: &Tables, l: &Level, pose: i32, chan: i64, row: i64, col: i64, x: i64, y: i64, sh: u32) -> Result<u8, String> {
    let (hh, ww) = (l.h as i64, l.w as i64);
    let yy = row + (y >> sh); let xx = col + (x >> sh);
    let ch = if pose == 0 || pose == 2 { chan } else { (chan == 0) as i64 };
    let (last, mut r0, mut c0, mut r1, mut c1) = match pose {
        0 => (yy == hh - 1, yy, xx, yy + 1, xx),
        1 => (yy == ww - 1, xx, ww - yy - 1, xx, ww - yy - 2),
        2 => (yy == hh - 1, hh - yy - 1, ww - xx - 1, hh - yy - 2, ww - xx - 1),
        _ => (yy == ww - 1, hh - xx - 1, yy, hh - xx - 1, yy + 1),
    };
    if last {
        r0 = match pose { 0 => hh - 1, 1 => xx, 2 => 0, _ => hh - xx - 1 };
        c0 = match pose { 0 => xx, 1 => 0, 2 => ww - xx - 1, _ => ww - 1 };
        r1 = 0; c1 = 0;
    }
    for (a, n) in [(r0, hh), (r1, hh), (c0, ww), (c1, ww)] { if a < 0 || a >= n { return Err("descriptor lookup out of range".into()); } }
    if !(0..2).contains(&ch) { return Err("channel".into()); }
    let lo = l.d[(r0 * ww + c0) as usize][ch as usize];
    let hi = l.d[(r1 * ww + c1) as usize][ch as usize] << 3;
    Ok(t.lut64[if last { lo } else { hi | lo } as usize])
}

/// verify.classify for one position: Some(score) if it survives every stage and the final threshold
pub fn classify_one(t: &Tables, levels: &[Level], x: i64, y: i64, pose: i32, stype: usize) -> Result<Option<i16>, String> {
    let (nst, fin) = if stype == 0 { (800, -14i16) } else { (150, -0x1aa) };
    let mut sc = 0i16;
    for s in 0..nst {
        let e = t.stage[s].map(|v| v as i64);
        let la = levels.get((3 - e[0]) as usize).ok_or("level")?;
        let lb = levels.get((3 - e[4]) as usize).ok_or("level")?;
        let a = look(t, la, pose, e[1], e[2], e[3], x, y, (3 - e[0]) as u32)?;
        let b = look(t, lb, pose, e[5], e[6], e[7], x, y, (3 - e[4]) as u32)?;
        let k = (b as usize) | ((a as usize) << 4);
        if k >= 256 { return Err("score index out of range".into()); }
        sc = (sc as i32 + t.score[s * 256 + k] as i32) as i16;
        if sc < t.thr[s][stype] { return Ok(None); }
    }
    Ok(if sc >= fin { Some(sc) } else { None })
}

/// verify.best_score: (found, score) over the nx * ny window positions
pub fn best_score(t: &Tables, levels: &[Level], pose: i32, nx: usize, ny: usize) -> Result<(i32, i32), String> {
    let mut m = 0i32;
    for y in 0..ny { for x in 0..nx {
        if let Some(s) = classify_one(t, levels, x as i64, y as i64, pose, 0)? { m = m.max(s as i32); }
    } }
    Ok(if m > 0 { (1, m) } else { (0, 0) })
}

/// verify.check_patch(buf, w, h, pose, kind) -> (r, Some(score)) or (0, None)
pub fn check_patch(t: &Tables, buf: &[u8], w: usize, h: usize, pose: i32, kind: i32) -> Result<(i32, Option<i32>), String> {
    if !(0..4).contains(&pose) { return Err("pose".into()); }
    let rotated;
    let (mut src, mut w, mut h) = (buf, w, h);
    if [30, 120, 210, 300].contains(&kind) { rotated = rotate(src, w, h, true)?; src = &rotated; w = 44; h = 44; }
    else if [-30, 60, 150, 240].contains(&kind) { rotated = rotate(src, w, h, false)?; src = &rotated; w = 44; h = 44; }
    let (nx, ny) = if pose == 0 || pose == 2 { (w as i64, h as i64) } else { (h as i64, w as i64) };
    let (nx, ny) = (nx - 0x20, ny - 0x20);
    if nx < 1 || ny < 1 { return Ok((0, None)); }
    if src.len() < w * h { return Err("patch larger than the buffer".into()); }
    let patch = &src[..w * h];
    let (r, sc) = best_score(t, &descriptors(patch, h, w, 3), pose, nx as usize, ny as usize)?;
    if r == 1 { return Ok((r, Some(sc))); }
    let eq: Vec<u8> = patch.iter().map(|&v| t.lut256[v as usize]).collect();
    let (r, sc) = best_score(t, &descriptors(&eq, h, w, 3), pose, nx as usize, ny as usize)?;
    Ok((r, Some(sc)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rot_centre() { assert_eq!(rot(false, 22, 22), (0, 0)); assert_eq!(rot(true, 22, 22), (0, 0)); }
    #[test]
    fn descriptor_shapes() {
        let img: Vec<u8> = (0..33 * 40).map(|i| (i * 37 % 251) as u8).collect();
        let l = descriptors(&img, 33, 40, 3);
        assert_eq!((l[1].h, l[1].w, l[2].h, l[2].w), (17, 20, 9, 10));
    }
}
