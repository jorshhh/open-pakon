//! PSI 3's AST stage (Kodak Ansel `AnsAstCapabilityImpl`, `ImaAstOpT<short>`): the AutoTone LUT on
//! each pixel's neutral, with the colour around it scaled by the LUT's slope.
//!
//! Premium Color Path renders a frame through AST instead of Citras when its AutoTone aggressiveness
//! is low (`exportAutoTone`, `FUN_10106f30`): CNA's ELMO test fired, or the frame is
//! blank ([`crate::ansel::contrast::aggressiveness`]). Exact against the real DLL (`tests/psi3_real.rs`).
//!
//! - Analysis (`FUN_10227160`, built-in `ast-default-default` settings from the impl constructor
//!   `FUN_102264d0`: nominalSlope 1.0, slopeDelta 10, minSlope -8, maxSlope 8, low / high
//!   slope response 0.5 / 0.5, slopeFactor 500): the LUT's slope over ±slopeDelta,
//!   `s[i] = trunc(|clamp((lut[i+d] - lut[i-d]) / 2d, min, max)| * factor + 0.5)` (the ends copy the
//!   nearest), then a gain per slope, `x = j / factor`: `x >= nominal` gives
//!   `nominal * x / ((nominal - x) * high + x)`, below it `(x - nominal) * low + nominal`.
//! - `AnsAstOperand::getLuts` (`FUN_1017de10`): the gains in Q14, `trunc(g * 16384 + 0.5)`.
//! - The op (`FUN_100b39f0`): `n = ((R + G + B) * 0x5555 + 0x8000) >> 16`, each channel
//!   `lut[n] + ((gain[n] * (c - n) + 0x2000) >> 14)`, negative values set to 0.

/// The built-in settings.
#[derive(Clone, Copy, Debug)]
pub struct Ast {
    pub nominal_slope: f32,
    pub slope_delta: usize,
    pub min_slope: f32,
    pub max_slope: f32,
    pub low_response: f32,
    pub high_response: f32,
    pub slope_factor: f32,
}

impl Default for Ast {
    fn default() -> Ast {
        Ast { nominal_slope: 1.0, slope_delta: 10, min_slope: -8.0, max_slope: 8.0, low_response: 0.5, high_response: 0.5, slope_factor: 500.0 }
    }
}

pub const N: usize = 4096;

impl Ast {
    /// The chroma gain per neutral level (Q14) for a tone LUT.
    pub fn gains(&self, lut: &[i16; N]) -> Box<[i32; N]> {
        let d = self.slope_delta.clamp(1, N / 2 - 1);
        let two_d = (2 * d) as f64;
        let mut s = vec![0usize; N];
        for i in d..N - d {
            let v = ((lut[i + d] as i32 - lut[i - d] as i32) as f64 / two_d).clamp(self.min_slope as f64, self.max_slope as f64);
            s[i] = (v.abs() * self.slope_factor as f64 + 0.5) as usize;
        }
        let (first, last) = (s[d], s[N - d - 1]);
        s[..d].fill(first);
        s[N - d..].fill(last);
        let nom = self.nominal_slope as f64;
        let response = |j: usize| -> f32 {
            let x = j as f64 / self.slope_factor as f64;
            (if x >= nom { nom * x / ((nom - x) * self.high_response as f64 + x) } else { (x - nom) * self.low_response as f64 + nom }) as f32
        };
        let mut g = Box::new([0i32; N]);
        for (o, &j) in g.iter_mut().zip(&s) {
            *o = (response(j) as f64 * 16384.0 + 0.5) as i32;
        }
        g
    }

    /// One pixel (12-bit RPD) through the op.
    #[inline]
    pub fn apply(px: [i32; 3], lut: &[i16; N], gains: &[i32; N]) -> [i32; 3] {
        let n = (((px[0] + px[1] + px[2]) * 0x5555 + 0x8000) >> 16).clamp(0, N as i32 - 1);
        let (t, g) = (lut[n as usize] as i32, gains[n as usize]);
        px.map(|c| (t + ((g * (c - n) + 0x2000) >> 14)).max(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(slope: f64) -> [i16; N] {
        std::array::from_fn(|i| (1550.0 + (i as f64 - 1550.0) * slope).round().clamp(0.0, 4095.0) as i16)
    }

    #[test]
    fn identity_keeps_the_colour() {
        let id = line(1.0);
        let g = Ast::default().gains(&id);
        assert!(g[100..4000].iter().all(|&v| v == 16384), "gain {}", g[2000]);
        assert_eq!(Ast::apply([1000, 1200, 1400], &id, &g), [1000, 1200, 1400]);
    }

    #[test]
    fn gain_follows_the_slope() {
        // Slope 0.5: (0.5 - 1) * 0.5 + 1 = 0.75. Slope 2: 2 / (-0.5 + 2) = 1.333.
        let g = Ast::default().gains(&line(0.5));
        assert_eq!(g[1550], (0.75f32 as f64 * 16384.0 + 0.5) as i32);
        let g2 = Ast::default().gains(&line(2.0));
        assert_eq!(g2[1550], ((2.0f64 / 1.5) as f32 as f64 * 16384.0 + 0.5) as i32);
        // Neutral pixels stay neutral; the colour difference scales by the gain.
        let l = line(0.5);
        let out = Ast::apply([1450, 1550, 1650], &l, &g);
        assert_eq!(out[1], l[1550] as i32);
        assert_eq!(out[2] - out[1], 75);
    }
}
