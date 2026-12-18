//! ht='flags': the HYPER_TONE on/off decision of engine.Session.ht_flag / ht_info, for frames that are not the fit's
//! own library frames (ht_emu false: dsrc "numpy", or a roll that is not in the fit; those keep the stored emulator flag
//! from ht_flags.json, which is data and stays with the caller).
//!
//! ht_info: ht_block.make on the identity-chain statistics image: the frame's analysis from the base fit vector X0
//! (Session.ff_of(None, X0, faces, dsrc), i.e. analysis::roll(.., X0, jmodel.CAP)), engine.tables(stat=True) with X0,
//! BLSL in, no DCMY / CONTRAST_KEY, chained with X0 and no in_c pivot over the preview post image (Session._ht_post),
//! default p (0). ht_flag: active iff D1 + p > T3 or E - p > T2, p = FdiaSetup's density term (ht_block::p_of).
//! When it is on, the render's table is ht_block.make(force=True) with p on the render's statistics image (the fit x,
//! tables(stat=True) with BLSL, no pivot) over the same preview post (Session.ht_table): `table` here, or
//! render8::Ht::Flags.

use crate::{analysis, chain, ht_block, tables};

/// jcommon.X0 (23 values) with in_c 1 appended (x[23] is unused here: no pivot).
pub const X0: [f64; 24] = [1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0];

/// engine.tables' unit list with DCMY and CONTRAST_KEY off (the statistics image's units).
pub fn stat_units(off: f64, coff: f64, g: f64, blsl: Option<[f64; 3]>) -> Vec<tables::Unit> {
    let one = [1.0; 3];
    let bl = match blsl { Some(b) if b.iter().any(|&v| v != 0.0) => (b, one), _ => ([0.0; 3], one) };
    vec![([-512.0; 3], one), ([off; 3], one), bl, ([0.0; 3], one), ([coff; 3], [g; 3]), ([0.0; 3], one), ([64.0; 3], [0.875; 3])]
}

/// engine._chain(post, *tables(tab, off, coff, g, x, blsl=blsl, stat=True), x) with no pivot: the n*3 statistics image.
pub fn stat_image(post: &[u16], tab: &[Vec<i64>; 3], off: f64, coff: f64, g: f64, x: &[f64], blsl: Option<[f64; 3]>) -> Result<Vec<i32>, String> {
    if !post.len().is_multiple_of(3) { return Err("ht_flags: post must be n*3".into()); }
    let mut xx = x.to_vec();
    if xx.len() == 23 { xx.push(1.0); }
    let (res, _, fe, m) = crate::fit::render_fit(&xx)?;
    stat_image_with(post, tab, off, coff, g, blsl, res, fe, m)
}

/// stat_image with the fit already derived (fit::render_fit's res, fe, post matrix).
pub fn stat_image_with(post: &[u16], tab: &[Vec<i64>; 3], off: f64, coff: f64, g: f64, blsl: Option<[f64; 3]>,
                       res: [(f64, f64); 3], fe: Option<([f64; 9], [f64; 3])>, m: Option<[f64; 9]>) -> Result<Vec<i32>, String> {
    stat_image_uo(post, tab, off, coff, g, blsl, None, None, res, fe, m)
}

/// stat_image_with with UNDER_OVER: the GRAY_BALANCE offsets gb of the SetBaseDensity prior (None = -512) and the UNDER_OVER
/// table uo (engine.tables(.., uo, gb=gb, stat=True)), as Session.ht_table builds the statistics image when UNDER_OVER is on.
pub fn stat_image_uo(post: &[u16], tab: &[Vec<i64>; 3], off: f64, coff: f64, g: f64, blsl: Option<[f64; 3]>, gb: Option<[f64; 3]>, uo: Option<&[Vec<i64>; 3]>,
                     res: [(f64, f64); 3], fe: Option<([f64; 9], [f64; 3])>, m: Option<[f64; 9]>) -> Result<Vec<i32>, String> {
    if !post.len().is_multiple_of(3) { return Err("ht_flags: post must be n*3".into()); }
    let mut units = stat_units(off, coff, g, blsl);
    if let Some(gb) = gb { units[0].0 = gb; }
    let (a, b) = tables::tables(&tables::Params { tab: tab.clone(), res, units, uo: uo.cloned(), stat: true })?;
    let b: [Vec<i32>; 3] = b.map(|t| t.into_iter().map(|v| v as i32).collect());
    let x: Vec<i32> = post.iter().map(|&v| v as i32).collect();
    chain::chain_codes(&x, &chain::Chain { a, b, mid: None, fe, m })
}

/// Session.ht_info: ht_block.make's info on the X0 statistics image. `f0` is the frame's analysis from X0
/// (analysis::roll(.., &X0[..23], cap) with jmodel.CAP, None by default). Ok(None): Python raises (no tail point).
pub fn info(post: &[u16], f0: &analysis::FrameFinal, blsl: Option<[f64; 3]>, tbl: &[u8]) -> Result<Option<ht_block::Info>, String> {
    let tab = split_tab(&f0.tab)?;
    let img = stat_image(post, &tab, f0.off, f0.coff, f0.g, &X0, blsl)?;
    Ok(ht_block::make(&img, tbl, 0.0, 0.0, 0.0, false)?.map(|r| r.2))
}

/// Session.ht_flag's rule: D1 + p > T3 or E - p > T2.
pub fn rule(i: &ht_block::Info, p: f64) -> bool { i.d1 + p > i.t[3] as f64 || i.e - p > i.t[2] as f64 }

/// info + rule: HYPER_TONE on/off for ht='flags' (frames without a stored emulator flag).
pub fn flag(post: &[u16], f0: &analysis::FrameFinal, blsl: Option<[f64; 3]>, tbl: &[u8], p: f64) -> Result<bool, String> {
    match info(post, f0, blsl, tbl)? { Some(i) => Ok(rule(&i, p)), None => Err("ht_flags: ht_block found no tail point in the X0 statistics image".into()) }
}

/// The table when the flag is on (Session.ht_table, ht='flags', not the fit's frame): ht_block.make(force=True) with p on
/// the statistics image of the render's analysis and fit x (no pivot), over the preview post.
pub fn table(post: &[u16], tab: &[Vec<i64>; 3], off: f64, coff: f64, g: f64, x: &[f64], blsl: Option<[f64; 3]>, tbl: &[u8], p: f64) -> Result<Vec<i64>, String> {
    table_of(&stat_image(post, tab, off, coff, g, x, blsl)?, tbl, p)
}

/// ht_block.make(img, tbl, p, force=True)'s table.
pub fn table_of(img: &[i32], tbl: &[u8], p: f64) -> Result<Vec<i64>, String> {
    match ht_block::make(img, tbl, p, 0.0, 0.0, true)? { Some((_, ta, _)) => Ok(ta), None => Err("ht_flags: ht_block found no tail point in the statistics image".into()) }
}

/// FrameFinal.tab (3*4096 flat) as three channels.
pub fn split_tab(t: &[i64]) -> Result<[Vec<i64>; 3], String> {
    if t.len() != 3 * 4096 { return Err(format!("ht_flags: tab must be 3*4096, got {}", t.len())); }
    Ok([t[..4096].to_vec(), t[4096..8192].to_vec(), t[8192..].to_vec()])
}

/// The per-frame flags of a roll from its X0 analysis (analysis::roll(.., X0, cap)) and preview posts (h*w*3 each).
pub fn roll_flags(posts: &[&[u16]], f0: &[analysis::FrameFinal], blsl: &[Option<[f64; 3]>], tbl: &[u8], p: &[f64]) -> Result<Vec<bool>, String> {
    if posts.len() != f0.len() || blsl.len() != f0.len() || p.len() != f0.len() { return Err("ht_flags: roll_flags needs one post, analysis, blsl and p per frame".into()); }
    (0..f0.len()).map(|i| flag(posts[i], &f0[i], blsl[i], tbl, p[i])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rule_is_strict() {
        let i = ht_block::Info { hi: 0, lo: 0, d1: 10.0, e: 5.0, t: [0, 0, 5, 10], hl_sh: None };
        assert!(!rule(&i, 0.0));
        assert!(rule(&i, 0.5));
        assert!(rule(&i, -0.5));
    }
}
