//! UNDER_OVER (fdia/options/underover.py, FdiaSetup 0x1002af50 exposure test and 0x1004cc7c table builder) and the table of
//! engine.Session.uo_table: the frame's exposure words from its analysis lattice (rm.lat[m]) and the roll's SetBaseDensity
//! codes (Session.uo_base), then the 3x4096 table for the under/over levels (engine.UO_VAL).
//!
//! Static input: NegaRefParam.dat's bytes (the knot curve k: 4096 int16 at offset 138; the words w at 2 and h at 0x32), passed
//! in by the caller (rust_bridge.fuji_bytes()[0] holds them); nothing is compiled in.
//!
//! Not here (Python): uo_base (the roll light's base in codes and FilmAnl's windows), uo_prior and uo_comp (the SetBaseDensity
//! prior's FILM_END / GRAY_BALANCE and the compensated DENSITY / CONTRAST: they need the class stage, which is not ported).

#![forbid(unsafe_code)]

/// NegaRefParam.dat's UNDER_OVER words.
pub struct Static {
    pub k: Vec<i64>,
    pub w: i64,
    pub h: i64,
}

fn i16_at(b: &[u8], o: usize) -> Result<i64, String> {
    b.get(o..o + 2).map(|s| i16::from_le_bytes([s[0], s[1]]) as i64).ok_or_else(|| format!("underover: NegaRefParam too short ({} bytes, need {})", b.len(), o + 2))
}

impl Static {
    /// underover.load_static from NegaRefParam.dat's bytes.
    pub fn new(nega_ref: &[u8]) -> Result<Static, String> {
        let k = (0..4096).map(|i| i16_at(nega_ref, 138 + 2 * i)).collect::<Result<Vec<_>, _>>()?;
        Ok(Static { k, w: i16_at(nega_ref, 2)?, h: i16_at(nega_ref, 0x32)? })
    }
}

/// int(np.int16(v)) on a Python int: numpy 2 raises OverflowError outside the int16 range.
fn i16s(v: i64) -> Result<i64, String> {
    if (i16::MIN as i64..=i16::MAX as i64).contains(&v) { Ok(v) } else { Err(format!("underover: Python integer {} out of bounds for int16", v)) }
}
/// .astype(np.int16) on an array: wraps.
fn i16w(v: i64) -> i64 { v as i16 as i64 }

/// underover.quantile_1pct: per channel the first bin where the cumulative count reaches (w*h)//100 (0 if never).
pub fn quantile_1pct(px: &[[i64; 3]], w: i64, h: i64) -> Result<[i64; 3], String> {
    let n = (w * h).div_euclid(100);
    let mut out = [0i64; 3];
    for c in 0..3 {
        let mut hist = vec![0i64; 4096];
        for p in px {
            let v = p[c];
            if v < 0 { return Err(format!("underover: negative lattice value {}", v)); }
            if v < 4096 { hist[v as usize] += 1; }
        }
        let mut cum = 0i64;
        out[c] = 0;
        for (i, &q) in hist.iter().enumerate() {
            cum += q;
            if cum >= n { out[c] = i as i64; break; }
        }
    }
    Ok(out)
}

/// underover.exposure_words(px, base, dims): dims = (tw, th), None = (N, 1).
pub fn exposure_words(px: &[[i64; 3]], base: [i64; 3], dims: Option<(i64, i64)>) -> Result<[i64; 3], String> {
    let (w, h) = dims.unwrap_or((px.len() as i64, 1));
    let p = quantile_1pct(px, w, h)?;
    let b = base;
    let below = p[0] < b[0] && p[1] < b[1] && p[2] < b[2];
    let c1 = p[0] > 4 && p[1] > 0xd1 && p[2] > 0xdc;
    let c2 = p[0] <= p[1] && p[1] <= p[2];
    if below && c1 && c2 { return Ok(p.map(|v| v.clamp(0, 0xfff))); }
    if b[0] > 4 && b[1] > 0xd1 && b[2] > 0xdc && b[0] <= b[1] && b[1] <= b[2] + 0x50 { return Ok(b); }
    Ok([0, 0, 0])
}

/// engine.UO_VAL: level 0..3 -> (enabled, value) for SetUnder/OverCorrection.
pub fn uo_val(level: i64) -> Result<(bool, i64), String> {
    match level { 0 => Ok((false, 0)), 1 => Ok((true, -50)), 2 => Ok((true, 0)), 3 => Ok((true, 100)), _ => Err(format!("underover: level {} not in 0..3", level)) }
}

/// underover.table(words, under, over, level): 3x4096 (identical channels); zeros (NOP) unless level == 0 and words[1] != 0.
pub fn table(s: &Static, words: [i64; 3], under: (bool, i64), over: (bool, i64), level: i64) -> Result<[Vec<i64>; 3], String> {
    if s.k.len() != 4096 { return Err("underover: k must have 4096 entries".into()); }
    if level != 0 || i16s(words[1])? == 0 { return Ok([vec![0; 4096], vec![0; 4096], vec![0; 4096]]); }
    let n = s.w + s.h;
    let fac = |(flag, val): (bool, i64)| -> f64 { let v = val.clamp(-100, 100); if flag { (v + 100) as f64 / 100.0 } else { 0.0 } };
    let (u, o) = (fac(under), fac(over));
    let a: Vec<i64> = (0..4096).map(|x| x + (u * ((s.k[x as usize] - x) as f64) + 0.5).trunc() as i64).collect();
    let b: Vec<i64> = (0..4096).map(|x| x + (o * ((s.k[x as usize] - x) as f64) + 0.5).trunc() as i64).collect();
    let mut f = a.clone();
    if n < 4096 {
        if n < 0 { return Err(format!("underover: w + h = {} is negative", n)); }
        let nn = n as usize;
        for i in nn..4096 { f[i] = a[nn] - b[nn] + b[i]; }
    }
    let shift = s.h - i16s(words[1])?;
    let t: Vec<i64> = (0..4096i64).map(|x| i16w(f[(x + shift).clamp(0, 0xfff) as usize]).clamp(0, 0xfff)).collect();
    Ok([t.clone(), t.clone(), t])
}

/// Session.uo_table's table and words for under/over levels u, o (0..3), from the frame's analysis lattice and the base codes.
pub fn uo_table(s: &Static, lat: &[[i64; 3]], base: [i64; 3], dims: (i64, i64), u: i64, o: i64) -> Result<([i64; 3], [Vec<i64>; 3]), String> {
    let w = exposure_words(lat, base, Some(dims))?;
    Ok((w, table(s, w, uo_val(u)?, uo_val(o)?, 0)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nop_and_quantile() {
        let s = Static { k: (0..4096).collect(), w: 10, h: 128 };
        assert!(table(&s, [1, 0, 1], (true, 0), (true, 0), 0).unwrap()[0].iter().all(|&v| v == 0));
        assert!(table(&s, [1, 2, 1], (true, 0), (true, 0), 1).unwrap()[0].iter().all(|&v| v == 0));
        let px: Vec<[i64; 3]> = (0..200).map(|i| [i, i, i]).collect();
        assert_eq!(quantile_1pct(&px, 200, 1).unwrap(), [1, 1, 1]);
        assert_eq!(quantile_1pct(&px, 10, 1).unwrap(), [0, 0, 0]);
    }
}
