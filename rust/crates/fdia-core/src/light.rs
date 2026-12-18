//! Roll-level white/base light estimation and scanner calibration matrix.
//!
//! - `film_base_level(lin, pct)`: per-channel sample quantile using the Hyndman & Fan Type 7
//!   (linear interpolation) method: `pos = (n - 1) * (pct / 100)`, `lo = floor(pos)`,
//!   `frac = pos - lo`, interpolated between order statistics `x_(lo)` and `x_(lo + 1)` via
//!   endpoint-exact linear interpolation (`a + (b - a) * frac` for `frac < 0.5`,
//!   `b - (b - a) * (1 - frac)` for `frac >= 0.5`).
//! - `roll_light`: derives roll white, base density, FilmAnl validity-checked base codes, and
//!   picture density from per-frame base levels.
//! - `light_from_scans`: computes `film_base_level` on each scan and its 480-px prescan, then
//!   calls `roll_light`.
//! - `calibration_matrix(scale, mix, cross)`: 3x3 scanner profile matrix.

#![forbid(unsafe_code)]

/// FilmAnl.dll's validity windows for a measured base, in codes.
pub const BASE_WINDOWS: [(i64, i64); 3] = [(51, 307), (102, 512), (205, 716)];
pub const CODES_PER_D: f64 = 512.0;

/// Sample percentile using Hyndman & Fan Type 7 linear interpolation; reorders `v` in place.
pub fn percentile(v: &mut [f64], pct: f64) -> Result<f64, String> {
    let n = v.len();
    if n == 0 {
        return Err("percentile: no values".into());
    }
    if !(0.0..=100.0).contains(&pct) {
        return Err(format!("percentile: {} is outside 0..100", pct));
    }
    if v.iter().any(|x| x.is_nan()) {
        return Err("percentile: NaN in the values".into());
    }
    let pos = (n - 1) as f64 * (pct / 100.0);
    if pos >= (n - 1) as f64 {
        return Ok(v.iter().copied().fold(f64::NEG_INFINITY, f64::max));
    }
    let lo_f = pos.floor();
    let lo = lo_f as usize;
    let frac = pos - lo_f;
    let (_, pivot, upper) = v.select_nth_unstable_by(lo, |a, b| a.total_cmp(b));
    let a = *pivot;
    let b = upper.iter().copied().fold(f64::INFINITY, f64::min);
    let span = b - a;
    Ok(if frac >= 0.5 { b - span * (1.0 - frac) } else { a + span * frac })
}

/// Per-channel `pct`-th percentile (typically 99.9) of an `n x 3` linear RGB slice.
pub fn film_base_level(lin: &[f64], pct: f64) -> Result<[f64; 3], String> {
    if !lin.len().is_multiple_of(3) {
        return Err(format!("film_base_level: {} values is not n x 3", lin.len()));
    }
    let n = lin.len() / 3;
    let mut buf = Vec::with_capacity(n);
    let mut out = [0.0f64; 3];
    for c in 0..3 {
        buf.clear();
        for px in lin.as_chunks::<3>().0.iter() {
            buf.push(px[c]);
        }
        out[c] = percentile(&mut buf, pct)?;
    }
    Ok(out)
}

fn max3(v: &[[f64; 3]]) -> Result<[f64; 3], String> {
    if v.is_empty() { return Err("roll_light: no frames".into()); }
    let mut m = v[0];
    for r in &v[1..] { for c in 0..3 { if r[c] > m[c] || r[c].is_nan() { m[c] = r[c]; } } }   // np.max propagates NaN
    Ok(m)
}

fn dens(lvl: [f64; 3], white: [f64; 3]) -> [f64; 3] {
    let mut d = [0f64; 3];
    for c in 0..3 {
        let t = lvl[c] / white[c];
        let t = if t < 1e-9 { 1e-9 } else { t };
        d[c] = -t.log10();
    }
    d
}

/// convert.roll_light's result (warnings are left to Python).
#[derive(Debug, Clone, PartialEq)]
pub struct RollLight {
    pub white: [f64; 3],
    pub level: [f64; 3],
    pub base_d: [f64; 3],
    /// FilmAnl's film base codes, None when a channel is outside BASE_WINDOWS
    pub film_base: Option<[i64; 3]>,
    pub picture_d: [f64; 3],
}

/// convert.roll_light(bases, white, base_density, base_level, picture).
pub fn roll_light(bases: &[[f64; 3]], white: Option<[f64; 3]>, base_density: [f64; 3], base_level: Option<[f64; 3]>, picture: Option<&[[f64; 3]]>) -> Result<RollLight, String> {
    let lvl = match base_level { Some(b) => b, None => max3(bases)? };
    let white = match white {
        Some(w) => w,
        None => { let mut w = [0f64; 3]; for c in 0..3 { w[c] = lvl[c] * 10f64.powf(base_density[c]); } w }
    };
    let base_d = dens(lvl, white);
    let codes: Vec<i64> = base_d.iter().map(|d| (d * CODES_PER_D).round_ties_even() as i64).collect();   // film_base_codes on [lvl]
    let film_base = if codes.iter().zip(BASE_WINDOWS).all(|(&c, (lo, hi))| lo <= c && c <= hi) { Some([codes[0], codes[1], codes[2]]) } else { None };
    let pm = max3(picture.unwrap_or(bases))?;
    let pd = dens(pm, white);
    let picture_d = [pd[0] - base_d[0], pd[1] - base_d[1], pd[2] - base_d[2]];
    Ok(RollLight { white, level: lvl, base_d, film_base, picture_d })
}

/// fast.Roll.light on a cache miss: scans are (h*w*3 f64, h, w), one per frame in roll order.
/// Returns roll_light(film_base_level of each scan, None, base_density, None, film_base_level of each prescan).
pub fn light_from_scans<'a, I>(scans: I, pct: f64, prescan_long: usize, base_density: [f64; 3]) -> Result<RollLight, String>
where I: IntoIterator<Item = (&'a [f64], usize, usize)> {
    let (mut bases, mut smalls) = (Vec::new(), Vec::new());
    for (s, h, w) in scans {
        let (b, sm) = frame_levels(s, h, w, pct, prescan_long)?;
        bases.push(b); smalls.push(sm);
    }
    roll_light(&bases, None, base_density, None, Some(&smalls))
}

/// One frame's (film_base_level(scan), film_base_level(prescan(scan, prescan_long))).
pub fn frame_levels(scan: &[f64], h: usize, w: usize, pct: f64, prescan_long: usize) -> Result<([f64; 3], [f64; 3]), String> {
    if scan.len() != h * w * 3 { return Err(format!("frame_levels: scan must be {}x{}x3, got {} values", h, w, scan.len())); }
    let b = film_base_level(scan, pct)?;
    let (p, _, _) = crate::input_codes::prescan(scan, h, w, prescan_long)?;
    Ok((b, film_base_level(&p, pct)?))
}

/// scanner.calibration_matrix(scale, mix, cross): s[:, None] * ((1 - mix) * shape + mix * full(1/3)),
/// shape = eye or cross (row-major 3x3). Returns the matrix row-major.
pub fn calibration_matrix(scale: [f64; 3], mix: f64, cross: Option<[f64; 9]>) -> [f64; 9] {
    let shape = cross.unwrap_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
    let third = 1.0 / 3.0;
    let mut m = [0f64; 9];
    for i in 0..3 { for j in 0..3 { m[i * 3 + j] = scale[i] * ((1.0 - mix) * shape[i * 3 + j] + mix * third); } }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn percentile_basics() {
        let mut v = vec![3.0, 1.0, 2.0, 4.0];
        assert_eq!(percentile(&mut v, 50.0).unwrap(), 2.5);
        let mut v = vec![7.0];
        assert_eq!(percentile(&mut v, 99.9).unwrap(), 7.0);
        let mut v = vec![1.0, 2.0];
        assert_eq!(percentile(&mut v, 100.0).unwrap(), 2.0);
        assert!(percentile(&mut [], 50.0).is_err());
    }
    #[test]
    fn identity_matrix() {
        assert_eq!(calibration_matrix([1.0; 3], 0.0, None), [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
    }
    #[test]
    fn white_from_base() {
        let l = roll_light(&[[0.5, 0.2, 0.1], [0.4, 0.3, 0.05]], None, [0.0; 3], None, None).unwrap();
        assert_eq!(l.white, [0.5, 0.3, 0.1]);
        assert_eq!(l.base_d, [-0.0, -0.0, -0.0]);
        assert_eq!(l.film_base, None);
    }
}
