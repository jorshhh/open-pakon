//! UNDER_OVER's SetBaseDensity prior (Q13): engine.Session.uo_roll_prior and Session.uo_prior, with what they need:
//! - `fe_and_mask`: fdia/roll/analysis/dc_analysis._fe_and_mask (with and without the exposure words: mask shift 0x2a2a8,
//!   base pre-mask 0x2a458, in-box mean blend 0x41b4d);
//! - `stats_from_px`: fdia/roll/frame_stats.stats_from_px(px, dims, words) (words None = analysis::stats_px);
//! - `analysis::roll_film_end_words`: roll_fe.roll_film_end with the target's words;
//! - `gray_balance`: fdia/options/base_prior.gray_balance (the trim network 0x1004caa0: features 0x10043308, forward 0x10047934..);
//! - `roll_prior` = uo_roll_prior (front-end lattices, roll FILM_END tables without / with the prior, exposure words per frame);
//! - `prior` = uo_prior (FILM_END table with the prior, GRAY_BALANCE offsets, ncol without / with the prior);
//! - `base_codes`: the codes of Session.uo_base (np.round half to even, FilmAnl's windows passed in).
//!
//! Float steps keep Python's order (sequential loops, no fused multiply-add). math.pow is the system libm's pow: Rust's powf
//! calls the same function; the base / exponent go through `black_box` so that LLVM cannot rewrite pow(10, x) to exp10(x),
//! pow(x, 2) to x*x or pow(x, 0.5) to sqrt. Python `/` raises on a zero divisor (Err here); base_prior._div is IEEE division.
//!
//! Static input (bytes, nothing compiled in): NegaRefParam.dat (the whole file: the pre-mask thresholds are at 0x3c60, past
//! the 0x4000 bytes of `analysis::Fuji`) and NegaAwbParam.dat (the network).

#![forbid(unsafe_code)]

use crate::analysis::{self, balance_solve, cdiv, clampi, fdiv, ftol, grow_mask, norm, pass_flags, s16, stats_pts, weighted_hists, Fuji, Px, Solve, Stats};
use crate::underover;
use std::hint::black_box;

type R<T> = Result<T, String>;

/// NegaRefParam.dat + 0x3c60: 1024 int32 thresholds of the SetBaseDensity pre-mask (dc_analysis.premask_table).
pub fn premask_table(nega_ref: &[u8]) -> R<Vec<i64>> {
    let b = nega_ref.get(0x3c60..0x3c60 + 4096).ok_or_else(|| format!("uo_prior: NegaRefParam has {} bytes, needs {}", nega_ref.len(), 0x3c60 + 4096))?;
    Ok(b.as_chunks::<4>().0.iter().map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as i64).collect())
}

/// _fe_and_mask's result: (FILM_END shifts, ncol, solve, mask)
pub struct FeMask {
    pub sh: Px,
    pub ncol: i64,
    pub r: Solve,
    pub mask: Vec<i64>,
}

fn rng_of(hi: &Px, lo: &Px) -> Px { [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]] }

/// dc_analysis._fe_and_mask(px, dims, words). words None or words[1] == 0: the plain analysis.
pub fn fe_and_mask(f: &Fuji, premask: &[i64], px: &[Px], dims: (i64, i64), words: Option<&[i64]>) -> R<FeMask> {
    let p = |i: usize| f.par[i];
    let n = px.len();
    let a = dims.0;
    if a <= 0 || dims.1 <= 0 || (a * dims.1) as usize != n {
        return Err(format!("uo_prior: lattice of {} pixels does not match dims {}x{}", n, a, dims.1));
    }
    if premask.len() != 1024 { return Err("uo_prior: premask table must have 1024 entries".into()); }
    let base = matches!(words, Some(w) if w.len() >= 3 && w[1] != 0);
    let mut mask = vec![0i64; n];
    let (hi_a, lo_a) = stats_pts(px, &|_| true)?.ok_or("uo_prior: empty lattice")?;
    let rng_a = rng_of(&hi_a, &lo_a);
    let w = p(0x30 / 2);
    if w == 0 { return Err("w is 0".into()); }
    let thr2a: Vec<i64> = (0..300).map(|k| p(0x34e2 / 2 + k).pow(2)).collect();
    let thr2g: Vec<i64> = (0..300).map(|k| p(0x373a / 2 + k).pow(2)).collect();
    let mp: Vec<i64> = px.iter().map(|q| { let v = norm(q, &lo_a, &rng_a, w); s16(v[0].wrapping_add(v[1]).wrapping_add(v[2])) }).collect();
    let mut idx: Vec<usize> = mp.iter().map(|&m| clampi(m / 10, 0, 299) as usize).collect();
    let (mut hi1, mut lo1, mut rng1) = (hi_a, lo_a, rng_a);
    let mut seeds0: Vec<(i64, i64)> = Vec::new();
    if base {
        let wd = words.unwrap();
        let wd = [wd[0], wd[1], wd[2]];
        let shift = cdiv(cdiv((lo_a[1] - wd[1]) * 3000, w)?, 10)?;
        for (i, &m) in mp.iter().enumerate() { idx[i] = clampi(m / 10 + shift, 0, 299) as usize; }
        for (i, q) in px.iter().enumerate() {
            let dd = [q[0] - wd[0], q[1] - wd[1], q[2] - wd[2]];
            let s = dd[0] + dd[1] + dd[2];
            let ch = (s * s - 3 * (dd[1] * (dd[0] + dd[2]) + dd[0] * dd[2])).max(0);
            if ch >= premask[clampi(s / 3, 0, 1023) as usize] + 0x28a4 {
                mask[i] = 0x14;
                seeds0.push((i as i64 / a, i as i64 % a));
            }
        }
        if !seeds0.is_empty() && seeds0.len() < n {
            let m = mask.clone();
            let (h, l) = stats_pts(px, &|i| m[i] == 0)?.ok_or("uo_prior: empty selection")?;
            hi1 = h; lo1 = l; rng1 = rng_of(&h, &l);
        }
    }
    pass_flags(px, &mut mask, &idx, &lo1, &rng1, w, &thr2a, 0, a)?;
    let (hi_b, lo_b) = { let m = mask.clone(); stats_pts(px, &|i| m[i] == 0)?.unwrap_or((hi1, lo1)) };
    for v in mask.iter_mut() { if *v == 10 { *v = 0; } }
    let rng_b = rng_of(&hi_b, &lo_b);
    let (nv, seeds1, ncol) = pass_flags(px, &mut mask, &idx, &lo_b, &rng_b, w, &thr2a, 1, a)?;
    let mut seeds = seeds0;
    seeds.extend(seeds1);
    if !seeds.is_empty() && seeds.len() < n {
        grow_mask(&mut mask, &nv, &idx, &seeds, &thr2g, a, dims.1);
    }
    let (hi_d, lo_d) = { let m = mask.clone(); stats_pts(px, &|i| m[i] == 0)?.unwrap_or((hi_b, lo_b)) };
    let rng_d = rng_of(&hi_d, &lo_d);
    let wtab: Vec<i64> = f.par[0x2a8a / 2..0x2a8a / 2 + 1024].to_vec();
    let (h1, h2, dbl) = weighted_hists(px, &mask, &lo_d, &rng_d, &wtab)?;
    let mut cnt = 0i64;
    let mut bs = [0i64; 3];
    let mut sm = [0i64; 3];
    for (i, q) in px.iter().enumerate() {
        for c in 0..3 { sm[c] = sm[c].wrapping_add(q[c]); }
        if mask[i] == 0 && (0..3).all(|c| q[c] >= lo_a[c] && q[c] <= hi_a[c]) {
            cnt += 1;
            for c in 0..3 { bs[c] = bs[c].wrapping_add(q[c]); }
        }
    }
    let nn = n as i64;
    let mean = [fdiv(sm[0], nn)?, fdiv(sm[1], nn)?, fdiv(sm[2], nn)?];
    let out = if base {
        let wd = words.unwrap();
        let mut v = [0i64; 3];
        for c in 0..3 { v[c] = ftol((wd[c] as f64) * 0.3 + (mean[c] as f64) * 0.7)?; }
        let t10 = cdiv(nn, 10)?;
        if cnt == 0 { v } else {
            let mut o = [fdiv(bs[0], cnt)?, fdiv(bs[1], cnt)?, fdiv(bs[2], cnt)?];
            if cnt < t10 {
                let r = (cnt as f64) / (t10 as f64);
                for c in 0..3 { o[c] = ftol((o[c] as f64) * r + (v[c] as f64) * (1.0 - r))?; }
            }
            o
        }
    } else if cnt != 0 { [fdiv(bs[0], cnt)?, fdiv(bs[1], cnt)?, fdiv(bs[2], cnt)?] } else { mean };
    let r = balance_solve(f, &h1, &h2, &dbl, &hi_a, &lo_a, nn, &out)?;
    let mut sh = [0i64; 3];
    for c in 0..3 {
        let t = clampi(cdiv(mean[c].wrapping_mul(r.gain[c]), 1024)? + r.off[c], 0, 4095);
        sh[c] = t - mean[c];
    }
    Ok(FeMask { sh, ncol, r, mask })
}

/// frame_stats.stats_from_px(px, dims, words). words None or words[1] == 0 = analysis::stats_px (build_mask).
pub fn stats_from_px(f: &Fuji, premask: &[i64], px: &[Px], dims: (i64, i64), words: Option<&[i64]>) -> R<Stats> {
    if !matches!(words, Some(w) if w.len() >= 3 && w[1] != 0) {
        return analysis::stats_px(f, px, dims);
    }
    analysis::check_px(px)?;
    let n = px.len() as i64;
    let (hi_a, lo_a) = stats_pts(px, &|_| true)?.ok_or("uo_prior: empty lattice")?;
    let mask = fe_and_mask(f, premask, px, dims, words)?.mask;
    let (hi_d, lo_d) = { let m = &mask; stats_pts(px, &|i| m[i] == 0)?.unwrap_or((hi_a, lo_a)) };
    let wtab: Vec<i64> = f.par[0x2a8a / 2..0x2a8a / 2 + 1024].to_vec();
    let (h1, h2, dbl) = weighted_hists(px, &mask, &lo_d, &rng_of(&hi_d, &lo_d), &wtab)?;
    let in_box = px.iter().enumerate().map(|(i, p)| mask[i] == 0 && (0..3).all(|c| p[c] >= lo_a[c] && p[c] <= hi_a[c])).collect();
    let mut sum = [0i64; 3];
    for p in px { for c in 0..3 { sum[c] += p[c]; } }
    let mean = [fdiv(sum[0], n)?, fdiv(sum[1], n)?, fdiv(sum[2], n)?];
    Ok(Stats { px: px.to_vec(), mask, hi_a, lo_a, h1, h2, dbl, in_box, mean, sum, ncol: 0 })
}

// ------------------------------------------------------------------ GRAY_BALANCE trim network (base_prior.py)
fn pdiv(a: f64, b: f64) -> R<f64> { if b == 0.0 { Err("float division by zero".into()) } else { Ok(a / b) } }
fn pw(x: f64, e: f64) -> f64 { black_box(x).powf(black_box(e)) }
fn psqrt(x: f64) -> R<f64> { if x < 0.0 { Err("math domain error".into()) } else { Ok(x.sqrt()) } }
fn i32w(x: i64) -> i64 { x as i32 as i64 }

/// NegaAwbParam.dat as base_prior.net_params reads it
pub struct Net {
    norm: Vec<(i64, f64, f64)>,
    w: Vec<Vec<f64>>,
    c: Vec<Vec<f64>>,
    protos: Vec<(Vec<i64>, Vec<i64>, Vec<f64>, Vec<f64>)>,
}
fn rd_i(b: &[u8], o: usize) -> R<i64> {
    b.get(o..o + 4).map(|s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as i64).ok_or_else(|| format!("NegaAwbParam too short at {}", o))
}
fn rd_d(b: &[u8], o: usize) -> R<f64> {
    b.get(o..o + 8).map(|s| f64::from_le_bytes(s.try_into().unwrap())).ok_or_else(|| format!("NegaAwbParam too short at {}", o))
}
fn cnt(v: i64) -> R<usize> { if (0..=10000).contains(&v) { Ok(v as usize) } else { Err(format!("NegaAwbParam: bad count {}", v)) } }

impl Net {
    pub fn new(b: &[u8]) -> R<Net> {
        let (n_in, n1, n2, npr) = (cnt(rd_i(b, 0)?)?, cnt(rd_i(b, 4)?)?, cnt(rd_i(b, 8)?)?, cnt(rd_i(b, 12)?)?);
        let cn: Vec<usize> = (0..2 * npr).map(|i| cnt(rd_i(b, 16 + 4 * i)?)).collect::<R<_>>()?;
        let norm = (0..n_in).map(|k| Ok((rd_i(b, 1744 + 24 * k)?, rd_d(b, 1744 + 24 * k + 8)?, rd_d(b, 1744 + 24 * k + 16)?))).collect::<R<Vec<_>>>()?;
        let w = (0..n1).map(|j| (0..n_in).map(|i| rd_d(b, 2344 + 200 * j + 8 * i)).collect::<R<Vec<_>>>()).collect::<R<Vec<_>>>()?;
        let c = (0..n2).map(|k| (0..n1).map(|i| rd_d(b, 3344 + 40 * k + 8 * i)).collect::<R<Vec<_>>>()).collect::<R<Vec<_>>>()?;
        let mut protos = Vec::new();
        for p in 0..npr {
            let (a1, a2) = (cn[2 * p], cn[2 * p + 1]);
            protos.push((
                (0..a1).map(|i| rd_i(b, 64 + 140 * p + 4 * i)).collect::<R<Vec<_>>>()?,
                (0..a2).map(|i| rd_i(b, 904 + 140 * p + 4 * i)).collect::<R<Vec<_>>>()?,
                (0..a1).map(|i| rd_d(b, 3584 + 280 * p + 8 * i)).collect::<R<Vec<_>>>()?,
                (0..a2).map(|i| rd_d(b, 5264 + 280 * p + 8 * i)).collect::<R<Vec<_>>>()?,
            ));
        }
        Ok(Net { norm, w, c, protos })
    }
}

/// base_prior._rhaz: round half away from zero (int() raises on NaN / inf)
fn rhaz(x: f64) -> R<i64> { if x >= 0.0 { ftol(x + 0.5) } else { Ok(-ftol(-x + 0.5)?) } }

fn feat_at(feat: &[f64], i: i64) -> R<f64> {
    // Python list indexing: negative counts from the end
    let n = feat.len() as i64;
    let j = if i < 0 { i + n } else { i };
    if j < 0 || j >= n { return Err(format!("feature index {} out of range", i)); }
    Ok(feat[j as usize])
}

/// base_prior.forward
pub fn forward(feat: &[f64], net: &Net, words: [i64; 3], mean: Px, pdef: [i64; 3]) -> R<[i64; 3]> {
    let x0: Vec<f64> = net.norm.iter().map(|&(i, _, _)| feat_at(feat, i)).collect::<R<_>>()?;
    let x1: Vec<f64> = net.norm.iter().enumerate().map(|(i, &(_, m, s))| pdiv(x0[i] - m, s)).collect::<R<_>>()?;
    let mut h = Vec::new();
    for row in &net.w {
        let mut acc = 0.0;
        for i in 0..x1.len() { acc += x1[i] * *row.get(i).ok_or("network row too short")?; }
        h.push(acc);
    }
    let mut dist = Vec::new();
    for c in &net.c {
        let mut acc = 0.0;
        for j in 0..h.len() { acc += pw(*c.get(j).ok_or("prototype too short")? - h[j], 2.0); }
        dist.push(acc);
    }
    let mut l4 = Vec::new();
    for (i1, i2, w1, w2) in &net.protos {
        for (idx, w) in [(i1, w1), (i2, w2)] {
            let mut acc = 0.0;
            for i in 0..idx.len() { acc += w[i] * feat_at(feat, idx[i])?; }
            l4.push(rhaz(acc)?);
        }
    }
    if dist.is_empty() { return Err("network has no prototypes".into()); }
    let (mut best, mut k) = (dist[0], 0usize);
    for (j, &d) in dist.iter().enumerate() {
        if d < best { best = d; k = j; }
    }
    let a = *l4.get(2 * k).ok_or("prototype pair missing")?;
    let b = *l4.get(2 * k + 1).ok_or("prototype pair missing")?;
    let v = (if words[0] != 0 { (words[0] + words[1] + words[2]) as f64 } else { (pdef[0] + pdef[1] + pdef[2]) as f64 }) / 3.0;
    let mm = (mean[0] + mean[1] + mean[1]) as f64 / 3.0;
    let (t, rr) = if v + 230.4 >= mm {
        let t = if v > mm { v } else { mm };
        (t, (t - v) / 230.4)
    } else { (mm, 1.0) };
    let g = if v + 588.8 > t { 1.0 } else if t <= v + 1228.8 { 1.92 + ((if v > t { v } else { t }) - v) * -0.0015625 } else { 0.0 };
    let m = if a < 0 && b < 0 {
        let u = 0.5 * a as f64;
        let w_ = 0.866025404 * a as f64;
        let d = pw(w_ * w_ + (b as f64 - u) * (b as f64 - u), 0.5);
        if d < 50.0 { 1.0 } else if 100.0 < d { 0.0 } else { d * -0.02 + 2.0 }
    } else { 1.0 };
    let t38 = if a.abs() >= 200 || b.abs() >= 200 { 0.0 } else { 1.0 };
    let s = m * (t38 * (g * rr));
    Ok([rhaz(a as f64 * s)?, 0, rhaz(b as f64 * s)?])
}

/// base_prior._pct over the selected pixels -> (n, hi, lo)
fn pct(px: &[Px], sel: &[bool]) -> R<(i64, Px, Px)> {
    let n = sel.iter().filter(|&&s| s).count() as i64;
    let t = ftol(n as f64 / 100.0 + 0.5)?;
    let (mut hi, mut lo) = ([0i64; 3], [0i64; 3]);
    for c in 0..3 {
        let mut h = vec![0i64; 4096];
        for (i, p) in px.iter().enumerate() {
            if sel[i] {
                let v = p[c];
                if v < 0 { return Err(format!("negative value {} in bincount", v)); }
                if v < 4096 { h[v as usize] += 1; }
            }
        }
        let mut cs = 0i64;
        for k in 0..4096 { cs += h[4095 - k]; if cs >= t { hi[c] = 4095 - k as i64; break; } }
        let mut cs = 0i64;
        for (k, &v) in h.iter().enumerate() { cs += v; if cs >= t { lo[c] = k as i64; break; } }
        if hi[c] <= lo[c] {
            if lo[c] < 0xfff { hi[c] = lo[c] + 1; } else { lo[c] = 0xffe; hi[c] = 0xfff; }
        }
    }
    Ok((n, hi, lo))
}

fn seqsum<'a>(it: impl Iterator<Item = &'a Px>) -> [f64; 3] {
    let mut s = [0.0f64; 3];
    for q in it { for c in 0..3 { s[c] += q[c] as f64; } }
    s
}
fn chrom(m: &[f64; 3]) -> R<(f64, f64)> {
    let s = (m[1] + m[0]) + m[2];
    Ok((pdiv(m[0], s)?, pdiv(m[2], s)?))
}

/// 0x43c0c (stats_43c0c): 19 features, hi, lo
fn stats_43c0c(px: &[Px], ok: &[bool], pas: i32) -> R<(Vec<f64>, Px, Px)> {
    let big_n = px.len();
    let (n, hi, lo) = pct(px, ok)?;
    let q: Vec<&Px> = px.iter().zip(ok).filter(|&(_, &o)| o).map(|(p, _)| p).collect();
    let s = seqsum(q.iter().copied());
    let nd = n as f64;
    let m = if n != 0 { [s[0] / nd, s[1] / nd, s[2] / nd] } else { [0.0; 3] };
    let (ch0, ch2) = if n != 0 { chrom(&m)? } else { (0.0, 0.0) };
    let mut v = [0.0f64; 3];
    let (mut a110, mut a118, mut a120) = (0.0f64, 0.0f64, 0.0f64);
    for p in &q {
        let (r, g, b) = (p[0] as f64, p[1] as f64, p[2] as f64);
        for c in 0..3 { v[c] += pw(p[c] as f64 - m[c], 2.0); }
        a110 += (r - m[0]) * (g - m[1]);
        a118 += (g - m[1]) * (b - m[2]);
        a120 += (b - m[2]) * (r - m[0]);
    }
    let mut sd = [0.0f64; 3];
    for c in 0..3 { sd[c] = if n > 1 { psqrt(pdiv(v[c], (n - 1) as f64)?)? } else { 0.0 }; }
    let (t80, t90, ta0) = (v[0], v[1], v[2]);
    let c140 = if t80 == 0.0 || t90 == 0.0 { 1.0 } else { pdiv(a110, psqrt(t80 * t90)?)? };
    let c148 = if t90 == 0.0 || ta0 == 0.0 { 1.0 } else { pdiv(a118, psqrt(t90 * ta0)?)? };
    let c150 = if ta0 == 0.0 || t80 == 0.0 { 1.0 } else { pdiv(a120, psqrt(ta0 * t80)?)? };
    let x1 = if t80 != 0.0 { a110 / t80 } else { 0.0 };
    let x2 = if t90 != 0.0 { a118 / t90 } else { 0.0 };
    let x3 = if ta0 != 0.0 { a120 / ta0 } else { 0.0 };
    let (f188, f198) = if x1 == 0.0 || x2 == 0.0 || x3 == 0.0 { (1.0, 1.0) } else {
        let pp = (x1 * x2) * x3;
        let t3 = 3.0 * x1;
        (pdiv(t3, pp + 2.0)?, pdiv(t3 * x3, (((2.0 * x1) * x2) * x3) + 1.0)?)
    };
    let f0 = if pas == 0 { 1.0 } else { pdiv(nd, big_n as f64)? };
    let mut fv = vec![f0, m[1] - m[0], m[1] - m[2], ch0, ch2];
    for c in 0..3 { fv.push((hi[c] - lo[c]) as f64); }
    for c in 0..3 { fv.push(hi[c] as f64 - m[c]); }
    fv.extend_from_slice(&sd);
    fv.extend_from_slice(&[c140, c148, c150, f188, f198]);
    Ok((fv, hi, lo))
}

/// 0x44b54
fn center_44b54(px: &[Px], ok: &[bool], pas: i32, w: i64, h: i64) -> R<Vec<f64>> {
    let (mut n, mut no) = (0i64, 0i64);
    let mut sel = Vec::new();
    for (i, p) in px.iter().enumerate() {
        let (r, c) = (i as i64 / w, i as i64 % w);
        let cen = r > h / 5 && r < (4 * h) / 5 && c > w / 5 && c < (4 * w) / 5;
        if cen && ok[i] { n += 1; sel.push(p); }
        if !cen && ok[i] { no += 1; }
    }
    let s = seqsum(sel.into_iter());
    let m = if n != 0 { [s[0] / n as f64, s[1] / n as f64, s[2] / n as f64] } else { [0.0; 3] };
    let (c0, c2) = if n != 0 { chrom(&m)? } else { (0.0, 0.0) };
    let f = vec![m[1] - m[0], m[1] - m[2], c0, c2];
    if pas != 0 {
        let mut o = vec![pdiv(n as f64, (no + n) as f64)?];
        o.extend(f);
        Ok(o)
    } else { Ok(f) }
}

fn band5(v: i64, n: i64) -> usize {
    let b = [n / 5, (2 * n) / 5, (3 * n) / 5, (4 * n) / 5];
    if v < b[0] { 0 } else if v < b[1] { 1 } else if v < b[2] { 2 } else if v < b[3] { 3 } else { 4 }
}

/// 0x44f88 (blocks5 + 3x3 neighbourhoods)
fn grid_44f88(px: &[Px], ok: &[bool], w: i64, h: i64) -> Vec<f64> {
    let mut mm = [[0.0f64; 25]; 3];
    let blk: Vec<usize> = (0..px.len() as i64).map(|q| band5(q / w, h) * 5 + band5(q % w, w)).collect();
    for k in 0..25 {
        let sel: Vec<&Px> = (0..px.len()).filter(|&i| blk[i] == k && ok[i]).map(|i| &px[i]).collect();
        let n = sel.len();
        if n != 0 {
            let s = seqsum(sel.into_iter());
            for c in 0..3 { mm[c][k] = s[c] / n as f64; }
        }
    }
    let mut nb = [[0.0f64; 9]; 3];
    let mut i = 0;
    for r in 1..4i64 {
        for c in 1..4i64 {
            let k = r * 5 + c;
            for ch in 0..3 {
                let mut s = mm[ch][(k - 6) as usize];
                for o in [-5i64, -4, -1, 0, 1, 4, 5, 6] { s += mm[ch][(k + o) as usize]; }
                nb[ch][i] = s / 9.0;
            }
            i += 1;
        }
    }
    let (rr, gg, bb) = (nb[0], nb[1], nb[2]);
    let mut f = Vec::new();
    for (a, b) in [(0usize, 8usize), (1, 7), (2, 6), (3, 5)] {
        f.push(((gg[a] - rr[a]) + (gg[b] - rr[b])) / 2.0);
        f.push(((gg[a] - bb[a]) + (gg[b] - bb[b])) / 2.0);
    }
    f
}

/// 0x458c8 -> (30 features, total chroma, range)
fn bands_458c8(px: &[Px], ok: &[bool]) -> R<(Vec<f64>, f64, f64)> {
    let okp: Vec<&Px> = px.iter().zip(ok).filter(|&(_, &o)| o).map(|(p, _)| p).collect();
    let n_ok = okp.len() as i64;
    let mut nb = [0i64; 5];
    let mut mean = [[0.0f64; 3]; 5];
    let (mut rr, mut bb) = ([0.0f64; 5], [0.0f64; 5]);
    let mut chrom_ = [0i64; 5];
    let mut rng = 0i64;
    if n_ok > 1 {
        let s: Vec<i64> = okp.iter().map(|p| p[0] + p[1] + p[2]).collect();
        let (hi, lo) = (*s.iter().max().unwrap(), *s.iter().min().unwrap());
        rng = hi - lo;
        if rng > 4 {
            let b: Vec<i64> = (0..6).map(|k| lo + fdiv(rng * k, 5).unwrap_or(0)).collect();
            let band: Vec<usize> = s.iter().map(|&v| {
                if v >= b[0] && v <= b[1] { 0 } else if v > b[1] && v <= b[2] { 1 } else if v > b[2] && v <= b[3] { 2 } else if v > b[3] && v <= b[4] { 3 } else { 4 }
            }).collect();
            for k in 0..5 {
                let sel: Vec<&Px> = (0..okp.len()).filter(|&i| band[i] == k).map(|i| okp[i]).collect();
                nb[k] = sel.len() as i64;
                if nb[k] == 0 { continue; }
                let sm = seqsum(sel.into_iter());
                let nd = nb[k] as f64;
                let (mr, mg, mb) = (sm[0] / nd, sm[1] / nd, sm[2] / nd);
                mean[k] = [mr, mg, mb];
                let a = mr + mg;
                let p = (mr * mg + mg * mb) + mb * mr;
                let ss = a + mb;
                rr[k] = pdiv(mr, ss)?;
                bb[k] = pdiv(mb, ss)?;
                chrom_[k] = ftol(ss * ss - 3.0 * p)?;
            }
        }
    }
    let mut f = Vec::new();
    for k in 0..5 {
        f.extend_from_slice(&[nb[k] as f64 / n_ok as f64, mean[k][1] - mean[k][0], mean[k][1] - mean[k][2], rr[k], bb[k], chrom_[k] as f64]);
    }
    let tot = chrom_.iter().sum::<i64>() & 0xffff_ffff;
    Ok((f, tot as f64, rng as f64))
}

/// hue sector of 0x4666c
fn sector(r: i64, g: i64, b: i64) -> i64 {
    let x = (887 * (r - g)) >> 10;
    let y = b - (((r + g) << 9) >> 10);
    let a = 100 * x;
    let bv = 100 * y;
    let t = (591 * a) >> 10;
    let nt = -t;
    if a > 0 {
        if !(bv < t) { return 0; }
        if !(bv < nt) { return 1; }
    } else if bv < t && !(bv < nt) {
        return 1;
    }
    let tail = |bv: i64| -> i64 { if bv > t { if bv < nt { 4 } else { 5 } } else { 3 } };
    if bv >= nt {
        if a < 0 { return tail(bv); }
        if bv > t { return if bv < nt { 4 } else { 5 }; }
        return 5;
    }
    if a < 0 { return tail(bv); }
    2
}

fn hue_part(px: &[Px], ok: &[bool], sec: &[i64]) -> Vec<f64> {
    let n = ok.iter().filter(|&&o| o).count() as i64;
    let mut cnt = [0i64; 6];
    let mut s = [[0i64; 3]; 6];
    for k in 0..px.len() {
        if !ok[k] { continue; }
        let q = sec[k];
        if q < 0 { continue; }
        cnt[q as usize] += 1;
        for c in 0..3 { s[q as usize][c] += px[k][c]; }
    }
    let mut best = 0usize;
    let mut mc = if cnt[0] > 0 { cnt[0] } else { 0 };
    for k in 1..6 { if mc < cnt[k] { best = k; mc = cnt[k]; } }
    let m: Vec<f64> = (0..3).map(|c| s[best][c] as f64 / mc as f64).collect();
    let mut f: Vec<f64> = (0..6).map(|k| cnt[k] as f64 / n as f64).collect();
    f.push(m[1] - m[0]);
    f.push(m[1] - m[2]);
    f
}

fn hue_4666c(px: &[Px], ok: &[bool], hi: &Px, lo: &Px) -> R<Vec<f64>> {
    let sec1: Vec<i64> = px.iter().map(|p| if p[0] == p[1] && p[1] == p[2] { -1 } else { sector(p[0], p[1], p[2]) }).collect();
    let (r1, r0, r2) = ((hi[1] - lo[1]) as f64, (hi[0] - lo[0]) as f64, (hi[2] - lo[2]) as f64);
    let mut sec2 = Vec::with_capacity(px.len());
    for p in px {
        let mut q = [0i64; 3];
        for (c, den) in [(0usize, r0), (1, r1), (2, r2)] {
            let mut x = ((p[c] - lo[c]) as f64 * r1) / den;
            if !(x >= 0.0) { x = 0.0; }
            q[c] = ftol(x + 0.5)?;
        }
        sec2.push(if q[0] == q[1] && q[1] == q[2] { -1 } else { sector(q[0], q[1], q[2]) });
    }
    let mut f = hue_part(px, ok, &sec1);
    f.extend(hue_part(px, ok, &sec2));
    Ok(f)
}

/// 0x47130
fn lin_47130(px: &[Px], ok: &[bool], pas: i32) -> R<Vec<f64>> {
    let okk: Vec<usize> = (0..px.len()).filter(|&i| ok[i]).collect();
    let big_n = px.len();
    let (mut lmax, mut t88) = (0.0f64, 0.0f64);
    for &k in &okk {
        let (r, g, b) = (px[k][0], px[k][1], px[k][2]);
        let l = psqrt((r * r + g * g + b * b) as f64)?;
        if l >= lmax {
            lmax = l;
            let v: Vec<f64> = [r, g, b].iter().map(|&x| pw(10.0, x as f64 / 512.0)).collect();
            t88 = psqrt((v[0] * v[0] + v[1] * v[1]) + v[2] * v[2])?;
        }
    }
    let mut w = Vec::with_capacity(okk.len());
    let mut s = [0.0f64; 3];
    let mut mx = [0.0f64; 3];
    let mut mn = [1.0f64; 3];
    for &k in &okk {
        let mut row = [0.0f64; 3];
        for c in 0..3 {
            let x = pw(10.0, px[k][c] as f64 / 512.0) / t88;
            row[c] = x;
            s[c] += x;
            if x > mx[c] { mx[c] = x; }
            if !(x >= mn[c]) { mn[c] = x; }
        }
        w.push(row);
    }
    let n = okk.len() as f64;
    let m0 = s[0] / n;
    let m2 = s[2] / n;
    let (mut saa, mut sbb, mut sab) = (0.0f64, 0.0f64, 0.0f64);
    for row in &w {
        let a = row[0] - m0;
        let b = row[2] - m2;
        saa += a * a;
        sab += a * b;
        sbb += b * b;
    }
    let sda = psqrt(saa / n)?;
    let sdb = psqrt(sbb / n)?;
    let corr = if saa != 0.0 && sbb != 0.0 { pdiv(sab, psqrt(sbb * saa)?)? } else { 1.0 };
    let slope = if saa != 0.0 { sab / saa } else if m0 != 0.0 { m2 / m0 } else { 0.0 };
    let f = vec![mx[0] - mn[0], mx[2] - mn[2], sda, sdb, corr, slope];
    if pas != 0 {
        let mut o = vec![pdiv(n, big_n as f64)?];
        o.extend(f);
        Ok(o)
    } else { Ok(f) }
}

/// 0x4379c -> (ok = map == 0, hi, lo)
fn mask_4379c(px: &[Px]) -> R<(Vec<bool>, Px, Px)> {
    let all = vec![true; px.len()];
    let (_, hi, lo) = pct(px, &all)?;
    let d1k = i32w(1000 * (hi[1] - lo[1]));
    let den: Vec<f64> = (0..3).map(|c| i32w((hi[c] - lo[c]) << 9) as f64).collect();
    let mut ok = vec![true; px.len()];
    for (k, p) in px.iter().enumerate() {
        let mut x = [0.0f64; 3];
        for c in 0..3 {
            let mut v = i32w((p[c] - lo[c]) * d1k) as f64 / den[c];
            if !(v >= 0.0) { v = 0.0; }
            x[c] = v;
        }
        let mut s = (x[0] + 0.0) + x[1];
        s += x[2];
        let pp = x[0] * x[2] + (x[0] * x[1] + x[1] * x[2]);
        let c_ = s * s - 3.0 * pp;
        if ftol(c_ + 0.5)? >= 0x9c40 { ok[k] = false; }
    }
    Ok((ok, hi, lo))
}

/// 0x44a1c
fn neigh_44a1c(ok: &[bool], w: i64, h: i64) -> f64 {
    let at = |r: i64, c: i64| ok[(r * w + c) as usize];
    let (mut e, mut s) = (0i64, 0i64);
    for r in 0..h {
        for c in 0..w {
            if !at(r, c) { continue; }
            e += 4;
            if r != 0 && at(r - 1, c) { s += 1; }
            if r != h - 1 && at(r + 1, c) { s += 1; }
            if c != w - 1 && at(r, c + 1) { s += 1; }
            if c != 0 && at(r, c - 1) { s += 1; }
        }
    }
    s as f64 / e as f64
}

/// base_prior.features: the 200 raw features (px = FILM_END-mapped lattice, row-major W x H)
pub fn features(px: &[Px], w: i64, h: i64) -> R<Vec<f64>> {
    if w <= 0 || h <= 0 || (w * h) as usize != px.len() { return Err(format!("features: {} pixels do not match {}x{}", px.len(), w, h)); }
    let mut f = vec![0.0f64; 200];
    let z = vec![true; px.len()];
    let (a, hi, lo) = stats_43c0c(px, &z, 0)?;
    f[0..19].copy_from_slice(&a);
    f[19..23].copy_from_slice(&center_44b54(px, &z, 0, w, h)?);
    f[23..31].copy_from_slice(&grid_44f88(px, &z, w, h));
    let (b, tot, rng) = bands_458c8(px, &z)?;
    f[31..61].copy_from_slice(&b);
    f[61] = tot;
    f[171] = rng;
    f[62..78].copy_from_slice(&hue_4666c(px, &z, &hi, &lo)?);
    f[78..84].copy_from_slice(&lin_47130(px, &z, 0)?);
    let (m, hi1, lo1) = mask_4379c(px)?;
    let (a, _, _) = stats_43c0c(px, &m, 1)?;
    f[84..103].copy_from_slice(&a);
    f[103] = neigh_44a1c(&m, w, h);
    f[104..109].copy_from_slice(&center_44b54(px, &m, 1, w, h)?);
    f[109..117].copy_from_slice(&grid_44f88(px, &m, w, h));
    let (b, tot, rng) = bands_458c8(px, &m)?;
    f[117..147].copy_from_slice(&b);
    f[147] = tot;
    f[172] = rng;
    f[148..164].copy_from_slice(&hue_4666c(px, &m, &hi1, &lo1)?);
    f[164..171].copy_from_slice(&lin_47130(px, &m, 1)?);
    Ok(f)
}

/// base_prior.applies
pub fn applies(px: &[Px], words: Option<&[i64]>) -> R<bool> {
    let w = match words { Some(w) if w.len() >= 3 && w[..3].iter().all(|&v| v != 0) => w, _ => return Ok(false) };
    let _ = w;
    let (hi, lo) = stats_pts(px, &|_| true)?.ok_or("uo_prior: empty lattice")?;
    let r = (hi[0] - lo[0]) + (hi[1] - lo[1]) + (hi[2] - lo[2]);
    let m = fdiv(r.abs(), 3)? * if r >= 0 { 1 } else { -1 };
    Ok(102 < m && m < 921)
}

/// base_prior.gray_balance(px, dims, words, fe_tab): GRAY_BALANCE offsets (-512 when the trim does not apply)
pub fn gray_balance(f: &Fuji, net: &Net, px: &[Px], dims: (i64, i64), words: Option<&[i64]>, fe_tab: &[i64]) -> R<[i64; 3]> {
    if !applies(px, words)? { return Ok([-512, -512, -512]); }
    let wd = words.unwrap();
    if fe_tab.len() != 3 * 4096 { return Err("fe_tab must be 3x4096".into()); }
    let prep: Vec<Px> = px.iter().map(|p| {
        let mut o = [0i64; 3];
        for c in 0..3 {
            let v = p[c];
            if !(-4096..4096).contains(&v) { return Err(format!("index {} is out of bounds for axis 0 with size 4096", v)); }
            o[c] = fe_tab[c * 4096 + v.rem_euclid(4096) as usize];
        }
        Ok(o)
    }).collect::<R<_>>()?;
    let n = px.len() as i64;
    let mut sm = [0i64; 3];
    for p in px { for c in 0..3 { sm[c] = sm[c].wrapping_add(p[c]); } }
    let mean = [fdiv(sm[0], n)?, fdiv(sm[1], n)?, fdiv(sm[2], n)?];
    let pdef = [f.par[0x38 / 2], f.par[0x3a / 2], f.par[0x3c / 2]];
    let tr = forward(&features(&prep, dims.0, dims.1)?, net, [wd[0], wd[1], wd[2]], mean, pdef)?;
    Ok([tr[0] - 512, tr[1] - 512, tr[2] - 512])
}

// ------------------------------------------------------------------ Session.uo_roll_prior / uo_prior
/// uo_roll_prior's result: front-end lattices, roll tables without / with the prior (3*4096 each), exposure words
pub struct RollPrior {
    pub lat: Vec<Vec<Px>>,
    pub t0: Vec<Vec<i64>>,
    pub t1: Vec<Vec<i64>>,
    pub words: Vec<[i64; 3]>,
}

/// Session.uo_roll_prior(x): lats = rm.lat (the analysis lattices), dims = rm.dims, x = the fit vector, base = uo_base codes.
/// workers: frames run on up to this many threads (results do not depend on it).
pub fn roll_prior(f: &Fuji, premask: &[i64], lats: &[Vec<Px>], dims: &[(i64, i64)], x: &[f64], base: [i64; 3], workers: usize) -> R<RollPrior> {
    let n = lats.len();
    if dims.len() != n { return Err("uo_prior: lats and dims differ in length".into()); }
    let (fm, fg) = crate::fit::fe_params(x)?;
    let bs: Vec<(usize, usize)> = (0..n).map(|j| (j, j + 1)).collect();
    let per = crate::render8::par_map(&bs, workers, |j, _| {
        let l = analysis::fe_apply(&lats[j], &fm, &fg);
        let w = underover::exposure_words(&l, base, Some(dims[j]))?;
        let s0 = analysis::stats_px(f, &l, dims[j])?;
        let s1 = stats_from_px(f, premask, &l, dims[j], Some(&w))?;
        Ok((l, w, s0, s1))
    })?;
    let mut lat = Vec::with_capacity(n);
    let mut words = Vec::with_capacity(n);
    let mut s0 = Vec::with_capacity(n);
    let mut s1 = Vec::with_capacity(n);
    for (l, w, a, b) in per { lat.push(l); words.push(w); s0.push(a); s1.push(b); }
    let tabs = crate::render8::par_map(&bs, workers, |t, _| {
        let a = analysis::roll_film_end(f, &s0, t)?.tabs;
        let wt = if words[t][1] != 0 { Some(words[t]) } else { None };
        let b = analysis::roll_film_end_words(f, &s1, t, wt)?.tabs;
        Ok((a, b))
    })?;
    let (t0, t1) = tabs.into_iter().unzip();
    Ok(RollPrior { lat, t0, t1, words })
}

/// Session.uo_prior(m, words, tab, x) for frame m of `rp`: (FILM_END table with the prior, GRAY_BALANCE offsets, ncol0, ncol1).
/// Errors when words are not the roll's words of frame m (as Python).
pub fn prior(f: &Fuji, premask: &[i64], net: &Net, rp: &RollPrior, dims: (i64, i64), m: usize, words: &[i64], tab: &[i64]) -> R<(Vec<i64>, [i64; 3], i64, i64)> {
    let w = rp.words.get(m).ok_or("uo_prior: frame out of range")?;
    if words != &w[..] { return Err(format!("uo_prior: words {:?} differ from the roll's {:?}", words, w)); }
    prior_frame(f, premask, net, &rp.lat[m], dims, words, tab, &rp.t0[m], &rp.t1[m])
}

/// uo_prior's body for one frame: px = its front-end lattice (uo_roll_prior's L[m]), t0 / t1 = its roll tables without / with the prior.
pub fn prior_frame(f: &Fuji, premask: &[i64], net: &Net, px: &[Px], dims: (i64, i64), words: &[i64], tab: &[i64], t0: &[i64], t1: &[i64]) -> R<(Vec<i64>, [i64; 3], i64, i64)> {
    let ncol0 = fe_and_mask(f, premask, px, dims, None)?.ncol;
    let ncol1 = fe_and_mask(f, premask, px, dims, Some(words))?.ncol;
    if tab.len() != 3 * 4096 || t0.len() != 3 * 4096 || t1.len() != 3 * 4096 { return Err("uo_prior: tables must be 3x4096".into()); }
    let tab1: Vec<i64> = if tab == t0 { t1.to_vec() } else { (0..3 * 4096).map(|i| clampi(tab[i] + t1[i] - t0[i], 0, 4095)).collect() };
    let gb = gray_balance(f, net, px, dims, Some(words), &tab1)?;
    Ok((tab1, gb, ncol0, ncol1))
}

/// Session.uo_base's codes: round(bd * codes_per_d) (half to even, as np.round), None when a code is outside its window.
pub fn base_codes(bd: [f64; 3], codes_per_d: f64, windows: [(i64, i64); 3]) -> Option<[i64; 3]> {
    let mut c = [0i64; 3];
    for k in 0..3 { c[k] = (bd[k] * codes_per_d).round_ties_even() as i64; }
    if (0..3).all(|k| windows[k].0 <= c[k] && c[k] <= windows[k].1) { Some(c) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sector_axes() {
        assert_eq!(sector(1000, 0, 0), 2);
        assert_eq!(base_codes([0.25, 0.65, 0.95], 512.0, [(0, 4095); 3]), Some([128, 333, 486]));
        assert_eq!(rhaz(-2.5).unwrap(), -3);
        assert_eq!(rhaz(2.5).unwrap(), 3);
    }
}
