//! The class stage's integer part (FDIA 0x2ec88) and the upstream dict it feeds, as fdia/classstage:
//! - `class_stage_2ec88`: cls_port.class_stage_2ec88 (class table a5, class weights, subject means s73c..s748);
//! - `upstream_from_classes`: the part of class_stage.upstream_for_frame after `class_maps`: dmask with the class map
//!   (analysis::dmask), the lattice luminance, 0x2ec88 and the upstream dict U for analysis::estimate_from_image.
//!
//! - `upstream_for_frame`: calls the clean-room `class_own::class_maps_own` producer (`0x3bea0`, `0x397c8`, `0x2e8b8`)
//!   and feeds its `(n, scores, cls)` outputs into `upstream_from_classes`.
//!
//! Integer maths is Python's: `cdiv` truncates; Python ints are unbounded, the sums here stay far below 2^63.
//! The weight `ftol(((ax / 2.0) * 15.0) / 40.0 + 6.25)` keeps Python's float order.

use crate::analysis::{cdiv, dmask, ftol, ClassU, Px, Upstream};

type R<T> = Result<T, String>;

/// cls_port.class_stage_2ec88's dict: a5 rows (id, count, score, weight, share), the subject means, s74c (the
/// luminance threshold), w7a220, flag and N (lattice pixels minus the rejected ones).
#[derive(Clone, Debug, PartialEq)]
pub struct Cls2ec88 {
    pub a5: Vec<[i64; 5]>,
    pub s73c: i64,
    pub s740: i64,
    pub s744: i64,
    pub s748: i64,
    pub s74c: i64,
    pub w7a220: i64,
    pub flag: i64,
    pub n: i64,
}

/// cls_port.class_stage_2ec88(cls, n, scores, lum, ninv): None when n == 0 (as Python).
/// cls = lattice class bytes, scores = one per class (at least n), lum = lattice luminance (same length as cls).
pub fn class_stage_2ec88(cls: &[u8], n: usize, scores: &[i64], lum: &[i64], ninv: i64) -> R<Option<Cls2ec88>> {
    if n == 0 { return Ok(None); }
    if lum.len() != cls.len() { return Err(format!("lum has {} values, cls {}", lum.len(), cls.len())); }
    if scores.len() < n { return Err(format!("{} scores for {} classes", scores.len(), n)); }
    let big_n = cls.len() as i64 - ninv;
    // np.bincount(..., minlength=101): length max(101, max class + 1); cc[k + 1] beyond it raises IndexError
    let nb = 101usize.max(cls.iter().map(|&c| c as usize + 1).max().unwrap_or(0));
    if n + 1 > nb { return Err(format!("class {} is outside the bincount (length {})", n, nb)); }
    let (mut cc, mut ss) = (vec![0i64; nb], vec![0i64; nb]);
    let (mut mn, mut mx) = (0xFFFFi64, 0i64);
    let mut any = false;
    for (i, &c) in cls.iter().enumerate() {
        if c == 0 { continue; }
        cc[c as usize] += 1;
        ss[c as usize] += lum[i];
        if !any { mn = lum[i]; mx = lum[i]; any = true; } else { mn = mn.min(lum[i]); mx = mx.max(lum[i]); }
    }
    let thr = cdiv(mn + mx, 2)?;
    let (mut cc2, mut ss2) = (vec![0i64; nb], vec![0i64; nb]);
    for (i, &c) in cls.iter().enumerate() {
        if c != 0 && lum[i] >= thr {
            cc2[c as usize] += 1;
            ss2[c as usize] += lum[i];
        }
    }
    let mut mean1 = Vec::with_capacity(n);
    let mut mean2 = Vec::with_capacity(n);
    for k in 0..n {
        let c = cc[k + 1] & 0xFFFF;
        mean1.push(if c != 0 { cdiv(ss[k + 1], c)? } else { 0 });
        mean2.push(if cc2[k + 1] != 0 { cdiv(ss2[k + 1], cc2[k + 1])? } else { 0 });
    }
    let mut mxc = (0..n).map(|k| cc[k + 1]).max().unwrap_or(0).max(0);
    let lim = cdiv(3 * big_n, 100)?;
    if mxc > lim { mxc = lim; }
    let (mut s30, mut s38, mut s2c, mut s34, mut s40, mut s48, mut s3c, mut s44) = (0i64, 0i64, 0i64, 0i64, 0i64, 0i64, 0i64, 0i64);
    let mut a5 = Vec::with_capacity(n);
    for k in 0..n {
        let c = cc[k + 1];
        let score = scores[k] & 0xFFFF;
        let share = if big_n != 0 { cdiv(c * 1000, big_n)? } else { 0 };
        let ax = score.min(100);
        let mut w;
        if ax >= 20 {
            w = ftol(((ax as f64 / 2.0) * 15.0) / 40.0 + 6.25)? & 0xFFFF;
            let cn2 = cc2[k + 1];
            s30 += c * w;
            s38 += w * cn2;
            s2c += w * (mean1[k] * c);
            s34 += w * (mean2[k] * cn2);
            s40 += c;
            s48 += cn2;
            s3c += mean1[k] * c;
            s44 += mean2[k] * cn2;
        } else {
            w = 0;
        }
        if c != 0 {
            let mut q = cdiv(100 * mxc, c)?;
            if q < 100 { q = 100; }
            w = cdiv(w * q, 100)? & 0xFFFF;
            if w >= 100 { w = 100; }
        }
        a5.push([k as i64 + 1, c, score, w, share]);
    }
    let a: i64 = a5.iter().map(|r| r[1] * r[2]).sum();
    let b: i64 = (0..n).map(|k| mean1[k] * a5[k][1] * a5[k][2]).sum();
    let w7a220 = if a != 0 { cdiv(b, a)? } else { 0 };
    let s740 = if s30 != 0 { cdiv(s2c, s30)? } else { 0 };
    let s748 = if s38 != 0 { cdiv(s34, s38)? } else { 0 };
    let s73c = if s40 != 0 { cdiv(s3c, s40)? } else { 0 };
    let s744 = if s48 != 0 { cdiv(s44, s48)? } else { 0 };
    let flag = a5.iter().any(|r| r[3] != 0) as i64;
    Ok(Some(Cls2ec88 { a5, s73c, s740, s744, s748, s74c: thr, w7a220, flag, n: big_n }))
}

/// Output of the class map producer (number of classes, per-class scores, lattice class map).
#[derive(Clone, Debug, PartialEq)]
pub struct ClassMaps {
    pub n: u8,
    pub scores: Vec<i64>,
    pub cls: Vec<u8>,
}

/// class_stage.upstream_for_frame(img_s, img_post, pix_s, W, H, pix_lum) in full: clean-room `class_own::class_maps_own`
/// (subject segmentation + kao template matching + lattice projection) then `upstream_from_classes`.
/// img_s (h x w x 3) and img_post (ph x pw x 3) as u16; pix_s / pix_lum the lattices (W*H).
/// Returns U and the class maps (n, scores, cls).
pub fn upstream_for_frame(img_s: &[u16], w: usize, h: usize, post: &[u16], pw: usize, ph: usize, pix_s: &[Px], lw: i64, lh: i64, pix_lum: Option<&[Px]>,
                          tbl: &[i16], par: &[u8]) -> R<(Upstream, ClassMaps)> {
    let (n, scores, cls) = crate::class_own::class_maps_own(img_s, w, h, post, pw, ph, tbl, par)?;
    let cm = ClassMaps { n, scores, cls };
    let (u, _) = upstream_from_classes(pix_s, pix_lum, lw, lh, cm.n as usize, &cm.scores, &cm.cls)?;
    Ok((u, cm))
}

/// class_stage.upstream_for_frame after class_maps: n, scores, cls = class_maps' outputs (cls = the lattice class map,
/// used only when n > 0), pix_s = the table-mapped lattice for dmask, pix_lum = the lattice for the subject luminance
/// (None = pix_s), w, h = lattice dims. Returns U (zmap None, b = 0) and the 0x2ec88 table (None when n == 0).
pub fn upstream_from_classes(pix_s: &[Px], pix_lum: Option<&[Px]>, w: i64, h: i64, n: usize, scores: &[i64], cls: &[u8]) -> R<(Upstream, Option<Cls2ec88>)> {
    let (valid, wflag, ninv) = dmask(pix_s, w, h, if n != 0 { Some(cls) } else { None })?;
    let lp = pix_lum.unwrap_or(pix_s);
    let lum: Vec<i64> = lp.iter().map(|p| (p[0] + p[1] + p[2]).div_euclid(3)).collect();
    let r = if n != 0 { class_stage_2ec88(cls, n, scores, &lum, ninv)? } else { None };
    let cl = match &r {
        None => ClassU { cls: vec![0u8; (w * h) as usize], ..ClassU::default() },
        Some(r) => ClassU {
            cls: cls.to_vec(),
            clsw: r.a5.iter().map(|a| (a[0], a[3])).collect(),
            usecls: true,
            ncls_any: true,
            s73c: r.s73c,
            s740: r.s740,
            s744: r.s744,
            s748: r.s748,
        },
    };
    Ok((Upstream { valid, wflag, zmap: None, cl, b: 0 }, r))
}
