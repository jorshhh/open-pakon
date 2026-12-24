//! gui/engine.Session.render (the 8-bit render) from post codes to 8-bit RGB, chaining the stages of this crate:
//! tables -> pivot -> chain -> hypertone -> sharp -> tone -> tail (STDTONE incl. regamma, chroma matrix, COLOR3D,
//! output cube) -> colour_intensity. Nothing is ported again here; every step calls the stage module that already
//! matches Python bit for bit.
//!
//! Computed here from control values: the DCMY offsets, the CONTRAST_KEY pair, the unit list of `tables`, the
//! in_c pivot, the Pro-DI re-gamma and the chroma matrix. Given by the caller: the frame's analysis (FILM_END table,
//! DENSITY offset, CONTRAST offset and gain), the fit's matrices, the BLSL offsets (they sample the full-size post
//! image, which may not be the one rendered), the HYPER_TONE mode (`Ht`: off, a given table, or ht='auto', which
//! builds the statistics image and runs ht_block here), the tone table, STDTONE, the cubes and the AZA table.
//!
//! UNDER_OVER: the caller passes the table (`uo`, underover::uo_table) and, when compensated, the SetBaseDensity prior's
//! FILM_END table, GRAY_BALANCE offsets (`gb`) and the compensated DENSITY / CONTRAST as the frame's analysis (Session.uo_prior /
//! uo_comp stay in Python); ht='flags' with the compensated UNDER_OVER is `Ht::Comp`.
//!
//! Not here (the caller falls back to Python): Monotone, the native colour table, Basic Color Mode 1's
//! tables (pass them as `stdtone`/`c3d` if wanted: they are just other tables), and the display rotation.
//!
//! Banding: the matrices in `chain` and `tail` round as Accelerate does per band (chain_float::matmul), and sharp
//! works on overlapping row bands; so this cuts the image exactly as Python's run_chunks does for the same
//! `workers` (fdia/chain/par.py WORKERS). Bands run on scoped std threads; the result does not depend on that.

use std::borrow::Cow;

use crate::cube::Cube;
use crate::{chain, colour_intensity, ht_block, hypertone, pivot, regamma, sharp, tables, tail, tone, units};

/// engine._chain's band size, engine._end's band size, sharpness_np.BAND_HALO.
pub const CHAIN_CHUNK: usize = 1 << 16;
pub const TAIL_CHUNK: usize = 1 << 15;
pub const BAND_HALO: usize = 16;

/// HYPER_TONE in render8.
pub enum Ht {
    /// off (ht='off', or the decision said no).
    Off,
    /// a table decided by the caller (hypertone_np.parse of fast.ht_raw(TA); ht_block::unit builds it from TA).
    Table(hypertone::Params),
    /// ht='auto' (engine.Session.ht_table): ht_block.make on the statistics image (tables stat=True without DCMY and
    /// CONTRAST_KEY, the same pivot and chain bands), with FdiaSetup's density term p (ht_block::p_of(dcmy offsets))
    /// and the mode-0 parameter table (fdia/chain/tbl_7c00.bin). The manual HYPER_TONE table (mht) is not here.
    Auto { tbl: Vec<u8>, p: f64 },
    /// ht='flags' for a frame without a stored emulator flag: `on` from ht_flags::flag (the X0 rule); when on, the table is
    /// ht_flags::table on this post image (Session.ht_table builds it on the preview post: pass this only when `post` is
    /// the preview image, else Ht::Table(ht_block::unit(&ht_flags::table(preview, ..)))).
    Flags { tbl: Vec<u8>, p: f64, on: bool },
    /// ht='flags' with the compensated UNDER_OVER (Session.ht_table's `uo is not None and comp` branch): ht_block.make (not
    /// forced) with p on the statistics image (tables stat=True with uo and gb, no pivot) over the preview post.
    Comp { tbl: Vec<u8>, p: f64 },
}

/// Everything one 8-bit render needs besides the post image.
pub struct Params<'a> {
    // ---- the frame's analysis (Session.ff_of: ff_["tab"][m], ["off"][m], ["coff"][m], ["g"][m])
    /// FILM_END table, 4096 entries per channel.
    pub tab: [Vec<i64>; 3],
    /// DENSITY offset.
    pub off: f64,
    /// CONTRAST offset and gain.
    pub coff: f64,
    pub g: f64,
    // ---- the fit vector x (jcommon.pipeline_params / fe_params / post_matrix)
    /// (res_a, res_b) per channel: x[10], x[11]; 0, 1; x[12], x[13].
    pub res: [(f64, f64); 3],
    /// x[23] (in_c). The pivot (mean of the middle 60 %) is computed here when it is not 1.
    pub x23: f64,
    /// front-end matrix (row-major) and gain; None when identity (np.allclose, as engine._chain decides).
    pub fe: Option<([f64; 9], [f64; 3])>,
    /// post matrix (row-major); None when identity.
    pub post_m: Option<[f64; 9]>,
    /// the raw fit vector x (24 values, in_c in x[23]). When Some, res, x23, fe and post_m above are ignored and derived
    /// from it here as engine.Session._render8_rs does (fit::render_fit: pipeline_params, fe_params, post_matrix and
    /// the np.allclose identity checks).
    pub fit: Option<Vec<f64>>,
    // ---- controls (default_params keys)
    /// BLSL offsets (engine.blsl_offsets), None when off.
    pub blsl: Option<[f64; 3]>,
    /// key presses d, c, m, y (DCMY unit).
    pub dcmy: [f64; 4],
    /// CONTRAST_KEY (`ck`), 0 = off.
    pub ck: f64,
    /// HYPER_TONE: off, a given unit, or decided here (ht='auto').
    pub ht: Ht,
    /// Hyper-Sharpness level (`sharp`), 0 = off.
    pub sharp: i64,
    /// Hard/Soft gradation table (engine.tone_lut(tone), 1024 entries), None when `tone` is 0.
    pub tone: Option<Vec<i64>>,
    /// saturation (`sat`), 0 = no chroma matrix.
    pub sat: i64,
    /// Pro-DI: ps, pm, ph and the balances bs = (bsc, bsm, bsy), bh = (bhc, bhm, bhy). All 0 = STDTONE as is.
    pub ps: f64,
    pub pm: f64,
    pub ph: f64,
    pub bs: [f64; 3],
    pub bh: [f64; 3],
    /// colour intensity (`ci`), 0 = off.
    pub ci: f64,
    // ---- fixed tables of the roll
    /// STDTONE, 1024 entries per channel (rm.S["stdtone"]).
    pub stdtone: Cow<'a, [Vec<i64>; 3]>,
    /// COLOR3D and OUTPUT_3DLUT (rm.c3d, rm.out).
    pub c3d: Cow<'a, Cube>,
    pub out: Cow<'a, Cube>,
    /// AZA saturation LUT (3 * 17^3), needed only when ci != 0.
    pub aza: Vec<i64>,
    /// Fuji's sharpness data, needed only when sharp != 0.
    pub sharp_tabs: sharp::Tables<'a>,
    // ---- UNDER_OVER
    /// the UNDER_OVER table (Session.uo_table; None when off or NOP).
    pub uo: Option<[Vec<i64>; 3]>,
    /// GRAY_BALANCE offsets of the SetBaseDensity prior (Session.uo_prior), None = the default -512.
    pub gb: Option<[f64; 3]>,
    /// the preview post image (h*w*3) the ht='flags' statistics image is taken on (Session._post_for(k)); None = `post` is it.
    pub preview: Option<Vec<u16>>,
    // ---- execution
    /// Python's par.WORKERS: decides the bands (1 = one pass). Also the number of threads.
    pub workers: usize,
}

/// [a, b) bands as par.run_chunks cuts them.
pub(crate) fn bands(n: usize, chunk: usize, workers: usize) -> Vec<(usize, usize)> {
    if n <= chunk || workers <= 1 { return vec![(0, n)]; }
    (0..n).step_by(chunk).map(|a| (a, (a + chunk).min(n))).collect()
}

/// f on each band, on up to `workers` threads; results in band order.
pub(crate) fn par_map<T: Send, F: Fn(usize, usize) -> Result<T, String> + Sync>(bs: &[(usize, usize)], workers: usize, f: F) -> Result<Vec<T>, String> {
    if bs.len() == 1 || workers <= 1 { return bs.iter().map(|&(a, b)| f(a, b)).collect(); }
    let nt = workers.min(bs.len());
    let f = &f;
    let mut slots: Vec<Option<Result<T, String>>> = (0..bs.len()).map(|_| None).collect();
    std::thread::scope(|s| {
        let hs: Vec<_> = (0..nt).map(|t| s.spawn(move || {
            (t..bs.len()).step_by(nt).map(|i| (i, f(bs[i].0, bs[i].1))).collect::<Vec<_>>()
        })).collect();
        for h in hs {
            for (i, r) in h.join().unwrap_or_else(|_| vec![]) { slots[i] = Some(r); }
        }
    });
    slots.into_iter().map(|r| r.unwrap_or_else(|| Err("render8: a worker thread panicked".into()))).collect()
}

/// The unit list of engine.tables in fast.SETUP_UNITS order (GRAY_BALANCE, DENSITY, BLSL, DCMY, CONTRAST,
/// CONTRAST_KEY, RANGE_ADJ), from fast.DEFAULTS and the controls; with_keys false leaves DCMY and CONTRAST_KEY at their defaults.
pub fn units_of(p: &Params<'_>, with_keys: bool) -> Vec<tables::Unit> {
    let one = [1.0; 3];
    let dc = units::dcmy_offsets(p.dcmy[0], p.dcmy[1], p.dcmy[2], p.dcmy[3]);
    let blsl = match p.blsl { Some(b) if b.iter().any(|&v| v != 0.0) => (b, one), _ => ([0.0; 3], one) };
    let dcmy = if with_keys && dc.iter().any(|&v| v != 0.0) { (dc, one) } else { ([0.0; 3], one) };
    let ck = if with_keys && p.ck != 0.0 { let (o, g) = units::contrast_key(p.ck); ([o; 3], [g; 3]) } else { ([0.0; 3], one) };
    vec![(p.gb.unwrap_or([-512.0; 3]), one), ([p.off; 3], one), blsl, dcmy, ([p.coff; 3], [p.g; 3]), ck, ([64.0; 3], [0.875; 3])]
}

/// The pivot render uses (None when x23 == 1).
pub fn pivot_of(post: &[u16], h: usize, w: usize, x23: f64) -> Result<Option<[f64; 3]>, String> {
    if x23 != 1.0 { Ok(Some(pivot::pivot(post, h, w)?)) } else { Ok(None) }
}

/// The 8-bit render of one frame: post (h*w*3 post-NegaInput 12-bit codes, row-major) -> (h*w*3 RGB bytes, the pivot used,
/// whether HYPER_TONE was applied).
pub fn render8(post: &[u16], h: usize, w: usize, p: &Params<'_>) -> Result<(Vec<u8>, Option<[f64; 3]>, bool), String> {
    let n = h * w;
    if post.len() != n * 3 { return Err(format!("render8: post must be {}x{}x3, got {} values", h, w, post.len())); }
    let workers = p.workers.max(1);
    let (res, x23, fe, post_m) = match &p.fit { Some(x) => crate::fit::render_fit(x)?, None => (p.res, p.x23, p.fe, p.post_m) };
    // tables (engine.tables with DCMY and CONTRAST_KEY)
    let (a, b) = tables::tables(&tables::Params { tab: p.tab.clone(), res, units: units_of(p, true), uo: p.uo.clone(), stat: false })?;
    let b32: [Vec<i32>; 3] = b.map(|t| t.into_iter().map(|v| v as i32).collect());
    // pivot and chain, in engine._chain's bands
    let mid = pivot_of(post, h, w, x23)?;
    let ch = chain::Chain { a, b: b32, mid: mid.map(|m| (m, x23)), fe, m: post_m };
    let parts = par_map(&bands(n, CHAIN_CHUNK, workers), workers, |s, e| {
        let x: Vec<i32> = post[s * 3..e * 3].iter().map(|&v| v as i32).collect();
        chain::chain_codes(&x, &ch)
    })?;
    let mut x10: Vec<i32> = parts.concat();
    // ht='auto': the decision and table on the statistics image (engine.Session.ht_table)
    let auto_unit;
    let ht = match &p.ht {
        Ht::Off => None,
        Ht::Table(u) => Some(u),
        Ht::Auto { tbl, p: pd } => {
            let (ah, bh) = tables::tables(&tables::Params { tab: p.tab.clone(), res, units: units_of(p, false), uo: p.uo.clone(), stat: true })?;
            let bh32: [Vec<i32>; 3] = bh.map(|t| t.into_iter().map(|v| v as i32).collect());
            let chh = chain::Chain { a: ah, b: bh32, mid: mid.map(|m| (m, x23)), fe, m: post_m };
            let parts = par_map(&bands(n, CHAIN_CHUNK, workers), workers, |s, e| {
                let x: Vec<i32> = post[s * 3..e * 3].iter().map(|&v| v as i32).collect();
                chain::chain_codes(&x, &chh)
            })?;
            let img: Vec<i32> = parts.concat();
            match ht_block::make(&img, tbl, *pd, 0.0, 0.0, false)? {
                None => return Err("render8: ht_block found no tail point in the statistics image".into()),
                Some((true, ta, _)) => { auto_unit = ht_block::unit(&ta); Some(&auto_unit) }
                Some((false, _, _)) => None,
            }
        }
        Ht::Flags { on: false, .. } => None,
        Ht::Flags { tbl, p: pd, on: true } => {
            let img = crate::ht_flags::stat_image_uo(p.preview.as_deref().unwrap_or(post), &p.tab, p.off, p.coff, p.g, p.blsl, p.gb, p.uo.as_ref(), res, fe, post_m)?;
            let ta = crate::ht_flags::table_of(&img, tbl, *pd)?;
            auto_unit = ht_block::unit(&ta); Some(&auto_unit)
        }
        Ht::Comp { tbl, p: pd } => {
            let img = crate::ht_flags::stat_image_uo(p.preview.as_deref().unwrap_or(post), &p.tab, p.off, p.coff, p.g, p.blsl, p.gb, p.uo.as_ref(), res, fe, post_m)?;
            match ht_block::make(&img, tbl, *pd, 0.0, 0.0, false)? {
                None => return Err("render8: ht_block found no tail point in the statistics image".into()),
                Some((true, ta, _)) => { auto_unit = ht_block::unit(&ta); Some(&auto_unit) }
                Some((false, _, _)) => None,
            }
        }
    };
    // HYPER_TONE (whole image, as hypertone_np)
    if let Some(ht) = ht {
        let bytes: Vec<u8> = x10.iter().flat_map(|v| v.to_le_bytes()).collect();
        let o = hypertone::apply(&bytes, h, w, ht)?;
        x10 = o.as_chunks::<4>().0.iter().map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    }
    // Hyper-Sharpness, in sharpness_np.apply_sharpness's row bands with BAND_HALO
    if p.sharp != 0 {
        x10 = sharpen(&x10, h, w, p.sharp, p.sharp_tabs, workers)?;
    }
    // Hard/Soft gradation
    if let Some(l) = &p.tone {
        let x: Vec<i64> = x10.iter().map(|&v| v as i64).collect();
        x10 = tone::tone_codes(&x, l)?.into_iter().map(|v| v as i32).collect();
    }
    // end lookups: STDTONE (re-gammaed for Pro-DI), chroma matrix, COLOR3D, output cube; engine._end's bands
    let pro = p.ps != 0.0 || p.pm != 0.0 || p.ph != 0.0 || p.bs.iter().any(|&v| v != 0.0) || p.bh.iter().any(|&v| v != 0.0);
    let st_owned: [Vec<i64>; 3];
    let st: &[Vec<i64>; 3] = if pro {
        let flat: Vec<i64> = p.stdtone.concat();
        let r = regamma::regamma(&flat, p.ps, p.pm, p.ph, p.bs, p.bh)?;
        st_owned = [r[0..1024].to_vec(), r[1024..2048].to_vec(), r[2048..3072].to_vec()];
        &st_owned
    } else {
        p.stdtone.as_ref()
    };
    let cm = if p.sat != 0 { let m = units::chroma_matrix(p.sat); Some([m[0][0], m[0][1], m[0][2], m[1][0], m[1][1], m[1][2], m[2][0], m[2][1], m[2][2]]) } else { None };
    let parts = par_map(&bands(n, TAIL_CHUNK, workers), workers, |s, e| {
        tail::apply_codes_ref(&x10[s * 3..e * 3], st, cm.as_ref(), p.c3d.as_ref(), p.out.as_ref())
    })?;
    let mut res = if parts.len() == 1 { parts.into_iter().next().unwrap() } else { parts.concat() };
    if p.ci != 0.0 { res = colour_intensity::colour_intensity(&res, &p.aza, p.ci)?; }
    Ok((res, mid, ht.is_some()))
}

/// sharpness_np.apply_sharpness: rows = max(256, ceil(H / (2 * WORKERS))); one pass when H <= rows or WORKERS == 1,
/// else bands of `rows` rows, each computed on the band plus BAND_HALO rows either side.
fn sharpen(x10: &[i32], h: usize, w: usize, level: i64, t: sharp::Tables, workers: usize) -> Result<Vec<i32>, String> {
    let ymix = |a0: usize, b0: usize| -> Result<Vec<i32>, String> {
        let src: Vec<u8> = x10[a0 * w * 3..b0 * w * 3].iter().flat_map(|&v| (v as u16).to_le_bytes()).collect();
        let o = sharp::ymix(&src, (b0 - a0) as i64, w as i64, level, t)?;
        Ok(o.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]]) as i32).collect())
    };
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
    fn bands_as_run_chunks() {
        assert_eq!(bands(10, 4, 1), vec![(0, 10)]);
        assert_eq!(bands(4, 4, 8), vec![(0, 4)]);
        assert_eq!(bands(10, 4, 8), vec![(0, 4), (4, 8), (8, 10)]);
        let r = par_map(&bands(10, 4, 8), 8, |a, b| Ok(a * 100 + b)).unwrap();
        assert_eq!(r, vec![4, 408, 810]);
    }
}
