//! float_render.float_tables: the float render's (render16's) FILM_END table A and COEF table B, both 3x4096 f64.
//! Python is the reference; this copies its arithmetic in the same order.
//!
//! A: the FILM_END codes clipped to 0..4095 (optionally smoothed, smooth::dequantize n = 9), then res_a + res_b * v
//!    unless (res_a, res_b) == (0, 1).
//! B: without smoothing, the integer table `bint` (engine.tables(..., stat=False)'s B) as f64. With `smooth`: the unrounded
//!    unit chain w (per unit clip(g*w + o, 0, 4095), UNDER_OVER read by lut_interp after GRAY_BALANCE, min(w, 1023)),
//!    shifted by the median of bint - w over the "free" entries (0 < bint < 1023 and 0 < w < 1023; 0 when there are none),
//!    clipped to 0..1023 and then to bint +- 0.5. `analytic`: w alone.
//!
//! np.median: the middle value of the sorted differences for an odd count, (a + b) / 2 of the two middle ones for an even
//! count (numpy's mean of two: add, then divide by 2); NaN when any difference is NaN.
//!
//! The units are the same list as engine.tables (fast.SETUP_UNITS order); `units_of` builds it from the controls as
//! float_tables does. A Rust caller (render16) gets `bint` from tables::tables with the same units, or leaves it None.

#![forbid(unsafe_code)]

use crate::float_misc::Lut;
use crate::smooth::dequantize;
use crate::tables::{self, Unit};

/// float_render.SMOOTH_WIDTH["film_end"].
pub const SMOOTH_N: usize = 9;

pub struct Params {
    /// FILM_END codes, 4096 per channel (clipped here).
    pub tab: [Vec<i64>; 3],
    /// pipeline_params res_a, res_b per channel.
    pub res: [(f64, f64); 3],
    /// fast.SETUP_UNITS in order (see `units_of`).
    pub units: Vec<Unit>,
    /// UNDER_OVER table per channel (any length >= 1), or None.
    pub uo: Option<[Vec<f64>; 3]>,
    /// engine.tables(..., stat=False)'s B. None: built here with tables::tables (uo must then hold integers).
    pub bint: Option<[Vec<i64>; 3]>,
    pub smooth: bool,
    pub analytic: bool,
}

/// The unit list float_tables builds from fast.DEFAULTS: gray balance (gb or -512), DENSITY off, BLSL and DCMY when any is
/// non-zero, CONTRAST (coff, g), CONTRAST_KEY when ckey != 0 ((-(ck/100)*512, (100+ck)/100)), RANGE_ADJ (64, 0.875).
pub fn units_of(off: f64, coff: f64, g: f64, gb: Option<[f64; 3]>, blsl: Option<[f64; 3]>, dcmy: Option<[f64; 3]>, ckey: f64) -> Vec<Unit> {
    let one = [1.0; 3];
    let nz = |v: Option<[f64; 3]>| match v { Some(b) if b.iter().any(|&q| q != 0.0) => (b, one), _ => ([0.0; 3], one) };
    let ck = if ckey != 0.0 { let (o, gg) = crate::units::contrast_key(ckey); ([o; 3], [gg; 3]) } else { ([0.0; 3], one) };
    vec![(gb.unwrap_or([-512.0; 3]), one), ([off; 3], one), nz(blsl), nz(dcmy), ([coff; 3], [g; 3]), ck, ([64.0; 3], [0.875; 3])]
}

/// np.clip(a, lo, hi) = minimum(maximum(a, lo), hi), NaN propagating.
fn clip_np(a: f64, lo: f64, hi: f64) -> f64 {
    let m = if a.is_nan() || a >= lo { a } else { lo };
    if m.is_nan() || m <= hi { m } else { hi }
}

/// np.median of a 1-D float64 array (non-empty).
fn median(mut v: Vec<f64>) -> f64 {
    if v.iter().any(|q| q.is_nan()) { return f64::NAN; }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 }
}

/// float_tables -> (A, B).
pub fn float_tables(p: &Params) -> Result<([Vec<f64>; 3], [Vec<f64>; 3]), String> {
    for c in 0..3 { if p.tab[c].len() != 4096 { return Err(format!("float_tables: tab must be 3x4096, channel {} has {}", c, p.tab[c].len())); } }
    let bint = match &p.bint {
        Some(b) => { for c in 0..3 { if b[c].len() != 4096 { return Err("float_tables: bint must be 3x4096".into()); } } b.clone() }
        None => {
            let uo = match &p.uo {
                None => None,
                Some(u) => {
                    let mut o: [Vec<i64>; 3] = Default::default();
                    for c in 0..3 {
                        if u[c].iter().any(|v| v.fract() != 0.0) { return Err("float_tables: uo must hold integers to build bint".into()); }
                        o[c] = u[c].iter().map(|&v| v as i64).collect();
                    }
                    Some(o)
                }
            };
            tables::tables(&tables::Params { tab: p.tab.clone(), res: p.res, units: p.units.clone(), uo, stat: false })?.1
        }
    };
    let mut a: [Vec<f64>; 3] = Default::default();
    let mut b: [Vec<f64>; 3] = Default::default();
    for c in 0..3 {
        let mut v: Vec<f64> = p.tab[c].iter().map(|&t| t.clamp(0, 4095) as f64).collect();
        if p.smooth { v = dequantize(&v, SMOOTH_N)?; }
        let (ra, rb) = p.res[c];
        a[c] = if ra != 0.0 || rb != 1.0 { v.iter().map(|&q| ra + rb * q).collect() } else { v };
        let bc: Vec<f64> = bint[c].iter().map(|&q| q as f64).collect();
        if !(p.smooth || p.analytic) { b[c] = bc; continue; }
        let uo = match &p.uo {
            None => None,
            Some(u) => {
                if u[c].is_empty() { return Err("float_tables: empty uo table".into()); }
                Some(Lut::new(if p.smooth { dequantize(&u[c], SMOOTH_N)? } else { u[c].clone() })?)
            }
        };
        let w: Vec<f64> = (0..4096).map(|i| {
            let mut w = i as f64;
            for (k, (o, g)) in p.units.iter().enumerate() {
                w = clip_np(g[c] * w + o[c], 0.0, 4095.0);
                if k == 0 && let Some(l) = &uo { w = l.at(w); }
            }
            if w.is_nan() || w <= 1023.0 { w } else { 1023.0 }      // np.minimum(w, 1023)
        }).collect();
        if p.analytic { b[c] = w; continue; }
        let diffs: Vec<f64> = (0..4096).filter(|&i| bc[i] > 0.0 && bc[i] < 1023.0 && w[i] > 0.0 && w[i] < 1023.0).map(|i| bc[i] - w[i]).collect();
        let sh = if diffs.is_empty() { 0.0 } else { median(diffs) };
        b[c] = (0..4096).map(|i| clip_np(clip_np(w[i] + sh, 0.0, 1023.0), bc[i] - 0.5, bc[i] + 0.5)).collect();
    }
    Ok((a, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_like_numpy() {
        assert_eq!(median(vec![3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(vec![4.0, 1.0, 2.0, 3.0]), 2.5);
        assert!(median(vec![1.0, f64::NAN]).is_nan());
    }

    #[test]
    fn identity_tables() {
        let id: Vec<i64> = (0..4096).collect();
        let p = Params { tab: [id.clone(), id.clone(), id], res: [(0.0, 1.0); 3], units: units_of(0.0, 0.0, 1.0, None, None, None, 0.0),
                         uo: None, bint: None, smooth: true, analytic: false };
        let (a, b) = float_tables(&p).unwrap();
        assert!((a[0][100] - 100.0).abs() < 1e-9);
        assert_eq!(b[0][0], 64.0);
        assert_eq!(b[2][4095], 1023.0);
    }
}
