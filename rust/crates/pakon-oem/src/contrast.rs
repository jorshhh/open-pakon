//! Kodak Ansel ContrastAdjust's slope constraint from `oem/PakonIMAu.dll` under Unicorn.
//!
//! `analyzeAutoTone` (`FUN_100fb730`) hands the AutoTone LUT (CNA, then DRA) to ContrastAdjust
//! (`FUN_1010a510` -> `AnsContrastAdjustCapabilityImpl::analyze`, `FUN_101d8240`). With
//! `bConstrainSlope` it limits the LUT's slope (`FUN_101d2eb0`): above and below `csFixedIndex`
//! (1550) it fits a least-squares slope to `csNSamples` points in each `csGranularity`-wide window
//! between `csLowerIndex` and `csUpperIndex`, marks the windows whose slope is under the level's
//! minimum or over its maximum, and rebuilds the curve outward from the fixed point with those
//! windows held to the limit. The limits come from `aLower/UpperMin/MaxSlope[level]`, `level` from
//! the user contrast position (UCP) and the aggressiveness: UCP 0 (default) takes entry 1 when the
//! aggressiveness is high (2), else entry 0.
//!
//! The user's contrast (`COMBINE_WITH_SLOPE`, slopes 1.0 / 1.0 about 1550 until `changeContrast`)
//! is then an identity curve after the constrained LUT, so it is left out here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use unicorn_engine::{RegisterX86, Unicorn};

use crate::emu::{self, fail, set_eax, AnselState, Crt};
use crate::sba::read_dpi;

/// `AnsContrastAdjustCapabilityImpl` slope constraint: thiscall (result*, ucp, aggressiveness, lutIn, lutOut).
const F_CONSTRAIN: u32 = 0x101D_2EB0;
/// The "no error" value results are compared with.
const OK: u32 = 0x106B_5BD4;
/// The impl: the parameters (`AnsContrastAdjustParams`) at +0x0C.
const IMPL_SIZE: u32 = 0x1C0;
pub const N: usize = 4096;
/// Entries per slope table (`DAT_10589f14` sets 7; the arrays hold 16).
const LEVELS: usize = 7;

type Emulator = emu::Machine<AnselState>;

fn stub(uc: &mut Unicorn<AnselState>, addr: u32) {
    let Some(name) = emu::stub_name(uc, addr) else { return };
    match emu::crt_stub(uc, &name, "OEM ContrastAdjust") {
        Crt::Eax(r) => set_eax(uc, r),
        Crt::Done => {}
        Crt::Unknown => fail(uc, format!("OEM ContrastAdjust called an unhandled import: {name}")),
    }
}

/// `oem/ansel/contrast/contrast-CNEnhanced.dpi` (`contrast.map`: the CN-Enhanced path, metric RPD).
pub fn contrast_dpi(repo: &Path) -> PathBuf {
    repo.join("oem/ansel/contrast/contrast-CNEnhanced.dpi")
}

/// The constraint's settings: the params constructor's defaults (`FUN_1005dab0`) with the file's values.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub max_value: i16,
    pub constrain: bool,
    pub granularity: i32,
    pub samples: i32,
    pub lower: i16,
    pub fixed: i16,
    pub upper: i16,
    pub lower_min: [f32; LEVELS],
    pub lower_max: [f32; LEVELS],
    pub upper_min: [f32; LEVELS],
    pub upper_max: [f32; LEVELS],
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            max_value: 4095,
            constrain: true,
            granularity: 20,
            samples: 5,
            lower: 51,
            fixed: 1550,
            upper: 3999,
            lower_min: [0.8, 0.3, 0.8, 0.5, 0.4, 0.2, 0.0],
            lower_max: [1.5, 6.0, 1.5, 2.5, 4.0, 6.0, 10.0],
            upper_min: [0.8, 0.5, 0.8, 0.7, 0.6, 0.4, 0.0],
            upper_max: [1.5, 6.0, 1.5, 2.5, 4.0, 6.0, 10.0],
        }
    }
}

impl Settings {
    pub fn from_dpi(dpi: &HashMap<String, Vec<String>>) -> Result<Settings, String> {
        let mut s = Settings::default();
        let one = |k: &str| dpi.get(k).and_then(|v| v.first()).map(|v| v.trim().to_string());
        let num =
            |k: &str| -> Result<Option<f64>, String> { one(k).map(|v| v.parse::<f64>().map_err(|e| format!("{k} = {v}: {e}"))).transpose() };
        if let Some(v) = num("maxvalue")? {
            s.max_value = v as i16;
        }
        if let Some(v) = one("bconstrainslope") {
            s.constrain = v.eq_ignore_ascii_case("true") || v == "1";
        }
        if let Some(v) = num("csgranularity")? {
            s.granularity = v as i32;
        }
        if let Some(v) = num("csnsamples")? {
            s.samples = v as i32;
        }
        for (k, f) in [("cslowerindex", &mut s.lower), ("csfixedindex", &mut s.fixed), ("csupperindex", &mut s.upper)] {
            if let Some(v) = num(k)? {
                *f = v as i16;
            }
        }
        for (k, a) in [
            ("alowerminslope", &mut s.lower_min),
            ("alowermaxslope", &mut s.lower_max),
            ("aupperminslope", &mut s.upper_min),
            ("auppermaxslope", &mut s.upper_max),
        ] {
            if let Some(v) = dpi.get(k) {
                let x: Vec<f32> = v.iter().map(|t| t.parse::<f32>().map_err(|e| format!("{k}: {t}: {e}"))).collect::<Result<_, _>>()?;
                if x.len() != LEVELS {
                    return Err(format!("{k}: {} values, want {LEVELS}", x.len()));
                }
                a.copy_from_slice(&x);
            }
        }
        if s.granularity <= 0
            || s.samples <= 0
            || s.granularity < s.samples
            || !(0..N as i16).contains(&s.fixed)
            || s.lower < 0
            || s.upper as usize >= N
        {
            return Err(format!("ContrastAdjust settings out of range: {s:?}"));
        }
        Ok(s)
    }

    /// The table entry `FUN_101d2eb0` uses for a user contrast position and an aggressiveness.
    pub fn level(ucp: u32, aggressiveness: u32) -> usize {
        match ucp {
            1 => 0,
            2 => 2,
            3..=6 => ucp as usize,
            _ => (aggressiveness == 2) as usize,
        }
    }
}

/// One emulator for a roll.
pub struct Contrast {
    e: Emulator,
    imp: u32,
    lut_in: u32,
    lut_out: u32,
    result: u32,
    /// The bump heap's top after `with`: each call's scratch is dropped back to it.
    heap_mark: u32,
    pub settings: Settings,
}

impl Contrast {
    pub fn new(dll: &Path, dpi: &Path) -> Result<Contrast, String> {
        Contrast::with(dll, Settings::from_dpi(&read_dpi(dpi)?)?)
    }

    pub fn with(dll: &Path, settings: Settings) -> Result<Contrast, String> {
        let mut e = Emulator::new(dll, AnselState::default(), stub)?;
        e.thread_block()?;
        let imp = e.alloc(IMPL_SIZE, None)?;
        let s = &settings;
        // Impl offsets (the parameters' + 0x0C).
        e.write(imp + 0x46, &s.max_value.to_le_bytes())?;
        e.write(imp + 0x48, &(N as u32).to_le_bytes())?;
        for (off, a) in [(0x7C, &s.lower_min), (0xBC, &s.lower_max), (0xFC, &s.upper_min), (0x13C, &s.upper_max)] {
            let b: Vec<u8> = a.iter().flat_map(|v| v.to_le_bytes()).collect();
            e.write(imp + off, &b)?;
        }
        e.write(imp + 0x17C, &s.granularity.to_le_bytes())?;
        e.write(imp + 0x180, &s.samples.to_le_bytes())?;
        e.write(imp + 0x184, &s.lower.to_le_bytes())?;
        e.write(imp + 0x186, &s.fixed.to_le_bytes())?;
        e.write(imp + 0x188, &s.upper.to_le_bytes())?;
        let lut_in = e.alloc(2 * N as u32, None)?;
        let lut_out = e.alloc(2 * N as u32, None)?;
        let result = e.alloc(4, None)?;
        let heap_mark = e.uc.get_data().heap();
        Ok(Contrast { e, imp, lut_in, lut_out, result, heap_mark, settings })
    }

    /// The AutoTone LUT with its slope held to the level's limits (unchanged without `bConstrainSlope`).
    pub fn constrain(&mut self, lut: &[u16; N], ucp: u32, aggressiveness: u32) -> Result<Box<[u16; N]>, String> {
        if !self.settings.constrain {
            return Ok(Box::new(*lut));
        }
        self.e.uc.get_data_mut().set_heap(self.heap_mark);
        let e = &mut self.e;
        let b: Vec<u8> = lut.iter().flat_map(|v| v.to_le_bytes()).collect();
        e.write(self.lut_in, &b)?;
        e.uc.reg_write(RegisterX86::ECX, self.imp as u64).map_err(emu::uc_err)?;
        e.call(F_CONSTRAIN, &[self.result, ucp, aggressiveness, self.lut_in, self.lut_out])?;
        if e.u32(self.result) != e.u32(OK) {
            return Err("ContrastAdjust constrainSlope returned an error".into());
        }
        let v = e.u16s(self.lut_out, N);
        let mut out = Box::new([0u16; N]);
        out.copy_from_slice(&v);
        Ok(out)
    }

    /// Which limits the last call hit: (lower min, lower max, upper min, upper max).
    pub fn limits_hit(&self) -> [bool; 4] {
        let b = emu::read(&self.e.uc, self.imp + 0x1A8, 4);
        [b[0] != 0, b[1] != 0, b[2] != 0, b[3] != 0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    fn contrast() -> Contrast {
        let r = repo();
        Contrast::new(&crate::sba::default_dll(&r), &contrast_dpi(&r)).unwrap()
    }

    /// A straight line of `slope` through (1550, 1550), clamped.
    fn line(slope: f64) -> [u16; N] {
        std::array::from_fn(|i| (1550.0 + (i as f64 - 1550.0) * slope).round().clamp(0.0, 4095.0) as u16)
    }

    #[test]
    fn reads_the_cn_enhanced_file() {
        let c = contrast();
        assert_eq!(c.settings.fixed, 1550);
        assert_eq!(c.settings.upper_min[1], 0.45);
        assert_eq!(c.settings.lower_min[1], 0.15);
        assert_eq!((c.settings.granularity, c.settings.samples, c.settings.lower, c.settings.upper), (20, 5, 51, 3999));
        assert_eq!(Settings::level(0, 2), 1);
        assert_eq!(Settings::level(0, 1), 0);
    }

    #[test]
    fn identity_is_left_alone() {
        let mut c = contrast();
        let id = line(1.0);
        let out = c.constrain(&id, 0, 2).unwrap();
        assert_eq!(c.limits_hit(), [false; 4]);
        assert!(out.iter().zip(id.iter()).all(|(a, b)| a.abs_diff(*b) <= 1), "identity changed");
    }

    #[test]
    fn a_flat_curve_is_held_to_the_minimum_slope() {
        let mut c = contrast();
        // Slope 0.3 everywhere: under 0.45 above the fixed point, over 0.15 below it (level 1).
        let out = c.constrain(&line(0.3), 0, 2).unwrap();
        let hit = c.limits_hit();
        eprintln!("hit {hit:?}: 1000 -> {}, 1550 -> {}, 2550 -> {}", out[1000], out[1550], out[2550]);
        assert_eq!(out[1550], 1550);
        assert!(hit[2] && !hit[0], "upper min only: {hit:?}");
        let up = (out[2550] as f64 - 1550.0) / 1000.0;
        assert!((0.43..=0.47).contains(&up), "upper slope {up}");
        assert_eq!(out[1000], line(0.3)[1000]);
        // Level 0 (low aggressiveness): 0.8 both sides.
        let out = c.constrain(&line(0.3), 0, 1).unwrap();
        let lo = (1550.0 - out[1000] as f64) / 550.0;
        assert!((0.78..=0.82).contains(&lo), "lower slope {lo}");
    }
}
