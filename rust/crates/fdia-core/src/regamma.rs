//! Piecewise-linear tone-curve re-gamma for 3x1024 STDTONE LUTs (Pro-DI shadow/mid/highlight
//! slope and colour-balance controls in the GUI).
//!
//! Verified against Fuji `EZ171/fujifilm/Frontier/DLL/D35Soft.dll`:
//! - `_ChangeGammaCrtStdlut` (VA `0x10002390`; non-CRT sibling `_ChangeGammaStdlut` at VA `0x1002e6a0`):
//!   - Negative-film knots at VA `0x100024af`–`0x100024cf` (and `0x100024d8`–`0x100024fa`):
//!     - `A5 = 0x153` (339): shadow/midtone boundary
//!     - `A7 = 0x1C2` (450): midtone pivot
//!     - `A6 = 0x20E` (526): midtone/highlight boundary
//!   - Positive-film channel 0↔1 swap at VA `0x10002548`–`0x10002576`.
//! - Piecewise-linear 3-segment LUT remap helper at VA `0x10001390` (called at VA `0x10002ad5`):
//!   - 10-bit index clamping (`0..=0x3FF`) at VA `0x1000149a`, `0x10001525`, `0x1000158c`.
//!   - Final signed 16-bit output clamping to `0x20..=0x3C0` at VA `0x10001623`–`0x1000163a`.

pub const A5: i64 = 0x153;
pub const A6: i64 = 0x20E;
pub const A7: i64 = 0x1C2;

#[inline]
fn wrap_i32(v: i64) -> i64 {
    (v as i32) as i64
}

#[inline]
fn trunc_i32(x: f64) -> i64 {
    wrap_i32(x.trunc() as i64)
}

/// Re-index a 3x1024 channel-major LUT `src` using per-channel midtone (`a`), shadow (`b`), and
/// highlight (`c`) slopes around knots `(a5, a6, a7)`.
pub fn gamma_lut(
    src: &[i64],
    a: [f64; 3],
    b: [f64; 3],
    c: [f64; 3],
    a5: i64,
    a6: i64,
    a7: i64,
) -> Result<Vec<i64>, String> {
    if src.len() != 3 * 1024 {
        return Err(format!("src must be 3x1024, got {}", src.len()));
    }
    let mut out = vec![0i64; 3 * 1024];
    let (k5, k6, k7) = (a5 as f64, a6 as f64, a7 as f64);

    for ch in 0..3 {
        let base_off = ch * 1024;
        let src_ch = &src[base_off..base_off + 1024];
        let out_ch = &mut out[base_off..base_off + 1024];
        let (sa, sb, sc) = (a[ch], b[ch], c[ch]);

        // Shadow segment: 0 .. a5
        let anchor_lo = trunc_i32(sa * (k5 - k7)) + a7;
        for i in 0..a5.clamp(0, 1024) as usize {
            let idx = wrap_i32(trunc_i32((i as f64 - k5) * sb) + anchor_lo).clamp(0, 1023) as usize;
            out_ch[i] = src_ch[idx];
        }

        // Midtone segment: a5 .. a6
        for i in a5.clamp(0, 1024) as usize..a6.clamp(0, 1024) as usize {
            let idx = wrap_i32(trunc_i32((i as f64 - k7) * sa) + a7).clamp(0, 1023) as usize;
            out_ch[i] = src_ch[idx];
        }

        // Highlight segment: a6 .. 1024
        let anchor_hi = wrap_i32(trunc_i32((k6 - k7) * sa) + a7);
        for i in a6.clamp(0, 1024) as usize..1024 {
            let idx = wrap_i32(trunc_i32((i as f64 - k6) * sc) + anchor_hi).clamp(0, 1023) as usize;
            out_ch[i] = src_ch[idx];
        }
    }

    for v in &mut out {
        *v = ((*v as i16) as i64).clamp(0x20, 0x3C0);
    }
    Ok(out)
}

/// Apply Pro-DI shadow/mid/highlight slope (`ps`, `pm`, `ph`) and shadow/highlight colour balance
/// (`bs`, `bh`) to a 3x1024 STDTONE LUT.
pub fn regamma(st: &[i64], ps: f64, pm: f64, ph: f64, bs: [f64; 3], bh: [f64; 3]) -> Result<Vec<i64>, String> {
    let a = [1.0 + 0.05 * pm; 3];
    let b = [0, 1, 2].map(|k| 1.0 + 0.05 * ps + 0.02 * bs[k]);
    let c = [0, 1, 2].map(|k| 1.0 + 0.05 * ph - 0.02 * bh[k]);
    gamma_lut(st, a, b, c, A5, A6, A7)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_ramp_when_slopes_are_one() {
        let st: Vec<i64> = (0..3 * 1024).map(|i| (i % 1024) as i64).collect();
        let out = regamma(&st, 0.0, 0.0, 0.0, [0.0; 3], [0.0; 3]).unwrap();
        assert_eq!(out.len(), 3 * 1024);
        assert_eq!(out[450], 450.clamp(0x20, 0x3C0));
    }

    #[test]
    fn wrong_length_is_an_error() {
        assert!(gamma_lut(&[0i64; 5], [1.0; 3], [1.0; 3], [1.0; 3], A5, A6, A7).is_err());
    }
}
