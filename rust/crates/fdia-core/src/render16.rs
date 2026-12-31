//! gui/engine.Session.render16 (the 16-bit float render) from the linear scan to float32 RGB on the 8-bit scale, chaining
//! the float stages of this crate in Python's order and dtypes:
//! input_codes (density_codes exact, f32) -> post_float (NegaInput, f32) -> pivot_float -> float_tables -> chain_float (f32)
//! -> HYPER_TONE (decision on the integer statistics image as render8; hypertone_float) -> sharp_float -> tone_float
//! -> finish_float (STDTONE incl. regamma and smoothing, chroma matrix, COLOR3D, output cube) -> ci_float. `to_uint16` is
//! float_render.to_uint16. Nothing is ported again here; every step calls the stage module that matches Python bit for bit.
//!
//! Computed here as render8 does: DCMY offsets, CONTRAST_KEY, the unit lists, res/fe/post matrix from the fit (fit::render_fit),
//! the in_c pivot, the integer tables for the HYPER_TONE statistics image, the Pro-DI re-gamma and the chroma matrix.
//! Given by the caller: the frame's analysis, BLSL offsets, the HYPER_TONE mode, tone table, STDTONE, the float cubes.
//!
//! UNDER_OVER as in render8: `uo`, `gb` and the compensated analysis from the caller; `Ht::Comp` for ht='flags' compensated.
//!
//! Not here (the caller falls back to Python): Monotone, the native colour table, Basic Color Mode 1, ht='mode1',
//! the manual HYPER_TONE table, the emulator's stored flags, and the display rotation.
//!
//! Banding: post_float, chain_float and finish_float run on Python's run_chunks bands (1 << 17 pixels each, one pass when the
//! image fits or workers == 1), because their 3x3 matmuls round per band (chain_float::matmul); sharp_float uses
//! apply_sharpness_float's row bands with BAND_HALO; the rest is pointwise or whole-image, as in Python.

#![forbid(unsafe_code)]

use std::borrow::Cow;

use crate::render8::{bands, par_map, BAND_HALO, CHAIN_CHUNK};
use crate::smooth::dequantize;
use crate::{chain, chain_float, ci_float, cube_float, finish_float, fit, float_tables, ht_block, hypertone_float, input_codes, pivot, post_input,
            regamma, sharp_float, tables, tone_float, units};

/// float_render's band sizes: post_input_float (1 << 20 >> 3), chain_float (1 << 19 >> 2), finish_float and
/// colour_intensity_float (1 << 18 >> 1).
pub const POST_CHUNK: usize = 1 << 17;
pub const CHAIN_F_CHUNK: usize = 1 << 17;
pub const FINISH_CHUNK: usize = 1 << 17;
/// float_render.SMOOTH_WIDTH (film_end, stdtone, ta).
pub const SMOOTH_N: usize = 9;

/// HYPER_TONE in render16. The table is the integer TA of Session.ht_table; hypertone_float reads it (smoothed when `smooth`).
pub enum Ht {
    Off,
    /// TA decided by the caller (ht_block.make's table, raw int64).
    Table(Vec<i64>),
    /// ht='auto': ht_block.make on the integer statistics image of this render's scan (render16's auto_img: integer input
    /// codes and post_input of the same scan, tables stat=True without DCMY/CONTRAST_KEY, integer pivot, chain bands).
    Auto { tbl: Vec<u8>, p: f64 },
    /// ht='flags' for a frame without a stored emulator flag: `on` from ht_flags::flag; when on, the table is
    /// ht_flags::table on the PREVIEW integer post (Session.ht_table uses _post_for(k) for every render size).
    Flags { tbl: Vec<u8>, p: f64, on: bool, preview: Vec<u16> },
    /// ht='flags' with the compensated UNDER_OVER: ht_block.make (not forced) on the statistics image (uo, gb) over the preview post.
    Comp { tbl: Vec<u8>, p: f64, preview: Vec<u16> },
}

/// Everything one render16 needs besides the linear scan.
pub struct Params<'a> {
    // ---- input codes (scanner.density_codes at 512 codes/D) and NegaInput (fast.input_matrix_K, nega_gain)
    pub white: [f64; 3],
    pub base: Option<[f64; 3]>,
    /// Session.in_matrix() (row-major), or None.
    pub matrix: Option<[f64; 9]>,
    /// NegaInput matrix as trunc(m * 8192) (the float path divides by 8192).
    pub k: [i64; 9],
    pub gain: [f64; 3],
    // ---- the frame's analysis
    pub tab: [Vec<i64>; 3],
    pub off: f64,
    pub coff: f64,
    pub g: f64,
    /// the fit vector x (24 values, in_c in x[23]).
    pub fit: Vec<f64>,
    // ---- controls
    pub blsl: Option<[f64; 3]>,
    pub dcmy: [f64; 4],
    pub ck: f64,
    pub ht: Ht,
    pub sharp: i64,
    /// engine.tone_lut(tone), None when tone is 0.
    pub tone: Option<Vec<i64>>,
    pub sat: i64,
    pub ps: f64,
    pub pm: f64,
    pub ph: f64,
    pub bs: [f64; 3],
    pub bh: [f64; 3],
    pub ci: f64,
    // ---- fixed tables
    pub stdtone: Cow<'a, [Vec<i64>; 3]>,
    pub c3d: Cow<'a, cube_float::Cube>,
    pub out: Cow<'a, cube_float::Cube>,
    /// the AZA FloatCube, needed only when ci != 0.
    pub aza: Option<cube_float::Cube>,
    /// Fuji's sharpness data, needed only when sharp != 0.
    pub sharp_tabs: crate::sharp::Tables<'a>,
    /// render16's smooth (smooth_tabs): FILM_END, STDTONE and TA smoothed, B the unrounded chain.
    pub smooth: bool,
    /// UNDER_OVER table (None when off or NOP) and the SetBaseDensity prior's GRAY_BALANCE offsets (None = -512).
    pub uo: Option<[Vec<i64>; 3]>,
    pub gb: Option<[f64; 3]>,
    pub workers: usize,
}

fn f32_bytes(v: &[f32]) -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() }
fn f32_of(b: &[u8]) -> Vec<f32> { b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect() }

/// float_render.to_uint16: round(clip(x, 0, 255) * 257) (round half to even), as uint16.
pub fn to_uint16(x: &[f32]) -> Vec<u16> {
    x.iter().map(|&v| ((v as f64).clamp(0.0, 255.0) * 257.0).round_ties_even() as u16).collect()
}

/// Compute the post-NegaInput float32 codes (h*w*3) from the linear scan (h*w*3 f64).
/// Depends only on `lin`, `h`, `w`, `p.white`, `p.matrix`, `p.base`, `p.k`, `p.gain`, and `p.workers`.
pub fn post_codes(lin: &[f64], h: usize, w: usize, p: &Params<'_>) -> Result<Vec<f32>, String> {
    let n = h * w;
    if lin.len() != n * 3 { return Err(format!("render16: lin must be {}x{}x3, got {} values", h, w, lin.len())); }
    let workers = p.workers.max(1);
    let codes = input_codes::density_codes_exact(lin, w, p.white, 512.0, p.matrix, p.base)?;
    let kf: [f64; 9] = p.k.map(|v| v as f64 / 8192.0);
    let parts = par_map(&bands(n, POST_CHUNK, workers), workers, |s, e| chain_float::post_input_f32(&codes[s * 3..e * 3], &kf, p.gain))?;
    drop(codes);
    Ok(if parts.len() == 1 { parts.into_iter().next().unwrap() } else { parts.concat() })
}

/// Compute the post-NegaInput float32 codes (h*w*3) directly from raw `u16` RGB samples via [`input_codes::density_lut`].
/// Bit-identical to [`post_codes`] when `lut` was built with `p.white` and the same `u16 -> f64` mapping.
pub fn post_codes_from_u16(
    raw: &[u16],
    h: usize,
    w: usize,
    lut: &[[f64; 65536]; 3],
    p: &Params<'_>,
) -> Result<Vec<f32>, String> {
    let n = h * w;
    if raw.len() != n * 3 { return Err(format!("render16: raw must be {}x{}x3, got {} values", h, w, raw.len())); }
    let workers = p.workers.max(1);
    let codes = input_codes::density_codes_exact_from_u16(raw, w, lut, 512.0, p.matrix, p.base)?;
    let kf: [f64; 9] = p.k.map(|v| v as f64 / 8192.0);
    let parts = par_map(&bands(n, POST_CHUNK, workers), workers, |s, e| chain_float::post_input_f32(&codes[s * 3..e * 3], &kf, p.gain))?;
    drop(codes);
    Ok(if parts.len() == 1 { parts.into_iter().next().unwrap() } else { parts.concat() })
}

/// The 16-bit float render of one frame from precomputed `post` codes (from [`post_codes`]).
/// `Ht::Auto` is not supported here (it needs `lin`); callers using `Ht::Table`, `Ht::Flags`, `Ht::Comp`, or `Ht::Off`
/// can reuse `post` across slider changes without recomputing `density_codes_exact` or `post_input_f32`.
pub fn render16_from_post(post: &[f32], h: usize, w: usize, p: &Params<'_>) -> Result<(Vec<f32>, Option<[f64; 3]>, bool), String> {
    let n = h * w;
    if post.len() != n * 3 { return Err(format!("render16_from_post: post must be {}x{}x3, got {} values", h, w, post.len())); }
    if matches!(p.ht, Ht::Auto { .. }) {
        return Err("render16_from_post: Ht::Auto requires lin; use render16()".into());
    }
    let workers = p.workers.max(1);
    let (res, x23, fe, post_m) = fit::render_fit(&p.fit)?;
    // float tables
    let dc = units::dcmy_offsets(p.dcmy[0], p.dcmy[1], p.dcmy[2], p.dcmy[3]);
    let (a, b) = float_tables::float_tables(&float_tables::Params {
        tab: p.tab.clone(), res, units: float_tables::units_of(p.off, p.coff, p.g, p.gb, p.blsl, Some(dc), p.ck),
        uo: p.uo.as_ref().map(|u| u.clone().map(|c| c.into_iter().map(|v| v as f64).collect())), bint: None, smooth: p.smooth, analytic: false })?;
    // pivot and chain
    let mid = if x23 != 1.0 { Some(pivot::pivot_f32(post, h, w)?) } else { None };
    let ch = chain_float::Chain { a: a.to_vec(), b: b.to_vec(), mid, x23: if mid.is_some() { x23 } else { 1.0 }, fe, m: post_m };
    let parts = par_map(&bands(n, CHAIN_F_CHUNK, workers), workers, |s, e| chain_float::chain_f32(&post[s * 3..e * 3], &ch))?;
    let mut x10: Vec<f32> = if parts.len() == 1 { parts.into_iter().next().unwrap() } else { parts.concat() };
    // HYPER_TONE: the table (integer, as render), applied in float
    let ta: Option<Vec<i64>> = match &p.ht {
        Ht::Off => None,
        Ht::Table(t) => Some(t.clone()),
        Ht::Auto { .. } => unreachable!(),
        Ht::Flags { on: false, .. } => None,
        Ht::Flags { tbl, p: pd, on: true, preview } => {
            let img = crate::ht_flags::stat_image_uo(preview, &p.tab, p.off, p.coff, p.g, p.blsl, p.gb, p.uo.as_ref(), res, fe, post_m)?;
            Some(crate::ht_flags::table_of(&img, tbl, *pd)?)
        }
        Ht::Comp { tbl, p: pd, preview } => {
            let img = crate::ht_flags::stat_image_uo(preview, &p.tab, p.off, p.coff, p.g, p.blsl, p.gb, p.uo.as_ref(), res, fe, post_m)?;
            match ht_block::make(&img, tbl, *pd, 0.0, 0.0, false)? {
                None => return Err("render16: ht_block found no tail point in the statistics image".into()),
                Some((true, ta, _)) => Some(ta),
                Some((false, _, _)) => None,
            }
        }
    };
    let ht_on = ta.is_some();
    if let Some(ta) = ta {
        let u = ht_block::unit(&ta);
        let hp = hypertone_float::Params { w: u.w, n: u.n, f1: u.f1, f2: u.f2, tb: u.tb.iter().map(|&v| v as f64).collect() };
        let taf: Vec<f64> = ta.iter().map(|&v| v as f64).collect();
        let taf = if p.smooth { dequantize(&taf, SMOOTH_N)? } else { taf };
        x10 = hypertone_float::hypertone_float(&x10, h, w, &hp, &taf)?;
    }
    // Hyper-Sharpness (apply_sharpness_float's row bands)
    if p.sharp != 0 { x10 = sharpen(&x10, h, w, p.sharp, p.sharp_tabs, workers)?; }
    // Hard/Soft gradation
    if let Some(l) = &p.tone {
        let lf: Vec<f64> = l.iter().map(|&v| v as f64).collect();
        x10 = tone_float::tone_float_codes(&x10, &lf)?;
    }
    // STDTONE (re-gammaed for Pro-DI, smoothed), chroma matrix, cubes
    let pro = p.ps != 0.0 || p.pm != 0.0 || p.ph != 0.0 || p.bs.iter().any(|&v| v != 0.0) || p.bh.iter().any(|&v| v != 0.0);
    let st_owned: [Vec<i64>; 3];
    let st: &[Vec<i64>; 3] = if pro {
        let r = regamma::regamma(&p.stdtone.concat(), p.ps, p.pm, p.ph, p.bs, p.bh)?;
        st_owned = [r[0..1024].to_vec(), r[1024..2048].to_vec(), r[2048..3072].to_vec()];
        &st_owned
    } else {
        p.stdtone.as_ref()
    };
    let mut stf: [Vec<f64>; 3] = Default::default();
    for c in 0..3 {
        let t: Vec<f64> = st[c].iter().map(|&v| v as f64).collect();
        stf[c] = if p.smooth { dequantize(&t, SMOOTH_N)? } else { t };
    }
    let cm = if p.sat != 0 { let m = units::chroma_matrix(p.sat); Some([m[0][0], m[0][1], m[0][2], m[1][0], m[1][1], m[1][2], m[2][0], m[2][1], m[2][2]]) } else { None };
    let parts = par_map(&bands(n, FINISH_CHUNK, workers), workers, |s, e| {
        finish_float::apply_f32(&x10[s * 3..e * 3], &stf, cm.as_ref(), p.c3d.as_ref(), p.out.as_ref())
    })?;
    drop(x10);
    let mut out = if parts.len() == 1 { parts.into_iter().next().unwrap() } else { parts.concat() };
    // colour intensity (pointwise)
    if p.ci != 0.0 {
        let aza = p.aza.as_ref().ok_or("render16: ci needs the AZA cube")?;
        let mut dsat = p.ci * 0.5;
        if dsat < 0.0 { dsat *= 0.5; }
        let parts = par_map(&bands(n, FINISH_CHUNK, workers), workers, |s, e| ci_float::apply(&f32_bytes(&out[s * 3..e * 3]), aza, dsat))?;
        out = f32_of(&parts.concat());
    }
    Ok((out, mid, ht_on))
}

/// The 16-bit float render of one frame: lin (h*w*3 linear scan, row-major f64) -> (h*w*3 float32 on the 8-bit scale,
/// the pivot used, whether HYPER_TONE was applied).
pub fn render16(lin: &[f64], h: usize, w: usize, p: &Params<'_>) -> Result<(Vec<f32>, Option<[f64; 3]>, bool), String> {
    let post = post_codes(lin, h, w, p)?;
    if !matches!(p.ht, Ht::Auto { .. }) {
        return render16_from_post(&post, h, w, p);
    }
    let n = h * w;
    let workers = p.workers.max(1);
    let (res, x23, fe, post_m) = fit::render_fit(&p.fit)?;
    // float tables
    let dc = units::dcmy_offsets(p.dcmy[0], p.dcmy[1], p.dcmy[2], p.dcmy[3]);
    let (a, b) = float_tables::float_tables(&float_tables::Params {
        tab: p.tab.clone(), res, units: float_tables::units_of(p.off, p.coff, p.g, p.gb, p.blsl, Some(dc), p.ck),
        uo: p.uo.as_ref().map(|u| u.clone().map(|c| c.into_iter().map(|v| v as f64).collect())), bint: None, smooth: p.smooth, analytic: false })?;
    // pivot and chain
    let mid = if x23 != 1.0 { Some(pivot::pivot_f32(&post, h, w)?) } else { None };
    let ch = chain_float::Chain { a: a.to_vec(), b: b.to_vec(), mid, x23: if mid.is_some() { x23 } else { 1.0 }, fe, m: post_m };
    let parts = par_map(&bands(n, CHAIN_F_CHUNK, workers), workers, |s, e| chain_float::chain_f32(&post[s * 3..e * 3], &ch))?;
    drop(post);
    let mut x10: Vec<f32> = if parts.len() == 1 { parts.into_iter().next().unwrap() } else { parts.concat() };
    // HYPER_TONE: the table (integer, as render), applied in float
    let ta: Option<Vec<i64>> = match &p.ht {
        Ht::Off => None,
        Ht::Table(t) => Some(t.clone()),
        Ht::Auto { tbl, p: pd } => {
            let ci = input_codes::density_codes(lin, w, p.white, 512.0, p.matrix, p.base)?;
            let pi = post_input::post_input(&ci, &p.k, p.gain)?;
            drop(ci);
            let (ah, bh) = tables::tables(&tables::Params { tab: p.tab.clone(), res, units: float_tables::units_of(p.off, p.coff, p.g, p.gb, p.blsl, None, 0.0), uo: p.uo.clone(), stat: true })?;
            let bh32: [Vec<i32>; 3] = bh.map(|t| t.into_iter().map(|v| v as i32).collect());
            let midi = if x23 != 1.0 { Some(pivot::pivot(&pi, h, w)?) } else { None };
            let chh = chain::Chain { a: ah, b: bh32, mid: midi.map(|m| (m, x23)), fe, m: post_m };
            let parts = par_map(&bands(n, CHAIN_CHUNK, workers), workers, |s, e| {
                let x: Vec<i32> = pi[s * 3..e * 3].iter().map(|&v| v as i32).collect();
                chain::chain_codes(&x, &chh)
            })?;
            let img: Vec<i32> = parts.concat();
            match ht_block::make(&img, tbl, *pd, 0.0, 0.0, false)? {
                None => return Err("render16: ht_block found no tail point in the statistics image".into()),
                Some((true, ta, _)) => Some(ta),
                Some((false, _, _)) => None,
            }
        }
        Ht::Flags { on: false, .. } => None,
        Ht::Flags { tbl, p: pd, on: true, preview } => {
            let img = crate::ht_flags::stat_image_uo(preview, &p.tab, p.off, p.coff, p.g, p.blsl, p.gb, p.uo.as_ref(), res, fe, post_m)?;
            Some(crate::ht_flags::table_of(&img, tbl, *pd)?)
        }
        Ht::Comp { tbl, p: pd, preview } => {
            let img = crate::ht_flags::stat_image_uo(preview, &p.tab, p.off, p.coff, p.g, p.blsl, p.gb, p.uo.as_ref(), res, fe, post_m)?;
            match ht_block::make(&img, tbl, *pd, 0.0, 0.0, false)? {
                None => return Err("render16: ht_block found no tail point in the statistics image".into()),
                Some((true, ta, _)) => Some(ta),
                Some((false, _, _)) => None,
            }
        }
    };
    let ht_on = ta.is_some();
    if let Some(ta) = ta {
        let u = ht_block::unit(&ta);
        let hp = hypertone_float::Params { w: u.w, n: u.n, f1: u.f1, f2: u.f2, tb: u.tb.iter().map(|&v| v as f64).collect() };
        let taf: Vec<f64> = ta.iter().map(|&v| v as f64).collect();
        let taf = if p.smooth { dequantize(&taf, SMOOTH_N)? } else { taf };
        x10 = hypertone_float::hypertone_float(&x10, h, w, &hp, &taf)?;
    }
    // Hyper-Sharpness (apply_sharpness_float's row bands)
    if p.sharp != 0 { x10 = sharpen(&x10, h, w, p.sharp, p.sharp_tabs, workers)?; }
    // Hard/Soft gradation
    if let Some(l) = &p.tone {
        let lf: Vec<f64> = l.iter().map(|&v| v as f64).collect();
        x10 = tone_float::tone_float_codes(&x10, &lf)?;
    }
    // STDTONE (re-gammaed for Pro-DI, smoothed), chroma matrix, cubes
    let pro = p.ps != 0.0 || p.pm != 0.0 || p.ph != 0.0 || p.bs.iter().any(|&v| v != 0.0) || p.bh.iter().any(|&v| v != 0.0);
    let st_owned: [Vec<i64>; 3];
    let st: &[Vec<i64>; 3] = if pro {
        let r = regamma::regamma(&p.stdtone.concat(), p.ps, p.pm, p.ph, p.bs, p.bh)?;
        st_owned = [r[0..1024].to_vec(), r[1024..2048].to_vec(), r[2048..3072].to_vec()];
        &st_owned
    } else {
        p.stdtone.as_ref()
    };
    let mut stf: [Vec<f64>; 3] = Default::default();
    for c in 0..3 {
        let t: Vec<f64> = st[c].iter().map(|&v| v as f64).collect();
        stf[c] = if p.smooth { dequantize(&t, SMOOTH_N)? } else { t };
    }
    let cm = if p.sat != 0 { let m = units::chroma_matrix(p.sat); Some([m[0][0], m[0][1], m[0][2], m[1][0], m[1][1], m[1][2], m[2][0], m[2][1], m[2][2]]) } else { None };
    let parts = par_map(&bands(n, FINISH_CHUNK, workers), workers, |s, e| {
        finish_float::apply_f32(&x10[s * 3..e * 3], &stf, cm.as_ref(), p.c3d.as_ref(), p.out.as_ref())
    })?;
    drop(x10);
    let mut out = if parts.len() == 1 { parts.into_iter().next().unwrap() } else { parts.concat() };
    // colour intensity (pointwise)
    if p.ci != 0.0 {
        let aza = p.aza.as_ref().ok_or("render16: ci needs the AZA cube")?;
        let mut dsat = p.ci * 0.5;
        if dsat < 0.0 { dsat *= 0.5; }
        let parts = par_map(&bands(n, FINISH_CHUNK, workers), workers, |s, e| ci_float::apply(&f32_bytes(&out[s * 3..e * 3]), aza, dsat))?;
        out = f32_of(&parts.concat());
    }
    Ok((out, mid, ht_on))
}

/// sharpness_np.apply_sharpness_float: rows = max(256, ceil(H / (2 * WORKERS))); one pass when H <= rows or WORKERS == 1,
/// else bands of `rows` rows, each computed on the band plus BAND_HALO rows either side.
fn sharpen(x10: &[f32], h: usize, w: usize, level: i64, t: crate::sharp::Tables, workers: usize) -> Result<Vec<f32>, String> {
    let ymix = |a0: usize, b0: usize| sharp_float::ymix_float(&x10[a0 * w * 3..b0 * w * 3], b0 - a0, w, level, t);
    let rows = 256usize.max(h.div_ceil(2 * workers));
    if h <= rows || workers == 1 { return ymix(0, h); }
    let bs: Vec<(usize, usize)> = (0..h).step_by(rows).map(|a| (a, (a + rows).min(h))).collect();
    let parts = par_map(&bs, workers, |a, b| {
        let (a0, b0) = (a.saturating_sub(BAND_HALO), (b + BAND_HALO).min(h));
        let o = ymix(a0, b0)?;
        Ok(o[(a - a0) * w * 3..(a - a0 + (b - a)) * w * 3].to_vec())
    })?;
    Ok(parts.concat())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn to_uint16_rounds_half_even_and_clips() {
        assert_eq!(to_uint16(&[-1.0, 0.0, 255.0, 300.0, 1.0]), vec![0, 0, 65535, 65535, 257]);
        // 0.5 / 257 * 257 lands near .5: whatever f64 gives, round_ties_even matches np.round
        let v = (2.5f64 / 257.0) as f32;
        assert_eq!(to_uint16(&[v])[0], ((v as f64) * 257.0).round_ties_even() as u16);
    }
}
