//! PSI 3's SCP stage (`SbaBuildSCPLuts`, `FUN_10287eb0`): three per-channel LUTs that turn the roll's own
//! grey axis, as FOS measured it, into a straight neutral one.

use std::path::{Path, PathBuf};

use ndarray::{Array3, ArrayView3, Axis};

use super::dpi::{first, flag, num, read_dpi};
use super::{opponent_to_rgb, round};

/// `oem/ansel/SCPLut/` beside the SBA data: the SCP stage's one .dpi.
pub fn scp_dpi(sba_dir: &Path) -> PathBuf {
    sba_dir.with_file_name("SCPLut").join("SCPLut-scanner-prod-gen-default-default-default.dpi")
}

/// The roll's SCP LUTs, R, G, B: 12-bit RPD in, 12-bit RPD out.
pub type ScpLuts = Box<[[u16; 4096]; 3]>;

/// The SCP stage's parameters (`AnsSCPLutDPI::readAscii`). The OEM ships one
/// file, `SCPLut-scanner-prod-gen-default-default-default.dpi`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScpParams {
    pub use_scp: bool,
    /// 0 SCP offset, 1 Dmin pivot, 2 zero pivot.
    pub offset_option: i16,
    pub visual_weighting: bool,
    pub modify_dmin: bool,
    pub proportional_correction: f64,
    pub slope_delta_threshold: f64,
}

impl ScpParams {
    pub fn read(path: &Path) -> Result<ScpParams, String> {
        let d = read_dpi(path)?;
        let offset_option = match first(&d, "offsetOption")?.to_lowercase().as_str() {
            "ans_scplut_scp_offset" => 0,
            "ans_scplut_dmin_pivot" => 1,
            "ans_scplut_zero_pivot" => 2,
            v => return Err(format!("offsetOption: unknown {v}")),
        };
        // What the final shift takes from which round: only the pair Kodak ships is ported ([`combine`]).
        for (key, ported) in [("ntdChoice", "ans_lut_first_pass"), ("ctdChoice", "ans_second_pass")] {
            let v = first(&d, key)?;
            if !v.eq_ignore_ascii_case(ported) {
                return Err(format!("{key} = {v} is not supported (only {ported})"));
            }
        }
        Ok(ScpParams {
            use_scp: flag(&d, "useSCPLut")?,
            offset_option,
            visual_weighting: flag(&d, "visualWeighting")?,
            modify_dmin: flag(&d, "modifyDmin")?,
            proportional_correction: num(&d, "proportionalCorrection")?,
            slope_delta_threshold: num(&d, "slopeDeltaThreshold")?,
        })
    }
}

/// The LUTs for a roll's grey axis. `axis`: green-magenta slope (per 10000) and offset, illuminant slope
/// and offset (FOS words 9..=12); `dmin`: the roll's film base (FOS words 6..=8).
pub fn build(axis: [i16; 4], dmin: [i16; 3], p: &ScpParams) -> Result<ScpLuts, String> {
    let [gm, gm0, ill, ill0] = axis.map(f64::from);
    let sqrt3 = 1.7320508;
    let mut slope = opponent_to_rgb([1.0, gm * 0.0001, ill * 0.0001]).map(|v| v * sqrt3);
    let [r, g, b] = slope;
    let spread = (r * r + g * g + b * b - g * r - b * r - b * g).sqrt();
    let hold = if p.slope_delta_threshold <= spread { p.slope_delta_threshold / spread } else { 1.0 };
    for v in &mut slope {
        *v = ((*v - 1.0) * hold + 1.0 - 1.0) * p.proportional_correction + 1.0;
    }
    let weight = if p.visual_weighting { 1.0 / (slope[1] * 0.507 + slope[2] * 0.079 + slope[0] * 0.414) } else { 1.0 };
    let gain = slope.map(|v| 1.0 / (v * weight));
    let offset = match p.offset_option {
        0 => {
            let o = opponent_to_rgb([0.0, gm0, ill0]);
            [gain[0] * o[0] * sqrt3, gain[1] * o[1] * sqrt3, o[2] * sqrt3 * gain[2]]
        }
        1 => std::array::from_fn(|c| dmin[c] as f64 * (gain[c] - 1.0)),
        2 => [0.0; 3],
        o => return Err(format!("SCP offset option {o}")),
    };
    let mut luts = Box::new([[0u16; 4096]; 3]);
    for (c, lut) in luts.iter_mut().enumerate() {
        for (i, v) in lut.iter_mut().enumerate() {
            *v = (round(gain[c] * i as f64 - offset[c]) as i16).clamp(0, 4095) as u16;
        }
    }
    Ok(luts)
}

/// LUTs that change nothing.
pub fn identity() -> ScpLuts {
    Box::new(std::array::from_fn(|_| std::array::from_fn(|i| i as u16)))
}

/// Every analysis-image sample through the SCP LUTs.
pub fn apply(img: ArrayView3<i16>, luts: &[[u16; 4096]; 3]) -> Array3<i16> {
    let mut out = img.to_owned();
    for (c, lut) in luts.iter().enumerate() {
        out.index_axis_mut(Axis(2), c).mapv_inplace(|v| lut[v.clamp(0, 4095) as usize] as i16);
    }
    out
}

/// The frame's shift from both rounds of the balance (`FUN_10100260`, with the shipped
/// `ntdChoice = ANS_LUT_FIRST_PASS` and `ctdChoice = ANS_SECOND_PASS`): the density of `first`, the shift
/// before the LUTs, taken through them, and the colour of `second`, the shift after them. As in the DLL, all
/// values wrap at 16 bits, and the LUTs are one block: a grey outside 0..=4095 reads the next or the previous
/// channel's (the DLL reads past the block for the outermost ones; here they stay at its ends).
pub fn combine(first: [i16; 3], second: [i16; 3], luts: &[[u16; 4096]; 3]) -> [i16; 3] {
    const GREY: i32 = 1550;
    // sqrt(3), sqrt(2) and sqrt(6), in 1/100000.
    const N: i32 = 173_205;
    const ILL: i32 = 141_421;
    const GM: i32 = 244_949;
    let scaled = |v: i32, by: i32| super::div_round(v.wrapping_mul(100_000), by);
    let grey = |v: i16| (GREY as i16).wrapping_sub(v) as i32;
    let block = luts.as_flattened();
    let lit: i32 = (0..3).map(|c| block[(4096 * c as i32 + grey(first[c])).clamp(0, 3 * 4096 - 1) as usize] as i16 as i32).sum();
    let [r, g, b] = second.map(grey);
    let (n, gm, ill) = (scaled(lit, N), scaled(2 * g - b - r, GM), scaled(b - r, ILL));
    let (n, gm, gm2, ill) = (scaled(n, N), scaled(gm, GM), scaled(2 * gm, GM), scaled(ill, ILL));
    [n - ill - gm, gm2 + n, ill - gm + n].map(|v| (GREY - v) as i16)
}
