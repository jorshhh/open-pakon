//! gui/engine.tables: the per-channel FILM_END table A (3x4096 f64) and the COEF table B (3x4096 i64)
//! that feed the 8-bit chain (chain.rs). Python works out the unit parameters (pipeline_params,
//! fast.DEFAULTS, the key/BLSL/DCMY offsets); this does the per-entry arithmetic, in the same order.

/// One setup unit: per-channel (offset, gain).
pub type Unit = ([f64; 3], [f64; 3]);

pub struct Params {
    /// FILM_END tables, 4096 entries per channel (clipped to 0..4095 here, as Python does).
    pub tab: [Vec<i64>; 3],
    /// res_a, res_b per channel: A = res_a + res_b * v unless (0, 1).
    pub res: [(f64, f64); 3],
    /// fast.SETUP_UNITS in order (GRAY_BALANCE first).
    pub units: Vec<Unit>,
    /// UNDER_OVER table (3x4096), applied right after the first unit (GRAY_BALANCE).
    pub uo: Option<[Vec<i64>; 3]>,
    /// The statistics image variant: real arithmetic per unit, one floor at the end.
    pub stat: bool,
}

/// fast._coef: clip(floor(gain*x + off + 0.5), 0, 4095).
fn coef(x: f64, o: f64, g: f64) -> f64 {
    (g * x + o + 0.5).floor().clamp(0.0, 4095.0)
}

pub fn tables(p: &Params) -> Result<([Vec<f64>; 3], [Vec<i64>; 3]), String> {
    let mut a: [Vec<f64>; 3] = Default::default();
    let mut b: [Vec<i64>; 3] = Default::default();
    for c in 0..3 {
        if p.tab[c].len() != 4096 { return Err("tab must be 3x4096".into()); }
        if let Some(uo) = &p.uo && uo[c].len() != 4096 { return Err("uo must be 3x4096".into()); }
        let (ra, rb) = p.res[c];
        a[c] = p.tab[c].iter().map(|&t| {
            let v = t.clamp(0, 4095) as f64;
            if ra != 0.0 || rb != 1.0 { ra + rb * v } else { v }
        }).collect();
        b[c] = (0..4096).map(|i| {
            let mut w = i as f64;
            for (k, (o, g)) in p.units.iter().enumerate() {
                w = if p.stat { g[c] * w + o[c] } else { coef(w, o[c], g[c]) };
                if k == 0 && let Some(uo) = &p.uo { w = uo[c][w.floor().clamp(0.0, 4095.0) as usize] as f64; }
            }
            (if p.stat { w.floor().clamp(0.0, 1023.0) } else { w.min(1023.0) }) as i64
        }).collect();
    }
    Ok((a, b))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_shape() {
        let id: Vec<i64> = (0..4096).collect();
        let p = Params { tab: [id.clone(), id.clone(), id], res: [(0.0, 1.0); 3], units: vec![([-512.0; 3], [1.0; 3])], uo: None, stat: false };
        let (a, b) = tables(&p).unwrap();
        assert_eq!(a[1][100], 100.0);
        assert_eq!(b[0][0], 0);
        assert_eq!(b[0][600], 88);
        assert_eq!(b[0][4095], 1023);
    }
}
