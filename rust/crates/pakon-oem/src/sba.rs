//! OEM scene and roll balance (Kodak Ansel SBA + FOS) from
//! `oem/PakonIMAu.dll` under Unicorn; port of `tools/oem_sba.py`.
//!
//! The balance code is plain 32-bit x86 C: the DLL is mapped at its
//! preferred base, every import goes through a cdecl stub (calloc/free,
//! setjmp, the x87 maths helpers), and the C functions are called with the
//! structures the OEM C++ wrapper (AnsSbaCapabilityImpl) would build.
//!
//! Per roll:
//!   1. each frame: createAlgData (24x36 sample grid) + Sba() pass 1;
//!   2. SbaCalcFosResults over the first `maxFramesToFos` frames;
//!   3. each frame: Dmin lowered to the roll's, Sba() pass 2 with the FOS
//!      results, then Preference() -> the frame's RPD shift (R, G, B).
//!
//! With the SCP stage on (`ScpParams`), step 2 is followed by
//! SbaBuildSCPLuts on the FOS results: three 4096-entry per-channel LUTs.
//! The roll's analysis images and film base go through them, steps 1 and 2
//! run again ("afterSCPLutSba", "afterSCPLutFos" in the OEM), and each frame
//! goes through them before step 3. The render applies them to the RPD
//! before the shift.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ndarray::{s, Array3, ArrayView3, Axis};
use pakon_image::colour::{self, Matrix};
use pakon_image::stats;
use unicorn_engine::Unicorn;

use crate::emu::{self, check, fail, le_i16s, le_u32s, set_eax, AnselState, Crt};

const F_DECODE_PCODE: u32 = 0x1028_84B0;
const F_MAKESFS: u32 = 0x102A_C820;
const F_CREATE_ALG: u32 = 0x1028_CEB0;
const F_SBA: u32 = 0x1028_B8D0;
const F_FOS: u32 = 0x1028_F570;
const F_PREFERENCE: u32 = 0x1028_C780;
const F_BUILD_SCP_LUTS: u32 = 0x1028_7EB0;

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

/// The landscape SBA analysis image.
pub const ANALYSIS_W: usize = 192;
pub const ANALYSIS_H: usize = 128;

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

/// Ansel sourceType for 35 mm colour neg and B&W (sba.map).
pub const SOURCE_NEGATIVE_35: i32 = 1;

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

/// `oem/ansel/sba` under the repo.
pub fn sba_dir(repo: &Path) -> PathBuf {
    repo.join("oem").join("ansel").join("sba")
}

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
        let word = |k: &str| d.get(k).and_then(|v| v.first()).map(|v| v.to_lowercase()).ok_or(format!("{k} missing from {}", path.display()));
        let flag = |k: &str| word(k).map(|v| v == "true");
        let num = |k: &str| word(k)?.parse::<f64>().map_err(|_| format!("{k}: not a number"));
        let offset_option = match word("offsetoption")?.as_str() {
            "ans_scplut_scp_offset" => 0,
            "ans_scplut_dmin_pivot" => 1,
            "ans_scplut_zero_pivot" => 2,
            v => return Err(format!("offsetOption: unknown {v}")),
        };
        Ok(ScpParams {
            use_scp: flag("usescplut")?,
            offset_option,
            visual_weighting: flag("visualweighting")?,
            modify_dmin: flag("modifydmin")?,
            proportional_correction: num("proportionalcorrection")?,
            slope_delta_threshold: num("slopedeltathreshold")?,
        })
    }
}

/// Every analysis-image sample through the SCP LUTs.
pub fn apply_scp(img: ArrayView3<i16>, luts: &[[u16; 4096]; 3]) -> Array3<i16> {
    let mut out = img.to_owned();
    for (c, lut) in luts.iter().enumerate() {
        out.index_axis_mut(Axis(2), c).mapv_inplace(|v| lut[v.clamp(0, 4095) as usize] as i16);
    }
    out
}

/// `oem/PakonIMAu.dll` under the repo.
pub fn default_dll(repo: &Path) -> PathBuf {
    repo.join("oem").join("PakonIMAu.dll")
}

/// An Ansel .dpi file as {lower-case key: values}.
pub fn read_dpi(path: &Path) -> Result<HashMap<String, Vec<String>>, String> {
    let d = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text: String = d.iter().map(|&b| b as char).collect(); // latin-1
    let mut vals = HashMap::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = line.split_once('=') {
            vals.insert(k.trim().to_lowercase(), v.split_whitespace().map(String::from).collect());
        }
    }
    Ok(vals)
}

/// sba.map's selector rows: (path, scanner, sourceType, product, gen, key).
fn map_rows(dir: &Path) -> Result<Vec<[String; 6]>, String> {
    let p = dir.join("SbaDPI").join("sba.map");
    let d = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let text: String = d.iter().map(|&b| b as char).collect();
    let (mut rows, mut on) = (Vec::new(), false);
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with("mapping") {
            on = true;
            continue;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        if on && w.len() == 7 && !w[0].starts_with('_') {
            rows.push([w[0], w[1], w[2], w[3], w[4], w[6]].map(String::from));
        }
    }
    Ok(rows)
}

/// Each .dpi's own key -> its file name.
fn dpi_files(dir: &Path) -> Result<HashMap<String, String>, String> {
    let folder = dir.join("SbaDPI");
    let mut names: Vec<String> = std::fs::read_dir(&folder)
        .map_err(|e| format!("{}: {e}", folder.display()))?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".dpi"))
        .collect();
    names.sort();
    let mut out = HashMap::new();
    for n in names {
        if let Some(k) = read_dpi(&folder.join(&n))?.get("key").and_then(|k| k.first()) {
            out.insert(k.clone(), n);
        }
    }
    Ok(out)
}

/// The SBA parameter file sba.map picks for a film: the first row whose
/// sourceType, product code and generation match (`any` matches anything;
/// no DX code matches only `any`), on the default path and scanner.
pub fn dpi_for(dir: &Path, product: Option<i32>, generation: Option<i32>, source_type: i32) -> Result<String, String> {
    let ok = |sel: &str, val: Option<i32>| sel == "any" || val.is_some_and(|v| v >= 0 && sel == v.to_string());
    let files = dpi_files(dir)?;
    for [path, scanner, src, prod, gen, key] in map_rows(dir)? {
        if path == "any" && scanner == "any" && ok(&src, Some(source_type)) && ok(&prod, product) && ok(&gen, generation) {
            return Ok(files.get(&key).cloned().unwrap_or_else(|| "sba-CN-default.dpi".into()));
        }
    }
    Ok("sba-CN-default.dpi".into())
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
        Ok(Sba { e, dpi, dpi_bytes: b, pcode, sfs, block })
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
        let mut planes = Vec::with_capacity(rows * cols * 6);
        for c in 0..3 {
            for v in rpd.index_axis(Axis(2), c).iter() {
                planes.extend_from_slice(&v.to_le_bytes());
            }
        }
        let data = e.alloc(planes.len() as u32, Some(&planes))?;
        let n = (rows * cols * 2) as u32;
        let image = e.alloc(16, Some(&le_u32s(&[0, data, data + n, data + 2 * n])))?; // planar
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

    pub fn preference(&mut self, imp: u32, fos_out: u32) -> Result<[i16; 3], String> {
        let pb = self.pref_block()?;
        check(self.e.call(F_PREFERENCE, &[imp + RESULT, fos_out, imp + PREF_OUT, pb, 0])?, "Preference()")?;
        let s = self.e.s16(imp + SHIFTS, 3);
        Ok([s[0], s[1], s[2]])
    }
}

/// One roll's OEM scene balance, frame by frame: the roll stage (FOS over
/// the first `maxFramesToFos` roll frames) runs once, then each frame's
/// shift costs one pass 1 + pass 2. With fewer than `mff` roll frames each
/// frame is balanced on its own (FOS off), as the OEM does.
pub struct RollBalance {
    s: Sba,
    dmin: Option<[i64; 3]>,
    fos_out: Option<u32>,
    scp: Option<ScpLuts>,
    /// Post-SCP `pass1` impl pointers from the final FOS pass (each consumed at most once by `pass2`).
    fos_impls: Vec<Option<u32>>,
}

impl RollBalance {
    /// `scp`: run the SCP stage when the roll has a FOS (as the OEM: without FOS results it has no input).
    pub fn new(sba: Sba, roll: &[Array3<i16>], dmin: Option<[i64; 3]>, scp: Option<&ScpParams>) -> Result<RollBalance, String> {
        let mut s = sba;
        let (mff, max_fos) = (s.dpi_short(0x3C), s.dpi_short(0x3E));
        let take = max_fos.max(0) as usize;
        if (roll.len() as i64) < (mff as i64).max(1) {
            return Ok(RollBalance { s, dmin, fos_out: None, scp: None, fos_impls: Vec::new() });
        }
        let impls = roll.iter().take(take).map(|f| s.pass1(f.view(), true, dmin)).collect::<Result<Vec<_>, _>>()?;
        let fos_out = s.fos(&impls)?;
        let Some(p) = scp.filter(|p| p.use_scp) else {
            return Ok(RollBalance { s, dmin, fos_out: Some(fos_out), scp: None, fos_impls: impls.into_iter().map(Some).collect() });
        };
        let luts = s.scp_luts(fos_out, p)?;
        let dmin = if p.modify_dmin { dmin.map(|d| std::array::from_fn(|c| luts[c][d[c].clamp(0, 4095) as usize] as i64)) } else { dmin };
        let impls = roll.iter().take(take).map(|f| {
            let mapped = apply_scp(f.view(), &luts);
            s.pass1(mapped.view(), true, dmin)
        }).collect::<Result<Vec<_>, _>>()?;
        let fos_out = s.fos(&impls)?;
        Ok(RollBalance { s, dmin, fos_out: Some(fos_out), scp: Some(luts), fos_impls: impls.into_iter().map(Some).collect() })
    }

    /// The roll's SCP LUTs, when the stage ran.
    pub fn scp(&self) -> Option<&ScpLuts> {
        self.scp.as_ref()
    }

    /// The frame's RPD shift (R, G, B) for its analysis image (before the SCP LUTs).
    pub fn shift(&mut self, frame: ArrayView3<i16>) -> Result<[i16; 3], String> {
        let mapped = self.scp.as_ref().map(|l| apply_scp(frame, l));
        let frame = match &mapped {
            Some(m) => m.view(),
            None => frame.view(),
        };
        let s = &mut self.s;
        match self.fos_out {
            None => {
                let imp = s.pass1(frame, false, self.dmin)?;
                s.preference(imp, 0)
            }
            Some(fo) => {
                let imp = s.pass1(frame, true, self.dmin)?;
                s.pass2(imp, fo)
            }
        }
    }

    /// Like [`Self::shift`], reusing the `pass1` result already computed for `roll[roll_idx]`
    /// during [`Self::new`] (when available and not yet consumed by `pass2`).
    fn shift_reusing(&mut self, frame: ArrayView3<i16>, roll_idx: Option<usize>) -> Result<[i16; 3], String> {
        if let (Some(fo), Some(j)) = (self.fos_out, roll_idx) {
            if let Some(slot) = self.fos_impls.get_mut(j) {
                if let Some(imp) = slot.take() {
                    return self.s.pass2(imp, fo);
                }
            }
        }
        self.shift(frame)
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
                roll_slice.iter().enumerate().find(|&(j, r)| rb.fos_impls.get(j).is_some_and(Option::is_some) && r == f).map(|(j, _)| j)
            };
            rb.shift_reusing(f.view(), matched).map(|s| s.map(|v| v as f32))
        })
        .collect::<Result<_, _>>()?;
    Ok((shifts, rb.scp))
}

/// Exact `stats::percentile` over a `[u32; 65536]` histogram of `u16` samples.
fn hist_percentile_u16(hist: &[u32; 65536], n: usize, pct: f64) -> f32 {
    if n == 0 {
        return f32::NAN;
    }
    let vi = (n - 1) as f64 * (pct / 100.0);
    let i = vi.floor() as usize;
    let g = vi - i as f64;
    let want_hi = (i + 1).min(n - 1);
    let (mut acc, mut lo, mut hi) = (0usize, 0f32, 0f32);
    let mut got_lo = false;
    for (val, &cnt) in hist.iter().enumerate() {
        if cnt == 0 {
            continue;
        }
        acc += cnt as usize;
        if !got_lo && acc > i {
            lo = val as f32;
            got_lo = true;
        }
        if acc > want_hi {
            hi = val as f32;
            break;
        }
    }
    let d = hi - lo;
    if g >= 0.5 { hi - d * (1.0 - g) as f32 } else { lo + d * g as f32 }
}

/// The strip's film base like TLB.dll's FN_bFindTmax: per channel the level
/// the brightest 0.1% of samples exceed, over the central 3/4 of the width,
/// on the clear film between the film's arrival (the first row below 90% of
/// the open gate) and the first frame. Raw 16-bit (R, G, B), or None when
/// that stretch is shorter than `min_mm`.
pub fn film_base(ribbon: ArrayView3<u16>, first_frame: usize, rows_per_mm: f64, margin_mm: f64, min_mm: f64) -> Option<[f64; 3]> {
    let w = ribbon.len_of(Axis(1));
    let (c0, c1) = (w / 8, w - w / 8);
    let ff = first_frame.min(ribbon.len_of(Axis(0)));
    if ff == 0 || c0 >= c1 {
        return None;
    }
    let mut row = vec![0f32; c1 - c0];
    let row_mean = |r: usize, buf: &mut [f32]| -> f32 {
        for (o, x) in buf.iter_mut().zip(c0..c1) {
            *o = ribbon[(r, x, 1)] as f32;
        }
        stats::pairwise_sum(buf) / buf.len() as f32
    };
    let k = ((2.0 * rows_per_mm) as usize).max(1).min(ff);
    let mut head = Vec::with_capacity(k);
    let mut gate = f32::NEG_INFINITY;
    for r in 0..k {
        let m = row_mean(r, &mut row);
        gate = gate.max(m);
        head.push(m);
    }
    let thr = (0.9 * gate as f64) as f32;
    let first = head.iter().position(|&v| v < thr).or_else(|| (k..ff).find(|&r| row_mean(r, &mut row) < thr))?;
    let m = (margin_mm * rows_per_mm) as i64;
    let (r0, r1) = (first as i64 + m, first_frame as i64 - m);
    if ((r1 - r0) as f64) < min_mm * rows_per_mm {
        return None;
    }
    let seg = ribbon.slice(s![r0 as usize..r1 as usize, c0..c1, ..]);
    let mut hists: [Box<[u32; 65536]>; 3] = std::array::from_fn(|_| Box::new([0u32; 65536]));
    let total = seg.len_of(Axis(0)) * seg.len_of(Axis(1));
    for row_view in seg.outer_iter() {
        if let Some(sl) = row_view.as_slice() {
            for px in sl.chunks_exact(3) {
                hists[0][px[0] as usize] += 1;
                hists[1][px[1] as usize] += 1;
                hists[2][px[2] as usize] += 1;
            }
        } else {
            for px in row_view.outer_iter() {
                hists[0][px[0] as usize] += 1;
                hists[1][px[1] as usize] += 1;
                hists[2][px[2] as usize] += 1;
            }
        }
    }
    Some(std::array::from_fn(|c| hist_percentile_u16(&hists[c], total, 99.9) as f64))
}

/// numpy's `np.rint` for f32 (round half to even).
fn rint(x: f32) -> f32 {
    x.round_ties_even()
}

/// A raw (R, G, B) film base -> 12-bit RPD, the frames' conversion.
pub fn film_base_rpd(base: [f64; 3], negmat: &Matrix, lut: &[f32]) -> [i64; 3] {
    let px = base.map(|v| rint(v as f32).clamp(0.0, 65535.0) as u16 as f32);
    colour::rpd(px, negmat, lut, false).map(|v| (v as f64).round_ties_even() as i64)
}

/// A frame crop (raw 16-bit RGB) -> the SBA analysis image: landscape,
/// area-averaged to ANALYSIS_H x ANALYSIS_W in raw space, then 12-bit RPD.
pub fn analysis_image(raw: ArrayView3<u16>, negmat: &Matrix, lut: &[f32]) -> Array3<i16> {
    analysis_image_sized(raw, negmat, lut, ANALYSIS_H, ANALYSIS_W)
}

/// PSI 2.4 KCDFS thumbnail geometry: the OEM's lo-res rect is 250 x 375 (portrait; landscape here).
/// 250/24 and 375/36 divide to 10 inside createAlgData, so it samples 92 % of the frame, against
/// 81 % with 128 x 192.
pub const KCDFS_H: usize = 250;
pub const KCDFS_W: usize = 375;

/// [`analysis_image`] at an explicit landscape size `h x w`.
pub fn analysis_image_sized(raw: ArrayView3<u16>, negmat: &Matrix, lut: &[f32], h: usize, w: usize) -> Array3<i16> {
    let (rh, rw, _) = raw.dim();
    let rotated = rh > rw;
    let (ah, aw) = if rotated { (rw, rh) } else { (rh, rw) };
    let (sy, sx) = (ah / h, aw / w);
    let (y0, x0) = ((ah - sy * h) / 2, (aw - sx * w) / 2);
    let count = (sy * sx) as f32;
    let mut small = Array3::<u16>::zeros((h, w, 3));

    // When `sy * sx <= 256`, the exact integer sum of up to 256 `u16`s is at most `256 * 65535 < 2^24`,
    // which `f32` represents exactly. Accumulating in contiguous row-major order of `raw` is therefore
    // bit-identical to `y`-then-`x` `f32` summation while avoiding 12 KB cache-strided reads.
    if sy > 0 && sx > 0 && sy * sx <= 256 {
        if let Some(sl) = raw.as_slice() {
            let mut sums = vec![[0u32; 3]; h * w];
            if rotated {
                // rot90: a[ay, ax, c] == raw[ax, rw - 1 - ay, c]
                // ay in y0..y0 + h*sy -> col = rw - 1 - ay; ax in x0..x0 + w*sx -> row = ax.
                let col_hi = rw - 1 - y0;
                for j in 0..w {
                    let row_start = x0 + j * sx;
                    for rr in row_start..row_start + sx {
                        let base = rr * rw * 3;
                        for i in 0..h {
                            let c_end = col_hi - i * sy;
                            let c_start = c_end + 1 - sy;
                            let acc = &mut sums[i * w + j];
                            let mut p = base + c_start * 3;
                            for _ in 0..sy {
                                acc[0] += sl[p] as u32;
                                acc[1] += sl[p + 1] as u32;
                                acc[2] += sl[p + 2] as u32;
                                p += 3;
                            }
                        }
                    }
                }
            } else {
                for i in 0..h {
                    let row_start = y0 + i * sy;
                    for rr in row_start..row_start + sy {
                        let base = rr * rw * 3;
                        for j in 0..w {
                            let c_start = x0 + j * sx;
                            let acc = &mut sums[i * w + j];
                            let mut p = base + c_start * 3;
                            for _ in 0..sx {
                                acc[0] += sl[p] as u32;
                                acc[1] += sl[p + 1] as u32;
                                acc[2] += sl[p + 2] as u32;
                                p += 3;
                            }
                        }
                    }
                }
            }
            let out_sl = small.as_slice_mut().expect("contiguous");
            for (dst, s) in out_sl.chunks_exact_mut(3).zip(&sums) {
                dst[0] = rint(s[0] as f32 / count).clamp(0.0, 65535.0) as u16;
                dst[1] = rint(s[1] as f32 / count).clamp(0.0, 65535.0) as u16;
                dst[2] = rint(s[2] as f32 / count).clamp(0.0, 65535.0) as u16;
            }
            return colour::rpd_image(small.view(), negmat, lut).mapv(|v| rint(v) as i16);
        }
    }

    // Fallback (strided view or large blocks > 256 px): fused 3-channel pass in exact `y`-then-`x` order.
    let a = if rotated {
        let mut v = raw;
        v.swap_axes(0, 1);
        v.invert_axis(Axis(0));
        v
    } else {
        raw
    };
    for i in 0..h {
        for j in 0..w {
            let mut s = [0.0f32; 3];
            for y in 0..sy {
                for x in 0..sx {
                    let (yy, xx) = (y0 + i * sy + y, x0 + j * sx + x);
                    s[0] += a[(yy, xx, 0)] as f32;
                    s[1] += a[(yy, xx, 1)] as f32;
                    s[2] += a[(yy, xx, 2)] as f32;
                }
            }
            for c in 0..3 {
                small[(i, j, c)] = rint(s[c] / count).clamp(0.0, 65535.0) as u16;
            }
        }
    }
    colour::rpd_image(small.view(), negmat, lut).mapv(|v| rint(v) as i16)
}
