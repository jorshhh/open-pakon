//! Kodak Ansel CNA (colour-negative adaptive tone scale) from `oem/PakonIMAu.dll` under Unicorn.
//!
//! PSI 3 renders colour negative through Ansel's `CN-Enhanced` path, whose `exportAutoTone`
//! reads the `cna` capability: a per-picture tone scale from the picture's histogram. Its
//! analysis core (`AnsCnaCapabilityImpl`, `FUN_1022ddc0`) is plain code on one structure:
//! the parameters (`AnsCnaParams`, read from `ansel-cna-default-default.dpi`) at +0x0C,
//! work buffers from +0x88, the tone scale (`histSize` shorts) at +0xDC. It takes the
//! picture as interleaved 12-bit RGB and the balance shifts (`redShift` ...), averages
//! R, G, B to a neutral, and builds the curve from the histogram of the neutral and of its
//! Laplacian (edges), pinned at the pivot. `export` hands the first 4096 entries on as
//! `cnaLut`, between `cnaFwdMat` and `cnaInvMat`.

use std::collections::HashMap;
use std::path::Path;

use ndarray::ArrayView3;
use unicorn_engine::{RegisterX86, Unicorn};

use crate::emu::{self, fail, le_i16s, le_u32s, set_eax, AnselState, Crt};
use crate::sba::read_dpi;
pub use pakon_image::ansel::cna::cna_dpi;

const F_ANALYZE: u32 = 0x1022_DDC0;

/// The structure: parameters at +0x0C, the results block at +0x88.
const PARAMS: u32 = 0x0C;
const IMPL_SIZE: u32 = 0x100;
/// `histSize` in the OEM file; the buffers are sized for it.
const HIST: u32 = 5000;

type Emulator = emu::Machine<AnselState>;

fn stub(uc: &mut Unicorn<AnselState>, addr: u32) {
    let Some(name) = emu::stub_name(uc, addr) else { return };
    match emu::crt_stub(uc, &name, "OEM CNA") {
        Crt::Eax(r) => set_eax(uc, r),
        Crt::Done => {}
        Crt::Unknown => fail(uc, format!("OEM CNA called an unhandled import: {name}")),
    }
}

/// `AnsCnaParams` as the C code reads it (0x7C bytes).
fn params_bytes(dpi: &HashMap<String, Vec<String>>) -> Result<Vec<u8>, String> {
    let get = |k: &str| -> Result<f64, String> {
        let v = dpi.get(&k.to_ascii_lowercase()).or_else(|| dpi.get(k)).and_then(|v| v.first()).ok_or(format!("{k} missing from the CNA .dpi"))?;
        v.trim_end_matches('.').parse::<f64>().or_else(|_| v.parse::<f64>()).map_err(|e| format!("{k} = {v}: {e}"))
    };
    let mut b = vec![0u8; 0x7C];
    let w16 = |b: &mut Vec<u8>, o: usize, v: f64| b[o..o + 2].copy_from_slice(&(v as i16).to_le_bytes());
    let w32 = |b: &mut Vec<u8>, o: usize, v: f64| b[o..o + 4].copy_from_slice(&(v as i32).to_le_bytes());
    let wf = |b: &mut Vec<u8>, o: usize, v: f64| b[o..o + 4].copy_from_slice(&(v as f32).to_le_bytes());
    w16(&mut b, 0x00, get("redShift")?);
    w16(&mut b, 0x02, get("greenShift")?);
    w16(&mut b, 0x04, get("blueShift")?);
    w32(&mut b, 0x08, get("histSize")?);
    w32(&mut b, 0x0C, get("bucketSize")?);
    for (o, k) in [(0x10, "minSlope"), (0x14, "maxSlope"), (0x18, "blend")] {
        wf(&mut b, o, get(k)?);
    }
    w16(&mut b, 0x1C, get("pivot")?);
    for (o, k) in [
        (0x20, "minPivotPercentile"),
        (0x24, "maxPivotPercentile"),
        (0x28, "thresholdMultiplier"),
        (0x2C, "thresholdReductionFactor"),
    ] {
        wf(&mut b, o, get(k)?);
    }
    w16(&mut b, 0x30, get("minPosThreshold")?);
    for (o, k) in [
        (0x34, "minLapPixelRatio"),
        (0x38, "smoothingSizeFactor"),
        (0x3C, "laplacianHistSmoothingSigma"),
        (0x40, "coarseHistSmoothingSigma"),
        (0x44, "toneScaleSmoothingSigma"),
        (0x48, "darkMaxContrastGain"),
        (0x4C, "lightMaxContrastGain"),
        (0x50, "darkMeanSigma"),
        (0x54, "lightMeanSigma"),
        (0x60, "minGaussSigma"),
        (0x64, "maxGaussSigma"),
    ] {
        wf(&mut b, o, get(k)?);
    }
    for (o, k) in [
        (0x68, "elmoNeutralLimit"),
        (0x6A, "elmoRedLimit"),
        (0x6C, "elmoGreenLimit"),
        (0x6E, "elmoBlueLimit"),
        (0x70, "elmoSatThreshold"),
    ] {
        w16(&mut b, o, get(k)?);
    }
    wf(&mut b, 0x74, get("elmoCriticalPercent")?);
    w32(&mut b, 0x78, 1.0); // ANS_LOW_TONE_AGGRESSIVENESS (not read by the analysis)
    Ok(b)
}

/// One emulator for a roll's pictures, its buffers sized for `max_px` pixels.
pub struct Cna {
    e: Emulator,
    imp: u32,
    image: u32,
    data: u32,
    err: u32,
    max_px: usize,
    /// The bump heap's top after `new`: each picture's scratch is dropped back to it.
    heap_mark: u32,
}

/// A CNA tone scale: 12-bit neutral in, 12-bit neutral out.
pub type CnaLut = Box<[u16; 4096]>;

impl Cna {
    pub fn new(dll: &Path, dpi: &Path, max_px: usize) -> Result<Cna, String> {
        let p = params_bytes(&read_dpi(dpi)?)?;
        let hist = i32::from_le_bytes(p[8..12].try_into().unwrap()) as u32;
        let bucket = i32::from_le_bytes(p[12..16].try_into().unwrap()) as u32;
        if hist != HIST || bucket == 0 || !hist.is_multiple_of(bucket) {
            return Err(format!("CNA histSize {hist} / bucketSize {bucket} not supported"));
        }
        let mut e = Emulator::new(dll, AnselState::default(), stub)?;
        let imp = e.alloc(IMPL_SIZE, None)?;
        e.write(imp + PARAMS, &p)?;
        let px = max_px as u32;
        let n4 = 4 * HIST;
        let ptr = |e: &mut Emulator, off: u32, size: u32| -> Result<(), String> {
            let a = e.alloc(size, None)?;
            e.write(imp + off, &a.to_le_bytes())
        };
        ptr(&mut e, 0x8C, 2 * px)?; // neutral picture
        ptr(&mut e, 0x90, n4)?;
        ptr(&mut e, 0x94, 2 * px)?; // its Laplacian
        ptr(&mut e, 0xA4, n4)?;
        ptr(&mut e, 0xB8, 0x10000)?; // smoothing: padded signal
        ptr(&mut e, 0xBC, 0x10000)?; // smoothing: kernel
        ptr(&mut e, 0xC0, 0x10000)?;
        ptr(&mut e, 0xC4, n4)?;
        ptr(&mut e, 0xC8, 4 * (HIST / bucket))?;
        for off in [0xCC, 0xD0, 0xD4, 0xD8] {
            ptr(&mut e, off, n4)?;
        }
        ptr(&mut e, 0xDC, 2 * HIST)?; // the tone scale
        let data = e.alloc(6 * px, None)?;
        let image = e.alloc(0x40, None)?;
        let err = e.alloc(4, None)?;
        let heap_mark = e.uc.get_data().heap();
        Ok(Cna { e, imp, image, data, err, max_px, heap_mark })
    }

    /// Run at Windows' x87 precision ([`emu::Machine::fpu53`]), for the parity tests.
    #[doc(hidden)]
    pub fn fpu53(&mut self) -> Result<(), String> {
        self.e.fpu53()
    }

    /// The tone scale for one picture: `img` (rows, cols, 3) 12-bit RPD, `shifts` the
    /// balance (R, G, B) added to it.
    pub fn lut(&mut self, img: ArrayView3<i16>, shifts: [i16; 3]) -> Result<CnaLut, String> {
        let (h, w, _) = img.dim();
        if h * w > self.max_px || h < 3 || w < 3 {
            return Err(format!("CNA picture {w}x{h} out of range"));
        }
        self.e.uc.get_data_mut().set_heap(self.heap_mark);
        let e = &mut self.e;
        if let Some(sl) = img.as_slice() {
            e.write_i16s(self.data, sl)?;
        } else {
            let px: Vec<i16> = img.iter().copied().collect();
            e.write_i16s(self.data, &px)?;
        }
        let mut s = vec![0u32; 16];
        s[3] = w as u32;
        s[4] = h as u32;
        s[8] = self.data;
        e.write(self.image, &le_u32s(&s))?;
        e.write(self.imp + PARAMS, &le_i16s(&shifts))?;
        // The results block as allocateMemory leaves it (pointers kept).
        let neg = (-1.0f32).to_le_bytes();
        for off in [0x98u32, 0x9C] {
            e.write(self.imp + off, &(-1i32).to_le_bytes())?;
        }
        for off in [0xA8u32, 0xAC, 0xB0, 0xB4, 0xE0] {
            e.write(self.imp + off, &neg)?;
        }
        e.write(self.err, &[0; 4])?;
        e.uc.reg_write(RegisterX86::ECX, self.imp as u64).map_err(emu::uc_err)?;
        e.call(F_ANALYZE, &[self.err, self.image])?;
        if e.u32(self.err) != 0 {
            return Err("CNA analysis returned an error".into());
        }
        let t = e.u32(self.imp + 0xDC);
        let v = e.u16s(t, 4096);
        let mut lut = Box::new([0u16; 4096]);
        lut.copy_from_slice(&v);
        Ok(lut)
    }

    /// The last picture's ELMO test (results +0xE4): more than `elmoCriticalPercent` of its pixels dark
    /// and saturated. `analyzeAutoTone` then caps the aggressiveness at `elmoAggressiveness` (1, low).
    pub fn elmo(&self) -> bool {
        emu::read(&self.e.uc, self.imp + 0xE4, 1)[0] != 0
    }

    /// The last picture's histograms of the neutral and of its edge pixels (results +0x90 and +0xA4,
    /// `histSize` bins), which `analyzeAutoTone` hands to DRA.
    pub fn histograms(&self) -> (Vec<u32>, Vec<u32>) {
        let read = |off: u32| {
            let p = self.e.u32(self.imp + off);
            emu::read(&self.e.uc, p, 4 * HIST as usize).chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect()
        };
        (read(0x90), read(0xA4))
    }
}
