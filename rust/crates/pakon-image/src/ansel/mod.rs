//! PSI 3's Kodak Ansel analyses in Rust: the scene-balance and tone code of `oem/PakonIMAu.dll`,
//! ported function by function so it runs without the emulator.
//!
//! `pakon-oem` still hosts the DLL under Unicorn; its tests (`tests/native.rs`) run both on the same
//! inputs and compare them. `FUN_xxxxxxxx` names are addresses in PSI 3's `PakonIMAu.dll`.
//!
//! Floating point: the DLL is x87 code. A Windows process runs the x87 at 53-bit precision, which is
//! Rust's `f64`, so intermediate values are `f64` here and are rounded to `f32` only where the DLL
//! stores a `float`. (The emulator starts the x87 at 64-bit precision, as the bare CPU does; the tests
//! cover both.)

pub mod cna;
pub mod contrast;
pub mod dpi;
pub mod dra;
pub mod flesh;
pub mod fos;
pub mod fugc;
pub mod kcdfs;
pub mod pcode;
pub mod picture;
pub mod sba;
pub mod scp;
pub mod sfs;

/// The C runtime's `_ftol` (`FUN_104ffe44`): truncated to a 64-bit integer, the low half kept. What
/// does not fit (and NaN) stores the x87's "integer indefinite", whose low half is 0.
#[inline]
pub(crate) fn ftol(x: f64) -> i32 {
    if x.abs() < 9_223_372_036_854_775_808.0 { x as i64 as i32 } else { 0 }
}

/// `_ftol(x + 0.5)`, the DLL's usual rounding.
#[inline]
pub(crate) fn round(x: f64) -> i32 {
    ftol(x + 0.5)
}

/// Integer division rounded to the nearest, halves away from zero (`d` > 0).
#[inline]
pub(crate) fn div_round(x: i32, d: i32) -> i32 {
    let half = if x < 0 { -(d / 2) } else { d / 2 };
    x.wrapping_add(half) / d
}

/// 1/sqrt(3), 1/sqrt(6), 1/sqrt(2) and 2/sqrt(6) as the DLL holds them.
pub(crate) const RT3: f64 = 0.5773502717125849;
pub(crate) const RT6: f64 = 0.40824829759439285;
pub(crate) const RT2: f64 = 0.7071067623730956;
pub(crate) const RT6X2: f64 = 0.8164965951887857;

/// Kodak's opponent space in integers: the neutral (R+G+B)/sqrt(3), green-magenta (2G-R-B)/sqrt(6) and
/// the illuminant axis (B-R)/sqrt(2), each rounded.
#[inline]
pub(crate) fn opponent(r: i32, g: i32, b: i32) -> [i32; 3] {
    let scaled = |x: i32, d: i32| div_round(x.wrapping_mul(100_000), d);
    [scaled(r + g + b, 173_205), scaled(2 * g - b - r, 244_949), scaled(b - r, 141_421)]
}

/// The same in floating point.
#[inline]
pub(crate) fn opponent_f64([r, g, b]: [f64; 3]) -> [f64; 3] {
    [(b + g + r) * RT3, (g + g - r - b) * RT6, (b - r) * RT2]
}

/// Opponent back to R, G, B (`FUN_1028c4e0`).
#[inline]
pub(crate) fn opponent_to_rgb([n, gm, ill]: [f64; 3]) -> [f64; 3] {
    let edge = n * RT3 - gm * RT6;
    [edge - ill * RT2, gm * RT6X2 + n * RT3, ill * RT2 + edge]
}

/// The DLL's integer square root (`FUN_102b7130`): Newton steps from a power of two until they settle.
pub(crate) fn isqrt(x: i32) -> i32 {
    if x < 2 {
        return x.max(0);
    }
    let (mut bits, mut root) = (0x6000_0000i32, 0x8000i32);
    while x & bits == 0 {
        bits >>= 2;
        root >>= 1;
    }
    loop {
        let next = (x / root + 1 + root) >> 1;
        if next == root {
            return root;
        }
        root = next;
    }
}

/// The hue of an R, G, B difference on Kodak's 120-step circle, 1..=120 (`FUN_102b7180`): six
/// 20-step sectors from red through magenta, blue, cyan and green, by which channels lead. 1 for grey.
pub(crate) fn hue(r: i32, g: i32, b: i32) -> i32 {
    let sector = |high: i32, low: i32, part: i32, first: i32| ((high - low) / 2 + part * 20) / (high - low) + first;
    let h = if r == g && g == b {
        1
    } else if g <= r && b <= g {
        sector(r, b, r - g, 1)
    } else if b < r && g < b {
        sector(r, g, b - g, 21)
    } else if g <= r && r <= b {
        sector(b, g, b - r, 41)
    } else if g < b && r < g {
        sector(b, r, g - r, 61)
    } else if b <= g && r <= b {
        sector(g, r, g - b, 81)
    } else if b < r && r < g {
        sector(g, b, r - b, 101)
    } else {
        1
    };
    if h > 120 { 1 } else { h }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isqrt_is_the_root_to_one() {
        for x in (0..2000).chain([65535, 65536, 65537, 1 << 24, (1 << 30) + 7, i32::MAX - 70000]) {
            let (r, t) = (isqrt(x) as f64, (x as f64).sqrt());
            assert!((r - t).abs() <= 1.0, "{x}: {r} against {t}");
        }
    }

    #[test]
    fn opponent_round_trip() {
        let [n, gm, ill] = opponent(1000, 1400, 1900);
        let back = opponent_to_rgb([n as f64, gm as f64, ill as f64]);
        assert!(back.iter().zip([1000.0, 1400.0, 1900.0]).all(|(a, b)| (a - b).abs() < 1.5), "{back:?}");
    }
}
