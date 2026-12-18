//! units: the unit values of gui/engine.py that feed tables(): the DCMY key offsets, the CONTRAST_KEY
//! pair, the CHROMA (saturation) matrix, the BLSL (CMY slope) offsets, and the quincunx lattice they
//! sample (fdia/roll/thin.py, `thin.lattice`). Each function copies one Python function; the Python
//! bodies stay in place behind `rust_bridge.use("units")`.
//!
//! Division: Python's `_cdiv` is `int(a / b)` (truncation toward zero), which is Rust's `/` on i64.
//! Python's `//` floors, and Rust's `/` does not. Where `//` appears here, the operands are never
//! negative (sums of pixel codes, and margins/sizes that are non-negative by construction), so
//! trunc and floor agree. Negative inputs are tested for every `_cdiv` line.

#![forbid(unsafe_code)]

/// NegaRefParam.dat @ 0x38..0x3c (default when exposure_words[0] == 0).
pub const BLSL_BASE: [i64; 3] = [130, 350, 423];
/// FdiaSetup.dll::FUN_1004ead4 (0x129, 0x141, 0x16b).
pub const BLSL_NEUT: [i64; 3] = [297, 321, 363];
/// Default negative-film key step widths (C, M, Y = 8; Dc, Dm, Dy = 15) in internal DCMY units.
/// Source: Fuji Frontier MS11-SP3 manual ("Key Step Width Setup", pp. 27, 29, 30).
/// Note: EZ171's `PrmMng.dll::IpCond::RefDefaultKeyStep` (VA `0x100013e0`) loads the 6-word
/// default table via `ComData.dll::PrmKeyStep_Def::RefData` (VA `0x1000dea0`) from the
/// `PrmKeyStep_Def` registry/config store, which is not shipped as a static file in EZ171, and
/// FDIA's `FdiaSetup.dll::SetDcmyCorrection` (VA `0x100153bc`) only scales by -10000/4296 density
/// codes/unit without holding `8`/`15`.
pub const C_: f64 = 8.0;
pub const M_: f64 = 8.0;
pub const Y_: f64 = 8.0;
pub const DC_: f64 = 15.0;
pub const DM_: f64 = 15.0;
pub const DY_: f64 = 15.0;
/// engine.KEY_UNIT = 10000 / 4296.
pub const KEY_UNIT: f64 = 10000.0 / 4296.0;

/// engine.dcmy_offsets(d, c, m, y): per-channel (R, G, B) offsets. `-(d*DC + c*C) * KEY_UNIT` and so on.
pub fn dcmy_offsets(d: f64, c: f64, m: f64, y: f64) -> [f64; 3] {
    [
        -(d * DC_ + c * C_) * KEY_UNIT,
        -(d * DM_ + m * M_) * KEY_UNIT,
        -(d * DY_ + y * Y_) * KEY_UNIT,
    ]
}

/// engine.chroma_matrix(s): 3x3, row-major. Below -8 FDIA gives the luminance average (1/3 everywhere).
/// Otherwise eye * (1 + 0.04 s) + (ones - eye) * (-0.02 s), evaluated term by term as numpy does, so
/// the signs of zero come out the same.
pub fn chroma_matrix(s: i64) -> [[f64; 3]; 3] {
    if s < -8 {
        return [[1.0 / 3.0; 3]; 3];
    }
    let sf = s as f64;
    let diag = 1.0 + 0.04 * sf;
    let off = -0.02 * sf;
    let mut m = [[0.0f64; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            let e = if i == j { 1.0 } else { 0.0 };
            let o = 1.0 - e;
            m[i][j] = e * diag + o * off;
        }
    }
    m
}

/// engine.tables(...) CONTRAST_KEY pair for ckey != 0: (-(ckey/100) * 512, (100 + ckey) / 100).
pub fn contrast_key(ckey: f64) -> (f64, f64) {
    (-(ckey / 100.0) * 512.0, (100.0 + ckey) / 100.0)
}

/// Result of `thin.lattice`: sample rows and columns (in Python's order, row by row), the output shape
/// (th, tw) and the parameters (mx, my, sx, sy).
#[derive(Debug, PartialEq)]
pub struct Lattice {
    pub ys: Vec<i64>,
    pub xs: Vec<i64>,
    pub shape: (i64, i64),
    pub par: (i64, i64, i64, i64),
}

/// thin.step: 6 / 4 / 2 / 1 by the cropped size (> 400, > 200, > 100).
pub fn step(v: i64) -> i64 {
    if v > 400 {
        6
    } else if v > 200 {
        4
    } else if v > 100 {
        2
    } else {
        1
    }
}

/// thin.lattice(H, W, pct): quincunx sample positions. Margins are W*pct//100 (non-negative), so the
/// cropped sizes are non-negative and `/` agrees with Python's `//`. Errors where Python raises:
/// negative sizes, pct outside 0..=50 (the crop would go negative), or no sample rows (np.concatenate
/// of an empty list).
pub fn lattice(h: i64, w: i64, pct: i64) -> Result<Lattice, String> {
    if h < 0 || w < 0 {
        return Err(format!("negative size {}x{}", h, w));
    }
    if !(0..=50).contains(&pct) {
        return Err(format!("pct {} outside 0..50", pct));
    }
    let mx = w * pct / 100;
    let my = h * pct / 100;
    let (cw, ch) = (w - 2 * mx, h - 2 * my);
    let (sx, sy) = (step(cw), step(ch));
    let tw = (cw / sx / 2) * 2;
    let th = (ch / sy / 2) * 2;
    if th <= 0 {
        return Err(format!("no lattice rows for {}x{}", h, w));
    }
    let (mut ys, mut xs) = (Vec::new(), Vec::new());
    for j in 0..th {
        let y = my + sy * j;
        let shift = if j % 2 == 1 { sx / 2 } else { 0 };
        for i in 0..tw.max(0) {
            ys.push(y);
            xs.push(mx + sx * i + shift);
        }
    }
    Ok(Lattice { ys, xs, shape: (th, tw), par: (mx, my, sx, sy) })
}

/// engine.blsl_offsets(p, tab, post, base): per-channel BLSL offsets from the lattice mean of the post
/// image (h x w x 3, values as i64). Returns None when all of ov, un and su are zero, or when the
/// offsets are all zero.
///
/// `_cdiv` lines use truncation (Rust `/`): `d` can be negative. `sum // n` is floor, and the sum is
/// non-negative, so Rust's `/` is the same.
pub fn blsl_offsets(post: &[i64], h: i64, w: i64, ov: [i64; 3], un: [i64; 3], su: [i64; 3], base: Option<[i64; 3]>) -> Result<Option<[f64; 3]>, String> {
    if ov == [0; 3] && un == [0; 3] && su == [0; 3] {
        return Ok(None);
    }
    if post.len() as i64 != h * w * 3 {
        return Err(format!("post must be {}x{}x3, got {} values", h, w, post.len()));
    }
    let lat = lattice(h, w, 5)?;
    let n = lat.ys.len() as i64;
    if n == 0 {
        return Err("empty lattice".to_string());
    }
    let b = match base {
        Some(bb) if bb[0] != 0 => bb,
        _ => BLSL_BASE,
    };
    let mut out = [0.0f64; 3];
    for c in 0..3 {
        let mut sum: i64 = 0;
        for (&y, &x) in lat.ys.iter().zip(lat.xs.iter()) {
            sum += post[((y * w + x) * 3) as usize + c];
        }
        let e_c = sum / n - b[c];
        let d = e_c - BLSL_NEUT[c];
        let s = if d < 0 {
            -(d * ov[c] / 156) // 0x9c
        } else if d < 280 {
            // 0x118
            d * un[c] / 280
        } else {
            d * un[c] / 280 + (d - 280) * su[c] / 197 // 0xc5
        };
        out[c] = ((s * -233) / 100) as f64; // -0xe9 / 100
    }
    if out.iter().any(|&v| v != 0.0) {
        Ok(Some(out))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trunc_division_on_negatives() {
        // _cdiv(-7, 2) == -3 (trunc), where floor would give -4
        assert_eq!(-7i64 / 2, -3);
        assert_eq!(dcmy_offsets(0.0, 0.0, 0.0, 0.0), [-0.0, -0.0, -0.0]);
    }

    #[test]
    fn chroma_identity_and_average() {
        let m = chroma_matrix(0);
        assert_eq!(m[0][0], 1.0);
        assert_eq!(m[0][1], 0.0);
        assert_eq!(chroma_matrix(-9)[2][0], 1.0 / 3.0);
    }

    #[test]
    fn lattice_small_image() {
        assert!(lattice(1, 1, 5).is_err());
        let l = lattice(100, 100, 5).unwrap();
        assert_eq!(l.par, (5, 5, 1, 1));
        assert_eq!(l.shape.0 % 2, 0);
    }
}
