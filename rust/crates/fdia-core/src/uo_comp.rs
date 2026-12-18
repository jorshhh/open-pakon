//! UNDER_OVER compensation glue (Session.uo_comp in fdia/gui/engine.py) without the class DENSITY:
//! - `map_shift`, `map_shift_with_uo`, `lut2`: roll_analysis.MapShift (sub512 True / False), MapShift.with_uo and the
//!   LUT2 table `T[c][q1[c]]` of uo_comp;
//! - `contrast_from`: dc_contrast.contrast_from(px, ncol, P, dims, shift=MapShift) -> (c, gain, offset);
//! - `glue`: uo_comp's DENSITY offset, CONTRAST gain (x[21] slope, TAG_CAP cap) and CONTRAST offset;
//! - `uo_comp`: all of it for one frame, with the DENSITY delta passed in (the class DENSITY: uo_roll_dens or the
//!   single-frame `_dens` difference, task C6).
//!
//! Tables are 3x4096 i64, channel-major. Float steps keep Python's order.

use crate::analysis::{clampi, contrast_c, map_q, Fuji, Px};

type R<T> = Result<T, String>;

fn chk(t: &[i64], what: &str) -> R<()> {
    if t.len() != 3 * 4096 { Err(format!("{} must be 3x4096, has {} values", what, t.len())) } else { Ok(()) }
}

/// MapShift(tabs, sub512).q: clip(tabs - 512, 0, 4095) (sub512) or clip(tabs, 0, 4095)
pub fn map_shift(tabs: &[i64], sub512: bool) -> R<Vec<i64>> {
    chk(tabs, "tables")?;
    let d = if sub512 { 512 } else { 0 };
    Ok(tabs.iter().map(|&t| clampi(t - d, 0, 4095)).collect())
}

/// T[c][q[c]] for q 3x4096 in 0..4095 (Err otherwise, numpy would wrap or raise)
pub fn lut2(t: &[i64], q: &[i64]) -> R<Vec<i64>> {
    chk(t, "UNDER_OVER table")?;
    chk(q, "tables")?;
    let mut out = vec![0i64; 3 * 4096];
    for c in 0..3 {
        for x in 0..4096 {
            let v = q[c * 4096 + x];
            if !(0..=4095).contains(&v) { return Err(format!("table value {} outside 0..4095", v)); }
            out[c * 4096 + x] = t[c * 4096 + v as usize];
        }
    }
    Ok(out)
}

/// MapShift.with_uo(tabs, uo).q = clip(uo[c][clip(tabs - 512, 0, 4095)], 0, 4095)
pub fn map_shift_with_uo(tabs: &[i64], uo: &[i64]) -> R<Vec<i64>> {
    map_shift(&lut2(uo, &map_shift(tabs, true)?)?, false)
}

/// dc_contrast.contrast_from(px, ncol, P, dims, shift=MapShift with table q): (c per mille, c / 1000, (1000 - c) * 512 / 1000)
pub fn contrast_from(f: &Fuji, px: &[Px], ncol: i64, dims: (i64, i64), q: &[i64]) -> R<(i64, f64, f64)> {
    let px_s = map_q(q, px)?;
    let c = contrast_c(f, &px_s, ncol, dims)?;
    Ok((c, c as f64 / 1000.0, ((1000 - c) * 512) as f64 / 1000.0))
}

/// uo_comp's tail: (off, coff, g). g0 / g1 = contrast_from's gain without / with UNDER_OVER, ff_* = the frame's
/// analysis values, x21 / x22 = fit x[21], x[22], cap = TAG_CAP of the tag (None = no cap).
pub fn glue(ff_off: f64, d_delta: f64, ff_g: f64, ff_coff: f64, g0: f64, g1: f64, x21: f64, x22: f64, cap: Option<f64>) -> (f64, f64, f64) {
    let off = ff_off + d_delta;
    if g1 == g0 { return (off, ff_coff, ff_g); }
    let mut g = 1.0 + x21 * (g1 - 1.0);
    if let Some(c) = cap && g > c { g = c; }
    (off, (1.0 - g) * (512.0 + x22), g)
}

/// The three MapShift tables of uo_comp: ms0 = MapShift(tab), ms1c = MapShift(q1, sub512=False) and
/// ms1 = MapShift(T[q1], sub512=False), q1 = clip(tab1 + gb, 0, 4095) (FILM_END o GRAY_BALANCE with the prior).
pub fn uo_maps(tab: &[i64], tab1: &[i64], gb: [i64; 3], t: &[i64]) -> R<(Vec<i64>, Vec<i64>, Vec<i64>)> {
    chk(tab1, "tab1")?;
    let ms0 = map_shift(tab, true)?;
    let q1: Vec<i64> = (0..3 * 4096).map(|i| clampi(tab1[i] + gb[i / 4096], 0, 4095)).collect();
    let ms1c = map_shift(&q1, false)?;
    let ms1 = map_shift(&lut2(t, &q1)?, false)?;
    Ok((ms0, ms1c, ms1))
}

/// Session.uo_comp's result for one frame
#[derive(Clone, Debug, PartialEq)]
pub struct UoComp {
    pub off: f64,
    pub coff: f64,
    pub g: f64,
    pub d_delta: f64,
}

/// Session.uo_comp for one frame with the class DENSITY delta given: lat = rm.lat[m], dims = rm.dims[m], ncol0/ncol1 and
/// tab1/gb from uo_prior, tab = the frame's FILM_END table, t = the UNDER_OVER table, ff_* = the frame's analysis.
pub fn uo_comp(f: &Fuji, lat: &[Px], dims: (i64, i64), ncol0: i64, ncol1: i64, tab: &[i64], tab1: &[i64], gb: [i64; 3], t: &[i64],
               ff_off: f64, ff_coff: f64, ff_g: f64, d_delta: f64, x21: f64, x22: f64, cap: Option<f64>) -> R<UoComp> {
    let (ms0, ms1c, _) = uo_maps(tab, tab1, gb, t)?;
    let (_, g0, _) = contrast_from(f, lat, ncol0, dims, &ms0)?;
    let (_, g1, _) = contrast_from(f, lat, ncol1, dims, &ms1c)?;
    let (off, coff, g) = glue(ff_off, d_delta, ff_g, ff_coff, g0, g1, x21, x22, cap);
    Ok(UoComp { off, coff, g, d_delta })
}

// ------------------------------------------------------------------ task C6: the class DENSITY and the whole uo_comp
use crate::analysis::{blend, blend_weights, estimate_from_image, stats_px, Est, FrameFinal, Stats};
use crate::uo_prior::{self as uop, Net, RollPrior};
use crate::{class_stage, face_path, underover, units};

/// The Fuji data uo_comp reads, as bytes (nothing compiled in): NegaRefParam.dat (whole file), NegaAeParam.dat,
/// NegaAwbParam.dat, tbl_36054 (4096 int16) and the kao par blob (fdia/classstage/fuji_bytes.py).
pub struct UoData {
    pub f: Fuji,
    pub premask: Vec<i64>,
    pub net: Net,
    pub uo: underover::Static,
    pub tbl: Vec<i16>,
    pub par: Vec<u8>,
}

impl UoData {
    pub fn new(nega_ref: &[u8], nega_ae: &[u8], nega_awb: &[u8], tbl_36054: &[u8], par: &[u8]) -> R<UoData> {
        if tbl_36054.len() != 8192 { return Err(format!("tbl_36054 has {} bytes, needs 8192", tbl_36054.len())); }
        Ok(UoData {
            f: Fuji::new(nega_ref, nega_ae)?,
            premask: uop::premask_table(nega_ref)?,
            net: Net::new(nega_awb)?,
            uo: underover::Static::new(nega_ref)?,
            tbl: tbl_36054.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes([b[0], b[1]])).collect(),
            par: par.to_vec(),
        })
    }
}

/// A frame's `_ht_post` image (h x w x 3 u16, the post-NegaInput image the class stage runs on).
#[derive(Clone, Copy)]
pub struct Post<'a> { pub img: &'a [u16], pub w: usize, pub h: usize }

/// film_end.lattice_pixels(im) and pipeline.lattice_dims(im.shape): (lattice pixels, W, H)
pub fn post_lattice(p: Post) -> R<(Vec<Px>, i64, i64)> {
    if p.img.len() != p.w * p.h * 3 { return Err("post image size".into()); }
    let l = units::lattice(p.h as i64, p.w as i64, 5)?;
    let px = l.ys.iter().zip(&l.xs).map(|(&y, &x)| {
        if y < 0 || x < 0 || y as usize >= p.h || x as usize >= p.w { return Err(format!("lattice point {},{} outside", y, x)); }
        let o = (y as usize * p.w + x as usize) * 3;
        Ok([p.img[o] as i64, p.img[o + 1] as i64, p.img[o + 2] as i64])
    }).collect::<R<Vec<Px>>>()?;
    Ok((px, l.shape.1, l.shape.0))
}

/// msc.apply on the whole image, as u16 (img_c.astype(np.uint16); q is 0..4095)
pub(crate) fn map_image(q: &[i64], img: &[u16]) -> R<Vec<u16>> {
    if q.len() != 3 * 4096 { return Err("MapShift table must be 3x4096".into()); }
    img.iter().enumerate().map(|(i, &v)| {
        if v > 4095 { return Err(format!("post code {} outside 0..4095", v)); }
        let r = q[(i % 3) * 4096 + v as usize];
        if !(0..=65535).contains(&r) { return Err("mapped value outside u16".into()); }
        Ok(r as u16)
    }).collect()
}

/// uo_comp's `_dens(ms, msc, bw)` (also one frame of uo_roll_dens with bw None): upstream_face (with recs) or
/// upstream_for_frame on msc's image with the luminance from ms, then estimate_from_image(im_px, ms, U).
pub fn dens(d: &UoData, p: Post, ms: &[i64], msc: &[i64], bw: Option<&[i64]>, recs: Option<&[face_path::Rect]>, tab0: Option<&[i64]>) -> R<Est> {
    let (im_px, lw, lh) = post_lattice(p)?;
    let img_c = map_image(msc, p.img)?;
    let pix_c = map_q(msc, &im_px)?;
    let u = if let Some(r) = recs.filter(|r| !r.is_empty()) {
        let (chroma, lum) = if let Some(t0) = tab0 {
            face_path::chroma_image(p.img, t0, &im_px)?
        } else {
            let img_u = map_image(ms, p.img)?;
            let chroma: Vec<i64> = img_c.iter().map(|&v| clampi(((v as i64 * 800) >> 10) - 103, 0, 1023)).collect();
            let lum: Vec<i64> = img_u.iter().map(|&v| v as i64).collect();
            (chroma, lum)
        };
        face_path::upstream_face(r, p.w, p.h, &pix_c, lw, lh, &chroma, &lum, &d.tbl)?.0
    } else {
        let pix_l = map_q(ms, &im_px)?;
        class_stage::upstream_for_frame(&img_c, p.w, p.h, p.img, p.w, p.h, &pix_c, lw, lh, Some(&pix_l), &d.tbl, &d.par)?.0
    };
    estimate_from_image(&d.f, &im_px, ms, &u, lw, lh, bw)
}

fn flat(t: [Vec<i64>; 3]) -> Vec<i64> { t.into_iter().flatten().collect() }

/// The UNDER_OVER table for words and levels u, o (engine.UO_VAL; UO.table(words, under, over, level=0)) as 3*4096
pub fn uo_table_for(d: &UoData, words: [i64; 3], u: i64, o: i64) -> R<Vec<i64>> {
    Ok(flat(underover::table(&d.uo, words, underover::uo_val(u)?, underover::uo_val(o)?, 0)?))
}

/// Session.uo_roll_dens(x, u, o): per frame the roll DENSITY shift with the prior + UNDER_OVER. rp = uo_roll_prior's result,
/// dims = rm.dims, posts = each frame's _ht_post image, faces = optional per-frame face rectangles.
pub fn uo_roll_dens(d: &UoData, rp: &RollPrior, dims: &[(i64, i64)], posts: &[Post], u: i64, o: i64, workers: usize, faces: Option<&[Vec<face_path::Rect>]>) -> R<Vec<f64>> {
    uo_roll_dens_base(d, rp, dims, posts, u, o, false, workers, faces)
}

/// Like `uo_roll_dens`, with two mode-A extensions:
/// - when `u == 0 && o == 0`, the UNDER_OVER 1D LUT is identity (no shift: `ms = msc`),
/// - when `use_base_words` is true, `F[44]` in `de_estimator` receives each frame's `exposure_words` (`Some(&rp.words[j])`).
pub fn uo_roll_dens_base(d: &UoData, rp: &RollPrior, dims: &[(i64, i64)], posts: &[Post], u: i64, o: i64, use_base_words: bool, workers: usize, faces: Option<&[Vec<face_path::Rect>]>) -> R<Vec<f64>> {
    let n = rp.lat.len();
    if dims.len() != n || posts.len() != n || rp.t0.len() != n || rp.t1.len() != n || rp.words.len() != n { return Err("uo_roll_dens: inputs differ in length".into()); }
    let bs: Vec<(usize, usize)> = (0..n).map(|j| (j, j + 1)).collect();
    let lut_on = u > 0 || o > 0;
    let per = crate::render8::par_map(&bs, workers, |j, _| {
        let gb = uop::gray_balance(&d.f, &d.net, &rp.lat[j], dims[j], Some(&rp.words[j]), &rp.t1[j])?;
        let t1 = &rp.t1[j];
        if t1.len() != 3 * 4096 { return Err("tabs1 must be 3x4096".into()); }
        let q1: Vec<i64> = (0..3 * 4096).map(|i| clampi(t1[i] + gb[i / 4096], 0, 4095)).collect();
        let frec = faces.and_then(|f| f.get(j)).map(|v| v.as_slice());
        let ms0 = map_shift(&rp.t0[j], true)?;
        let r0 = dens(d, posts[j], &ms0, &ms0, None, frec, Some(&rp.t0[j]))?;
        let msc = map_shift(&q1, false)?;
        let ms = if lut_on {
            let t = uo_table_for(d, rp.words[j], u, o)?;
            map_shift(&lut2(&t, &q1)?, false)?
        } else {
            msc.clone()
        };
        let bw = if use_base_words { Some(&rp.words[j][..]) } else { None };
        let r = dens(d, posts[j], &ms, &msc, bw, frec, None)?;
        let s0 = stats_px(&d.f, &rp.lat[j], dims[j])?;
        let s1 = uop::stats_from_px(&d.f, &d.premask, &rp.lat[j], dims[j], Some(&rp.words[j]))?;
        Ok((512 - r0.density - r0.ml, r0.ml, 512 - r.density - r.ml, r.ml, s0, s1))
    })?;
    let mut dd0 = Vec::with_capacity(n);
    let mut ml0 = Vec::with_capacity(n);
    let mut dd = Vec::with_capacity(n);
    let mut ml = Vec::with_capacity(n);
    let mut s0: Vec<Stats> = Vec::with_capacity(n);
    let mut s1: Vec<Stats> = Vec::with_capacity(n);
    for (a0, b0, a, b, c, e) in per { dd0.push(a0); ml0.push(b0); dd.push(a); ml.push(b); s0.push(c); s1.push(e); }
    let b0 = blend(&dd0, &blend_weights(&d.f, &s0, 3)?)?;
    let b1 = blend(&dd, &blend_weights(&d.f, &s1, 3)?)?;
    Ok((0..n).map(|t| (512 - ml[t] - b1[t]) as f64 - (512 - ml0[t] - b0[t]) as f64).collect())
}

/// Session.uo_comp for frame m with the class DENSITY in Rust too. lat = rm.lat[m], ff = the frame's analysis (tab, off,
/// coff, g), words = its exposure words, l / t0 / t1 = uo_roll_prior's L[m], tabs0[m], tabs1[m], t = its UNDER_OVER table,
/// d_roll = uo_roll_dens(..)[m] for a roll of more than one frame (None: the one-frame `_dens` difference on post).
pub fn uo_comp_frame(d: &UoData, lat: &[Px], dims: (i64, i64), ff: &FrameFinal, words: [i64; 3], l: &[Px], t0: &[i64], t1: &[i64], t: &[i64],
                     post: Post, d_roll: Option<f64>, x21: f64, x22: f64, cap: Option<f64>, recs: Option<&[face_path::Rect]>) -> R<(UoComp, Vec<i64>, [i64; 3])> {
    let (tab1, gb, ncol0, ncol1) = uop::prior_frame(&d.f, &d.premask, &d.net, l, dims, &words, &ff.tab, t0, t1)?;
    let d_delta = match d_roll {
        Some(v) => v,
        None => {
            let (ms0, ms1c, ms1) = uo_maps(&ff.tab, &tab1, gb, t)?;
            let a = dens(d, post, &ms1, &ms1c, Some(&words), recs, None)?.density;
            let b = dens(d, post, &ms0, &ms0, None, recs, Some(&ff.tab))?.density;
            (a - b) as f64
        }
    };
    let r = uo_comp(&d.f, lat, dims, ncol0, ncol1, &ff.tab, &tab1, gb, t, ff.off, ff.coff, ff.g, d_delta, x21, x22, cap)?;
    Ok((r, tab1, gb))
}

/// One frame of `roll_uo_comp`: the compensated analysis and the prior's FILM_END table / GRAY_BALANCE offsets
/// (what render8 / render16 take as tab, gb, off, coff, g with the UNDER_OVER table `t`).
#[derive(Clone, Debug, PartialEq)]
pub struct UoFrame {
    pub words: [i64; 3],
    pub t: Vec<i64>,
    pub tab1: Vec<i64>,
    pub gb: [i64; 3],
    pub comp: UoComp,
}

/// The whole compensated UNDER_OVER analysis of a roll, for a Rust caller: lats = rm.lat, dims = rm.dims, posts = each
/// frame's _ht_post image, x = the fit vector, base = uo_base codes, ff = the roll's analysis (analysis::roll), u / o =
/// the under / over levels (0..3), cap = TAG_CAP of the tag. Per frame None where the UNDER_OVER unit is NOP (words[1] == 0:
/// Python renders it uncompensated), else the frame's compensated values. As Session.uo_comp for every frame.
pub fn roll_uo_comp(d: &UoData, lats: &[Vec<Px>], dims: &[(i64, i64)], posts: &[Post], x: &[f64], base: [i64; 3], ff: &[FrameFinal],
                    u: i64, o: i64, cap: Option<f64>, workers: usize, faces: Option<&[Vec<face_path::Rect>]>) -> R<Vec<Option<UoFrame>>> {
    let n = lats.len();
    if dims.len() != n || posts.len() != n || ff.len() != n { return Err("roll_uo_comp: inputs differ in length".into()); }
    if x.len() < 23 { return Err("roll_uo_comp: x needs 23 values".into()); }
    let rp = uop::roll_prior(&d.f, &d.premask, lats, dims, x, base, workers)?;
    let any = rp.words.iter().any(|w| w[1] != 0);
    let rd = if n > 1 && any { Some(uo_roll_dens(d, &rp, dims, posts, u, o, workers, faces)?) } else { None };
    let bs: Vec<(usize, usize)> = (0..n).map(|j| (j, j + 1)).collect();
    crate::render8::par_map(&bs, workers, |m, _| {
        let w = rp.words[m];
        if w[1] == 0 { return Ok(None); }
        let t = uo_table_for(d, w, u, o)?;
        let frec = faces.and_then(|f| f.get(m)).map(|v| v.as_slice());
        let (comp, tab1, gb) = uo_comp_frame(d, &lats[m], dims[m], &ff[m], w, &rp.lat[m], &rp.t0[m], &rp.t1[m], &t, posts[m],
                                             rd.as_ref().map(|v| v[m]), x[21], x[22], cap, frec)?;
        Ok(Some(UoFrame { words: w, t, tab1, gb, comp }))
    })
}

/// Mode A (`SetBaseDensity` set) compensated roll analysis for a Rust caller (e.g. `pakon-fdia`).
/// Runs all DLL base-gated paths (`FILM_END` prior, `F[44]` via `base_words`, `CONTRAST` on `q1`, `nega_awb` trim)
/// for any `u, o` in `0..=3`:
/// - `u == 0 && o == 0`: UNDER_OVER 1D LUT is off (`UoFrame.t` is empty -> pass `uo: None` to `render8`/`render16`),
/// - `u > 0 || o > 0`: UNDER_OVER 1D LUT is active (`UoFrame.t` is `3 * 4096` -> pass `uo: Some(t)`).
///
/// `base` is the roll's `SetBaseDensity` in `lat` space (`fe_apply(post_input(round(512 * d_base)))`), either pinned or measured.
/// Caller should zero `gb` to `[-512, -512, -512]` when Monotone is active (matching FdiaSetup.s `0x1004cb62`).
pub fn roll_base_comp(d: &UoData, lats: &[Vec<Px>], dims: &[(i64, i64)], posts: &[Post], x: &[f64], base: [i64; 3], ff: &[FrameFinal],
                      u: i64, o: i64, cap: Option<f64>, workers: usize, faces: Option<&[Vec<face_path::Rect>]>) -> R<Vec<Option<UoFrame>>> {
    let n = lats.len();
    if dims.len() != n || posts.len() != n || ff.len() != n { return Err("roll_base_comp: inputs differ in length".into()); }
    if x.len() < 23 { return Err("roll_base_comp: x needs 23 values".into()); }
    let rp = uop::roll_prior(&d.f, &d.premask, lats, dims, x, base, workers)?;
    let any = rp.words.iter().any(|w| w[1] != 0);
    let rd = if n > 1 && any { Some(uo_roll_dens_base(d, &rp, dims, posts, u, o, true, workers, faces)?) } else { None };
    let lut_on = u > 0 || o > 0;
    let t_id: Vec<i64> = if lut_on { Vec::new() } else { (0..3).flat_map(|_| 0..4096i64).collect() };
    let bs: Vec<(usize, usize)> = (0..n).map(|j| (j, j + 1)).collect();
    crate::render8::par_map(&bs, workers, |m, _| {
        let w = rp.words[m];
        if w[1] == 0 { return Ok(None); }
        let t_use = if lut_on { uo_table_for(d, w, u, o)? } else { t_id.clone() };
        let frec = faces.and_then(|f| f.get(m)).map(|v| v.as_slice());
        let (comp, tab1, gb) = uo_comp_frame(d, &lats[m], dims[m], &ff[m], w, &rp.lat[m], &rp.t0[m], &rp.t1[m], &t_use, posts[m],
                                             rd.as_ref().map(|v| v[m]), x[21], x[22], cap, frec)?;
        Ok(Some(UoFrame { words: w, t: if lut_on { t_use } else { Vec::new() }, tab1, gb, comp }))
    })
}

// ------------------------------------------------------------------ one-pass mode A (2026-12-13)

/// One-pass mode A parameters (fdia-port engine.one_pass_offs): s_bright = x[9] (frames Fuji brightens, k < 0),
/// s_dark = the fit file's "s_dark" (frames it darkens, k >= 0; x[9] when absent), beta = x[20], dens_bias = the profile's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OnePass { pub s_bright: f64, pub s_dark: f64, pub beta: f64, pub dens_bias: f64 }

/// engine.one_pass_offs: off_base = 512 - ml1 - b1 + dens_bias, k = 474 - ml1 - off_base (= b1 - 38: Fuji's correction,
/// > 0 darkens), off = off_base + (1 - s_eff) k with s_eff = s_dark where k >= 0 and s_bright where k < 0, then beta toward
/// > the roll mean (numpy's pairwise mean). Float steps in Python's order. At s 1 / beta 0 this is FdiaSetup's 512 - ml1 - b1.
pub fn one_pass_offs(ml1: &[f64], b1: &[f64], op: &OnePass) -> R<Vec<f64>> {
    if ml1.len() != b1.len() || ml1.is_empty() { return Err("one_pass_offs: ml1 and b1 differ in length or are empty".into()); }
    let n = ml1.len();
    let mut off: Vec<f64> = (0..n).map(|i| {
        let ob = 512.0 - ml1[i] - b1[i] + op.dens_bias;
        let k = 474.0 - ml1[i] - ob;
        ob + (1.0 - if k >= 0.0 { op.s_dark } else { op.s_bright }) * k
    }).collect();
    if op.beta != 0.0 && n > 1 {
        let mean = crate::pivot::pairwise_sum(&|i| off[i], 0, n) / n as f64;
        off = off.iter().map(|&o| o + op.beta * (mean - o)).collect();
    }
    Ok(off)
}

/// uo_roll_dens(..., parts=True): per frame the with-prior (+ LUT2) pass's estimator ml and roll blend b1, without the
/// without-prior pass (one-pass mode A only needs these). Same per-frame inputs as `uo_roll_dens_base`.
pub fn uo_roll_dens_parts(d: &UoData, rp: &RollPrior, dims: &[(i64, i64)], posts: &[Post], u: i64, o: i64, use_base_words: bool, workers: usize, faces: Option<&[Vec<face_path::Rect>]>) -> R<(Vec<f64>, Vec<f64>)> {
    let n = rp.lat.len();
    if dims.len() != n || posts.len() != n || rp.t0.len() != n || rp.t1.len() != n || rp.words.len() != n { return Err("uo_roll_dens_parts: inputs differ in length".into()); }
    let bs: Vec<(usize, usize)> = (0..n).map(|j| (j, j + 1)).collect();
    let lut_on = u > 0 || o > 0;
    let per = crate::render8::par_map(&bs, workers, |j, _| {
        let gb = uop::gray_balance(&d.f, &d.net, &rp.lat[j], dims[j], Some(&rp.words[j]), &rp.t1[j])?;
        let t1 = &rp.t1[j];
        if t1.len() != 3 * 4096 { return Err("tabs1 must be 3x4096".into()); }
        let q1: Vec<i64> = (0..3 * 4096).map(|i| clampi(t1[i] + gb[i / 4096], 0, 4095)).collect();
        let frec = faces.and_then(|f| f.get(j)).map(|v| v.as_slice());
        let msc = map_shift(&q1, false)?;
        let ms = if lut_on { map_shift(&lut2(&uo_table_for(d, rp.words[j], u, o)?, &q1)?, false)? } else { msc.clone() };
        let bw = if use_base_words { Some(&rp.words[j][..]) } else { None };
        let r = dens(d, posts[j], &ms, &msc, bw, frec, None)?;
        let s1 = uop::stats_from_px(&d.f, &d.premask, &rp.lat[j], dims[j], Some(&rp.words[j]))?;
        Ok((512 - r.density - r.ml, r.ml, s1))
    })?;
    let mut dd = Vec::with_capacity(n);
    let mut ml = Vec::with_capacity(n);
    let mut s1: Vec<Stats> = Vec::with_capacity(n);
    for (a, b, e) in per { dd.push(a); ml.push(b); s1.push(e); }
    let b1 = blend(&dd, &blend_weights(&d.f, &s1, 3)?)?;
    Ok((ml.iter().map(|&v| v as f64).collect(), b1.iter().map(|&v| v as f64).collect()))
}

/// `roll_base_comp` with one-pass mode A DENSITY (fdia-port engine.uo_comp for a fit with "mode_a": "one_pass"):
/// off = one_pass_offs(ml1, b1) from the with-prior (+ LUT2) pass alone (a roll: `uo_roll_dens_parts`; one frame:
/// b1 = 512 - density - ml of that frame's pass with its base words); CONTRAST and the tables as `roll_base_comp`.
/// UoFrame.comp.off is that value exactly (d_delta = off - ff.off is informational). use_bw: mode A on (base words to the
/// estimator, as `roll_base_comp`); false = base mode off with UNDER_OVER on (as `roll_uo_comp`; engine.uo_comp use_bw=False).
pub fn roll_base_comp_one(d: &UoData, lats: &[Vec<Px>], dims: &[(i64, i64)], posts: &[Post], x: &[f64], base: [i64; 3], ff: &[FrameFinal],
                          u: i64, o: i64, cap: Option<f64>, op: &OnePass, use_bw: bool, workers: usize, faces: Option<&[Vec<face_path::Rect>]>) -> R<Vec<Option<UoFrame>>> {
    let n = lats.len();
    if dims.len() != n || posts.len() != n || ff.len() != n { return Err("roll_base_comp_one: inputs differ in length".into()); }
    if x.len() < 23 { return Err("roll_base_comp_one: x needs 23 values".into()); }
    let rp = uop::roll_prior(&d.f, &d.premask, lats, dims, x, base, workers)?;
    let any = rp.words.iter().any(|w| w[1] != 0);
    let offs = if n > 1 && any {
        let (ml1, b1) = uo_roll_dens_parts(d, &rp, dims, posts, u, o, use_bw, workers, faces)?;
        Some(one_pass_offs(&ml1, &b1, op)?)
    } else { None };
    let lut_on = u > 0 || o > 0;
    let t_id: Vec<i64> = if lut_on { Vec::new() } else { (0..3).flat_map(|_| 0..4096i64).collect() };
    let bs: Vec<(usize, usize)> = (0..n).map(|j| (j, j + 1)).collect();
    crate::render8::par_map(&bs, workers, |m, _| {
        let w = rp.words[m];
        if w[1] == 0 { return Ok(None); }
        let t_use = if lut_on { uo_table_for(d, w, u, o)? } else { t_id.clone() };
        let frec = faces.and_then(|f| f.get(m)).map(|v| v.as_slice());
        let (tab1, gb, ncol0, ncol1) = uop::prior_frame(&d.f, &d.premask, &d.net, &rp.lat[m], dims[m], &w, &ff[m].tab, &rp.t0[m], &rp.t1[m])?;
        let off = match &offs {
            Some(v) => v[m],
            None => {
                let (_, ms1c, ms1) = uo_maps(&ff[m].tab, &tab1, gb, &t_use)?;
                let r = dens(d, posts[m], &ms1, &ms1c, if use_bw { Some(&w[..]) } else { None }, frec, None)?;      // one frame: b1 = d1
                one_pass_offs(&[r.ml as f64], &[(512 - r.density - r.ml) as f64], op)?[0]
            }
        };
        let mut comp = uo_comp(&d.f, &lats[m], dims[m], ncol0, ncol1, &ff[m].tab, &tab1, gb, &t_use, ff[m].off, ff[m].coff, ff[m].g,
                               off - ff[m].off, x[21], x[22], cap)?;
        comp.off = off;
        Ok(Some(UoFrame { words: w, t: if lut_on { t_use } else { Vec::new() }, tab1, gb, comp }))
    })
}

#[cfg(test)]
mod one_pass_tests {
    use super::*;
    #[test]
    fn one_pass_offs_matches_engine() {
        // engine.one_pass_offs([500]*3, [38, 138, -62], 0.6, s_dark=1.0) = [-26, -126, 34] (fdia-port unit check)
        let op = OnePass { s_bright: 0.6, s_dark: 1.0, beta: 0.0, dens_bias: 0.0 };
        assert_eq!(one_pass_offs(&[500.0; 3], &[38.0, 138.0, -62.0], &op).unwrap(), vec![-26.0, -126.0, 34.0]);
        let sym = OnePass { s_dark: 0.6, ..op };
        assert_eq!(one_pass_offs(&[500.0; 3], &[38.0, 138.0, -62.0], &sym).unwrap(), vec![-26.0, -86.0, 34.0]);
        let fuji = OnePass { s_bright: 1.0, s_dark: 1.0, beta: 0.0, dens_bias: 0.0 };
        assert_eq!(one_pass_offs(&[500.0, 420.0], &[138.0, -62.0], &fuji).unwrap(), vec![512.0 - 500.0 - 138.0, 512.0 - 420.0 + 62.0]);
    }
}
