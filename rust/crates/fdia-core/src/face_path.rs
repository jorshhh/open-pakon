//! The class stage for frames WITH face rectangles (task F1) and the class-stage roll DENSITY, as fdia/classstage:
//! - `paint`: face_path.paint (FDIA 0x3d1b4: rectangle i painted as class i + 1 into a byte map);
//! - `label_filter`: face_path.label_filter (0x31e78: keep a label where the chromaticity cell's word in the 64x64
//!   table is >= 2; s73c = s744 = mean luminance of the kept pixels);
//! - `class_weights`: face_path.class_weights (0x2f450: class table a5, s740 = s748, b);
//! - `chroma_image`: class_stage.chroma_image (the 0x31e78 chromaticity and luminance images);
//! - `upstream_face`: class_stage.upstream_face (paint, label filter, thin map, dmask with the classes, class weights, U);
//! - `analyse_roll`: pipeline_cls.analyse_roll's class part (per frame MapShift(FILM_END), upstream_face for frames with
//!   face boxes, class_stage.upstream_for_frame for the others, estimate_from_image, the roll blend, dens_s / dens_beta),
//!   the roll-level entry for Rust callers (images + face boxes -> per-frame class-stage DENSITY).
//!
//! The face boxes are an input ((cx, cy, w, h, weight) per face, from the stored records or the face detector, which is
//! not here). Integer maths is Python's: `cdiv` truncates, `//` floors. Where Python raises, Rust returns Err.

use crate::analysis::{blend, blend_weights, cdiv, clampi, dmask, estimate_from_image, fdiv, ftol, map_q, roll_contrast, roll_film_end, stats_px, ClassU, Fuji, Px, Stats, Upstream};
use crate::uo_comp::{map_image, map_shift, post_lattice, Post};
use crate::{class_stage, units};

type R<T> = Result<T, String>;

/// One face rectangle: (cx, cy, w, h, weight)
pub type Rect = [i64; 5];

/// The Fuji data the class roll reads, as bytes: NegaRefParam.dat (at least its first 0x4000 bytes), NegaAeParam.dat,
/// tbl_36054 (8192 B), the kao par blob and the 0x31e78 table `tbl` (8192 B) (fdia/classstage/fuji_bytes.py).
pub struct ClsData {
    pub f: Fuji,
    pub tbl36054: Vec<i16>,
    pub par: Vec<u8>,
    pub tbl: Vec<i16>,
}

fn words16(b: &[u8], what: &str) -> R<Vec<i16>> {
    if b.len() != 8192 { return Err(format!("{} has {} bytes, needs 8192", what, b.len())); }
    Ok(b.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes([c[0], c[1]])).collect())
}

impl ClsData {
    pub fn new(nega_ref: &[u8], nega_ae: &[u8], tbl_36054: &[u8], par: &[u8], tbl: &[u8]) -> R<ClsData> {
        Ok(ClsData { f: Fuji::new(nega_ref, nega_ae)?, tbl36054: words16(tbl_36054, "tbl_36054")?, par: par.to_vec(), tbl: words16(tbl, "tbl")? })
    }
}

/// face_path.paint(recs, w, h): the (h, w) class byte map (rectangle i -> class i + 1, later ones paint over earlier ones)
pub fn paint(recs: &[Rect], w: usize, h: usize) -> R<Vec<u8>> {
    if w == 0 || h == 0 { return Err(format!("empty map {}x{}", w, h)); }
    if recs.len() > 255 { return Err(format!("{} rectangles: class {} does not fit uint8", recs.len(), recs.len())); }
    let (wi, hi) = (w as i64, h as i64);
    let mut m = vec![0u8; w * h];
    for (i, r) in recs.iter().enumerate() {
        let [cx, cy, rw, rh, _] = *r;
        let x0 = cx.checked_sub(cdiv(rw, 2)?).ok_or("rectangle overflow")?;
        let y0 = cy.checked_sub(cdiv(rh, 2)?).ok_or("rectangle overflow")?;
        let x0 = clampi(x0, 0, wi - 1);
        let y0 = clampi(y0, 0, hi - 1);
        let x1 = clampi(x0.checked_add(rw).ok_or("rectangle overflow")? - 1, 0, wi - 1);
        let y1 = clampi(y0.checked_add(rh).ok_or("rectangle overflow")? - 1, 0, hi - 1);
        for y in y0..=y1 {
            for x in x0..=x1 { m[y as usize * w + x as usize] = (i + 1) as u8; }
        }
    }
    Ok(m)
}

/// face_path.label_filter(full, chroma, lum): chroma and lum are (h, w, 3) images (h * w = full.len()), tbl the 64x64 words.
/// Returns the filtered map and s = cdiv(sum of (R+G+B)//3 of lum over the kept labelled pixels, their count) (0 when none).
pub fn label_filter(full: &[u8], chroma: &[i64], lum: &[i64], tbl: &[i16]) -> R<(Vec<u8>, i64)> {
    let n = full.len();
    if chroma.len() != 3 * n || lum.len() != 3 * n { return Err("label_filter: images do not match the map".into()); }
    if tbl.len() != 4096 { return Err("label_filter: tbl must have 4096 words".into()); }
    let mut out = vec![0u8; n];
    let (mut cnt, mut sm) = (0i64, 0i64);
    for i in 0..n {
        let c = &chroma[3 * i..3 * i + 3];
        let c1 = (c[0] - c[1]) / 4 + 25;
        let c2 = (c[2] - c[1]) / 4 + 31;
        let hit = (0..64).contains(&c1) && (0..64).contains(&c2) && tbl[((c2 << 6) + c1) as usize] >= 2;
        if hit && full[i] != 0 {
            out[i] = full[i];
            let l = &lum[3 * i..3 * i + 3];
            cnt += 1;
            sm += fdiv(l[0] + l[1] + l[2], 3)?;
        }
    }
    Ok((out, if cnt != 0 { cdiv(sm, cnt)? } else { 0 }))
}

/// face_path.class_weights' dict: a5 rows (id, count, score, weight, share), s740 (= s748) and b
#[derive(Clone, Debug, PartialEq)]
pub struct ClassWeights {
    pub a5: Vec<[i64; 5]>,
    pub s740: i64,
    pub s748: i64,
    pub b: i64,
}

/// face_path.class_weights(cls, n, scores, lum, Ninv) (0x2f450): cls = lattice class map, scores one per class, lum the
/// lattice luminance.
pub fn class_weights(cls: &[u8], n: usize, scores: &[i64], lum: &[i64], ninv: i64) -> R<ClassWeights> {
    if lum.len() != cls.len() { return Err(format!("lum has {} values, cls {}", lum.len(), cls.len())); }
    if scores.len() < n { return Err(format!("{} scores for {} classes", scores.len(), n)); }
    let p0 = cls.len() as i64;
    let big_n = p0 - ninv;
    // np.bincount(cls[sel], minlength=101): length max(101, max selected class + 1); cc[k + 1] beyond it raises IndexError
    let nb = 101usize.max(cls.iter().filter(|&&c| c != 0).map(|&c| c as usize + 1).max().unwrap_or(0));
    if n + 1 > nb { return Err(format!("class {} is outside the bincount (length {})", n, nb)); }
    let (mut cc, mut ss) = (vec![0i64; nb], vec![0i64; nb]);
    for (i, &c) in cls.iter().enumerate() {
        if c != 0 { cc[c as usize] += 1; ss[c as usize] += lum[i]; }
    }
    if ss.iter().any(|v| v.abs() >= 1 << 53) { return Err("luminance sum beyond float64's exact integers".into()); }
    let mean: Vec<i64> = (0..n).map(|k| if cc[k + 1] != 0 { cdiv(ss[k + 1], cc[k + 1]) } else { Ok(0) }).collect::<R<_>>()?;
    let mx = (0..n).map(|k| cc[k + 1]).max().unwrap_or(0).max(0);
    let mut a = ftol(0.03 * big_n as f64)?;
    let mut b = ftol(0.0005 * p0 as f64)?;
    if b < 4 { b = 4; }
    if a >= mx { a = mx; }
    let mut a5 = Vec::with_capacity(n);
    let (mut sumcnt, mut summean) = (0i64, 0i64);
    for k in 0..n {
        let c = cc[k + 1];
        let score = scores[k] & 0xFFFF;
        let share = if big_n != 0 { cdiv(1000 * c, big_n)? } else { 0 };
        let di = (cdiv(score, 3)? & 0xFFFF).min(100);
        let mut w;
        if n == 1 {
            w = di; sumcnt = c; summean = mean[k] * c;
            if c < b || di == 0 { w = 0; summean = 0; }
        } else if c < b || di == 0 {
            w = 0;
        } else {
            sumcnt += c;
            let mut q = if c != 0 { cdiv(100 * a, c)? } else { 100 };
            if q < 100 { q = 100; }
            w = (cdiv(di * q, 100)? & 0xFFFF).min(100);
            summean += mean[k] * c;
        }
        a5.push([k as i64 + 1, c, score, w, share]);
    }
    let s = if sumcnt != 0 { cdiv(summean, sumcnt)? } else { 0 };
    let bb = a5.iter().any(|r| r[3] != 0) as i64;
    Ok(ClassWeights { a5, s740: s, s748: s, b: bb })
}

/// class_stage.chroma_image(post, tab_final, stat): post (h, w, 3) codes, tab the frame's FILM_END table (3 x 4096),
/// px = stat["px"] (the frame's lattice). Returns (chromaticity image, luminance image), both (h, w, 3).
pub fn chroma_image(post: &[u16], tab: &[i64], px: &[Px]) -> R<(Vec<i64>, Vec<i64>)> {
    if tab.len() != 3 * 4096 { return Err("chroma_image: table must be 3x4096".into()); }
    if px.is_empty() { return Err("chroma_image: empty lattice".into()); }
    if !post.len().is_multiple_of(3) { return Err("chroma_image: image is not (h, w, 3)".into()); }
    let np_ = px.len() as i64;
    let mut out = vec![0i64; post.len()];
    let mut qq = vec![0i64; post.len()];
    for c in 0..3 {
        let m = fdiv(px.iter().map(|p| p[c]).sum::<i64>(), np_)?;
        let t = &tab[c * 4096..(c + 1) * 4096];
        let g = (((t[3000] - t[1000]) * 1024) as f64 / 2000.0).round_ties_even();
        let g = ftol(g)?;
        if !(0..4096).contains(&m) { return Err(format!("chroma_image: lattice mean {} outside the table", m)); }
        let off = (t[m as usize] - 512) - fdiv(m * g, 1024)?;
        for i in (c..post.len()).step_by(3) {
            let q = clampi(fdiv(post[i] as i64 * g, 1024)? + off, 0, 4095);
            qq[i] = q;
            out[i] = clampi(((q * 800) >> 10) - 103, 0, 1023);
        }
    }
    Ok((out, qq))
}

/// class_stage.upstream_face(recs, img_s, pix_s, W, H, chroma_img, filt=True, lum_img) for an image of w x h: chroma / lum
/// are the (h, w, 3) images of the 0x31e78 filter, pix_s the table-mapped lattice (lw * lh). Returns U and the class weights.
pub fn upstream_face(recs: &[Rect], w: usize, h: usize, pix_s: &[Px], lw: i64, lh: i64, chroma: &[i64], lum: &[i64], tbl: &[i16]) -> R<(Upstream, ClassWeights)> {
    let full = paint(recs, w, h)?;
    let (full, s73) = label_filter(&full, chroma, lum, tbl)?;
    let lat = units::lattice(h as i64, w as i64, 5)?;
    let cls: Vec<u8> = lat.ys.iter().zip(&lat.xs).map(|(&y, &x)| {
        if y < 0 || x < 0 || y as usize >= h || x as usize >= w { return Err(format!("lattice point {},{} outside", y, x)); }
        Ok(full[y as usize * w + x as usize])
    }).collect::<R<_>>()?;
    let (valid, wflag, ninv) = dmask(pix_s, lw, lh, Some(&cls))?;
    let lp: Vec<i64> = pix_s.iter().map(|p| (p[0] + p[1] + p[2]).div_euclid(3)).collect();
    let scores: Vec<i64> = recs.iter().map(|r| r[4]).collect();
    let r = class_weights(&cls, recs.len(), &scores, &lp, ninv)?;
    let cl = ClassU { cls, clsw: r.a5.iter().map(|a| (a[0], a[3])).collect(), usecls: true, ncls_any: true, s73c: s73, s740: r.s740, s744: s73, s748: r.s748 };
    Ok((Upstream { valid, wflag, zmap: None, cl, b: r.b }, r))
}

/// One frame of pipeline_cls.analyse_roll: the DENSITY offset (after dens_s / dens_beta), ml, d, est and n_classes
#[derive(Clone, Debug, PartialEq)]
pub struct ClsFrame {
    pub off: f64,
    pub ml: i64,
    pub d: i64,
    pub est: i64,
    pub n_classes: i64,
}

/// analyse_roll's result: per frame the class values, the FILM_END tables used, and (when the tables were computed here)
/// roll_contrast's (c', gain, offset) per frame, as pipeline.analyse_roll has them.
#[derive(Clone, Debug, PartialEq)]
pub struct ClsRoll {
    pub frames: Vec<ClsFrame>,
    pub tabs: Vec<Vec<i64>>,
    pub contrast: Option<Vec<(i64, f64, f64)>>,
}

/// pipeline_cls.analyse_roll(frames_post, params, faces, win) with uo_tables / uo_words None: ims = the front-end-applied
/// images of the roll (pipeline.fe_apply; the post images themselves at the identity front end), faces = per frame the
/// face rectangles (None or an empty list = no face), tabs = the roll's FILM_END tables (None: roll_film_end here, and
/// roll_contrast with them). dens_s / dens_beta as pipeline's params.
pub fn analyse_roll(d: &ClsData, ims: &[Post], faces: Option<&[Vec<Rect>]>, tabs: Option<&[Vec<i64>]>, dens_s: f64, dens_beta: f64, win: usize, workers: usize) -> R<ClsRoll> {
    let n = ims.len();
    if n == 0 { return Err("empty roll".into()); }
    if faces.is_some_and(|f| f.len() != n) { return Err("faces: one list per frame".into()); }
    if tabs.is_some_and(|t| t.len() != n || t.iter().any(|x| x.len() != 3 * 4096)) { return Err("tabs: one 3x4096 table per frame".into()); }
    let bs: Vec<(usize, usize)> = (0..n).map(|j| (j, j + 1)).collect();
    let lat = crate::render8::par_map(&bs, workers, |j, _| {
        let (px, lw, lh) = post_lattice(ims[j])?;
        let st = stats_px(&d.f, &px, (lw, lh))?;
        Ok((st, lw, lh))
    })?;
    let dims: Vec<(i64, i64)> = lat.iter().map(|x| (x.1, x.2)).collect();
    let stats: Vec<Stats> = lat.into_iter().map(|x| x.0).collect();
    let (tabs, contrast) = match tabs {
        Some(t) => (t.to_vec(), None),
        None => {
            let t: Vec<Vec<i64>> = crate::render8::par_map(&bs, workers, |j, _| Ok(roll_film_end(&d.f, &stats, j)?.tabs))?;
            let c = roll_contrast(&d.f, &stats, &t, &dims)?;
            (t, Some(c))
        }
    };
    let per = crate::render8::par_map(&bs, workers, |j, _| {
        let p = ims[j];
        let (lw, lh) = dims[j];
        let px = &stats[j].px;
        let q = map_shift(&tabs[j], true)?;
        let pix_s = map_q(&q, px)?;
        let recs: &[Rect] = match faces { Some(f) => &f[j], None => &[] };
        let tbl = if n >= 13 { &d.tbl } else { &d.tbl36054 };
        let (u, nc) = if !recs.is_empty() {
            let (cimg, qimg) = chroma_image(p.img, &tabs[j], px)?;
            let (u, _) = upstream_face(recs, p.w, p.h, &pix_s, lw, lh, &cimg, &qimg, tbl)?;
            (u, recs.len() as i64)
        } else {
            let img_s = map_image(&q, p.img)?;
            let (u, cm) = class_stage::upstream_for_frame(&img_s, p.w, p.h, p.img, p.w, p.h, &pix_s, lw, lh, None, tbl, &d.par)?;
            (u, cm.n as i64)
        };
        let r = estimate_from_image(&d.f, px, &q, &u, lw, lh, None)?;
        Ok((512 - r.density - r.ml, r.ml, r.est, nc))
    })?;
    let dd: Vec<i64> = per.iter().map(|x| x.0).collect();
    let bl = blend(&dd, &blend_weights(&d.f, &stats, win)?)?;
    let mut off: Vec<f64> = (0..n).map(|t| (512 - per[t].1 - bl[t]) as f64).collect();
    if dens_s != 1.0 {
        off = (0..n).map(|t| off[t] + (1.0 - dens_s) * ((474.0 - per[t].1 as f64) - off[t])).collect();
    }
    if dens_beta != 0.0 {
        let mean = crate::pivot::pairwise_sum(&|i| off[i], 0, n) / n as f64;
        off = off.iter().map(|&o| o + dens_beta * (mean - o)).collect();
    }
    let frames = (0..n).map(|t| ClsFrame { off: off[t], ml: per[t].1, d: per[t].0, est: per[t].2, n_classes: per[t].3 }).collect();
    Ok(ClsRoll { frames, tabs, contrast })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paint_clips_and_overwrites() {
        let m = paint(&[[1, 1, 3, 3, 50], [3, 3, 2, 2, 7], [-5, 0, 1, 1, 1]], 4, 4).unwrap();
        assert_eq!(&m[..4], &[3, 1, 1, 0]);
        assert_eq!(m[2 * 4 + 2], 2);
        assert_eq!(m[3 * 4 + 3], 2);
        assert!(paint(&[[0; 5]; 256], 4, 4).is_err());
    }

    #[test]
    fn class_weights_single_and_many() {
        let cls = vec![0u8, 1, 1, 1, 1, 2, 2, 2, 2, 2];
        let lum = vec![10i64, 20, 22, 24, 26, 30, 30, 30, 30, 31];
        let r = class_weights(&cls, 2, &[90, 300], &lum, 0).unwrap();
        assert_eq!(r.a5[0], [1, 4, 90, 30, 400]);
        assert_eq!(r.a5[1][3], 100);
        assert_eq!(r.b, 1);
        let r1 = class_weights(&cls, 1, &[2], &lum, 0).unwrap();
        assert_eq!((r1.a5[0][3], r1.s740, r1.b), (0, 0, 0));
    }
}
