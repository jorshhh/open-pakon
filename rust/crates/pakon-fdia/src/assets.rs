//! The Fuji byte images fdia-core takes, read from the bundle in `oem/fdia/` (made from the Frontier
//! software's files by fdia-port's exporters; see its `README.md`). Only reads bytes and checks them
//! against the manifests; parses no Fuji file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use fdia_core::{analysis, cascade, cube, cube_float, face_path, face_roll, search, uo_comp, verify};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The app's root, as [`crate::engine::register`] was given it.
static ROOT: OnceLock<PathBuf> = OnceLock::new();

pub(crate) fn set_root(root: &Path) {
    let _ = ROOT.set(root.to_path_buf());
}

/// The bundle's directory: `PAKON_FDIA_DIR`; else `oem/fdia` in the app's root (so a packaged app finds the copy
/// beside its page); else `oem/fdia` in the checkout this was built from (examples and tests).
pub fn default_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("PAKON_FDIA_DIR").filter(|v| !v.is_empty()) { return PathBuf::from(d); }
    ROOT.get()
        .map(|r| r.join("oem").join("fdia"))
        .filter(|d| d.join("manifest.json").is_file())
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../oem/fdia"))
}

#[derive(Deserialize)]
struct FileEntry { size: usize, sha256: String }

#[derive(Deserialize)]
struct CubeScal { n1: i64, outmax: f64 }

#[derive(Deserialize)]
struct Scalars {
    c3d_f: CubeScal,
    out_f: CubeScal,
    #[serde(default)]
    c3d_i: Option<CubeScal>,
    #[serde(default)]
    out_i: Option<CubeScal>,
    prescan_long: usize,
    base_pct: f64,
    codes_per_d: f64,
}

#[derive(Deserialize)]
struct Manifest { format: u32, #[serde(default)] fdia_port: String, files: BTreeMap<String, FileEntry>, scalars: Scalars }

#[derive(Deserialize)]
struct ManifestUo {
    format: u32,
    #[serde(default)]
    #[allow(dead_code)]
    fdia_port: String,
    det_long: usize,
    base_long: usize,
    files: BTreeMap<String, FileEntry>,
}

#[derive(Deserialize)]
struct FitFile { tag: String, x: Vec<f64>, cap: Option<f64>, #[serde(default)] mode_a: Option<String>, #[serde(default)] s_dark: Option<f64> }

/// A fitted FDIA parameter vector (padded to 24) and its per-frame CONTRAST gain cap. one_pass / s_dark: the fit file's
/// `"mode_a": "one_pass"` and `"s_dark"` (fdia-port 2026-12-13): mode A DENSITY from the with-prior pass alone
/// (`uo_comp::roll_base_comp_one`), Fuji's correction scaled by s_dark where it darkens and x[9] where it brightens.
#[derive(Clone, Debug)]
pub struct Fit { pub tag: String, pub x: Vec<f64>, pub cap: Option<f64>, pub one_pass: bool, pub s_dark: Option<f64> }

impl Fit {
    /// The one-pass DENSITY parameters (None for a two-pass fit): s_bright x[9], s_dark (x[9] when absent), beta x[20].
    pub fn one_pass(&self) -> Option<fdia_core::uo_comp::OnePass> {
        self.one_pass.then(|| fdia_core::uo_comp::OnePass { s_bright: self.x[9], s_dark: self.s_dark.unwrap_or(self.x[9]), beta: self.x[20], dens_bias: 0.0 })
    }

    /// Fuji's own exposure, kept as a reference and not offered on the page: the same fit with FDIA's DENSITY
    /// correction in full where it darkens and where it brightens (s_dark = s_bright = 1, beta 0). `pconi_base`
    /// scales it to 0.60 where Fuji brightens, because in full it blows out bright frames. Use it by setting
    /// `FdiaRoll::fit` to `fit.fuji_exposure()`.
    pub fn fuji_exposure(&self) -> Fit {
        let mut f = self.clone();
        f.x[9] = 1.0;
        f.x[20] = 0.0;
        f.s_dark = Some(1.0);
        f.tag = format!("{}_fuji", self.tag);
        f
    }
}

/// FDIA's scanner profile: the Pakon input matrix and the fit made for it (fdia-port `SCANNERS`, `CustomState(scanner=)`).
/// One ships; this is where another would go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Profile {
    /// `pakon-pc-oni` (fdia-port, the default since 2026-12-12): the `pakon-pc` matrix with the older Fuji NegaInput
    /// (`nega_k_old.i64`, same gains) and fit `pconi_base` (in_c held at 1.0; held-out a*b* 3.08). One fit for both
    /// base modes; base mode on by default.
    #[default]
    PakonPcOni,
}

impl Profile {
    pub fn parse(s: &str) -> Option<Profile> {
        match s.trim() {
            "pakon-pc-oni" => Some(Profile::PakonPcOni),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Profile::PakonPcOni => "pakon-pc-oni",
        }
    }
    /// Base mode (SetBaseDensity set) when PAKON_FDIA_BASE_MODE is unset: on.
    pub fn default_base_mode(self) -> bool { true }
    /// The fit made for this profile (one fit for both base modes).
    pub fn fit_tag(self, _on: bool) -> &'static str {
        match self {
            Profile::PakonPcOni => "pconi_base",
        }
    }
}

/// Extra FDIA assets for class-stage DENSITY, UNDER_OVER compensation, and face detection,
/// loaded when `manifest_uo.json` is present alongside `manifest.json`.
pub struct UoAssets {
    pub cls_data: face_path::ClsData,
    pub uo_short: uo_comp::UoData,
    pub uo_long: uo_comp::UoData,
    pub cascade_program: cascade::Program,
    pub cascade_image: Vec<u8>,
    pub verify_tables: verify::Tables,
    pub pose_box: search::PoseBox,
    pub conv_lut: Vec<u8>,
    pub det_long: usize,
    pub base_long: usize,
}

const UO_FILES: [&str; 9] = [
    "nega_ref_full.bin",
    "nega_awb.bin",
    "tbl_36054.bin",
    "tbl.bin",
    "par.bin",
    "conv_lut.bin",
    "cascade_program.bin",
    "cascade_image.bin",
    "verify_blob.bin",
];

/// Everything constant over rolls, loaded once.
pub struct FdiaAssets {
    pub dir: PathBuf,
    pub fdia_port: String,
    pub fuji: analysis::Fuji,
    /// HYPER_TONE mode-0 parameter table (fast._ht_tbl).
    pub ht_tbl: Vec<u8>,
    /// The manual HYPER_TONE curve (ht_mode1.mht_tbl, NegaRefParam +0x7490), 1024 entries.
    pub mht: Vec<i64>,
    pub stdtone: [Vec<i64>; 3],
    /// NegaInput matrix as trunc(m * 8192), and its gain.
    pub nega_k: [i64; 9],
    /// The older NegaInput matrix (`nega_k_old.i64`, same gains `nega_gain`) of profile `pakon-pc-oni`, `None` in older bundles.
    pub nega_k_old: Option<[i64; 9]>,
    pub nega_gain: [f64; 3],
    /// FDIA's Pakon input matrix (fitted on the reference unit's scans), row-major; the profiles scale its rows.
    pub matrix_pakon: [f64; 9],
    /// The profiles' matrix (`matrix_pakon_pc.f64`: `matrix_pakon` with its rows scaled 1.24 / 1.37 / 1.32).
    pub matrix_pakon_pc: Option<[f64; 9]>,
    pub c41_base: [f64; 3],
    /// The reference unit's NegMatrix Jacobian at `unit::D_MID` (`unit_ref_jacobian.f64`), for `unit::input_matrix`.
    pub unit_ref_jacobian: [f64; 9],
    pub c3d_f: cube_float::Cube,
    pub out_f: cube_float::Cube,
    /// Optional 8-bit integer cubes (`c3d_i`, `out_i`), only needed for `fdia8` / parity checks.
    pub c3d_i: Option<cube::Cube>,
    pub out_i: Option<cube::Cube>,
    /// The static head of Hyper-Sharpness's parameter block (`sharp_static.bin`), for `fdia_core::sharp::Tables`.
    pub sharp_static: Vec<u8>,
    /// Profile `pakon-pc-oni`'s fit (`fit_pconi_base.json`).
    pub pconi_base: Option<Fit>,
    pub prescan_long: usize,
    pub base_pct: f64,
    pub codes_per_d: f64,
    /// Optional class-stage, UNDER_OVER, and face-detector assets (`None` when `manifest_uo.json` is absent).
    pub uo: Option<UoAssets>,
}

fn le<const N: usize, T>(b: &[u8], f: fn([u8; N]) -> T) -> Vec<T> {
    b.as_chunks::<N>().0.iter().map(|&c| f(c)).collect()
}

fn arr<const N: usize, T: Copy + std::fmt::Debug>(v: Vec<T>, name: &str) -> Result<[T; N], String> {
    let n = v.len();
    v.try_into().map_err(|_| format!("{}: {} values, expected {}", name, n, N))
}

fn read_verified(dir: &Path, files: &BTreeMap<String, FileEntry>, name: &str) -> Result<Vec<u8>, String> {
    let e = files.get(name).ok_or_else(|| format!("bundle {}: no {} in the manifest", dir.display(), name))?;
    let p = dir.join(name);
    let b = std::fs::read(&p).map_err(|err| format!("{}: {}", p.display(), err))?;
    let h: String = Sha256::digest(&b).iter().map(|x| format!("{:02x}", x)).collect();
    if b.len() != e.size || h != e.sha256 {
        return Err(format!("{}: size or sha256 differs from the manifest", p.display()));
    }
    Ok(b)
}

impl UoAssets {
    /// Load and sha256-verify the extra UO/class/face bundle from `dir`, paired with the base bundle's `nega_ae`.
    pub fn load(dir: impl AsRef<Path>, nega_ae: &[u8]) -> Result<UoAssets, String> {
        let dir = dir.as_ref();
        let mp = dir.join("manifest_uo.json");
        let m: ManifestUo = serde_json::from_slice(&std::fs::read(&mp).map_err(|e| format!("{}: {}", mp.display(), e))?)
            .map_err(|e| format!("{}: {}", mp.display(), e))?;
        if m.format != 1 {
            return Err(format!("{}: format {} (this build reads 1)", mp.display(), m.format));
        }
        let read = |name: &str| read_verified(dir, &m.files, name);
        let nega_ref_full = read("nega_ref_full.bin")?;
        let nega_awb = read("nega_awb.bin")?;
        let tbl_36054 = read("tbl_36054.bin")?;
        let tbl = read("tbl.bin")?;
        let par = read("par.bin")?;
        let conv_lut = read("conv_lut.bin")?;
        if conv_lut.len() != 4096 {
            return Err(format!("conv_lut.bin: {} bytes, expected 4096", conv_lut.len()));
        }
        let cascade_program_bytes = read("cascade_program.bin")?;
        let cascade_image = read("cascade_image.bin")?;
        let verify_blob = read("verify_blob.bin")?;
        for name in m.files.keys() {
            if !UO_FILES.contains(&name.as_str()) {
                let _ = read(name)?;
            }
        }
        let cls_data = face_path::ClsData::new(&nega_ref_full, nega_ae, &tbl_36054, &par, &tbl)?;
        let uo_short = uo_comp::UoData::new(&nega_ref_full, nega_ae, &nega_awb, &tbl_36054, &par)?;
        let uo_long = uo_comp::UoData::new(&nega_ref_full, nega_ae, &nega_awb, &tbl, &par)?;
        let cascade_program = cascade::Program::decode(&cascade_program_bytes)?;
        let verify_tables = verify::Tables::decode(&verify_blob)?;
        let pose_box = search::pose_box(&cascade_image)?;
        Ok(UoAssets {
            cls_data,
            uo_short,
            uo_long,
            cascade_program,
            cascade_image,
            verify_tables,
            pose_box,
            conv_lut,
            det_long: m.det_long,
            base_long: m.base_long,
        })
    }

    /// Return `uo_long` (built with `tbl.bin`) for rolls of >= 13 frames, else `uo_short` (`tbl_36054.bin`).
    pub fn uo_data(&self, roll_n: usize) -> &uo_comp::UoData {
        if roll_n >= 13 { &self.uo_long } else { &self.uo_short }
    }

    /// Borrow the face detector's cascade program, image, verifier tables, and pose box.
    pub fn faces(&self) -> face_roll::Faces<'_> {
        face_roll::Faces {
            prog: Some((&self.cascade_program, &self.cascade_image)),
            vt: &self.verify_tables,
            pb: &self.pose_box,
        }
    }
}

impl FdiaAssets {
    /// Whether the optional 8-bit integer cubes (`c3d_i`, `out_i`, used only by `fdia8` / parity) are present.
    pub fn has_int_cubes(&self) -> bool {
        self.c3d_i.is_some() && self.out_i.is_some()
    }

    /// Whether the bundle carries `p`'s matrix, NegaInput and fit.
    pub fn has_profile(&self, p: Profile) -> bool {
        match p {
            Profile::PakonPcOni => self.matrix_pakon_pc.is_some() && self.pconi_base.is_some() && self.nega_k_old.is_some(),
        }
    }

    /// The matrix / NegaInput files profile `p` needs that the bundle lacks (its fit is checked by `fit`). Without them
    /// `profile_matrix` and `profile_nega_k` fall back to `matrix_pakon` / `nega_k`, a different look, so a roll on `p`
    /// refuses to start instead.
    pub fn profile_inputs_missing(&self, p: Profile) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.matrix_pakon_pc.is_none() { v.push("matrix_pakon_pc.f64"); }
        if p == Profile::PakonPcOni && self.nega_k_old.is_none() { v.push("nega_k_old.i64"); }
        v
    }

    /// `p`'s NegaInput matrix K (x 8192): the older one for `pakon-pc-oni`, else the installed `NegaInput.prf`.
    pub fn profile_nega_k(&self, p: Profile) -> [i64; 9] {
        match p {
            Profile::PakonPcOni => self.nega_k_old.unwrap_or(self.nega_k),
        }
    }

    /// `p`'s base input matrix (the reference unit's; `unit::input_matrix` maps it to another unit), falling back to `matrix_pakon`.
    pub fn profile_matrix(&self, _p: Profile) -> [f64; 9] {
        self.matrix_pakon_pc.unwrap_or(self.matrix_pakon)
    }

    /// The fit named `tag` (`pconi_base`).
    pub fn fit(&self, tag: &str) -> Result<Fit, String> {
        let opt = |f: &Option<Fit>, file: &str| f.clone().ok_or_else(|| format!("FDIA: fit {tag} requested but the bundle has no {file}"));
        match tag {
            "pconi_base" => opt(&self.pconi_base, "fit_pconi_base.json"),
            other => Err(format!("FDIA: unknown fit {other:?} (expected pconi_base)")),
        }
    }

    pub fn load(dir: impl AsRef<Path>) -> Result<FdiaAssets, String> {
        let dir = dir.as_ref().to_path_buf();
        let mp = dir.join("manifest.json");
        let m: Manifest = serde_json::from_slice(&std::fs::read(&mp).map_err(|e| format!("{}: {}", mp.display(), e))?)
            .map_err(|e| format!("{}: {}", mp.display(), e))?;
        if m.format != 1 { return Err(format!("{}: format {} (this build reads 1)", mp.display(), m.format)); }
        let read = |name: &str| read_verified(&dir, &m.files, name);
        let i64s = |n: &str| read(n).map(|b| le(&b, i64::from_le_bytes));
        let f64s = |n: &str| read(n).map(|b| le(&b, f64::from_le_bytes));
        let fcube = |n: &str, s: &CubeScal| -> Result<cube_float::Cube, String> {
            cube_float::Cube::from_bytes(&read(&format!("{n}.k"))?, &read(&format!("{n}.idx"))?, &read(&format!("{n}.base"))?, &read(&format!("{n}.inv"))?, s.n1, s.outmax as f32)
        };
        let icube = |n: &str, s: &CubeScal| -> Result<cube::Cube, String> {
            cube::Cube::from_bytes(&read(&format!("{n}.k"))?, &read(&format!("{n}.idx"))?, &read(&format!("{n}.w"))?, s.n1, s.outmax as i32)
        };
        let st = i64s("stdtone.i64")?;
        if st.len() != 3 * 1024 { return Err("stdtone.i64: expected 3 x 1024".into()); }
        let fit_file = |name: &str| -> Result<Fit, String> {
            let f: FitFile = serde_json::from_slice(&read(name)?).map_err(|e| format!("{name}: {e}"))?;
            if f.x.len() != fdia_core::fit::NX { return Err(format!("{name}: {} values, expected {}", f.x.len(), fdia_core::fit::NX)); }
            let one_pass = match f.mode_a.as_deref() { None | Some("two_pass") => false, Some("one_pass") => true, Some(o) => return Err(format!("{name}: mode_a {o:?} (expected one_pass or two_pass)")) };
            Ok(Fit { tag: f.tag, x: f.x, cap: f.cap, one_pass, s_dark: f.s_dark })
        };
        let opt_fit = |name: &str| if m.files.contains_key(name) { fit_file(name).map(Some) } else { Ok(None) };
        let pconi_base = opt_fit("fit_pconi_base.json")?;
        let nega_k_old = if m.files.contains_key("nega_k_old.i64") { Some(arr(i64s("nega_k_old.i64")?, "nega_k_old.i64")?) } else { None };
        let matrix_pakon_pc = if m.files.contains_key("matrix_pakon_pc.f64") {
            Some(arr(f64s("matrix_pakon_pc.f64")?, "matrix_pakon_pc.f64")?)
        } else {
            None
        };
        let nega_ae = read("nega_ae.bin")?;
        let uo = if dir.join("manifest_uo.json").is_file() {
            Some(UoAssets::load(&dir, &nega_ae)?)
        } else {
            None
        };
        let has_icube = |n: &str| ["k", "idx", "w"].iter().all(|ext| m.files.contains_key(&format!("{n}.{ext}")));
        let s = &m.scalars;
        let c3d_i = match (&s.c3d_i, has_icube("c3d_i")) {
            (Some(sc), true) => Some(icube("c3d_i", sc)?),
            _ => None,
        };
        let out_i = match (&s.out_i, has_icube("out_i")) {
            (Some(sc), true) => Some(icube("out_i", sc)?),
            _ => None,
        };
        Ok(FdiaAssets {
            fuji: analysis::Fuji::new(&read("nega_ref.bin")?, &nega_ae)?,
            ht_tbl: read("ht_tbl.bin")?,
            mht: i64s("mht.i64")?,
            stdtone: [st[..1024].to_vec(), st[1024..2048].to_vec(), st[2048..].to_vec()],
            nega_k: arr(i64s("nega_k.i64")?, "nega_k.i64")?,
            nega_k_old,
            nega_gain: arr(f64s("nega_gain.f64")?, "nega_gain.f64")?,
            matrix_pakon: arr(f64s("matrix_pakon.f64")?, "matrix_pakon.f64")?,
            matrix_pakon_pc,
            c41_base: arr(f64s("c41_base.f64")?, "c41_base.f64")?,
            unit_ref_jacobian: arr(f64s("unit_ref_jacobian.f64")?, "unit_ref_jacobian.f64")?,
            c3d_f: fcube("c3d_f", &s.c3d_f)?,
            out_f: fcube("out_f", &s.out_f)?,
            c3d_i,
            out_i,
            sharp_static: read("sharp_static.bin")?,
            pconi_base,
            prescan_long: s.prescan_long,
            base_pct: s.base_pct,
            codes_per_d: s.codes_per_d,
            fdia_port: m.fdia_port,
            dir,
            uo,
        })
    }
}

static SHARED: OnceLock<Result<Arc<FdiaAssets>, String>> = OnceLock::new();

/// The bundle at `default_dir()`, loaded once per process.
pub fn shared() -> Result<Arc<FdiaAssets>, String> {
    SHARED.get_or_init(|| FdiaAssets::load(default_dir()).map(Arc::new)).clone()
}

/// Whether a bundle is present (cheap: only looks for the manifest; [`shared`] says whether it loads).
pub fn available() -> bool { default_dir().join("manifest.json").is_file() }

/// Tests: the default bundle loaded from a temp copy whose manifest leaves out `drop` (None without a bundle).
#[cfg(test)]
pub(crate) fn load_without(drop: &str) -> Option<FdiaAssets> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    if !available() { return None; }
    let src = default_dir();
    let tmp = std::env::temp_dir().join(format!("pakon_fdia_without_{}_{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let mut man: serde_json::Value = serde_json::from_slice(&std::fs::read(src.join("manifest.json")).unwrap()).unwrap();
    man["files"].as_object_mut().unwrap().remove(drop);
    std::fs::write(tmp.join("manifest.json"), serde_json::to_vec(&man).unwrap()).unwrap();
    for name in man["files"].as_object().unwrap().keys() { std::fs::copy(src.join(name), tmp.join(name)).unwrap(); }
    let a = FdiaAssets::load(&tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    Some(a.unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    fn make_temp(tag: &str) -> TempDir {
        let p = std::env::temp_dir().join(format!("pakon_fdia_assets_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }

    #[test]
    fn loads_uo_assets_and_selects_tbl() {
        if !available() || !default_dir().join("manifest_uo.json").is_file() { return; }
        let a = FdiaAssets::load(default_dir()).unwrap();
        assert!(!a.has_int_cubes(), "shipped bundle omits optional *_i cubes");
        let uo = a.uo.as_ref().expect("manifest_uo.json present -> uo Some");
        assert_eq!(uo.det_long, 375);
        assert_eq!(uo.base_long, 1500);
        assert_eq!(uo.conv_lut.len(), 4096);
        assert_eq!(uo.uo_data(12).tbl, uo.cls_data.tbl36054);
        assert_eq!(uo.uo_data(13).tbl, uo.cls_data.tbl);
        assert!(uo.faces().prog.is_some());
    }

    #[test]
    fn fuji_exposure_is_the_full_correction() {
        let Ok(a) = FdiaAssets::load(default_dir()) else { return };
        let fit = a.fit("pconi_base").unwrap();
        let op = fit.one_pass().unwrap();
        assert_eq!((op.s_dark, op.s_bright, op.beta), (1.0, 0.6, 0.0)); // the default: best of both 0.60
        let fuji = fit.fuji_exposure();
        let op = fuji.one_pass().unwrap();
        assert_eq!((op.s_dark, op.s_bright, op.beta), (1.0, 1.0, 0.0));
        assert_eq!(fuji.tag, "pconi_base_fuji");
        // only the exposure changes: the colour fit and the cap stay
        let same = |i: usize| i != 9 && i != 20;
        assert!(fit.x.iter().zip(&fuji.x).enumerate().all(|(i, (a, b))| !same(i) || a == b));
        assert_eq!(fit.cap, fuji.cap);
    }

    #[test]
    fn profile_inputs_missing_names_the_files() {
        // pakon-pc-oni with its fit but without the older NegaInput: unavailable, and the missing file is named
        let Some(a) = load_without("nega_k_old.i64") else { return };
        assert!(a.fit("pconi_base").is_ok());
        assert!(!a.has_profile(Profile::PakonPcOni));
        assert_eq!(a.profile_inputs_missing(Profile::PakonPcOni), vec!["nega_k_old.i64"]);
        let Some(b) = load_without("matrix_pakon_pc.f64") else { return };
        assert_eq!(b.profile_inputs_missing(Profile::PakonPcOni), vec!["matrix_pakon_pc.f64"]);
    }

    #[test]
    fn loads_base_only_without_manifest_uo() {
        if !available() { return; }
        let src = default_dir();
        let tmp = make_temp("base_only");
        let man: serde_json::Value = serde_json::from_slice(&std::fs::read(src.join("manifest.json")).unwrap()).unwrap();
        std::fs::copy(src.join("manifest.json"), tmp.0.join("manifest.json")).unwrap();
        for name in man["files"].as_object().unwrap().keys() {
            std::fs::copy(src.join(name), tmp.0.join(name)).unwrap();
        }
        let a = FdiaAssets::load(&tmp.0).unwrap();
        assert!(a.uo.is_none());
    }

    #[test]
    fn rejects_bad_uo_sha256() {
        if !available() || !default_dir().join("manifest_uo.json").is_file() { return; }
        let src = default_dir();
        let tmp = make_temp("bad_sha");
        for name in ["manifest.json", "manifest_uo.json"] {
            std::fs::copy(src.join(name), tmp.0.join(name)).unwrap();
        }
        let man: serde_json::Value = serde_json::from_slice(&std::fs::read(src.join("manifest.json")).unwrap()).unwrap();
        for name in man["files"].as_object().unwrap().keys() {
            std::fs::copy(src.join(name), tmp.0.join(name)).unwrap();
        }
        for name in UO_FILES {
            std::fs::copy(src.join(name), tmp.0.join(name)).unwrap();
        }
        let mut lut = std::fs::read(tmp.0.join("conv_lut.bin")).unwrap();
        lut[0] ^= 0xff;
        std::fs::write(tmp.0.join("conv_lut.bin"), lut).unwrap();
        let err = match FdiaAssets::load(&tmp.0) {
            Ok(_) => panic!("expected sha256 mismatch error"),
            Err(e) => e,
        };
        assert!(err.contains("sha256"), "unexpected error: {err}");
    }
}
