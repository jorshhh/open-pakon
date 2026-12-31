//! OEM scene and roll balance (Kodak Ansel SBA + FOS) from
//! `oem/PakonIMAu.dll` under Unicorn; port of `tools/oem_sba.py`. PSI 3 runs the Rust port,
//! `pakon_image::ansel::sba`; this is what its tests compare it with.
//!
//! The balance code is plain 32-bit x86 C: the DLL is mapped at its
//! preferred base, every import goes through a cdecl stub (calloc/free,
//! setjmp, the x87 maths helpers), and the C functions are called with the
//! structures the OEM C++ wrapper (AnsSbaCapabilityImpl) would build.
//!
//! Per roll:
//!   1. each frame: the wrapper's fogged columns cut off, createAlgData
//!      (24x36 sample grid) + Sba() pass 1;
//!   2. SbaCalcFosResults over the first `maxFramesToFos` frames;
//!   3. each frame: Dmin lowered to the roll's, Sba() pass 2 with the FOS
//!      results, then Preference() -> the frame's RPD shift (R, G, B).
//!
//! With the SCP stage on (`ScpParams`), step 2 is followed by
//! SbaBuildSCPLuts on the FOS results: three 4096-entry per-channel LUTs.
//! The roll's analysis images and film base go through them, steps 1 and 2
//! run again ("afterSCPLutSba", "afterSCPLutFos" in the OEM), and each frame
//! goes through them before step 3. Its shift then takes the density of the
//! round before the LUTs and the colour of the one after (FUN_10100260). The
//! render applies the LUTs to the RPD before the shift.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ndarray::{Array3, ArrayView3};
pub use pakon_image::ansel::dpi::read_dpi;
pub use pakon_image::ansel::picture::{analysis_image, analysis_image_sized, film_base, film_base_rpd, ANALYSIS_H, ANALYSIS_W, KCDFS_H, KCDFS_W};
pub use pakon_image::ansel::sba::{dpi_for, sba_dir, SOURCE_NEGATIVE_35};
pub use pakon_image::ansel::scp::{apply as apply_scp, identity, scp_dpi, ScpLuts, ScpParams};
use unicorn_engine::{RegisterX86, Unicorn};

use crate::emu::{self, check, fail, le_i16s, le_u32s, set_eax, AnselState, Crt};

const F_DECODE_PCODE: u32 = 0x1028_84B0;
const F_MAKESFS: u32 = 0x102A_C820;
const F_CREATE_ALG: u32 = 0x1028_CEB0;
const F_SBA: u32 = 0x1028_B8D0;
const F_FOS: u32 = 0x1028_F570;
const F_PREFERENCE: u32 = 0x1028_C780;
const F_BUILD_SCP_LUTS: u32 = 0x1028_7EB0;
/// AnsSbaCapabilityImpl::analyzePass1 (FUN_10218110) from where it has its picture and parameters
/// until it has set up createAlgData's picture: it counts the fogged columns ("numSplicesCols") and
/// copies the rest to a picture of its own ("usedCroppedImage"). The call between the two parts
/// (FUN_10213860, peaks among the columns' means) is left out: it is slow here, and only labels the
/// result (+0x3bd0 -> +0x38e0, after Preference).
const CROP: [std::ops::Range<u32>; 2] = [0x1021_8335..0x1021_83CB, 0x1021_83DD..0x1021_8790];
/// ColorNegativePath's choice of the final shift (FUN_10100260), from where it has both rounds' shifts and the
/// SCP LUT settings until it has written the result.
const COMBINE: std::ops::Range<u32> = 0x1010_0492..0x1010_10AC;
/// `ntdChoice` and `ctdChoice` as the shipped SCPLut .dpi has them: ANS_LUT_FIRST_PASS, ANS_SECOND_PASS.
const COMBINE_CHOICE: [i16; 2] = [1, 2];
/// The global AnsError pointer that means success (null here: its initializer has not run).
const NO_ERROR: u32 = 0x106B_5BD4;

// AnsSbaCapabilityImpl layout (only what the C core touches).
const IMPL_SIZE: u32 = 0x5A00;
const ALG: u32 = 0x1A;
const DMIN_STATS: u32 = 0x289C;
const WORK: u32 = 0x290C;
const INFO: u32 = 0x388C;
const RESULT: u32 = 0x38A2;
const PREF_OUT: u32 = 0x3A30;
const SHIFTS: u32 = 0x3A38;
const FRAME_DMIN: u32 = 0x3BC8;
const DPI: u32 = 0x4CF0;
const PCODE_PTR: u32 = 0x5978;

/// SbaParameterReader field offsets: (key, offset, count of shorts).
const DPI_FIELDS: &[(&str, usize, usize)] = &[
    ("fpa", 0x00, 3),
    ("neu", 0x06, 3),
    ("neo", 0x0C, 3),
    ("foson", 0x12, 1),
    ("usehistory", 0x14, 1),
    ("fmt", 0x16, 1),
    ("dmd", 0x18, 3),
    ("fpo", 0x1E, 3),
    ("pcls", 0x24, 1),
    ("pcwf", 0x26, 1),
    ("ix_pcwf", 0x28, 1),
    ("nonflashadj", 0x2A, 1),
    ("cmm", 0x2C, 1),
    ("fog", 0x2E, 1),
    ("fxr", 0x30, 1),
    ("blk", 0x32, 1),
    ("bxr", 0x34, 1),
    ("ll1", 0x36, 1),
    ("ll2", 0x38, 1),
    ("ll3", 0x3A, 1),
    ("mff", 0x3C, 1),
    ("maxframestofos", 0x3E, 1),
    ("splicepct", 0x40, 1),
    ("orderfpolowsatlimit", 0x42, 1),
    ("orderfpohighsatlimit", 0x44, 1),
    ("orderfpominweight", 0x46, 1),
    ("orderfpomaxweight", 0x48, 1),
    ("orderfpouseexpandedsatlimit", 0x4A, 1),
    ("minpeakheight", 0x4C, 1),
    ("minpeakdist", 0x4E, 1),
    ("neutralbutton", 0x60, 1),
    ("neutralbalancepoint", 0x62, 1),
    ("writedebugimages", 0x64, 1),
    ("mindmin", 0x68, 3),
];
const DPI_DOUBLES: &[(&str, usize)] = &[("neutralunderconstraint", 0x50), ("neutraloverconstraint", 0x58)];

/// FUN_10214e30: Sba()'s 56-byte input block, (block offset, DPI offset, shorts).
const SBA_BLOCK: &[(usize, usize, usize)] = &[
    (0x00, 0x1E, 3),
    (0x06, 0x18, 3),
    (0x0C, 0x26, 1),
    (0x0E, 0x28, 1),
    (0x10, 0x2A, 1),
    (0x12, 0x2E, 1),
    (0x14, 0x30, 1),
    (0x16, 0x32, 1),
    (0x18, 0x34, 1),
    (0x1A, 0x3C, 1),
    (0x1C, 0x42, 1),
    (0x1E, 0x44, 1),
    (0x20, 0x46, 1),
    (0x22, 0x48, 1),
    (0x24, 0x4A, 1),
];

/// FUN_10214f20: Preference()'s parameter block.
const PREF_BLOCK: &[(usize, usize, usize)] = &[
    (0x00, 0x1E, 3),
    (0x06, 0x00, 3),
    (0x0C, 0x06, 3),
    (0x12, 0x0C, 3),
    (0x18, 0x18, 3),
    (0x1E, 0x24, 1),
    (0x20, 0x26, 1),
    (0x22, 0x28, 1),
    (0x24, 0x2A, 1),
    (0x26, 0x16, 1),
    (0x30, 0x2C, 1),
    (0x32, 0x2E, 1),
    (0x34, 0x30, 1),
    (0x36, 0x32, 1),
    (0x38, 0x34, 1),
    (0x3A, 0x36, 1),
    (0x3C, 0x38, 1),
    (0x40, 0x3C, 1),
];

/// Constructor defaults for the 20 command-switch bytes at INFO with no
/// camera metadata (FUN_10217d00): unknowns, then 1995-08-29 12:30.
const CMD_DEFAULTS: [u8; 20] =
    [0xFE, 0xFE, 0xFE, 0xFF, 0xFF, 0xFE, 0x00, 0xFE, 0xFE, 0xFE, 0xFE, 0xFE, 0xFE, 0xFE, 0xFE, 0x5F, 0x08, 0x1D, 0x0C, 0x1E];

// -- the emulator ----------------------------------------------------------------

/// `PakonIMAu.dll` in a Unicorn machine; memory comes from a bump heap (one
/// emulator per roll, so nothing is freed).
type Emulator = emu::Machine<AnselState>;

fn stub(uc: &mut Unicorn<AnselState>, addr: u32) {
    let Some(name) = emu::stub_name(uc, addr) else { return };
    match emu::crt_stub(uc, &name, "OEM code") {
        Crt::Eax(r) => set_eax(uc, r),
        Crt::Done => {}
        Crt::Unknown => fail(uc, format!("OEM code called an unhandled import: {name}")),
    }
}

// -- parameter files ---------------------------------------------------------------

/// `oem/PakonIMAu.dll` under the repo.
pub fn default_dll(repo: &Path) -> PathBuf {
    repo.join("oem").join("PakonIMAu.dll")
}

fn int_of(s: &str) -> Result<i64, String> {
    s.parse::<i64>().map_err(|_| format!("not an integer: {s:?}"))
}

// -- SBA / FOS -------------------------------------------------------------------

/// One roll's worth of OEM scene balance (a fresh emulator per instance).
pub struct Sba {
    e: Emulator,
    dpi: HashMap<String, Vec<String>>,
    dpi_bytes: [u8; 0x70],
    pcode: u32,
    sfs: u32,
    block: u32,
    cropped: usize,
}

fn pack(src: &[u8], layout: &[(usize, usize, usize)], size: usize) -> Vec<u8> {
    let mut b = vec![0u8; size];
    for &(bo, so, n) in layout {
        b[bo..bo + 2 * n].copy_from_slice(&src[so..so + 2 * n]);
    }
    b
}

impl Sba {
    /// `dpi` is a file name under `<dir>/SbaDPI`.
    pub fn new(dll: &Path, dir: &Path, dpi: &str) -> Result<Sba, String> {
        let mut e = Emulator::new(dll, AnselState::default(), stub)?;
        e.thread_block()?; // for the C++ in CROP
        let dpi = read_dpi(&dir.join("SbaDPI").join(dpi))?;
        let first = |k: &str| dpi.get(k).and_then(|v| v.first()).cloned().ok_or(format!("{k} missing from the .dpi"));
        let pp = dir.join("Pcode").join(first("pcode")?);
        let pcode = std::fs::read(&pp).map_err(|e| format!("{}: {e}", pp.display()))?;
        let out = e.alloc(4, None)?;
        let src = e.alloc(pcode.len() as u32 + 2, Some(&pcode))?;
        check(e.call(F_DECODE_PCODE, &[src, pcode.len() as u32, out])?, "SbaDecodePcode")?;
        let pcode = e.u32(out);
        let sp = dir.join("Sfs").join(first("sfstable")?);
        let text = std::fs::read_to_string(&sp).map_err(|e| format!("{}: {e}", sp.display()))?;
        let mut rows = Vec::new();
        for line in text.lines() {
            for x in line.split_whitespace().take(4) {
                rows.push(int_of(x)? as i16);
            }
        }
        // Makesfs(rows, out): out is the table object's +0x2c, which Sba() reads.
        let sfs = e.alloc(0x8000, None)?;
        let rp = e.alloc(2 * rows.len() as u32 + 8, Some(&le_i16s(&rows)))?;
        check(e.call(F_MAKESFS, &[rp, sfs + 0x2C])?, "Makesfs")?;
        let mut b = [0u8; 0x70];
        for &(k, off, n) in DPI_FIELDS {
            if let Some(v) = dpi.get(k) {
                for i in 0..n {
                    let x = v.get(i).ok_or(format!("{k} needs {n} values"))?;
                    let f: f64 = x.parse().map_err(|_| format!("{k}: not a number: {x:?}"))?;
                    b[off + 2 * i..off + 2 * i + 2].copy_from_slice(&(f.trunc() as i16).to_le_bytes());
                }
            }
        }
        for &(k, off) in DPI_DOUBLES {
            if let Some(v) = dpi.get(k).and_then(|v| v.first()) {
                let f: f64 = v.parse().map_err(|_| format!("{k}: not a number: {v:?}"))?;
                b[off..off + 8].copy_from_slice(&f.to_le_bytes());
            }
        }
        let block = e.alloc(56, Some(&pack(&b, SBA_BLOCK, 56)))?;
        Ok(Sba { e, dpi, dpi_bytes: b, pcode, sfs, block, cropped: 0 })
    }

    /// Run at Windows' x87 precision ([`emu::Machine::fpu53`]), for the parity tests.
    #[doc(hidden)]
    pub fn fpu53(&mut self) -> Result<(), String> {
        self.e.fpu53()
    }

    fn dpi_short(&self, off: usize) -> i16 {
        i16::from_le_bytes([self.dpi_bytes[off], self.dpi_bytes[off + 1]])
    }

    fn dpi_double(&self, off: usize) -> f64 {
        f64::from_le_bytes(self.dpi_bytes[off..off + 8].try_into().unwrap())
    }

    fn mindmin(&self) -> Result<[i64; 3], String> {
        let v = self.dpi.get("mindmin").ok_or("mindmin missing from the .dpi")?;
        Ok([int_of(&v[0])?, int_of(&v[1])?, int_of(&v[2])?])
    }

    fn pref_block(&mut self) -> Result<u32, String> {
        let mut b = pack(&self.dpi_bytes, PREF_BLOCK, 0x48);
        b[0x28..0x2A].copy_from_slice(&0x32i16.to_le_bytes());
        b[0x2A..0x2C].copy_from_slice(&0x53i16.to_le_bytes());
        b[0x2C..0x30].copy_from_slice(&(self.sfs + 0x2C).to_le_bytes());
        b[0x3E..0x40].copy_from_slice(&0x8Ci16.to_le_bytes());
        let nb = self.dpi_short(0x60) as f64;
        let (lo, hi) = (self.dpi_double(0x50), self.dpi_double(0x58));
        b[0x42..0x44].copy_from_slice(&((nb * lo).trunc() as i16).to_le_bytes());
        b[0x44..0x46].copy_from_slice(&((nb * hi).trunc() as i16).to_le_bytes());
        let v = self.dpi_short(0x62) as i64 * 0x2A495; // x sqrt(3)
        let r = ((if v >= 0 { v + 50000 } else { v - 50000 }) as f64 / 100000.0).trunc() as i16;
        b[0x46..0x48].copy_from_slice(&r.to_le_bytes());
        self.e.alloc(0x48, Some(&b))
    }

    /// The frame's film base as the OEM wrapper sets it (FUN_10218110): the
    /// frame's own minimum, or with a scene dmin, per channel the lower of
    /// the two, a scene value at or below the .dpi's `mindmin` counting as
    /// none (0xfff).
    pub fn frame_dmin(&self, stats: [i16; 3], dmin: Option<[i64; 3]>) -> Result<[i16; 3], String> {
        let Some(d) = dmin else { return Ok(stats) };
        let aim = self.mindmin()?;
        Ok(std::array::from_fn(|c| {
            let v = if d[c] <= aim[c] { 0xFFF } else { d[c] };
            v.min(stats[c] as i64) as i16
        }))
    }

    /// createAlgData + Sba() for one frame. `rpd`: (rows, cols, 3) 12-bit
    /// RPD, landscape. Returns the frame's object address.
    pub fn pass1(&mut self, rpd: ArrayView3<i16>, fos_on: bool, dmin: Option<[i64; 3]>) -> Result<u32, String> {
        let (rows, cols, _) = rpd.dim();
        let e = &mut self.e;
        let imp = e.alloc(IMPL_SIZE, None)?;
        e.write(imp + 0x10, &(imp + ALG).to_le_bytes())?;
        e.write(imp + DPI, &self.dpi_bytes)?;
        e.write(imp + PCODE_PTR, &self.pcode.to_le_bytes())?;
        e.write(imp + INFO, &CMD_DEFAULTS)?;
        let pixels: Vec<i16> = rpd.iter().copied().collect();
        let data = e.alloc(2 * pixels.len() as u32, Some(&le_i16s(&pixels)))?;
        // Kodak's picture class: layout (0: interleaved), width, height, bands, bits, padding, data.
        let picture = e.alloc(0x24, Some(&le_u32s(&[0, 0, 1, cols as u32, rows as u32, 3, 12, 0, data])))?;
        let frame = e.alloc(0x1000, None)? + 0xF00;
        e.write(frame + 0x10, &picture.to_le_bytes())?;
        // What the function's start puts there: this, and the "no error" object.
        e.write(frame - 0x20, &imp.to_le_bytes())?;
        let no_error = e.u32(NO_ERROR);
        e.write(frame - 0x14, &no_error.to_le_bytes())?;
        for part in CROP {
            // EAX: the result of the call left out, for the label.
            e.run(part, &[(RegisterX86::EBP, frame), (RegisterX86::EDI, imp), (RegisterX86::ESI, picture), (RegisterX86::EAX, 0)])?;
        }
        let image = frame - 0x50;
        let (rows, cols) = (e.u32(frame - 0x1AC), e.u32(frame - 0x1A8));
        self.cropped += (cols as usize != rpd.dim().1) as usize;
        let g: Vec<u32> = [rows as i32, cols as i32, 99999, 99999, 99999, 99999, 24, 36, 99999, 99999, 0].map(|v| v as u32).to_vec();
        let geometry = e.alloc(64, Some(&le_u32s(&g)))?;
        let inner = e.alloc(8, None)?;
        let offsets = e.alloc(64, Some(&le_u32s(&[0, inner, 0, 0])))?;
        let aim = self.mindmin()?.map(|v| v as i16);
        let e = &mut self.e;
        let aim = e.alloc(8, Some(&le_i16s(&aim)))?;
        let scratch = e.alloc(64, None)?;
        check(
            e.call(F_CREATE_ALG, &[image, imp + 0x10, 0, 0, imp + DMIN_STATS, geometry, offsets, scratch, imp + 0x14, 0, 0, aim])?,
            "createAlgData",
        )?;
        let st = self.e.s16(imp + DMIN_STATS, 3);
        let fd = self.frame_dmin([st[0], st[1], st[2]], dmin)?;
        let e = &mut self.e;
        e.write(imp + FRAME_DMIN, &le_i16s(&fd))?;
        let scratch = e.alloc(64, None)?;
        let args = [
            imp + ALG,
            imp + FRAME_DMIN,
            imp + INFO,
            fos_on as u32,
            0,
            self.block,
            self.pcode,
            self.sfs + 0x2C,
            0,
            0,
            scratch,
            imp + WORK,
            imp + RESULT,
        ];
        check(e.call(F_SBA, &args)?, "Sba() pass 1")?;
        Ok(imp)
    }

    /// SbaCalcFosResults over the frames, on the same block as Sba() (FUN_1023ff80's call at 0x1024087c;
    /// it reads `fpo` and the `orderFpo*` words at +0x1c..=+0x24). Returns the result address.
    pub fn fos(&mut self, impls: &[u32]) -> Result<u32, String> {
        let n = impls.len() as u32;
        let e = &mut self.e;
        let out = e.alloc(0x40, None)?;
        let mut arr = |off: u32| -> Result<u32, String> {
            let v: Vec<u32> = impls.iter().map(|p| p + off).collect();
            e.alloc(4 * n, Some(&le_u32s(&v)))
        };
        let (a, i, w) = (arr(ALG)?, arr(INFO)?, arr(WORK)?);
        check(self.e.call(F_FOS, &[n, 0, self.block, self.pcode, 0, 0, a, i, w, out])?, "SbaCalcFosResults")?;
        Ok(out)
    }

    /// Sba() mode 2 with the FOS results, then Preference(). Returns the
    /// frame's RPD shift (R, G, B).
    pub fn pass2(&mut self, imp: u32, fos_out: u32) -> Result<[i16; 3], String> {
        let (a, b) = (self.e.s16(imp + FRAME_DMIN, 3), self.e.s16(fos_out + 0xC, 3));
        let fd: Vec<i16> = a.iter().zip(&b).map(|(x, y)| *x.min(y)).collect();
        self.e.write(imp + FRAME_DMIN, &le_i16s(&fd))?;
        let args =
            [imp + ALG, imp + FRAME_DMIN, imp + INFO, 2, 0, self.block, self.pcode, self.sfs + 0x2C, 0, 0, fos_out, imp + WORK, imp + RESULT];
        check(self.e.call(F_SBA, &args)?, "Sba() pass 2")?;
        self.preference(imp, fos_out)
    }

    /// SbaBuildSCPLuts on the FOS results (AnsSCPLutCapabilityImpl, FUN_102127d0): the FOS output's
    /// shorts 9..12 then 6..8 (the roll's grey axis and film base, FUN_100fd190), the parameter block
    /// {offsetOption, visualWeighting, proportionalCorrection, slopeDeltaThreshold}.
    pub fn scp_luts(&mut self, fos_out: u32, p: &ScpParams) -> Result<ScpLuts, String> {
        let f = self.e.s16(fos_out, 13);
        self.scp_luts_for(&f, p)
    }

    /// SbaBuildSCPLuts on given FOS output shorts (at least 13).
    pub fn scp_luts_for(&mut self, f: &[i16], p: &ScpParams) -> Result<ScpLuts, String> {
        let mut b = [0u8; 24];
        b[0..2].copy_from_slice(&p.offset_option.to_le_bytes());
        b[2..4].copy_from_slice(&(p.visual_weighting as i16).to_le_bytes());
        b[8..16].copy_from_slice(&p.proportional_correction.to_le_bytes());
        b[16..24].copy_from_slice(&p.slope_delta_threshold.to_le_bytes());
        let e = &mut self.e;
        let params = e.alloc(24, Some(&b))?;
        let info = e.alloc(0x48, None)?;
        let luts = e.alloc(3 * 4096 * 2, None)?;
        let w = |v: i16| v as u16 as u32;
        let args = [4096, w(f[9]), w(f[10]), w(f[11]), w(f[12]), w(f[6]), w(f[7]), w(f[8]), params, info, luts, luts + 8192, luts + 16384];
        check(e.call(F_BUILD_SCP_LUTS, &args)?, "SbaBuildSCPLuts")?;
        let mut out = Box::new([[0u16; 4096]; 3]);
        for (c, l) in out.iter_mut().enumerate() {
            l.copy_from_slice(&self.e.u16s(luts + 8192 * c as u32, 4096));
        }
        Ok(out)
    }

    /// The DLL's own combination of both rounds' shifts, for the parity tests.
    #[doc(hidden)]
    pub fn combine(&mut self, luts: &[[u16; 4096]; 3], shifts: &[[[i16; 3]; 2]]) -> Result<Vec<[i16; 3]>, String> {
        let c = Combine::new(&mut self.e, luts)?;
        shifts.iter().map(|&[first, second]| c.run(&mut self.e, first, second)).collect()
    }

    pub fn preference(&mut self, imp: u32, fos_out: u32) -> Result<[i16; 3], String> {
        let pb = self.pref_block()?;
        check(self.e.call(F_PREFERENCE, &[imp + RESULT, fos_out, imp + PREF_OUT, pb, 0])?, "Preference()")?;
        let s = self.e.s16(imp + SHIFTS, 3);
        Ok([s[0], s[1], s[2]])
    }
}

/// One round of the balance: the scene's film base and the roll's FOS results (none: each frame on its own).
struct Round {
    dmin: Option<[i64; 3]>,
    fos_out: Option<u32>,
    /// `pass1` impl pointers from the FOS stage (each consumed at most once by `pass2`).
    impls: Vec<Option<u32>>,
}

impl Round {
    fn new(s: &mut Sba, roll: &[Array3<i16>], dmin: Option<[i64; 3]>, luts: Option<&ScpLuts>) -> Result<Round, String> {
        let impls = roll
            .iter()
            .map(|f| match luts {
                Some(l) => s.pass1(apply_scp(f.view(), l).view(), true, dmin),
                None => s.pass1(f.view(), true, dmin),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let fos_out = Some(s.fos(&impls)?);
        Ok(Round { dmin, fos_out, impls: impls.into_iter().map(Some).collect() })
    }

    /// The frame's shift; `idx`: its place in the roll, to use the `pass1` result of [`Round::new`] if it is left.
    fn shift(&mut self, s: &mut Sba, frame: ArrayView3<i16>, idx: Option<usize>) -> Result<[i16; 3], String> {
        let Some(fos_out) = self.fos_out else {
            let imp = s.pass1(frame, false, self.dmin)?;
            return s.preference(imp, 0);
        };
        let imp = match idx.and_then(|j| self.impls.get_mut(j)).and_then(Option::take) {
            Some(imp) => imp,
            None => s.pass1(frame, true, self.dmin)?,
        };
        s.pass2(imp, fos_out)
    }
}

/// Runs [`COMBINE`]: the SCP LUTs as the code finds them, and its stack.
struct Combine {
    luts: u32,
    stack: u32,
}

impl Combine {
    fn new(e: &mut Emulator, luts: &[[u16; 4096]; 3]) -> Result<Combine, String> {
        let bytes: Vec<u8> = luts.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        let data = e.alloc(bytes.len() as u32, Some(&bytes))?;
        // {entries, channels, data}, behind the capability's and its implementation's +0x10 (FUN_10122150).
        let table = e.alloc(8, Some(&le_u32s(&[4096 | 3 << 16, data])))?;
        let inner = e.alloc(0x14, Some(&le_u32s(&[0, 0, 0, 0, table])))?;
        let luts = e.alloc(0x14, Some(&le_u32s(&[0, 0, 0, 0, inner])))?;
        Ok(Combine { luts, stack: e.alloc(0x1000, None)? + 0x800 })
    }

    /// For a roll without the SCP LUTs (`use_scp` off, or too short for a FOS): both rounds are equal then, but
    /// the DLL still puts the shift together from them.
    fn without_luts(e: &mut Emulator, scp: Option<&ScpParams>) -> Result<Option<Combine>, String> {
        scp.map(|_| Combine::new(e, &identity())).transpose()
    }

    fn run(&self, e: &mut Emulator, first: [i16; 3], second: [i16; 3]) -> Result<[i16; 3], String> {
        let (sp, out) = (self.stack, self.stack + 0x400);
        // Four shorts each: the code loads the third with the two bytes after it (and drops them).
        e.write(sp + 0x10, &le_i16s(&[first[0], first[1], first[2], 0]))?;
        e.write(sp + 0x1C, &le_i16s(&[second[0], second[1], second[2], 0]))?;
        e.write(sp + 0x84, &le_i16s(&COMBINE_CHOICE))?;
        e.write(sp + 0xB8, &le_u32s(&[self.luts, out]))?;
        e.run(COMBINE, &[(RegisterX86::ESP, sp), (RegisterX86::EBP, self.luts), (RegisterX86::EDI, 1)])?;
        let s = e.s16(out, 3);
        Ok([s[0], s[1], s[2]])
    }
}

/// One roll's OEM scene balance, frame by frame: the roll stage (FOS over
/// the first `maxFramesToFos` roll frames) runs once, then each frame's
/// shift costs one pass 1 + pass 2 (two of each with the SCP stage). With fewer than `mff` roll
/// frames each frame is balanced on its own (FOS off), as the OEM does.
pub struct RollBalance {
    s: Sba,
    scp: Option<ScpLuts>,
    /// The round before the SCP LUTs, when they are there.
    first: Option<Round>,
    /// The round whose shift counts (its colour only, with `combine`).
    last: Round,
    /// Puts the shift together from both rounds, when the SCP stage is on.
    combine: Option<Combine>,
}

impl RollBalance {
    /// `scp`: run the SCP stage when the roll has a FOS (as the OEM: without FOS results it has no input).
    pub fn new(sba: Sba, roll: &[Array3<i16>], dmin: Option<[i64; 3]>, scp: Option<&ScpParams>) -> Result<RollBalance, String> {
        let mut s = sba;
        let (mff, max_fos) = (s.dpi_short(0x3C), s.dpi_short(0x3E));
        if (roll.len() as i64) < (mff as i64).max(1) {
            let combine = Combine::without_luts(&mut s.e, scp)?;
            return Ok(RollBalance { s, scp: None, first: None, last: Round { dmin, fos_out: None, impls: Vec::new() }, combine });
        }
        let roll = &roll[..roll.len().min(max_fos.max(0) as usize)];
        let first = Round::new(&mut s, roll, dmin, None)?;
        let Some(p) = scp.filter(|p| p.use_scp) else {
            let combine = Combine::without_luts(&mut s.e, scp)?;
            return Ok(RollBalance { s, scp: None, first: None, last: first, combine });
        };
        let fos_out = first.fos_out.unwrap();
        let luts = s.scp_luts(fos_out, p)?;
        // The film base the first round found (as the real DLL's captures have it), not the one given.
        let found = s.e.s16(fos_out + 0xC, 3);
        let base = std::array::from_fn(|c| if p.modify_dmin { luts[c][found[c].clamp(0, 4095) as usize] as i64 } else { found[c] as i64 });
        let last = Round::new(&mut s, roll, Some(base), Some(&luts))?;
        let combine = Some(Combine::new(&mut s.e, &luts)?);
        Ok(RollBalance { s, scp: Some(luts), first: Some(first), last, combine })
    }

    /// The roll's SCP LUTs, when the stage ran.
    pub fn scp(&self) -> Option<&ScpLuts> {
        self.scp.as_ref()
    }

    /// How many times a picture had fogged columns cut off.
    pub fn cropped(&self) -> usize {
        self.s.cropped
    }

    /// The frame's RPD shift (R, G, B) for its analysis image (before the SCP LUTs).
    pub fn shift(&mut self, frame: ArrayView3<i16>) -> Result<[i16; 3], String> {
        self.shift_reusing(frame, None)
    }

    /// Like [`Self::shift`], reusing the `pass1` results already computed for `roll[roll_idx]`
    /// during [`Self::new`] (when available and not yet consumed by `pass2`).
    fn shift_reusing(&mut self, frame: ArrayView3<i16>, roll_idx: Option<usize>) -> Result<[i16; 3], String> {
        let mapped = self.scp.as_ref().map(|l| apply_scp(frame, l));
        let picture = mapped.as_ref().map_or_else(|| frame.view(), |m| m.view());
        let last = self.last.shift(&mut self.s, picture, roll_idx)?;
        let Some(combine) = &self.combine else { return Ok(last) };
        let first = match &mut self.first {
            Some(r) => r.shift(&mut self.s, frame, roll_idx)?,
            None => last,
        };
        combine.run(&mut self.s.e, first, last)
    }
}

/// OEM per-frame RPD shifts for analysis images (12-bit RPD, landscape),
/// balanced against `roll` (the whole roll's analysis images; default the
/// frames). The OEM balances against the roll, not the frames picked.
pub fn roll_shifts(
    dll: &Path,
    dir: &Path,
    frames: &[Array3<i16>],
    dpi: &str,
    roll: Option<&[Array3<i16>]>,
    dmin: Option<[i64; 3]>,
) -> Result<Vec<[f32; 3]>, String> {
    Ok(roll_balance(dll, dir, frames, dpi, roll, dmin, None)?.0)
}

/// `roll_shifts` with the SCP stage when `scp` says so: the shifts and the roll's SCP LUTs.
pub fn roll_balance(
    dll: &Path,
    dir: &Path,
    frames: &[Array3<i16>],
    dpi: &str,
    roll: Option<&[Array3<i16>]>,
    dmin: Option<[i64; 3]>,
    scp: Option<&ScpParams>,
) -> Result<(Vec<[f32; 3]>, Option<ScpLuts>), String> {
    let roll_slice = roll.unwrap_or(frames);
    let mut rb = RollBalance::new(Sba::new(dll, dir, dpi)?, roll_slice, dmin, scp)?;
    let shifts = frames
        .iter()
        .enumerate()
        .map(|(i, f)| {
            // Fast match: same index first (covers full-roll balance), else scan roll_slice.
            let matched = if roll.is_none() {
                Some(i)
            } else if roll_slice.get(i).is_some_and(|r| r == f) {
                Some(i)
            } else {
                roll_slice.iter().enumerate().find(|&(j, r)| rb.last.impls.get(j).is_some_and(Option::is_some) && r == f).map(|(j, _)| j)
            };
            rb.shift_reusing(f.view(), matched).map(|s| s.map(|v| v as f32))
        })
        .collect::<Result<_, _>>()?;
    Ok((shifts, rb.scp))
}
