//! The numpy roll analysis: per-frame thinned lattices + dims + fit vector x -> per frame (FILM_END table, DENSITY
//! offset, CONTRAST offset and gain), as `RollModel.analysis` + `RollModel.frame_final` with the emulator caches NaN
//! (`Session.ff_of(tag, x, faces="off", dsrc="numpy")`).
//!
//! Copies, each behind its own FDIA_RUST switch:
//! - `fe_apply`: fdia/roll/pipeline.fe_apply (float64 `v @ M.T` with Accelerate's rounding, `chain_float::matmul`);
//! - `stats_px`: fdia/fit/jmodel.stats_px (mask.build_mask, film_end.weighted_hists, percentile points);
//! - `roll_film_end`: fdia/roll/roll_fe.roll_film_end (words None, default arguments), with roll_analysis.tables;
//! - `roll_contrast`: fdia/roll/roll_contrast.roll_contrast (dc_contrast.contrast_from through MapShift);
//! - `roll_dens`: fdia/roll/dens.roll_dens (dmask, de_estimator, de_feat, de_feat2, de_model; face-free);
//! - `analysis`, `frame_final`: RollModel.analysis and the numpy branch of RollModel.frame_final.
//!
//! Integer maths is Python's: `cdiv` truncates, `//` floors (`fdiv`). Elementwise numpy int64 arithmetic wraps
//! (wrapping ops), Python ints do not (plain ops, values are small). Float steps keep Python's order. Where Python
//! raises (division by zero, `int()` of NaN, empty selections that unpack None), Rust returns Err.
//!
//! The Fuji parameter files are not compiled in: `Fuji::new(nega_ref, nega_ae)` takes their bytes
//! (`fuji_tables.raw("nega_ref")` and `raw("nega_ae")`).

use crate::chain_float::matmul;
use crate::fit;
use crate::pivot::pairwise_sum;

type R<T> = Result<T, String>;
pub type Px = [i64; 3];

/// NegaRefParam.dat (its first 0x4000 bytes as int16 words, `film_end.par()`) and NegaAeParam.dat (`de_model.params()`).
pub struct Fuji {
    pub par: Vec<i64>,
    pub ae: Vec<u8>,
}

impl Fuji {
    pub fn new(nega_ref: &[u8], nega_ae: &[u8]) -> R<Fuji> {
        if nega_ref.len() < 0x4000 {
            return Err(format!("nega_ref has {} bytes, needs 0x4000", nega_ref.len()));
        }
        let par = nega_ref[..0x4000].as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes([c[0], c[1]]) as i64).collect();
        Ok(Fuji { par, ae: nega_ae.to_vec() })
    }
    fn p(&self, i: usize) -> i64 { self.par[i] }
}

// ------------------------------------------------------------------ integer helpers
pub(crate) fn cdiv(a: i64, b: i64) -> R<i64> {
    if b == 0 { Err("integer division by zero".into()) } else { Ok(a / b) }
}
pub(crate) fn fdiv(a: i64, b: i64) -> R<i64> {
    if b == 0 {
        return Err("integer division by zero".into());
    }
    let q = a / b;
    Ok(if (a % b != 0) && ((a < 0) != (b < 0)) { q - 1 } else { q })
}
pub(crate) fn s16(v: i64) -> i64 { (v.wrapping_add(0x8000) & 0xFFFF) - 0x8000 }
/// math.trunc / int() of a float: Python raises on NaN and inf.
pub(crate) fn ftol(x: f64) -> R<i64> {
    if !x.is_finite() {
        return Err(format!("cannot convert float {} to integer", x));
    }
    let t = x.trunc();
    if t.abs() >= 9.2e18 { return Err(format!("{} does not fit an i64", x)); }
    Ok(t as i64)
}
/// np.trunc(f).astype(np.int64) (finite values in range here)
fn trunc_i(x: f64) -> i64 { x.trunc() as i64 }
pub(crate) fn clampi(v: i64, lo: i64, hi: i64) -> i64 { if v < lo { lo } else if v > hi { hi } else { v } }

pub(crate) fn check_px(px: &[Px]) -> R<()> {
    for p in px {
        for &v in p {
            if !(0..=4095).contains(&v) {
                return Err(format!("lattice value {} outside 0..4095", v));
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ fe_apply
/// pipeline.fe_apply(v, dict(fe_matrix=m, fe_gain=g)): identity (np.allclose) returns v; otherwise
/// clip(floor((v @ m.T) * g + 0.5), 0, 4095) on the whole array as one matmul call.
pub fn fe_apply(v: &[Px], m: &[f64; 9], g: &[f64; 3]) -> Vec<Px> {
    if fit::allclose(m, &fit::EYE) && fit::allclose(g, &[1.0, 1.0, 1.0]) {
        return v.to_vec();
    }
    let mut w: Vec<f64> = v.iter().flat_map(|p| p.iter().map(|&x| x as f64)).collect();
    matmul(&mut w, m);
    w.as_chunks::<3>().0.iter()
        .map(|r| {
            let mut o = [0i64; 3];
            for c in 0..3 {
                let f = ((r[c] * g[c]) + 0.5).floor();
                o[c] = f.clamp(0.0, 4095.0) as i64;
            }
            o
        })
        .collect()
}

// ------------------------------------------------------------------ film_end / mask
fn chan_hist_sel(px: &[Px], sel: &dyn Fn(usize) -> bool) -> Vec<i64> {
    let mut h = vec![0i64; 3 * 4096];
    for (i, p) in px.iter().enumerate() {
        if sel(i) {
            for c in 0..3 {
                h[c * 4096 + p[c] as usize] += 1;
            }
        }
    }
    h
}

/// film_end.percentile_pts(hist, N, a, b) -> (hi, lo)
pub(crate) fn percentile_pts(h: &[i64], n: i64, a: i64, b: i64) -> R<(Px, Px)> {
    let th = cdiv(n * 100 - a * n, 100)?;
    let tl = cdiv(n * b, 100)?;
    let th = if th > 0 { th } else { 1 };
    let tl = if tl > 0 { tl } else { 1 };
    let (mut hi, mut lo) = ([0i64; 3], [0i64; 3]);
    for c in 0..3 {
        let hc = &h[c * 4096..(c + 1) * 4096];
        let mut cs = 0i64;
        let mut idx = 4096usize;
        for k in 0..4096 {
            cs += hc[4095 - k];
            if cs >= th { idx = k; break; }
        }
        if idx < 4096 { hi[c] = 4095 - idx as i64; }
        let mut cs = 0i64;
        let mut idx = 0xfffusize;
        for (k, &v) in hc[..0xfff].iter().enumerate() {
            cs += v;
            if cs >= tl { idx = k; break; }
        }
        if idx < 0xfff { lo[c] = idx as i64; }
    }
    for c in 0..3 {
        if lo[c] >= hi[c] {
            if lo[c] < 0xfff { hi[c] = lo[c] + 1; } else { lo[c] = 0xffe; hi[c] = 0xfff; }
        }
    }
    Ok((hi, lo))
}

/// mask.stats_pts(px, sel) -> None when nothing is selected
pub(crate) fn stats_pts(px: &[Px], sel: &dyn Fn(usize) -> bool) -> R<Option<(Px, Px)>> {
    let n = (0..px.len()).filter(|&i| sel(i)).count() as i64;
    if n == 0 {
        return Ok(None);
    }
    Ok(Some(percentile_pts(&chan_hist_sel(px, sel), n, 99, 1)?))
}

pub(crate) fn norm(p: &Px, lo: &Px, rng: &Px, w: i64) -> [i64; 3] {
    let k = 1000i64.wrapping_mul(rng[1]);
    let mut f = [0i64; 3];
    for c in 0..3 {
        f[c] = (p[c] - lo[c]).wrapping_mul(k) / (rng[c].wrapping_mul(w));
    }
    f
}

const HUE_A: f64 = 1.0;
const HUE_B: f64 = 0.3;

fn hue_factor(n0: i64, n1: i64, n2: i64) -> R<f64> {
    let d = n0 - n2;
    let x = (887 * d) >> 10;
    let y = n1 - (((n0 + n2) * 512) >> 10);
    let e1 = (591 * x) >> 10;
    let e2 = (1773 * x) >> 10;
    let act = (y < e1) && (x > 0);
    if !act {
        return Ok(HUE_A);
    }
    if y <= 0 && y >= -e2 {
        return Ok(HUE_B);
    }
    if y < -e2 {
        let ratio = cdiv(-(x << 10), y)?;
        return Ok(HUE_B + ((HUE_A - HUE_B) * (HUE_A - (ratio as f64 / 591.0))));
    }
    // y > 0
    let ratio = cdiv(y << 10, x)?;
    Ok((((HUE_A - HUE_B) * ratio as f64) / 591.0) + HUE_B)
}

/// mask.pass_flags -> (nv, seeds, ncol); sets mask to 10 on hits
pub(crate) fn pass_flags(px: &[Px], mask: &mut [i64], idx: &[usize], lo: &Px, rng: &Px, w: i64, thr2: &[i64], mode: i32, a: i64) -> R<(Vec<[i64; 3]>, Vec<(i64, i64)>, i64)> {
    let n = px.len();
    let mut nv = Vec::with_capacity(n);
    let mut seeds = Vec::new();
    let mut chroma = vec![0i64; n];
    for i in 0..n {
        let f = norm(&px[i], lo, rng, w);
        let (n0, n1, n2) = (s16(f[0]), s16(f[1]), s16(f[2]));
        let s = f[0].wrapping_add(f[1]).wrapping_add(f[2]);
        let t = n1.wrapping_mul(n0.wrapping_add(n2)).wrapping_add(n0.wrapping_mul(n2));
        let ch = s.wrapping_mul(s).wrapping_sub(3i64.wrapping_mul(t)).max(0);
        chroma[i] = ch;
        nv.push([n0, n1, n2]);
        let thr = thr2[idx[i]];
        let tt = trunc_i(hue_factor(n0, n1, n2)? * thr as f64);
        if ch >= tt && mask[i] == 0 {
            mask[i] = 10;
            if mode == 1 {
                seeds.push((i as i64 / a, i as i64 % a));
            }
        }
    }
    let ncol = (0..n).filter(|&i| mask[i] != 0x14 && chroma[i] >= thr2[idx[i]]).count() as i64;
    Ok((nv, seeds, ncol))
}

pub(crate) fn grow_mask(mask: &mut [i64], nv: &[[i64; 3]], idx: &[usize], seeds: &[(i64, i64)], thr2: &[i64], a: i64, b: i64) {
    let n = (a * b) as usize;
    let mut counter = seeds.len();
    for &(rs, cs) in seeds {
        let mut q: Vec<(i64, i64)> = vec![(rs, cs)];
        let mut j = 0;
        while j < q.len() {
            let (r0, c0) = q[j];
            j += 1;
            let q0 = (r0 * a + c0) as usize;
            let rf = nv[q0];
            let lim = thr2[idx[q0]];
            let r_lo = if r0 == 0 { 0 } else { r0 - 1 };
            let r_hi = if r0 == b - 1 { b - 1 } else { r0 + 1 };
            let c_lo = if c0 == 0 { 0 } else { c0 - 1 };
            let c_hi = if c0 == a - 1 { a - 1 } else { c0 + 1 };
            for rr in r_lo..=r_hi {
                for cc in c_lo..=c_hi {
                    let qq = (rr * a + cc) as usize;
                    if mask[qq] != 0 {
                        continue;
                    }
                    let d0 = nv[qq][0] - rf[0];
                    let d1 = nv[qq][1] - rf[1];
                    let d2 = nv[qq][2] - rf[2];
                    if d0 * d0 + d1 * d1 + d2 * d2 > lim {
                        continue;
                    }
                    mask[qq] = 0x1e;
                    q.push((rr, cc));
                    counter += 1;
                    if counter >= n {
                        return;
                    }
                }
            }
        }
    }
}

struct MaskSt {
    lo_d: Px,
    rng_d: Px,
    ncol: i64,
}

/// mask.build_mask(px, dims=(A, B))
fn build_mask(f: &Fuji, px: &[Px], dims: (i64, i64)) -> R<(Vec<i64>, MaskSt)> {
    let (a, b) = dims;
    let n = px.len();
    if a <= 0 || b <= 0 || (a * b) as usize != n {
        return Err(format!("lattice of {} pixels does not match dims {}x{}", n, a, b));
    }
    let w = f.p(0x30 / 2);
    let thr2a: Vec<i64> = (0..300).map(|i| f.p(0x34e2 / 2 + i).pow(2)).collect();
    let thr2g: Vec<i64> = (0..300).map(|i| f.p(0x373a / 2 + i).pow(2)).collect();
    let mut mask = vec![0i64; n];
    let (hi_a, lo_a) = stats_pts(px, &|_| true)?.ok_or("empty lattice")?;
    let rng_a = [hi_a[0] - lo_a[0], hi_a[1] - lo_a[1], hi_a[2] - lo_a[2]];
    if w == 0 {
        return Err("w is 0".into());
    }
    let idx: Vec<usize> = px
        .iter()
        .map(|p| {
            let f = norm(p, &lo_a, &rng_a, w);
            let mp = s16(f[0].wrapping_add(f[1]).wrapping_add(f[2]));
            clampi(mp / 10, 0, 299) as usize
        })
        .collect();
    pass_flags(px, &mut mask, &idx, &lo_a, &rng_a, w, &thr2a, 0, a)?;
    let (hi_b, lo_b) = {
        let m = mask.clone();
        stats_pts(px, &|i| m[i] == 0)?.unwrap_or((hi_a, lo_a))
    };
    for v in mask.iter_mut() {
        if *v == 10 { *v = 0; }
    }
    let rng_b = [hi_b[0] - lo_b[0], hi_b[1] - lo_b[1], hi_b[2] - lo_b[2]];
    let (nv, seeds, ncol) = pass_flags(px, &mut mask, &idx, &lo_b, &rng_b, w, &thr2a, 1, a)?;
    if !seeds.is_empty() && seeds.len() < n {
        grow_mask(&mut mask, &nv, &idx, &seeds, &thr2g, a, b);
    }
    let (hi_d, lo_d) = {
        let m = mask.clone();
        stats_pts(px, &|i| m[i] == 0)?.unwrap_or((hi_b, lo_b))
    };
    let rng_d = [hi_d[0] - lo_d[0], hi_d[1] - lo_d[1], hi_d[2] - lo_d[2]];
    Ok((mask, MaskSt { lo_d, rng_d, ncol }))
}

const C866: f64 = 0.866025404;
const C05: f64 = 0.5;

/// film_end.weighted_hists -> (h1, h2, dbl), each 3*4096
pub(crate) fn weighted_hists(px: &[Px], mask: &[i64], lo: &Px, rng: &Px, wtab: &[i64]) -> R<(Vec<i64>, Vec<i64>, Vec<f64>)> {
    let mut h1 = vec![0i64; 3 * 4096];
    let mut h2f = vec![0f64; 3 * 4096];
    let mut dbl = vec![0f64; 3 * 4096];
    if !mask.contains(&0) {
        return Ok((h1, vec![0i64; 3 * 4096], dbl));
    }
    for c in 0..3 {
        if rng[c] == 0 { return Err("zero range".into()); }
    }
    for (i, p) in px.iter().enumerate() {
        if mask[i] != 0 {
            continue;
        }
        let (r, g, b) = (p[0], p[1], p[2]);
        let n0 = ((r - lo[0]) << 10) / rng[0];
        let n1 = ((g - lo[1]) << 10) / rng[1];
        let n2 = ((b - lo[2]) << 10) / rng[2];
        let x = trunc_i((n0 - n1) as f64 * C866 + C05);
        let yh = trunc_i((n0 + n1) as f64 * C05 + C05);
        let yv = n2 - yh;
        let z2 = trunc_i(((yv as f64 * C866) + (x as f64 * C05)) + C05);
        let z3 = trunc_i(((yv as f64 * C866) - (x as f64 * C05)) + C05);
        for (c, (z, v, nxt)) in [(x, r, g), (z2, g, b), (z3, b, r)].into_iter().enumerate() {
            let wv = wtab[z.unsigned_abs().min(0x3ff) as usize];
            if wv > 0 {
                let k = c * 4096 + v as usize;
                h1[k] += 1;
                h2f[k] += wv as f64;
                dbl[k] += (wv as f64) * (nxt as f64);
            }
        }
    }
    Ok((h1, h2f.iter().map(|&v| v as i64).collect(), dbl))
}

/// jmodel.stats_px's dict
#[derive(Clone, Debug, PartialEq)]
pub struct Stats {
    pub px: Vec<Px>,
    pub mask: Vec<i64>,
    pub hi_a: Px,
    pub lo_a: Px,
    pub h1: Vec<i64>,
    pub h2: Vec<i64>,
    pub dbl: Vec<f64>,
    pub in_box: Vec<bool>,
    pub mean: Px,
    pub sum: Px,
    pub ncol: i64,
}
impl Stats {
    pub fn n(&self) -> i64 { self.px.len() as i64 }
}

/// jmodel.stats_px(px, dims) on an already-thinned lattice (values 0..4095), dims = (tw, th).
pub fn stats_px(f: &Fuji, px: &[Px], dims: (i64, i64)) -> R<Stats> {
    check_px(px)?;
    let n = px.len() as i64;
    let (mask, st) = build_mask(f, px, dims)?;
    let (hi_a, lo_a) = stats_pts(px, &|_| true)?.ok_or("empty lattice")?;
    let wtab: Vec<i64> = f.par[0x2a8a / 2..0x2a8a / 2 + 1024].to_vec();
    let (h1, h2, dbl) = weighted_hists(px, &mask, &st.lo_d, &st.rng_d, &wtab)?;
    let in_box = px.iter().enumerate().map(|(i, p)| mask[i] == 0 && (0..3).all(|c| p[c] >= lo_a[c] && p[c] <= hi_a[c])).collect();
    let mut sum = [0i64; 3];
    for p in px {
        for c in 0..3 { sum[c] += p[c]; }
    }
    let mean = [fdiv(sum[0], n)?, fdiv(sum[1], n)?, fdiv(sum[2], n)?];
    Ok(Stats { px: px.to_vec(), mask, hi_a, lo_a, h1, h2, dbl, in_box, mean, sum, ncol: st.ncol })
}

// ------------------------------------------------------------------ roll FILM_END
fn flat_flag(f: &Fuji, s: &Stats) -> R<bool> {
    let d: i64 = (0..3).map(|c| s.hi_a[c] - s.lo_a[c]).sum();
    Ok(fdiv(d, 3)? <= fdiv(2 * f.p(1), 10)?)
}
fn similar(si: &Stats, st: &Stats) -> bool {
    let (a, b) = (si.hi_a, st.hi_a);
    ((a[1] - a[0]) - (b[1] - b[0])).abs() <= 250 && ((a[2] - a[1]) - (b[2] - b[1])).abs() <= 180
}

/// film_end.solve's result
#[derive(Clone, Debug, PartialEq)]
pub struct Solve {
    pub b: [f64; 3],
    pub a: [f64; 3],
    pub idx: i64,
    pub p: i64,
    pub bb: [f64; 3],
    pub aa: [f64; 3],
    pub gain: Px,
    pub off: Px,
}

/// roll_fe.roll_film_end's dict (words None)
#[derive(Clone, Debug, PartialEq)]
pub struct FilmEnd {
    pub tabs: Vec<i64>,
    pub r: Solve,
    pub out: Px,
    pub cnt: i64,
    pub mean: Px,
}

pub(crate) fn balance_solve(f: &Fuji, h1: &[i64], h2: &[i64], dbl: &[f64], hi: &Px, lo: &Px, tot: i64, out: &Px) -> R<Solve> {
    let curve = &f.par[0x3992 / 2..0x3992 / 2 + 256];
    let (mut s0, mut sxx, mut sx, mut sxy, mut sy) = ([0f64; 3], [0f64; 3], [0f64; 3], [0f64; 3], [0f64; 3]);
    for c in 0..3 {
        let mut bi = lo[c];
        while bi <= hi[c] {
            let k = c * 4096 + bi as usize;
            if h2[k] != 0 {
                let q = fdiv(h1[k] * 10000, tot)?.min(255);
                if q < 0 { return Err(format!("negative curve index {}", q)); }
                let w = curve[q as usize] as f64;
                let x = bi as f64;
                let y = dbl[k] / h2[k] as f64;
                s0[c] += w;
                sxx[c] += w * x * x;
                sx[c] += w * x;
                sxy[c] += (w * x) * y;
                sy[c] += w * y;
            }
            bi += 1;
        }
    }
    let (mut b, mut a) = ([0f64; 3], [0f64; 3]);
    for c in 0..3 {
        let den = (sx[c] * sx[c]) - (s0[c] * sxx[c]);
        if den == 0.0 {
            b[c] = f64::NAN;
            a[c] = f64::NAN;
            continue;
        }
        b[c] = ((sx[c] * sy[c]) - (s0[c] * sxy[c])) / den;
        a[c] = ((sx[c] * sxy[c]) - (sy[c] * sxx[c])) / den;
    }
    let npix = f.p(0x1c / 2) * f.p(0x1e / 2);
    if !(0..3).all(|c| s0[c] > npix as f64) {
        b = [1.0; 3];
        for c in 0..3 { a[c] = (out[(c + 1) % 3] - out[c]) as f64; }
    }
    let tsum = ftol(s0[2] + (s0[1] + s0[0]))?;
    let mut idx = cdiv(tsum, 3)? - npix;
    if idx >= 300 { idx = 299; }
    if idx <= 0 { idx = 0; }
    let p = f.p(0x328a / 2 + idx as usize);
    let (mut bb, mut aa) = ([0f64; 3], [0f64; 3]);
    for c in 0..3 {
        bb[c] = ((b[c] * p as f64) + (100 - p) as f64) / 100.0;
        aa[c] = ((a[c] * p as f64) + ((100 - p) as f64 * (out[(c + 1) % 3] - out[c]) as f64)) / 100.0;
    }
    let pp = (bb[0] * bb[1]) * bb[2];
    let mut gain = [0, 1024, 0];
    let mut off = [0i64; 3];
    gain[0] = ftol(((bb[0] * 3.0) * 1024.0) / (pp + 2.0))?;
    gain[2] = ftol((((3.0 * bb[0]) * bb[2]) * 1024.0) / ((bb[2] * ((bb[0] * 2.0) * bb[1])) + 1.0))?;
    off[0] = -ftol((((-2.0 * aa[0]) + ((bb[0] * bb[2]) * aa[1])) + (aa[2] * bb[0])) / (pp + 2.0))?;
    off[2] = ftol(((aa[0] - (aa[1] * ((2.0 * bb[0]) * bb[2]))) + (bb[0] * aa[2])) / (1.0 + (((2.0 * bb[0]) * bb[1]) * bb[2])))?;
    Ok(Solve { b, a, idx, p, bb, aa, gain, off })
}

/// roll_analysis.tables(r, mean, n): (3*4096) FILM_END tables incl. +512
fn ra_tables(f: &Fuji, r: &Solve, mean: &Px, n: i64) -> R<Vec<i64>> {
    let k = f.p(0x4a / 2 + clampi(n, 0, 31) as usize);
    let bnd: Vec<(i64, i64)> = [(0x26usize, 0x20usize), (0x28, 0x22), (0x2a, 0x24)]
        .iter()
        .map(|&(lo, hi)| Ok((fdiv(102400 + k * (f.p(lo / 2) - 1024), 100)?, fdiv(102400 + k * (f.p(hi / 2) - 1024), 100)?)))
        .collect::<R<_>>()?;
    let mut out = vec![0i64; 3 * 4096];
    for c in 0..3 {
        let gu = r.gain[c];
        let gc = gu.max(bnd[c].0).min(bnd[c].1);
        let m = mean[c];
        let t = clampi(cdiv(m.wrapping_mul(gu), 1024)? + r.off[c], 0, 4095) + 512;
        let off = t - cdiv(m.wrapping_mul(gc), 1024)?;
        for x in 0..4096i64 {
            out[c * 4096 + x as usize] = clampi((x * gc) / 1024 + off, 0, 4095);
        }
    }
    Ok(out)
}

/// roll_fe.roll_film_end(stats, t) with n = len(stats), pool_out, sim, tot None, no SetBaseDensity words.
pub fn roll_film_end(f: &Fuji, stats: &[Stats], t: usize) -> R<FilmEnd> {
    roll_film_end_words(f, stats, t, None)
}

/// roll_film_end with the target's SetBaseDensity words (frame_stats.stats_from_px(words) sets st["words"] when words[1] != 0):
/// the in-box mean is blended toward v = trunc(0.3*words + 0.7*mean) when fewer than N/10 pixels count. None = roll_film_end.
pub fn roll_film_end_words(f: &Fuji, stats: &[Stats], t: usize, words: Option<Px>) -> R<FilmEnd> {
    let st = stats.get(t).ok_or("target out of range")?;
    let (hi, lo) = (st.hi_a, st.lo_a);
    let nt = st.px.len();
    let mut cnt = 0i64;
    let mut sums = [0i64; 3];
    for si in stats {
        let l = si.mask.len().min(nt);
        if flat_flag(f, si)? {
            for i in 0..l.min(st.px.len()) {
                if si.mask[i] == 0 {
                    cnt += 1;
                    for c in 0..3 { sums[c] = sums[c].wrapping_add(st.px[i][c]); }
                }
            }
            continue;
        }
        let l = l.min(si.px.len());
        for i in 0..l {
            let q = si.px[i];
            if si.mask[i] == 0 && (0..3).all(|c| q[c] >= lo[c] && q[c] <= hi[c]) {
                cnt += 1;
                for c in 0..3 { sums[c] = sums[c].wrapping_add(q[c]); }
            }
        }
    }
    let out = match words {
        None => if cnt != 0 { [fdiv(sums[0], cnt)?, fdiv(sums[1], cnt)?, fdiv(sums[2], cnt)?] } else { st.mean },
        Some(wd) => {
            let mut v = [0i64; 3];
            for c in 0..3 { v[c] = ftol((wd[c] as f64) * 0.3 + (st.mean[c] as f64) * 0.7)?; }
            let t10 = cdiv(nt as i64, 10)?;
            if cnt <= 0 { v } else {
                let mut o = [fdiv(sums[0], cnt)?, fdiv(sums[1], cnt)?, fdiv(sums[2], cnt)?];
                if cnt < t10 {
                    let r = (cnt as f64) / (t10 as f64);
                    for c in 0..3 { o[c] = ftol((o[c] as f64) * r + (v[c] as f64) * (1.0 - r))?; }
                }
                o
            }
        }
    };
    let mut h1 = vec![0i64; 3 * 4096];
    let mut h2 = vec![0i64; 3 * 4096];
    let mut dbl = vec![0f64; 3 * 4096];
    for si in stats {
        if flat_flag(f, si)? { continue; }
        if similar(si, st) {
            for k in 0..3 * 4096 {
                h1[k] = h1[k].wrapping_add(si.h1[k]);
                h2[k] = h2[k].wrapping_add(si.h2[k]);
                dbl[k] += si.dbl[k];
            }
        }
    }
    let r = balance_solve(f, &h1, &h2, &dbl, &hi, &lo, st.n(), &out)?;
    let tabs = ra_tables(f, &r, &st.mean, stats.len() as i64)?;
    Ok(FilmEnd { tabs, r, out, cnt, mean: st.mean })
}

// ------------------------------------------------------------------ CONTRAST
/// MapShift(tabs).apply(px): q = clip(tab - 512, 0, 4095)[px]
fn map_shift(tabs: &[i64], px: &[Px]) -> R<Vec<Px>> {
    if tabs.len() != 3 * 4096 { return Err("tables must be 3x4096".into()); }
    check_px(px)?;
    Ok(px.iter().map(|p| {
        let mut o = [0i64; 3];
        for c in 0..3 { o[c] = clampi(tabs[c * 4096 + p[c] as usize] - 512, 0, 4095); }
        o
    }).collect())
}

fn hist_bins(h: &[i64]) -> (Box<dyn Fn(i64) -> R<i64> + '_>, Box<dyn Fn(i64) -> R<i64> + '_>, Box<dyn Fn(i64) -> R<i64> + '_>, Box<dyn Fn(i64) -> R<i64> + '_>) {
    let top_mean = move |t: i64| -> R<i64> {
        let t = if t > 0 { t } else { 1 };
        let (mut cum, mut s) = (0i64, 0i64);
        for k in (0..4096i64).rev() {
            let c = h[k as usize];
            cum += c;
            s += c * k;
            if cum > t { return cdiv(s - (cum - t) * k, t); }
        }
        Ok(0)
    };
    let bot_mean = move |t: i64| -> R<i64> {
        let t = if t > 0 { t } else { 1 };
        let (mut cum, mut s) = (0i64, 0i64);
        for k in 0..4096i64 {
            let c = h[k as usize];
            cum += c;
            s += c * k;
            if cum > t { return cdiv(s - (cum - t) * k, t); }
        }
        Ok(0)
    };
    let top_bin = move |t: i64| -> R<i64> {
        let t = if t > 0 { t } else { 1 };
        let mut cum = 0i64;
        for k in (0..4096i64).rev() {
            cum += h[k as usize];
            if cum > t { return Ok(k); }
        }
        Ok(0)
    };
    let bot_bin = move |t: i64| -> R<i64> {
        let t = if t > 0 { t } else { 1 };
        let mut cum = 0i64;
        for k in 0..4096i64 {
            cum += h[k as usize];
            if cum > t { return Ok(k); }
        }
        Ok(0)
    };
    (Box::new(top_mean), Box::new(bot_mean), Box::new(top_bin), Box::new(bot_bin))
}

/// dc_contrast.lum_points(px, P) with shift 0 (MapShift already applied): (H, L, Hb, Lb)
pub(crate) fn lum_points(px: &[Px], w: [i64; 4]) -> R<(i64, i64, i64, i64)> {
    let n = px.len() as i64;
    let mut h = vec![0i64; 4096];
    for p in px {
        let l = (clampi(p[0], 0, 4095) + clampi(p[1], 0, 4095) + clampi(p[2], 0, 4095)) / 3;
        h[l as usize] += 1;
    }
    let thr_top3 = cdiv(n * 100 - w[3] * n, 100)?;
    let thr_bot3 = cdiv(w[1] * n, 100)?;
    let thr_top1 = cdiv(n * 100 - w[2] * n, 100)?;
    let thr_bot1 = cdiv(w[0] * n, 100)?;
    let (top_mean, bot_mean, top_bin, bot_bin) = hist_bins(&h);
    let (mut hh, mut ll, mut hb, mut lb) = (top_bin(thr_top3)?, bot_bin(thr_bot3)?, top_mean(thr_top1)?, bot_mean(thr_bot1)?);
    if hh <= ll {
        if ll <= 0xffe { hh = ll + 1; } else { ll = hh - 1; }
    }
    if hb <= lb {
        if lb <= 0xffe { hb = lb + 1; } else { lb = hb - 1; }
    }
    Ok((hh, ll, hb, lb))
}

pub(crate) fn par_w(f: &Fuji) -> [i64; 4] { [f.p(2), f.p(3), f.p(4), f.p(5)] }

/// dc_contrast.contrast_from(px, ncol, P, dims, shift=MapShift(tabs)) -> c
pub(crate) fn contrast_c(f: &Fuji, px_s: &[Px], ncol: i64, dims: (i64, i64)) -> R<i64> {
    let (hh, ll, _, _) = lum_points(px_s, par_w(f))?;
    let d = clampi(cdiv(hh - ll, 2)?, 0, 255);
    let tv = f.p(0x208a / 2 + d as usize);
    let q = cdiv(ncol * 100, dims.0 * dims.1)?;
    let r = clampi(133 - cdiv(q * 100, 15)?, 0, 100);
    Ok(cdiv((tv - 1000) * r, 100)? + 1000)
}

fn spread_center(f: &Fuji, px: &[Px]) -> R<(Px, Px, Vec<i64>)> {
    let n = px.len() as i64;
    let w = par_w(f);
    let h = chan_hist_sel(px, &|_| true);
    let (mut sp, mut ce) = ([0i64; 3], [0i64; 3]);
    for c in 0..3 {
        let hc = &h[c * 4096..(c + 1) * 4096];
        let (top_mean, bot_mean, _, _) = hist_bins(hc);
        let mut hb = top_mean(cdiv(n * 100 - w[2] * n, 100)?)?;
        let mut lb = bot_mean(cdiv(w[0] * n, 100)?)?;
        if hb <= lb {
            if lb <= 0xffe { hb = lb + 1; } else { lb = hb - 1; }
        }
        let d = hb - lb;
        sp[c] = d;
        ce[c] = lb + cdiv(d, 2)?;
    }
    Ok((sp, ce, h))
}

/// roll_contrast.weight(hj, ht, sp, ce, half)
fn weight(hj: &[i64], ht: &[i64], sp: &Px, ce: &Px, half: i64) -> R<i64> {
    if sp.contains(&0) { return Ok(0); }
    let mut sad = 0i64;
    for c in 0..3 {
        let (mut a1, mut a2) = ([0i64; 128], [0i64; 128]);
        for s in 0..4096i64 {
            let x = (s - ce[c]) << 9;
            let x = if x >= 0 { x / sp[c] } else { -((-x) / sp[c]) } + 512;
            let b = clampi(if x >= 0 { x / 8 } else { -((-x) / 8) }, 0, 127) as usize;
            a1[b] += ht[c * 4096 + s as usize];
            a2[b] += hj[c * 4096 + s as usize];
        }
        for k in 0..128 { sad += (a2[k] - a1[k]).abs(); }
    }
    if half == 0 { return Ok(0); }
    Ok(cdiv(-100 * sad + 100 * half, half)?.clamp(0, 100))
}

/// roll_contrast.blend_weights(stats, 3): per target t, (j, w) for j in the window
pub(crate) fn blend_weights(f: &Fuji, stats: &[Stats], win: usize) -> R<Vec<Vec<(usize, i64)>>> {
    let n = stats.len();
    let sc: Vec<(Px, Px, Vec<i64>)> = stats.iter().map(|s| spread_center(f, &s.px)).collect::<R<_>>()?;
    let mut out = Vec::with_capacity(n);
    for t in 0..n {
        let (sp, ce, ht) = &sc[t];
        let half = fdiv(3 * stats[t].n(), 2)?;
        let mut v = Vec::new();
        for j in t.saturating_sub(win)..=(t + win).min(n - 1) {
            if j == t { continue; }
            v.push((j, weight(&sc[j].2, ht, sp, ce, half)?));
        }
        out.push(v);
    }
    Ok(out)
}

pub(crate) fn blend(words: &[i64], w: &[Vec<(usize, i64)>]) -> R<Vec<i64>> {
    (0..words.len())
        .map(|t| {
            let num = 100 * words[t] + w[t].iter().map(|&(j, wv)| wv * words[j]).sum::<i64>();
            let den = 100 + w[t].iter().map(|&(_, wv)| wv).sum::<i64>();
            cdiv(num, den)
        })
        .collect()
}

/// roll_contrast.roll_contrast(stats, tabs_list, dims=dims): per frame (c', gain, offset)
pub fn roll_contrast(f: &Fuji, stats: &[Stats], tabs: &[Vec<i64>], dims: &[(i64, i64)]) -> R<Vec<(i64, f64, f64)>> {
    let n = stats.len();
    if tabs.len() != n || dims.len() != n { return Err("stats, tabs and dims differ in length".into()); }
    let c: Vec<i64> = (0..n).map(|j| contrast_c(f, &map_shift(&tabs[j], &stats[j].px)?, stats[j].ncol, dims[j])).collect::<R<_>>()?;
    let w = blend_weights(f, stats, 3)?;
    let cc = blend(&c, &w)?;
    Ok(cc.into_iter().map(|v| (v, v as f64 / 1000.0, (1000 - v) as f64 * 512.0 / 1000.0)).collect())
}

// ------------------------------------------------------------------ DENSITY: dmask
const DM: [i64; 32] = [512, 512, 1, 3, 99, 97, 80, 97, 100, 50, 80, 40, 200, 100, 10, 50, 1126, 1024, 1178, 870, 1024, 922, 512, 512, 512, 128, 5, 5, 130, 350, 423, 161];

fn tdiv_f(a: i64, b: i64) -> i64 { (a as f64 / b as f64).trunc() as i64 }

/// dmask.valid_flag_maps(pix, W, H) -> (valid, flag)
fn valid_flag_maps(pix: &[Px], w: i64, h: i64) -> R<(Vec<bool>, Vec<u8>)> {
    let (v, f, _) = dmask(pix, w, h, None)?;
    Ok((v, f))
}

/// dmask.stage1 -> grow -> stage_classes(cls) -> finish, as class_stage.upstream_for_frame runs them:
/// (valid == -1, flag, ninv). ninv = the number of rejected pixels after stage_classes, before finish (wk+0x222e0).
/// cls None = no class map (stage_classes does nothing); Some = one class byte per lattice pixel.
pub fn dmask(pix: &[Px], w: i64, h: i64, cls: Option<&[u8]>) -> R<(Vec<bool>, Vec<u8>, i64)> {
    if w <= 0 || h <= 0 { return Err(format!("bad lattice dims {}x{}", w, h)); }
    let n = (w * h) as usize;
    if pix.len() != n { return Err("lattice does not match dims".into()); }
    if let Some(c) = cls && c.len() != n { return Err(format!("class map has {} values, lattice {}", c.len(), n)); }
    let p = &DM;
    let (_, _, hb, lb) = lum_points(pix, [p[2], p[3], p[4], p[5]])?;
    let (hi, lo) = (hb, lb);
    let rng = hi - lo;
    if rng == 0 { return Err("flat luminance (0xb1)".into()); }
    let pos: Vec<i64> = pix.iter().map(|q| clampi(tdiv_f(3000 * ((q[0] + q[1] + q[2]) / 3) - 3000 * lo, rng), 0, 2999)).collect();
    let q: Vec<[i64; 3]> = pix.iter().map(|v| [tdiv_f(1000 * v[0] - 1000 * lo, 512), tdiv_f(1000 * v[1] - 1000 * lo, 512), tdiv_f(1000 * v[2] - 1000 * lo, 512)]).collect();
    let chroma: Vec<i64> = q.iter().map(|v| {
        let s = v[0] + v[1] + v[2];
        let pp = v[1] * (v[0] + v[2]) + v[0] * v[2];
        (s * s - 3 * pp).max(0)
    }).collect();
    let (pe, p10, p12, p18, p1a) = (p[7], p[8], p[9], p[12], p[13]);
    let limit = tdiv_f(n as i64 * pe, 100);
    let mut valid = vec![-1i8; n];
    let mut flag = vec![0u8; n];
    let mut seeds = Vec::new();
    for i in 0..n {
        if seeds.len() as i64 >= limit.max(0) { break; }
        let c20 = chroma[i] < p12 * p12 && pos[i] < p1a;
        let c10 = !c20 && chroma[i] < p10 * p10 && pos[i] > 3000 - p18;
        if c20 || c10 {
            valid[i] = if c20 { 20 } else { 10 };
            flag[i] = if c20 { 2 } else { 1 };
            seeds.push(i);
        }
    }
    // grow (0x2e114)
    let thr = |sb: i8| -> i64 { match sb { 10 => p[10] * p[10], 20 => p[11] * p[11], _ => 0 } };
    let mut count = seeds.len() as i64;
    let mut done = false;
    'outer: for &s in &seeds {
        let sb = valid[s];
        let th = thr(sb);
        let sflag = flag[s];
        let mut qq = vec![s];
        let mut qi = 0;
        while qi < qq.len() {
            let cur = qq[qi];
            qi += 1;
            let (r, c) = ((cur as i64) / w, (cur as i64) % w);
            let rf = q[cur];
            for dr in -1..=1i64 {
                let nr = r + dr;
                if nr < 0 || nr >= h { continue; }
                for dc in -1..=1i64 {
                    let nc = c + dc;
                    if nc < 0 || nc >= w { continue; }
                    let nb = (nr * w + nc) as usize;
                    if valid[nb] != -1 { continue; }
                    let v = q[nb];
                    let d2 = (v[0] - rf[0]).pow(2) + (v[1] - rf[1]).pow(2) + (v[2] - rf[2]).pow(2);
                    let ok = if sb == 10 { pos[nb] > 1500 } else if sb == 20 { pos[nb] < 1500 } else { false };
                    if !ok || d2 > th { continue; }
                    valid[nb] = sb;
                    flag[nb] = sflag.wrapping_add(4);
                    qq.push(nb);
                    count += 1;
                    if limit <= count { done = true; break 'outer; }
                }
            }
        }
    }
    if done {
        valid = vec![-1i8; n];
        flag = vec![0u8; n];
    }
    // stage_classes (0x2ebb8): rejected pixels of a subject class become valid again, flag + 8
    if let Some(c) = cls {
        for i in 0..n {
            if c[i] != 0 && valid[i] != -1 {
                valid[i] = -1;
                flag[i] = flag[i].wrapping_add(8);
            }
        }
    }
    let ninv = valid.iter().filter(|&&v| v != -1).count() as i64;
    // finish (0x2f978)
    let mut out_flag = vec![0u8; n];
    for i in 0..n {
        let d1 = s16(q[i][0] - q[i][1]);
        let d2 = s16(q[i][1] - q[i][2]);
        let skin = (0x32..=0xfa).contains(&d1) && (-100..=100).contains(&d2);
        let mut fl = flag[i] as i64;
        if (fl & 1) != 0 && skin { fl += 0x10; }
        let fl = (fl & 255) as u8;
        if valid[i] == 10 && skin { valid[i] = -1; }
        out_flag[i] = match fl { 1 | 2 | 5 | 6 => fl | 0x60, 9 | 10 | 13 | 14 => fl | 0x20, _ => fl };
    }
    Ok((valid.iter().map(|&v| v == -1).collect(), out_flag, ninv))
}

// ------------------------------------------------------------------ DENSITY: features
fn lum_features(lum: &[i64], w: i64, h: i64, hb: i64, lb: i64) -> R<([i64; 52], i64, [i64; 4], i64, i64)> {
    let n = w * h;
    let v = lum;
    let ml = cdiv(v.iter().sum(), n)?;
    let diff = hb - lb;
    let th = |c: f64| ftol(c * diff as f64 + lb as f64);
    let (t90, t70, t30, t10) = (th(0.9)?, th(0.7)?, th(0.3)?, th(0.1)?);
    let cnt = |x: &mut dyn Iterator<Item = i64>| -> (i64, i64, i64, i64, i64, i64) {
        let (mut nn, mut s, mut h70, mut h90, mut l30, mut l10) = (0, 0, 0, 0, 0, 0);
        for a in x {
            nn += 1;
            s += a;
            if a >= t70 { h70 += 1; if a > t90 { h90 += 1; } } else if a <= t30 { l30 += 1; if a < t10 { l10 += 1; } }
        }
        (nn, s, h70, h90, l30, l10)
    };
    let mut f = [0i64; 52];
    let (_, _, c3c, c44, c48, c40) = cnt(&mut v.iter().copied());
    f[2] = cdiv(hb + lb, 2)? - ml;
    f[3] = diff;
    f[4] = hb - ml;
    f[5] = if diff <= 0x32 { 0x32 } else { clampi(cdiv(100 * (ml - lb), diff)?, 0, 100) };
    f[6] = cdiv(100 * c44, n)?;
    f[7] = cdiv(100 * c3c, n)?;
    f[8] = cdiv(100 * c48, n)?;
    f[9] = cdiv(100 * c40, n)?;
    let (wu, hu) = (w as usize, h as usize);
    let (mut s0, mut s1, mut s2, mut cc) = (0i64, 0i64, 0i64, 0i64);
    for (alen, off) in [(wu * (hu - 1), wu), ((wu - 1) * hu, 1usize)] {
        for k in 0..alen {
            let (a, b) = (v[k], v[k + off]);
            let d = (a - b).abs();
            s0 += d;
            if d >= 20 { s1 += 1; s2 += a + b; }
        }
        cc += alen as i64;
    }
    f[12] = cdiv(10 * s0, cc)?;
    f[13] = if s1 != 0 { fdiv(cdiv(s2, s1)?, 2)? - ml } else { 0 };
    let (a_, b_, c_, d_) = (h / 5, (4 * h) / 5, w / 5, (4 * w) / 5);
    let cen = |k: usize| { let (i, j) = (k as i64 / w, k as i64 % w); i > a_ && i < b_ && j > c_ && j < d_ };
    let (nc, sc, h70c, h90c, l30c, l10c) = cnt(&mut (0..n as usize).filter(|&k| cen(k)).map(|k| v[k]));
    let (no, so, h70o, h90o, l30o, l10o) = cnt(&mut (0..n as usize).filter(|&k| !cen(k)).map(|k| v[k]));
    let mc = cdiv(sc, nc)?;
    let mo = cdiv(so, no)?;
    f[14] = cdiv(100 * h90c, nc)?; f[15] = cdiv(100 * h70c, nc)?; f[16] = cdiv(100 * l30c, nc)?; f[17] = cdiv(100 * l10c, nc)?;
    f[18] = cdiv(100 * h90o, no)?; f[19] = cdiv(100 * h70o, no)?; f[20] = cdiv(100 * l30o, no)?; f[21] = cdiv(100 * l10o, no)?;
    f[22] = mc - ml;
    f[23] = mc - mo;
    let (tw, tth) = (w / 5, h / 4);
    let (mx, my) = (cdiv(w - 5 * tw, 2)?, cdiv(h - 4 * tth, 2)?);
    let mut means = Vec::new();
    for r in 0..4 {
        for c in 0..5 {
            let (y0, x0) = (my + r * tth, mx + c * tw);
            let mut s = 0i64;
            for y in y0..(y0 + tth).min(h) {
                for x in x0..(x0 + tw).min(w) {
                    s += v[(y * w + x) as usize];
                }
            }
            means.push(cdiv(s, tw * tth)?);
        }
    }
    f[39] = means.iter().max().unwrap() - means.iter().min().unwrap();
    Ok((f, ml, [t90, t70, t30, t10], mc, mo))
}

fn chan_points(f: &Fuji, px: &[Px], sel: &[bool]) -> R<(Px, Px)> {
    let n = sel.iter().filter(|&&s| s).count() as i64;
    let w = par_w(f);
    let thr_top3 = cdiv(n * 100 - w[3] * n, 100)?;
    let thr_bot3 = cdiv(w[1] * n, 100)?;
    let h = chan_hist_sel(px, &|i| sel[i]);
    let (mut hh, mut ll) = ([0i64; 3], [0i64; 3]);
    for c in 0..3 {
        let (_, _, top_bin, bot_bin) = hist_bins(&h[c * 4096..(c + 1) * 4096]);
        let (mut a, mut b) = (top_bin(thr_top3)?, bot_bin(thr_bot3)?);
        if a <= b {
            if b <= 0xffe { a = b + 1; } else { b = a - 1; }
        }
        hh[c] = a;
        ll[c] = b;
    }
    Ok((hh, ll))
}

/// The class-stage part of de_estimator's upstream dict U, as de_feat2.mask_features reads it: the lattice class map
/// `cls` (one byte per lattice pixel; read only when `usecls`), the class weights `clsw` ((class, weight) pairs, a later
/// pair overrides an earlier one, as in the Python dict), `usecls`, `ncls_any` and the subject means s73c, s740, s744,
/// s748 (0 = none). `ClassU::default()` is the class-free U (no subject found).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClassU {
    pub cls: Vec<u8>,
    pub clsw: Vec<(i64, i64)>,
    pub usecls: bool,
    pub ncls_any: bool,
    pub s73c: i64,
    pub s740: i64,
    pub s744: i64,
    pub s748: i64,
}

/// de_estimator's upstream dict U: valid (map == -1), wflag (bit 0x20 read), zmap (None = computed from the shifted
/// lattice), the class part and b (the model set: 0, or 1 from the face path).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Upstream {
    pub valid: Vec<bool>,
    pub wflag: Vec<u8>,
    pub zmap: Option<Vec<i64>>,
    pub cl: ClassU,
    pub b: i64,
}

fn mask_features(f: &Fuji, px_s: &[Px], px_u: &[Px], v: &[i64], w: i64, h: i64, valid: &[bool], wflag: &[u8], zmap: &[i64], cu: &ClassU, base_words: Option<[i64; 3]>, ml: i64, hb: i64, lb: i64, t: [i64; 4], mo: i64, hbin: i64, lbin: i64, fo: &mut [i64; 52]) -> R<()> {
    let n = w * h;
    let nu = n as usize;
    if valid.len() != nu || wflag.len() != nu || zmap.len() != nu { return Err("upstream maps do not match the lattice".into()); }
    let [t90, t70, t30, t10] = t;
    let all = vec![true; nu];
    let (hi_a, lo_a) = chan_points(f, px_s, &all)?;
    let (hi_m, lo_m) = chan_points(f, px_s, valid)?;
    let a = cdiv(hi_m.iter().sum(), 3)?;
    let b = cdiv(lo_m.iter().sum(), 3)?;
    fo[10] = a - b;
    fo[11] = a - ml;
    let rng_a = [hi_a[0] - lo_a[0], hi_a[1] - lo_a[1], hi_a[2] - lo_a[2]];
    let ktab = &f.par[0x228a / 2..0x228a / 2 + 1024];
    let ttab = &f.par[0x3b92 / 2..0x3b92 / 2 + 100];
    let mut wpos = vec![0i64; nu];
    let mut key = vec![0usize; nu];
    for k in 0..nu {
        let (i, j) = (k as i64 / w, k as i64 % w);
        let rowp = ((100 * i) / h).min(99) as usize;
        let colp = ((100 * j) / w).min(99) as usize;
        let wp = ttab[rowp] + ttab[colp];
        wpos[k] = if wp >= 0 { wp / 2 } else { -((-wp) / 2) };
        let mut kk = 0usize;
        for c in 0..3 {
            let q = (px_s[k][c] - lo_a[c]) * 8;
            let q = if q >= 0 { q / rng_a[c] } else { -((-q) / rng_a[c]) };
            kk = kk * 8 + clampi(q, 0, 7) as usize;
        }
        key[k] = kk;
    }
    let wmeans = |sel: &dyn Fn(usize) -> bool, wp: &[i64], vals: &[&[i64]]| -> R<Vec<Option<i64>>> {
        let mut cnt = vec![0i64; 512];
        let mut sums = vec![vec![0i64; 512]; vals.len()];
        let mut wsum = vec![0i64; 512];
        for k in 0..nu {
            if !sel(k) { continue; }
            cnt[key[k]] += 1;
            for (q, x) in vals.iter().enumerate() { sums[q][key[k]] += x[k]; }
            wsum[key[k]] += wp[k];
        }
        let mut acc = vec![0i64; vals.len()];
        let mut wtot = 0i64;
        for bb in 0..512 {
            let cb = cnt[bb];
            if cb == 0 { continue; }
            let share = cdiv(cb * 10000, n)?.min(1023);
            if share <= 0 { continue; }
            let g = cdiv(cdiv(wsum[bb], cb)? * ktab[share as usize], 10)?;
            for q in 0..vals.len() { acc[q] += cdiv(sums[q][bb], cb)? * g; }
            wtot += g;
        }
        acc.iter().map(|&x| if wtot != 0 { cdiv(x, wtot).map(Some) } else { Ok(None) }).collect()
    };
    // wp1: the position weight times the class weight (classes with a weight != 0), when the class map is used
    let wp1: Vec<i64> = if cu.usecls {
        if cu.cls.len() != nu { return Err(format!("class map has {} values, lattice {}", cu.cls.len(), nu)); }
        let mut cw = [0i64; 256];
        for &(c, wv) in &cu.clsw { if (0..256).contains(&c) { cw[c as usize] = wv; } }
        (0..nu).map(|k| { let c = cu.cls[k]; let x = if c != 0 { cw[c as usize] } else { 0 }; if x != 0 { wpos[k].wrapping_mul(x) } else { wpos[k] } }).collect()
    } else { wpos.clone() };
    let wm = wmeans(&|k| valid[k], &wp1, &[v])?[0];
    let wmean = wm.unwrap_or(ml);
    fo[1] = wmean - ml;
    let bsel: Vec<bool> = wflag.iter().map(|&x| (x as i64 & 0x20) == 0).collect();
    let cnts = |sel: &[bool]| {
        let (mut nn, mut s, mut h70, mut h90, mut l30, mut l10) = (0i64, 0i64, 0, 0, 0, 0);
        for k in 0..nu {
            if !sel[k] { continue; }
            let x = v[k];
            nn += 1;
            s += x;
            if x >= t70 { h70 += 1; if x > t90 { h90 += 1; } } else if x <= t30 { l30 += 1; if x < t10 { l10 += 1; } }
        }
        (nn, s, h70, h90, l30, l10)
    };
    let (na, sa, h70a, h90a, l30a, l10a) = cnts(valid);
    let (nb, _, h70b, h90b, l30b, l10b) = cnts(&bsel);

    let ma = if na != 0 {
        fo[24] = cdiv(100 * h90a, na)?; fo[25] = cdiv(100 * h70a, na)?; fo[26] = cdiv(100 * l30a, na)?; fo[27] = cdiv(100 * l10a, na)?; cdiv(sa, na)?
    } else {
        fo[24] = 0; fo[25] = 0; fo[26] = 0; fo[27] = 0; 0
    };

    let mb = if nb != 0 {
        fo[28] = cdiv(100 * h90b, nb)?; fo[29] = cdiv(100 * h70b, nb)?; fo[30] = cdiv(100 * l30b, nb)?; fo[31] = cdiv(100 * l10b, nb)?; cdiv(sa, nb)?
    } else {
        fo[28] = 0; fo[29] = 0; fo[30] = 0; fo[31] = 0; 0
    };
    fo[32] = ma - ml; fo[33] = mb - ml; fo[34] = ma - mo; fo[35] = mb - mo;
    let r2 = wmeans(&|k| bsel[k], &wpos, &[v, zmap])?;
    fo[36] = r2[0].unwrap_or(ml) - ml;
    fo[37] = r2[1].unwrap_or(ml) - ml;
    let mid = cdiv(hb + lb, 2)?;
    let (mut nlo, mut slo, mut nhi, mut shi) = (0i64, 0i64, 0i64, 0i64);
    for &x in v { if x < mid { nlo += 1; slo += x; } else { nhi += 1; shi += x; } }
    let s758 = if nlo != 0 { cdiv(slo, nlo)? } else { 0 };
    let s75c = if nhi != 0 { cdiv(shi, nhi)? } else { 0 };
    let (s73c, s740, s744, s748) = (cu.s73c, cu.s740, cu.s744, cu.s748);
    fo[38] = if s73c != 0 { s73c - ml } else { fo[1] };
    fo[40] = (if s740 != 0 { s740 } else { wmean }) - s758;
    fo[46] = if s744 != 0 { s744 - ml } else { fo[1] };
    fo[50] = (if s744 != 0 { s744 } else { wmean }) - s758;
    fo[47] = if s748 != 0 { s748 - ml } else { fo[1] };
    fo[51] = (if s748 != 0 { s748 } else { wmean }) - s758;
    fo[49] = s75c - s758;
    let d2 = hbin - lbin;
    fo[43] = if d2 < 50 || hbin == lbin { 50 } else { clampi(cdiv(100 * (wmean - lbin), d2)?, 0, 100) };
    let d = hb - lb;
    let q_of = |m: i64| -> R<i64> { Ok(if d <= 0x32 { 50 } else { clampi(cdiv(100 * (m - lb), d)?, 0, 100) }) };
    fo[41] = q_of(if s73c != 0 { s73c } else { ml })?;
    fo[45] = q_of(if s744 != 0 { s744 } else { ml })?;
    let (mut nh, mut sh, mut sl) = (0i64, 0i64, 0i64);
    for &x in v { if x > mid { nh += 1; sh += x; } else { sl += x; } }
    let nl = n - nh;
    let mh = if nh != 0 { cdiv(sh, nh)? } else { 0 };
    let ml_ = if nl != 0 { cdiv(sl, nl)? } else { 0 };
    fo[42] = if (hb - lb) > 0 { (mh - ml_).max(0) } else { 0 };
    let mut pm = [0i64; 3];
    for c in 0..3 { pm[c] = cdiv(px_u.iter().map(|p| p[c]).sum(), n)?; }
    let base = match base_words { Some(b) if b[0] != 0 => b, _ => [f.p(0x38 / 2), f.p(0x3a / 2), f.p(0x3c / 2)] };
    fo[44] = cdiv((0..3).map(|c| pm[c] - base[c]).sum(), 3)?;
    fo[48] = if cu.ncls_any { 2 } else { 1 };
    Ok(())
}

// ------------------------------------------------------------------ DENSITY: model
fn rd_i32(b: &[u8], o: usize) -> R<i64> {
    b.get(o..o + 4).map(|s| i32::from_le_bytes(s.try_into().unwrap()) as i64).ok_or_else(|| "nega_ae too short".to_string())
}
fn rd_f64(b: &[u8], o: usize) -> R<f64> {
    b.get(o..o + 8).map(|s| f64::from_le_bytes(s.try_into().unwrap())).ok_or_else(|| "nega_ae too short".to_string())
}

/// de_model.final_est(F, b=0): model estimate of set 0 (the 0x34308 correction is 0 for b = 0).
fn final_est0(ae: &[u8], f52: &[i64; 52]) -> R<i64> { final_est(ae, f52, 0) }

/// de_model.model(F, b): the estimate of parameter set b (0 or 1). Python computes both sets and keeps set b's; set b's
/// z, clamp block and model are the only ones that reach the result. tmp holds set 1's raw features for both sets.
fn model(ae: &[u8], f52: &[i64; 52], s: usize) -> R<i64> {
    let set = |s: usize| -> R<(usize, usize, usize, usize)> {
        let b = 8 + 0x3f68 * s;
        let (n, ncl, nh) = (rd_i32(ae, b)?, rd_i32(ae, b + 4)?, rd_i32(ae, b + 8)?);
        if n < 0 || ncl < 0 || nh < 0 { return Err("bad nega_ae set".into()); }
        Ok((b, n as usize, ncl as usize, nh as usize))
    };
    let (b0, n0, ncl, nh) = set(s)?;
    let (b1, n1, _, _) = set(1)?;
    let fidx = |b: usize, i: usize| -> R<f64> {
        let k = rd_i32(ae, b + 0xc + 4 * i)?;
        let k = if k < 0 { k + 52 } else { k };
        f52.get(k as usize).map(|&v| v as f64).ok_or_else(|| format!("feature index {} out of range", k))
    };
    let mut z = Vec::with_capacity(n0);
    for i in 0..n0 {
        let v = fidx(b0, i)?;
        let (a, bb) = (rd_f64(ae, b0 + 0x1a0 + 8 * i)?, rd_f64(ae, b0 + 0x4c0 + 8 * i)?);
        z.push(if bb != 0.0 { (v - a) / bb } else { 0.0 });
    }
    let mut tmp: Vec<f64> = (0..n1).map(|i| fidx(b1, i)).collect::<R<_>>()?;
    let o = 0x7ed8 + 0x4b0 * s;
    for j in 0..n0 {
        if rd_i32(ae, o + 4 * j)? != 0 {
            let x = rd_f64(ae, o + 0x190 + 8 * j)?;
            let (a, bb) = (rd_f64(ae, b0 + 0x1a0 + 8 * j)?, rd_f64(ae, b0 + 0x4c0 + 8 * j)?);
            let p = x * bb;
            let hi = p + a;
            let lo = a - p;
            let t = tmp.get_mut(j).ok_or("clamp index out of range")?;
            let mut v = *t;
            if v < lo { v = lo; } else if !(hi > v) { v = hi; }
            *t = v;
        }
    }
    let mut hv = Vec::with_capacity(nh);
    for k in 0..nh {
        let mut acc = 0.0;
        for j in 0..n0 { acc += rd_f64(ae, b0 + 0x7e0 + 0x50 * j + 8 * k)? * z[j]; }
        hv.push(acc);
    }
    let mut recs: Vec<(f64, usize, f64)> = Vec::with_capacity(ncl);
    for c in 0..ncl {
        let mut acc = 0.0;
        for k in 0..nh {
            let d = hv[k] - rd_f64(ae, b0 + 0x2720 + 8 * c + 0x38 * k)?;
            acc += d * d;
        }
        let dist = acc.sqrt();
        let mut lin = 0.0;
        for j in 0..n0 {
            lin += rd_f64(ae, b0 + 0x2950 + 8 * c + 0x38 * j)? * *tmp.get(j).ok_or("coef index out of range")?;
        }
        lin += rd_f64(ae, b0 + 0x3f30 + 8 * c)?;
        recs.push((dist, c, lin));
    }
    if recs.is_empty() { return Err("no clusters".into()); }
    recs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
    let mut r = if ncl == 1 { recs[0].2 } else { (recs[0].2 * 2.0 + recs[1].2 * 1.0) / 3.0 };
    if r < -100.0 { r = -100.0; } else if !(100.0 >= r) { r = 100.0; }
    Ok(r.trunc() as i64)
}

/// de_model.final_est(F, b): model(F, b) + correction(F, b, est) (0x34308: set 1 only, F[44] <= 256 and F[3] <= 380).
fn final_est(ae: &[u8], f52: &[i64; 52], b: i64) -> R<i64> {
    if b != 0 && b != 1 { return Err(format!("model set b = {} (only 0 and 1 exist)", b)); }
    let e = model(ae, f52, b as usize)?;
    if f52[44] > 0x100 || f52[3] > 0x17c || b != 1 { return Ok(e); }
    let mut g = -5.913805567 + ((0.092928825 * f52[38] as f64) + 0.0);
    if g < -20.0 { g = -20.0; } else if !(10.0 >= g) { g = 10.0; }
    let u = ftol(g - e as f64)?;
    Ok(e + if u > 30 { 30 } else if !(u > -5) { -5 } else { u })
}

/// dens.frame_word: (d, ml, est, density_own, F)
#[derive(Clone, Debug, PartialEq)]
pub struct FrameWord {
    pub d: i64,
    pub ml: i64,
    pub est: i64,
    pub density_own: i64,
    pub f: [i64; 52],
}

fn frame_word(f: &Fuji, st: &Stats, tab: &[i64], w: i64, h: i64) -> R<FrameWord> {
    let px_s = map_shift(tab, &st.px)?;
    if px_s.len() as i64 != w * h { return Err("lattice does not match dims".into()); }
    let (valid, wflag) = valid_flag_maps(&px_s, w, h)?;
    let lum: Vec<i64> = px_s.iter().map(|q| (q[0] + q[1] + q[2]) / 3).collect();
    let zmap: Vec<i64> = px_s.iter().map(|q| {
        let mut s = *q;
        s.sort();
        (s[0] + 3 * s[1] + 6 * s[2]) / 10
    }).collect();
    let (hbin, lbin, hb, lb) = lum_points(&px_s, par_w(f))?;
    let (mut ff, ml, t, _mc, mo) = lum_features(&lum, w, h, hb, lb)?;
    mask_features(f, &px_s, &st.px, &lum, w, h, &valid, &wflag, &zmap, &ClassU::default(), None, ml, hb, lb, t, mo, hbin, lbin, &mut ff)?;
    ff[0] = 0;
    let est = final_est0(&f.ae, &ff)?;
    let tt = ml + ftol((0.0079 * est as f64) * 512.0)? + 0x26;
    let density = 512 - tt;
    Ok(FrameWord { d: 512 - density - ml, ml, est, density_own: density, f: ff })
}

/// MapShift(...).apply(px): px_s[c] = q[c][px[c]] with q the MapShift's own 3x4096 table (already clipped).
pub fn map_q(q: &[i64], px: &[Px]) -> R<Vec<Px>> {
    if q.len() != 3 * 4096 { return Err("MapShift table must be 3x4096".into()); }
    check_px(px)?;
    Ok(px.iter().map(|p| [q[p[0] as usize], q[4096 + p[1] as usize], q[2 * 4096 + p[2] as usize]]).collect())
}

/// de_estimator.estimate_from_image's result: est, the 52 features, b, density, ml and the info points
/// (H, L = the 3 % bins, Hb, Lb = the 1 % means, T = (T90, T70, T30, T10)).
#[derive(Clone, Debug, PartialEq)]
pub struct Est {
    pub est: i64,
    pub f: [i64; 52],
    pub b: i64,
    pub density: i64,
    pub ml: i64,
    pub hbin: i64,
    pub lbin: i64,
    pub hb: i64,
    pub lb: i64,
    pub t: [i64; 4],
}

/// de_estimator.estimate_from_image(px_u, MapShift(q), U, W, H, P=film_end.par(), base_words) with classes.
/// q = the MapShift's 3x4096 table (`MapShift.q`), U = the upstream dict (b 0 or 1: Err otherwise; the base_words correction only for b = 0, as Python).
/// base_words: None, or the exposure words (base_words[0] != 0 switches F44's base and the 0x31341 correction).
pub fn estimate_from_image(f: &Fuji, px_u: &[Px], q: &[i64], u: &Upstream, w: i64, h: i64, base_words: Option<&[i64]>) -> R<Est> {
    if w <= 0 || h <= 0 { return Err(format!("bad lattice dims {}x{}", w, h)); }
    if u.b != 0 && u.b != 1 { return Err(format!("model set b = {} (only 0 and 1 exist)", u.b)); }
    let bw: Option<[i64; 3]> = match base_words {
        None => None,
        Some([]) => return Err("base_words is empty".into()),
        Some(&[0, ..]) => None,
        Some(b) if b.len() < 3 => return Err("base_words needs 3 words".into()),
        Some(b) => Some([b[0], b[1], b[2]]),
    };
    let px_s = map_q(q, px_u)?;
    if px_s.len() as i64 != w * h { return Err("lattice does not match dims".into()); }
    let lum: Vec<i64> = px_s.iter().map(|p| (p[0] + p[1] + p[2]) / 3).collect();
    let zmap: Vec<i64> = match &u.zmap {
        Some(z) => z.clone(),
        None => px_s.iter().map(|p| { let mut s = *p; s.sort(); (s[0] + 3 * s[1] + 6 * s[2]) / 10 }).collect(),
    };
    let (hbin, lbin, hb, lb) = lum_points(&px_s, par_w(f))?;
    let (mut ff, ml, t, _mc, mo) = lum_features(&lum, w, h, hb, lb)?;
    mask_features(f, &px_s, px_u, &lum, w, h, &u.valid, &u.wflag, &zmap, &u.cl, bw, ml, hb, lb, t, mo, hbin, lbin, &mut ff)?;
    ff[0] = 0;
    let mut est = final_est(&f.ae, &ff, u.b)?;
    if bw.is_some() && u.b == 0 && ff[44] <= 256 {
        let diff = hbin - lbin;
        let ecx = if diff >= 460 { 0 } else if diff <= 256 { 100 } else { cdiv(46000 - 100 * diff, 204)? };
        est += ftol((cdiv(-10 * ecx, 100)? as f64) * 0.5)?;
    }
    let tt = ml + ftol((0.0079 * est as f64) * 512.0)? + 0x26;
    Ok(Est { est, f: ff, b: u.b, density: 512 - tt, ml, hbin, lbin, hb, lb, t })
}

/// dens.roll_dens(stats, tabs, dims): (per-frame DENSITY offsets, frame words)
pub fn roll_dens(f: &Fuji, stats: &[Stats], tabs: &[Vec<i64>], dims: &[(i64, i64)]) -> R<(Vec<i64>, Vec<FrameWord>)> {
    let n = stats.len();
    if tabs.len() != n || dims.len() != n { return Err("stats, tabs and dims differ in length".into()); }
    let fw: Vec<FrameWord> = (0..n).map(|j| frame_word(f, &stats[j], &tabs[j], dims[j].0, dims[j].1)).collect::<R<_>>()?;
    let w = blend_weights(f, stats, 3)?;
    let b = blend(&fw.iter().map(|x| x.d).collect::<Vec<_>>(), &w)?;
    Ok(((0..n).map(|t| 512 - fw[t].ml - b[t]).collect(), fw))
}

// ------------------------------------------------------------------ RollModel.analysis / frame_final
/// RollModel.analysis's dict: tab (per frame 3*4096, int16 in Python), off0, ml, g
#[derive(Clone, Debug, PartialEq)]
pub struct Analysis {
    pub tab: Vec<Vec<i64>>,
    pub off0: Vec<f64>,
    pub ml: Vec<f64>,
    pub g: Vec<f64>,
}

/// RollModel.analysis(x) on the lattices (N_i x 3, 0..4095) and dims (tw, th) of every frame of the roll.
pub fn analysis(f: &Fuji, lats: &[Vec<Px>], dims: &[(i64, i64)], x: &[f64]) -> R<Analysis> {
    if lats.len() != dims.len() { return Err("lattices and dims differ in length".into()); }
    if lats.is_empty() { return Err("empty roll".into()); }
    let (fm, fg) = fit::fe_params(x)?;
    let stats: Vec<Stats> = lats.iter().zip(dims).map(|(l, &d)| { check_px(l)?; stats_px(f, &fe_apply(l, &fm, &fg), d) }).collect::<R<_>>()?;
    let tabs: Vec<Vec<i64>> = (0..stats.len()).map(|t| roll_film_end(f, &stats, t).map(|r| r.tabs)).collect::<R<_>>()?;
    let con = roll_contrast(f, &stats, &tabs, dims)?;
    let (off, fw) = roll_dens(f, &stats, &tabs, dims)?;
    Ok(Analysis {
        tab: tabs.into_iter().map(|t| t.into_iter().map(|v| v as i16 as i64).collect()).collect(),
        off0: off.iter().map(|&v| v as f64).collect(),
        ml: fw.iter().map(|w| w.ml as f64).collect(),
        g: con.iter().map(|c| c.1).collect(),
    })
}

/// One frame's final analysis: FILM_END table (3*4096), DENSITY offset, CONTRAST offset and gain.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameFinal {
    pub tab: Vec<i64>,
    pub off: f64,
    pub coff: f64,
    pub g: f64,
}

/// RollModel.frame_final(x) with emu_off / emu_con all NaN (ff_of's dsrc="numpy"): cap = jmodel.CAP (None or 0 = no cap).
pub fn frame_final(a: &Analysis, x: &[f64], cap: Option<f64>) -> R<Vec<FrameFinal>> {
    if x.len() < 23 { return Err(format!("frame_final: x has {} values, needs 23", x.len())); }
    let n = a.off0.len();
    let off_base: Vec<f64> = a.off0.iter().map(|&o| o + 0.0).collect();
    let kest: Vec<f64> = (0..n).map(|i| (474.0 - a.ml[i]) - off_base[i]).collect();
    let (s, beta) = (x[9], x[20]);
    let mut off: Vec<f64> = (0..n).map(|i| off_base[i] + (1.0 - s) * kest[i]).collect();
    if beta != 0.0 {
        let mean = pairwise_sum(&|i| off[i], 0, n) / n as f64;
        off = off.iter().map(|&o| o + beta * (mean - o)).collect();
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let mut g = 1.0 + x[21] * (a.g[i] - 1.0);
        let mut coff = (1.0 - g) * (512.0 + x[22]);
        if let Some(c) = cap.filter(|&c| c != 0.0) {
            let gc = if g.is_nan() || c.is_nan() { f64::NAN } else { g.min(c) };
            if gc < g { coff = (1.0 - gc) * (512.0 + x[22]); }
            g = gc;
        }
        out.push(FrameFinal { tab: a.tab[i].clone(), off: off[i], coff, g });
    }
    Ok(out)
}

/// The whole numpy analysis: lattices + dims + x -> per-frame (tab, off, coff, g), as
/// `Session.ff_of(tag, x, faces="off", dsrc="numpy")` with jmodel.CAP = cap.
pub fn roll(f: &Fuji, lats: &[Vec<Px>], dims: &[(i64, i64)], x: &[f64], cap: Option<f64>) -> R<Vec<FrameFinal>> {
    frame_final(&analysis(f, lats, dims, x)?, x, cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_helpers() {
        assert_eq!(cdiv(-7, 2).unwrap(), -3);
        assert_eq!(fdiv(-7, 2).unwrap(), -4);
        assert_eq!(fdiv(7, -2).unwrap(), -4);
        assert!(cdiv(1, 0).is_err());
        assert_eq!(s16(0x8000), -0x8000);
        assert!(ftol(f64::NAN).is_err());
    }

    #[test]
    fn fe_identity_returns_input() {
        let v = vec![[1, 2, 3], [4095, 0, 7]];
        assert_eq!(fe_apply(&v, &fit::EYE, &[1.0; 3]), v);
    }

    #[test]
    fn percentile_repair() {
        let mut h = vec![0i64; 3 * 4096];
        for c in 0..3 { h[c * 4096 + 4095] = 10; }
        let (hi, lo) = percentile_pts(&h, 10, 99, 1).unwrap();
        assert_eq!((hi, lo), ([4095; 3], [0; 3]));
    }

    #[test]
    fn frame_final_cap_and_beta() {
        let a = Analysis { tab: vec![vec![0; 3 * 4096]; 3], off0: vec![1.0, 2.0, 4.0], ml: vec![300.0, 310.0, 290.0], g: vec![1.0, 1.3, 0.9] };
        let mut x = vec![0.0; 24];
        x[9] = 0.5; x[20] = 0.25; x[21] = 1.0; x[22] = 10.0;
        let r = frame_final(&a, &x, Some(1.15)).unwrap();
        assert_eq!(r[1].g, 1.15);
        assert_eq!(r[1].coff, (1.0 - 1.15) * 522.0);
        assert!(frame_final(&a, &x[..20], None).is_err());
    }
}
