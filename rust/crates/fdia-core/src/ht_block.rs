//! The HYPER_TONE decision and table, copied exactly from Python (the reference):
//! - `make`: fdia/chain/ht_block.make (mode 0: histogram of (r+g+b)//12, 1 % tails, strengths from the base curve, TA, the post-pass);
//! - `monotone_post`: ht_mode1.monotone_post (FdiaSetup 0x4a194);
//! - `mode1`: ht_mode1.make with fast=True (hist_stats, strengths, table_fast, optional post-pass);
//! - `manual_table`: ht_mode1.manual_ht_table (SetManualHyperTone);
//! - `ht_ta`: fit/jmodel.ht_TA's table from the analysis-size image (the chain in one band, then `make` with force);
//! - `unit`: hypertone_np.parse(fast.ht_raw(TA)), the unit block the apply stage reads.
//!
//! The parameter tables (tbl_7c00.bin for mode 0, tbl_7c00_ext.bin for mode 1, tbl_mht_7490.bin) are passed in as bytes.
//! ht_mode1 emulates x87 with exact rationals rounded to 53 bits after every operation (EXT = 53) and stored as doubles:
//! that is IEEE double arithmetic, so plain f64 here, in the same order. Where Python raises (no tail point found, a NaN
//! reaching Fraction) these return Ok(None) and the caller runs Python, which raises as before.

use crate::{chain, hypertone};

/// Mode 0 result info (ht_block.make's info dict).
#[derive(Debug, Clone, PartialEq)]
pub struct Info { pub hi: i64, pub lo: i64, pub d1: f64, pub e: f64, pub t: [i64; 4], pub hl_sh: Option<(f64, f64)> }

fn w16(tbl: &[u8], off: usize) -> Result<i64, String> {
    tbl.get(off..off + 2).map(|b| i16::from_le_bytes([b[0], b[1]]) as i64).ok_or_else(|| format!("ht: table too short for offset {:#x}", off))
}

fn curve_at(tbl: &[u8], start: usize) -> Result<Vec<i64>, String> {
    let b = tbl.get(start..start + 2048).ok_or("ht: table too short for the curve")?;
    Ok(b.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes([c[0], c[1]]) as i64).collect())
}

/// 256-bin histogram of clip((r+g+b)//12, 0, 255) in 16-bit bins (they wrap at 65536), as hlsd / hist_stats.
pub fn histogram<T: Copy + Into<i64>>(htin: &[T]) -> Result<[i64; 256], String> {
    if !htin.len().is_multiple_of(3) { return Err("ht: image must be n*3".into()); }
    let mut h = [0i64; 256];
    for px in htin.as_chunks::<3>().0.iter() {
        let s = px[0].into() + px[1].into() + px[2].into();
        h[s.div_euclid(12).clamp(0, 255) as usize] += 1;
    }
    for v in h.iter_mut() { *v &= 0xffff; }
    Ok(h)
}

/// (hi, lo) from the 16-bit histogram: first bin from the top / bottom where the running count exceeds total // 100; None if none does.
pub fn tails(h: &[i64; 256]) -> Option<(i64, i64)> {
    let t = h.iter().sum::<i64>() / 100;
    let mut cum = 0; let mut hi = None;
    for i in (0..256).rev() { cum += h[i]; if cum > t { hi = Some((i as i64) << 2); break; } }
    cum = 0; let mut lo = None;
    for i in 0..256 { cum += h[i]; if cum > t { lo = Some(i as i64 * 4); break; } }
    Some((hi?, lo?))
}

/// ht_mode1.monotone_post.
pub fn monotone_post(ta: &[i64]) -> Result<Vec<i64>, String> {
    if ta.len() != 1024 { return Err(format!("monotone_post: TA must have 1024 entries, got {}", ta.len())); }
    let mut y: Vec<i64> = (0..1024).map(|i| 4 * i as i64 + ta[i]).collect();
    for j in (0..512).rev() { y[j] = y[j].min(y[j + 1]); }
    for j in 513..1024 { y[j] = y[j].max(y[j - 1]); }
    Ok((0..1024).map(|i| (y[i] - 4 * i as i64).clamp(-1024, 1024)).collect())
}

fn clip(v: f64, lo: f64, hi: f64) -> f64 { v.max(lo).min(hi) }   // min(max(v, lo), hi) on finite or infinite v

/// ht_block.make on an n*3 image (any integer codes). Ok(None): Python raises here (no tail point).
pub fn make<T: Copy + Into<i64>>(htin: &[T], tbl: &[u8], p: f64, par6: f64, par8: f64, force: bool) -> Result<Option<(bool, Vec<i64>, Info)>, String> {
    let (t0, t2, t1, t3) = (w16(tbl, 0x90)?, w16(tbl, 0x94)?, w16(tbl, 0x92)?, w16(tbl, 0x96)?);
    let curve: Vec<f64> = curve_at(tbl, 0x98)?.into_iter().map(|v| v as f64).collect();
    let Some((hi, lo)) = tails(&histogram(htin)?) else { return Ok(None) };
    let d1 = (hi as f64 + p) - t1 as f64; let e = (t0 - lo) as f64 - p;
    let active = d1 > t3 as f64 || e > t2 as f64 || force;
    let mut info = Info { hi, lo, d1, e, t: [t0, t1, t2, t3], hl_sh: None };
    if !active { return Ok(Some((false, vec![0; 1024], info))); }
    let ihi = ((hi as f64 + p).trunc() as i64).clamp(0, 1023) as usize; let ilo = ((lo as f64 + p).trunc() as i64).clamp(0, 1023) as usize;
    let slope = |tt: i64, i: usize| {
        let num = (tt - i as i64) as f64 * 100.0;
        if curve[i] != 0.0 { num / (curve[i] * 0.25) } else { f64::INFINITY.copysign((tt - i as i64) as f64) }
    };
    let g = clip(slope(t1, ihi), 0.0, 100.0); let hl = clip(g + par6, 0.0, 150.0);
    let k = clip(slope(t0, ilo), 0.0, 100.0); let sh = clip(k + par8, 0.0, 180.0);
    info.hl_sh = Some((hl, sh));
    let n = 0x1df;
    let ta: Vec<i64> = (0..1024).map(|i| {
        if i < n { ((curve[i] * sh) * 0.01).trunc().clamp(0.0, 973.0) as i64 } else { ((curve[i] * hl) * 0.01).trunc().clamp(-973.0, 0.0) as i64 }
    }).collect();
    Ok(Some((true, monotone_post(&ta)?, info)))
}

/// ht_mode1.make's info (strengths' dict plus hi, lo, bright, dark, hl, sh).
#[derive(Debug, Clone, PartialEq)]
pub struct Mode1Info { pub a: f64, pub b: f64, pub c: f64, pub d: f64, pub e: f64, pub f: f64, pub g: f64, pub k: f64, pub gg: f64, pub kk: f64,
                       pub ihi: i64, pub ilo: i64, pub hi: i64, pub lo: i64, pub bright: f64, pub dark: f64, pub hl: f64, pub sh: f64 }

/// ht_mode1._clip: `if v < lo: lo elif hi < v: hi else v` (NaN passes through).
fn xclip(v: f64, lo: f64, hi: f64) -> f64 { if v < lo { lo } else if hi < v { hi } else { v } }
/// ht_mode1.xdiv on doubles: b == 0 gives NaN (a == 0) or inf with a's sign.
fn xdiv(a: f64, b: f64) -> f64 { if b == 0.0 { if a == 0.0 { f64::NAN } else { f64::INFINITY.copysign(a) } } else { a / b } }

/// ht_mode1.make(htin, tbl, p, par6, par8, fast=True, post). Ok(None): Python raises (no tail point, or a NaN reaching Fraction).
pub fn mode1<T: Copy + Into<i64>>(htin: &[T], tbl: &[u8], p: f64, par6: i64, par8: i64, post: bool) -> Result<Option<(Vec<i64>, Mode1Info)>, String> {
    let h = histogram(htin)?;
    let tot: i64 = h.iter().sum();
    let Some((hi, lo)) = tails(&h) else { return Ok(None) };
    let share = |n: i64| if tot > 0 { (n * 100) as f64 / tot as f64 } else { 0.0 };
    let bright = share(h[152..256].iter().sum()); let dark = share(h[0..99].iter().sum());
    let pw = |i: usize| w16(tbl, 0x94a0 - 0x7c00 + 2 * i);
    let pv: Vec<f64> = (0..12).map(|i| pw(i).map(|v| v as f64)).collect::<Result<_, _>>()?;
    let [a0, a2, a4, a6, a8, aa, ac, ae, b0, b2, b4, b6] = <[f64; 12]>::try_from(pv).unwrap();
    let term = |a: f64, c: f64, b: f64, x: f64| xclip(xdiv((a - x) * b, a - c), 0.0, b);
    let ta_ = term(a0, a2, b0, bright); let tb_ = term(a4, a6, b2, dark);
    if ta_.is_nan() || tb_.is_nan() { return Ok(None); }
    let cc = xclip(ta_ + tb_, 0.0, 120.0);
    let dd = term(ac, ae, b6, dark); let ee = term(a8, aa, b4, bright);
    if dd.is_nan() || ee.is_nan() { return Ok(None); }
    let ff = xclip(dd + ee, 0.0, 120.0);
    let ihi = ((hi as f64 + p).trunc() as i64).clamp(0, 1023); let ilo = ((lo as f64 + p).trunc() as i64).clamp(0, 1023);
    let curve = curve_at(tbl, 0x8498 - 0x7c00)?;
    let (t1, t0) = (w16(tbl, 0x92)?, w16(tbl, 0x90)?);
    let g = xclip(xdiv((t1 - ihi) as f64 * 100.0, curve[ihi as usize] as f64 / 4.0), -120.0, 100.0);
    let k = xclip(xdiv((t0 - ilo) as f64 * 100.0, curve[ilo as usize] as f64 / 4.0), -120.0, 100.0);
    if g.is_nan() || k.is_nan() { return Ok(None); }
    let gg = xclip(g + cc, 0.0, 130.0); let kk = xclip(k + ff, 0.0, 130.0);
    let st = |v: f64, s: i64| xclip(v * ((s as f64 + 100.0) / 100.0), 0.0, 150.0);
    let (hl, sh) = (st(gg, par6), st(kk, par8));
    let cf: Vec<f64> = curve.iter().map(|&v| v as f64).collect();
    let t: Vec<i64> = (0..1024).map(|i| {
        if i < 512 { ((cf[i] * sh) * 0.01).trunc().clamp(0.0, 732.0) as i64 } else { ((cf[i] * hl) * 0.01).trunc().clamp(-1050.0, 0.0) as i64 }
    }).collect();
    let t = if post { monotone_post(&t)? } else { t };
    Ok(Some((t, Mode1Info { a: ta_, b: tb_, c: cc, d: dd, e: ee, f: ff, g, k, gg, kk, ihi, ilo, hi, lo, bright, dark, hl, sh })))
}

/// ht_mode1.manual_ht_table(a, b) with the 1024-entry curve (tbl_mht_7490.bin); None when both are 0.
pub fn manual_table(curve: &[i64], a: i64, b: i64) -> Result<Option<Vec<i64>>, String> {
    if a == 0 && b == 0 { return Ok(None); }
    if curve.len() != 1024 { return Err("manual_ht_table: curve must have 1024 entries".into()); }
    let (fb, fa) = (-(b as f64) / 50.0, -(a as f64) / 50.0);
    Ok(Some((0..1024).map(|i| ((curve[i] as f64) * if i < 512 { fb } else { fa }).trunc().clamp(-819.0, 819.0) as i64).collect()))
}

/// jmodel.ht_TA's table: the analysis image (n*3 post codes) through the chain in one band (no pivot), then make(..., p, force=True).
pub fn ht_ta(ana: &[i32], ch: &chain::Chain, tbl: &[u8], p: f64) -> Result<Option<Vec<i64>>, String> {
    let x10 = chain::chain_codes(ana, ch)?;
    Ok(make(&x10, tbl, p, 0.0, 0.0, true)?.map(|(_, ta, _)| ta))
}

/// hypertone_np.parse(fast.ht_raw(TA)): the unit the apply stage reads (weights 0.3125/0.375/0.3125, n 3, f1 (0, 0), f2 (0.75, 4.0), TB = 0..1023).
pub fn unit(ta: &[i64]) -> hypertone::Params {
    hypertone::Params { w: [40, 48, 40], ta: ta.iter().map(|&v| v as i16 as i32).collect(), tb: (0..1024).collect(), n: 3, f1: (0, 0), f2: (96, 512) }
}

/// FdiaSetup's density term from the DCMY offsets, as engine.render: 0.875 * np.sum(dc) / 3 when any is non-zero, else 0.
/// np.sum of 3 float64 adds in order (checked against numpy 2.5): (dc0 + dc1) + dc2.
pub fn p_of(dc: [f64; 3]) -> f64 {
    if dc.iter().all(|&v| v == 0.0) { return 0.0; }
    0.875 * ((dc[0] + dc[1]) + dc[2]) / 3.0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn monotone_identity() { assert_eq!(monotone_post(&vec![0; 1024]).unwrap(), vec![0; 1024]); }
    #[test]
    fn tails_none_when_empty() { assert_eq!(tails(&[0; 256]), None); }
    #[test]
    fn histogram_wraps() {
        let x = vec![0i32; 3 * 65536];
        assert_eq!(histogram(&x).unwrap()[0], 0);
    }
}
