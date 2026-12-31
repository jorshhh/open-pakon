//! Kodak Ansel DRA (dynamic range adjustment) from `oem/PakonIMAu.dll` under Unicorn.
//!
//! PSI 3's Premium Color Path runs DRA right after CNA in `analyzeAutoTone` (`FUN_100fb730`):
//! `AnsDraCapabilityImpl::analyze` (`FUN_1022b530`) takes CNA's histograms of the neutral and of
//! its edge pixels (CNA's results block, +0x90 and +0xA4) and CNA's tone scale, and
//! `generateLut` (`FUN_1022ab50`) pushes both histograms through that scale, finds where each
//! one's cumulative count crosses its clip points, blends the two ends (`lumWeighting` /
//! `edgeWeighting`), and maps that range onto the paper range (`paperMin`..`paperMax` about the
//! fixed point 1550, slopes `minSlope`..`maxSlope`) through the lighting's tone transfer curves
//! (`keepMidPtLut`, `FUN_102290b0`). The result DRA hands on is that curve after CNA's:
//! `lut[i] = dra[cna[i]]`.
//!
//! Pakon's CN modes declare no `lighting` capability, so the scene has no `lighting` value and
//! `AnsSceneContext::find` gives none: DRA uses lighting 0, the `Normal` curves, which are
//! identity (`lowNormal.ttc`, `highNormal.ttc`; also the built-in defaults).

use std::collections::HashMap;
use std::path::Path;

use unicorn_engine::{RegisterX86, Unicorn};

use crate::emu::{self, fail, le_u32s, set_eax, AnselState, Crt};
use crate::sba::read_dpi;
pub use pakon_image::ansel::dra::dra_dpi;

/// `AnsDraParams` defaults (no calls), on ECX.
const F_DEFAULTS: u32 = 0x1012_FD20;
/// `AnsDraCapabilityImpl::generateLut(result*, lighting, cnaLut)`, thiscall.
const F_GENERATE: u32 = 0x1022_AB50;
/// The "no error" value results are compared with.
const OK: u32 = 0x106B_5BD4;

/// The parameters at +0x10 (0x1C78 bytes, ending at the results block +0x1C88).
const PARAMS: u32 = 0x10;
const IMPL_SIZE: u32 = 0x1CD0;
/// `maxValue + 1`: the histograms' and the LUT's length.
pub const N: usize = 4096;

type Emulator = emu::Machine<AnselState>;

fn stub(uc: &mut Unicorn<AnselState>, addr: u32) {
    let Some(name) = emu::stub_name(uc, addr) else { return };
    match emu::crt_stub(uc, &name, "OEM DRA") {
        Crt::Eax(r) => set_eax(uc, r),
        Crt::Done => {}
        Crt::Unknown => fail(uc, format!("OEM DRA called an unhandled import: {name}")),
    }
}

/// The file's scalar settings as (offset in the parameters, value bytes). Its `*TTC` names are left
/// to the defaults: only the Normal curves are used, and those are identity in the file too.
fn overrides(dpi: &HashMap<String, Vec<String>>) -> Result<Vec<(u32, Vec<u8>)>, String> {
    let get = |k: &str| -> Result<String, String> {
        dpi.get(&k.to_ascii_lowercase()).and_then(|v| v.first()).cloned().ok_or(format!("{k} missing from the DRA .dpi"))
    };
    let num = |k: &str| -> Result<f64, String> {
        let v = get(k)?;
        v.parse::<f64>().map_err(|e| format!("{k} = {v}: {e}"))
    };
    let flag = |k: &str| -> Result<u8, String> {
        let v = get(k)?.to_ascii_lowercase();
        Ok(matches!(v.as_str(), "true" | "1" | "yes") as u8)
    };
    let mut o = Vec::new();
    for (off, k) in [(0x00, "maxValue"), (0x02, "lowFixedPoint"), (0x04, "highFixedPoint"), (0x06, "paperMin"), (0x08, "paperMax")] {
        o.push((off, (num(k)? as i16).to_le_bytes().to_vec()));
    }
    for (off, k) in [(0x0C, "minSlope"), (0x10, "maxSlope")] {
        o.push((off, (num(k)? as f32).to_le_bytes().to_vec()));
    }
    o.push((0x14, (num("binFactor")? as i32).to_le_bytes().to_vec()));
    o.push((0x18, vec![flag("bDoAverage")?]));
    for (off, k) in [(0x1C, "lumWeighting"), (0x20, "edgeWeighting")] {
        o.push((off, (num(k)? as f32).to_le_bytes().to_vec()));
    }
    o.push((0x24, vec![flag("bIsBacklit")?]));
    o.push((0x25, vec![flag("bIsFlash")?]));
    for (off, k) in [
        (0x28, "flashFraction"),
        (0x2C, "backlitFraction"),
        (0x30, "startingMinCumPoint"),
        (0x34, "cumPctBelowMin"),
        (0x38, "startingMaxCumPoint"),
        (0x3C, "cumPctAboveMax"),
    ] {
        o.push((off, (num(k)? as f32).to_le_bytes().to_vec()));
    }
    Ok(o)
}

/// One emulator for a roll.
pub struct Dra {
    e: Emulator,
    imp: u32,
    cna: u32,
    result: u32,
    /// The bump heap's top after `new`: each call's scratch is dropped back to it.
    heap_mark: u32,
}

impl Dra {
    pub fn new(dll: &Path, dpi: &Path) -> Result<Dra, String> {
        let mut e = Emulator::new(dll, AnselState::default(), stub)?;
        e.thread_block()?;
        let imp = e.alloc(IMPL_SIZE, None)?;
        e.uc.reg_write(RegisterX86::ECX, (imp + PARAMS) as u64).map_err(emu::uc_err)?;
        e.call(F_DEFAULTS, &[])?;
        for (off, b) in overrides(&read_dpi(dpi)?)? {
            e.write(imp + PARAMS + off, &b)?;
        }
        let max = i16::from_le_bytes(emu::read(&e.uc, imp + PARAMS, 2).try_into().unwrap());
        let bin = e.u32(imp + PARAMS + 0x14) as usize;
        if max as usize + 1 != N || bin == 0 || !N.is_multiple_of(bin) {
            return Err(format!("DRA maxValue {max} / binFactor {bin} not supported"));
        }
        // allocateMemory (`FUN_1022a820`) with both histograms.
        e.write(imp + 0x1C88, &le_u32s(&[N as u32]))?;
        e.write(imp + 0x1C94, &le_u32s(&[(N / bin) as u32]))?;
        for (off, size) in [
            (0x1C8C, 4 * N),
            (0x1C9C, 4 * N / bin),
            (0x1CA0, 4 * N / bin),
            (0x1C90, 4 * N),
            (0x1CA8, 4 * N / bin),
            (0x1CAC, 4 * N / bin),
            (0x1CB0, 4 * N),
            (0x1CC0, 2 * N),
        ] {
            let a = e.alloc(size as u32, None)?;
            e.write(imp + off, &a.to_le_bytes())?;
        }
        let cna = e.alloc(2 * N as u32, None)?;
        let result = e.alloc(4, None)?;
        let heap_mark = e.uc.get_data().heap();
        Ok(Dra { e, imp, cna, result, heap_mark })
    }

    /// Run at Windows' x87 precision ([`emu::Machine::fpu53`]), for the parity tests.
    #[doc(hidden)]
    pub fn fpu53(&mut self) -> Result<(), String> {
        self.e.fpu53()
    }

    /// DRA after CNA: `lum` and `edge` CNA's histograms of the neutral and of its edge pixels (first
    /// [`N`] bins), `cna` CNA's tone scale. Returns the combined scale `dra[cna[i]]`.
    pub fn lut(&mut self, lum: &[u32], edge: &[u32], cna: &[u16; N]) -> Result<Box<[u16; N]>, String> {
        self.e.uc.get_data_mut().set_heap(self.heap_mark);
        let e = &mut self.e;
        let (h_lum, h_edge) = (e.u32(self.imp + 0x1C8C), e.u32(self.imp + 0x1C90));
        e.write(h_lum, &le_u32s(&lum[..N]))?;
        e.write(h_edge, &le_u32s(&edge[..N]))?;
        let c: Vec<u8> = cna.iter().flat_map(|v| v.to_le_bytes()).collect();
        e.write(self.cna, &c)?;
        e.uc.reg_write(RegisterX86::ECX, self.imp as u64).map_err(emu::uc_err)?;
        e.call(F_GENERATE, &[self.result, 0, self.cna])?;
        if e.u32(self.result) != e.u32(OK) {
            return Err("DRA generateLut returned an error".into());
        }
        let dra = e.u16s(e.u32(self.imp + 0x1CC0), N);
        // analyze's last step (`FUN_1022b530`): the DRA curve after CNA's.
        let mut out = Box::new([0u16; N]);
        for (o, &c) in out.iter_mut().zip(cna.iter()) {
            *o = dra[(c as usize).min(N - 1)];
        }
        Ok(out)
    }

    /// The clip points `generateLut` found for the last picture: (low, high) on the neutral.
    pub fn range(&self) -> (i16, i16) {
        let b = emu::read(&self.e.uc, self.imp + 0x1CBC, 4);
        (i16::from_le_bytes([b[0], b[1]]), i16::from_le_bytes([b[2], b[3]]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn repo() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    /// A flat histogram over `lo..hi` (the same for luma and edges).
    fn hist(lo: usize, hi: usize) -> Vec<u32> {
        (0..N).map(|i| if (lo..hi).contains(&i) { 100 } else { 0 }).collect()
    }

    fn run(lo: usize, hi: usize) -> (Box<[u16; N]>, (i16, i16)) {
        let r = repo();
        let mut d = Dra::new(&crate::sba::default_dll(&r), &dra_dpi(&r)).unwrap();
        let id: [u16; N] = std::array::from_fn(|i| i as u16);
        let h = hist(lo, hi);
        let l = d.lut(&h, &h, &id).unwrap();
        (l, d.range())
    }

    #[test]
    fn a_range_inside_the_paper_is_left_alone() {
        // DRA only compresses: clip points inside paperMin..paperMax (1200..2000) give identity.
        let (l, range) = run(1400, 1700);
        assert_eq!(range, (1396, 1708));
        assert!(l.iter().enumerate().all(|(i, &v)| v as usize == i));
    }

    #[test]
    fn a_wide_range_is_compressed() {
        // 800..2600 onto the paper, 1200..2000, the fixed point 1550 kept.
        let (l, range) = run(800, 2600);
        assert_eq!(range, (796, 2608));
        assert_eq!((l[800], l[1550], l[2600]), (1202, 1550, 1997));
        assert!(l.windows(2).all(|p| p[0] <= p[1]));
    }
}
