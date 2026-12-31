//! A scanned roll from raw to exported frames (port of `web/decode.py`):
//! `prescan` builds the ribbon, finds the frames and renders the preview
//! strip; `autoframe` reruns the OEM framing; `export_frames` crops, cleans,
//! balances, renders and writes each frame.
//!
//! The environment switches are the Python app's: PAKON_LINEWIDTH /
//! PAKON_IR_LANE, PAKON_FLAT, PAKON_EEPROM_DIR / PAKON_DATA, PAKON_OEM_SBA, PAKON_OEM_FLESH, PAKON_OEM_NRA, PAKON_OEM_FUGC, PAKON_OEM_CITRAS, PAKON_OEM_DRA, PAKON_OEM_CONTRAST,
//! PAKON_SBA_DMIN, PAKON_OEM_DICE, PAKON_OEM_IR_CROSSTALK, PAKON_EXPORT_THREADS, PAKON_ENGINE
//! ([`Env::from_env`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard};

use ndarray::{s, Array2, Array3, ArrayView2, ArrayView3, Axis};
use ndarray_npy::{ViewNpyExt, WriteNpyExt};
use pakon_image::ansel::dpi::read_dpi;
use pakon_image::ansel::sba::FrameBalance;
use pakon_image::ansel::{cna, contrast, dra, flesh, fugc, kcdfs, picture, sba, scp};
use pakon_image::colour::{self, Adjust, Balance, Matrix, Table, Tone, EXTRA};
use pakon_image::decode::Layout;
use pakon_image::film::{Film, ProdTable};
use pakon_image::flat::FlatJson;
use pakon_image::framing::{self, Format};
use pakon_image::output::{self, Picture16};
use pakon_image::{adjust, balance, dice, fallback, film, ice, ribbon, slide};
use pakon_proto::setup::{self, Model};
use serde::{Deserialize, Serialize};

pub mod engine;
pub mod strips;
use engine::Engine;
pub use strips::StripInfo;

/// `m`'s guard, also when a thread panicked holding it: the caches and key
/// sets it guards stay consistent (a panic leaves at most an entry missing),
/// so one failed render does not fail every later one.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Progress: (step, fraction 0..1).
pub type Progress<'a> = &'a (dyn Fn(&str, f64) + Sync);

/// Report `(step, pct)` rounded to 3 decimal places when a progress callback is present.
pub fn emit_progress(p: Option<Progress>, step: &str, pct: f64) {
    if let Some(p) = p {
        p(step, (pct * 1000.0).round_ties_even() / 1000.0);
    }
}

fn emit(p: Option<Progress>, step: &str, pct: f64) {
    emit_progress(p, step, pct);
}

/// One colour engine as the API lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineInfo {
    pub id: ColorEngine,
    pub name: String,
    pub about: String,
    /// The per-picture adjustments and sharpening render with it here (its
    /// profile is present and the unit's archive decodes, or it renders
    /// without one); else only the turn and flips.
    pub adjustable: bool,
}

/// The colour engines `film` can use, the default first: none for slide
/// film, which has its own path whichever is chosen.
pub fn engines(env: &Env, film: FilmKind) -> Vec<EngineInfo> {
    if film == FilmKind::Slide {
        return vec![];
    }
    ColorEngine::ALL
        .iter()
        .map(|&id| {
            let e = id.engine();
            EngineInfo { id, name: e.name().into(), about: e.about().into(), adjustable: env.adjustable(id) }
        })
        .collect()
}

/// Film kinds: colour negative, silver B&W, chromogenic B&W, slide (E-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FilmKind {
    #[default]
    C41,
    Bw,
    Bwc41,
    Slide,
}

impl FilmKind {
    pub fn grey(self) -> bool {
        matches!(self, FilmKind::Bw | FilmKind::Bwc41)
    }
}

/// Colour rendering engine: PSI 3.x (Kodak Ansel + PSI 3 rpd.pf), the same with
/// the Premium Color Path's tone stages, or PSI 2.4 (KCDFS SBA tuning + PSI 2.4
/// `PdenX1000_kpt1-gs1_3.pf`). The name the page sends; what each one does is in
/// `engine/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorEngine {
    #[default]
    Psi3,
    Psi3Premium,
    Psi24,
}

impl ColorEngine {
    /// Every engine, in the order the page lists them (the default first).
    pub const ALL: [ColorEngine; 3] = [ColorEngine::Psi3, ColorEngine::Psi3Premium, ColorEngine::Psi24];

    fn engine(self) -> &'static dyn Engine {
        match self {
            ColorEngine::Psi3 => &engine::Psi3 { premium: false },
            ColorEngine::Psi3Premium => &engine::Psi3 { premium: true },
            ColorEngine::Psi24 => &engine::Psi24,
        }
    }

    pub fn rpd_profile_name(self) -> &'static str {
        self.engine().rpd_profile()
    }

    pub fn rpd_table_bytes(self) -> &'static [u8] {
        self.engine().rpd_table()
    }
}

/// Export sharpening for the whole roll: the OEM's unsharp mask at 1, 2 and
/// 3 TLX clicks.
pub const SHARPEN_LEVELS: [(&str, i32); 4] = [("off", 0), ("low", 67), ("medium", 133), ("high", 200)];

/// The roll's sharpening (`off`, `low`, `medium`, `high`) in TLX units.
pub fn sharpen_amount(name: Option<&str>) -> i32 {
    SHARPEN_LEVELS.iter().find(|l| Some(l.0) == name).map_or(0, |l| l.1)
}

/// Merge a roll's sharpening `amount` (TLX units) into a frame's adjustments.
pub fn with_sharpen(adj: Option<Adjust>, amount: i32) -> Option<Adjust> {
    if amount == 0 {
        return adj;
    }
    Adjust { sharpness: amount, ..adj.unwrap_or_default() }.clean()
}

/// Target short-axis (frame height) of the preview.
const PREVIEW_H: f64 = 500.0;
/// Memory budget per frame being exported. Measured on 16 Base 16 frames, 4 at once: 1.5 GB in all with
/// Digital ICE, 1.4 GB without, the ribbon being paged in included.
const FRAME_RAM: f64 = 0.5 * (1u64 << 30) as f64;
/// The most frames exported at once by default: the image steps already use every core, so more would mostly
/// take memory.
const MOST_WORKERS: usize = 4;

/// Frames exported at once with `ram` bytes of physical memory and `cpus`
/// cores: as many as there are cores, while each frame's budget fits in
/// half the memory; at least 2, at most [`MOST_WORKERS`].
fn workers_for(ram: u64, cpus: usize) -> usize {
    let fit = (ram as f64 / 2.0 / FRAME_RAM).floor() as usize;
    fit.clamp(2, MOST_WORKERS).min(cpus.max(1))
}

/// Where things are and which optional stages run.
#[derive(Debug, Clone)]
pub struct Env {
    /// The repo (or app bundle) root: `oem/`, `profiles/`.
    pub repo: PathBuf,
    /// The work folder: ribbon cache, preview, exported frames.
    pub work_dir: PathBuf,
    /// The scanner's EEPROM archive.
    pub eeprom_dir: Option<PathBuf>,
    /// The colour matrices the roll's raw records ([`raw_matrices`]): used
    /// before the archive's.
    pub unit_matrices: Option<UnitMatrices>,
    /// `eeprom_dir` is another unit's, standing in for the roll's own
    /// ([`EepromChoice::stands_in`]): only its colour matrices are used, not
    /// its CCD flat field.
    pub stand_in: bool,
    /// The scanner model the roll records (or implies from its scan duties, [`raw_model`]): selects
    /// the F-135 vs F-135+ colour-only fallback NegMatrix when no archive or embedded matrix is present.
    pub scan_model: Option<Model>,
    pub layout: Option<Layout>,
    pub no_flat: bool,
    pub sba: bool,
    pub sba_dmin: bool,
    /// The OEM SCP stage before the scene balance (PSI 3; on, `PAKON_OEM_SCP=0` turns it off).
    pub scp: bool,
    /// PSI 2.4's EBP stages on PSI 3's finished render (`PAKON_PSI3_EBP=1`).
    pub psi3_ebp: bool,
    /// The EBP Noise Filter in PSI 2.4's render (on, `PAKON_EBP_NOISE=0` turns it off).
    pub ebp_noise: bool,
    /// The OEM CNA tone scale after the scene balance (PSI 3 Premium Color Path only; `PAKON_OEM_CNA=1`).
    pub cna: bool,
    /// The CNA tone scale through PSI 3's Citras stage, as Premium Color Path renders it (on, `PAKON_OEM_CITRAS=0`
    /// applies it to each pixel instead).
    pub citras: bool,
    /// High-aggressiveness frames through PFD, as Premium Color Path exports them (on, `PAKON_OEM_PFD=0`
    /// takes Citras instead).
    pub pfd: bool,
    /// DRA after CNA, refining its tone scale as Premium Color Path does (on, `PAKON_OEM_DRA=0` turns it off).
    pub dra: bool,
    /// ContrastAdjust's slope limits after DRA, as Premium Color Path does (on, `PAKON_OEM_CONTRAST=0` turns it off).
    pub contrast_adjust: bool,
    /// The OEM FUGC curve after the scene balance, darkening the thin end of the negative (PSI 3; on,
    /// `PAKON_OEM_FUGC=0` turns it off).
    pub fugc: bool,
    /// The OEM lens falloff after the scene balance (PSI 3; on, `PAKON_OEM_FALLOFF=0` turns it off).
    pub falloff: bool,
    /// The OEM flesh (skin) exposure correction added to the scene balance (PSI 3; on,
    /// `PAKON_OEM_FLESH=0` turns it off).
    pub flesh: bool,
    /// The OEM NRA noise reduction on the RPD picture (PSI 3; on, `PAKON_OEM_NRA=0` turns it off).
    pub nra: bool,
    /// The OEM's Digital ICE where the scan has infrared (on, `PAKON_OEM_DICE=0` takes our own dust removal).
    pub dice: bool,
    /// The OEM's red-to-infrared correction before Digital ICE, for colour negatives scanned on the base F-135
    /// ([`red_in_ir`]; on, `PAKON_OEM_IR_CROSSTALK=0` turns it off).
    pub ir_crosstalk: bool,
    pub export_threads: Option<usize>,
    /// Low-memory mode: keeps RAM usage low on lower-spec machines (2 frames exported at once
    /// and 1 cached Adjust RPD field instead of scaling with total RAM).
    pub low_memory: bool,
    /// Without an EEPROM archive, every engine takes the generic PSI 2.4 negative matrix (other scanners'
    /// files and camera photos of film; off: only the engines that have a generic matrix render without one).
    pub generic_matrix: bool,
    /// A registered colour engine for colour negatives ([`engine::register`]), by id.
    pub engine: Option<String>,
}

/// `oem/ansel/falloff/`: the 35 mm colour-negative file of a camera that is not single-use (Ansel
/// picks `-YES` only for a camera ID in 800000000..998999999, which a scan never has).
pub fn falloff_dpi(repo: &Path) -> PathBuf {
    repo.join("oem/ansel/falloff/falloff-srcType-SUC-NEGATIVE_35-NO.dpi")
}

/// The OEM lens falloff (PSI 3), unless `PAKON_OEM_FALLOFF=0` or its file is missing.
pub(crate) fn lens_falloff(env: &Env) -> Option<colour::Falloff> {
    if !env.falloff {
        return None;
    }
    let p = falloff_dpi(&env.repo);
    let read = || -> Result<colour::Falloff, String> {
        let d = read_dpi(&p)?;
        let get = |k: &str| -> Result<f32, String> {
            d.get(k).and_then(|v| v.first()).ok_or(format!("{k} missing"))?.parse::<f32>().map_err(|e| format!("{k}: {e}"))
        };
        Ok(colour::Falloff { scale: get("scale")?, max: get("max")?, stops: get("stops")?, levels: [get("exposure_min")?, get("exposure_max")?] })
    };
    match read() {
        Ok(f) => Some(f),
        Err(e) => {
            static WARN: std::sync::Once = std::sync::Once::new();
            WARN.call_once(|| eprintln!("WARNING: OEM lens falloff off ({}: {e})", p.display()));
            None
        }
    }
}

/// The OEM FUGC stage (PSI 3), unless `PAKON_OEM_FUGC=0` or its files are missing.
pub(crate) fn film_curve(env: &Env) -> Option<fugc::Fugc> {
    if !env.fugc {
        return None;
    }
    match fugc::Fugc::read(&fugc::fugc_dir(&env.repo)) {
        Ok(f) => Some(f),
        Err(e) => {
            static WARN: std::sync::Once = std::sync::Once::new();
            WARN.call_once(|| eprintln!("WARNING: OEM FUGC off ({e})"));
            None
        }
    }
}

/// The OEM NRA noise reduction (PSI 3) for film of speed `iso` (0: not known), unless `PAKON_OEM_NRA=0` or its
/// noise table is missing.
pub(crate) fn noise_reduction(env: &Env, iso: u32) -> Option<pakon_image::nra::Nra> {
    if !env.nra {
        return None;
    }
    match pakon_image::nra::Nra::load(&env.repo.join("oem/ansel"), iso) {
        Ok(n) => Some(n),
        Err(e) => {
            static WARN: std::sync::Once = std::sync::Once::new();
            WARN.call_once(|| eprintln!("WARNING: OEM NRA off ({e})"));
            None
        }
    }
}

/// `/tmp/pakon_web` (the user's temp folder on Windows).
pub fn default_work_dir() -> PathBuf {
    if cfg!(windows) { std::env::temp_dir() } else { PathBuf::from("/tmp") }.join("pakon_web")
}

/// The EEPROM archive root: `$PAKON_DATA/eeprom`, else `<repo>/backups/eeprom`.
pub fn eeprom_root(repo: &Path) -> PathBuf {
    match std::env::var_os("PAKON_DATA").filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d).join("eeprom"),
        None => repo.join("backups").join("eeprom"),
    }
}

fn report(d: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(d.join("report.json")).ok()?).ok()
}

/// Decodable archives under `root`, newest first (`eeprom.archives`).
pub fn archives(root: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(root) else { return vec![] };
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|d| {
            d.is_dir()
                && !d.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))
                && d.join("eeprom_0x52_sectionA_primary.bin").exists()
                && report(d).and_then(|r| r.get("decodable").and_then(|v| v.as_bool())).unwrap_or(true)
        })
        .map(|d| (d.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), d))
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found.into_iter().map(|(_, d)| d).collect()
}

/// The serial an archive's report.json records.
pub fn archive_serial(d: &Path) -> Option<u64> {
    report(d)?.get("decoded")?.get("serial")?.as_u64()
}

/// The scanner serial a raw records: the `"serial"` of its sidecar's `flat`
/// section (or an older `<raw>.flat.json`), which open-pakon's scans write.
/// None for PakonScan `.raw`, TLX and TIFF scans, which record none.
pub fn raw_serial(raw: &Path) -> Option<u64> {
    let v = pakon_sidecar::get(raw, pakon_sidecar::Section::Flat)?;
    v.get("serial")?.as_u64().filter(|s| *s != 0)
}

/// The scanner model a raw records (or implies from its scan duties), from its
/// sidecar's `flat` section. None for imports without flat-field metadata.
pub fn raw_model(raw: &Path) -> Option<Model> {
    let v = pakon_sidecar::get(raw, pakon_sidecar::Section::Flat)?;
    if let Some(name) = v.get("model").and_then(|x| x.as_str()) {
        return [Model::F135, Model::F135Plus].into_iter().find(|m| m.name() == name);
    }
    let flat = FlatJson {
        line_px: 0,
        px0: 0,
        black_px: 0,
        dark: Vec::new(),
        bright: Vec::new(),
        dark_shift: None,
        film: None,
        duties: v.get("duties").and_then(|x| serde_json::from_value(x.clone()).ok()),
        scan_duties: v.get("scan_duties").and_then(|x| serde_json::from_value(x.clone()).ok()),
        row_samples: None,
        ir_lane: v.get("ir_lane").and_then(|x| x.as_bool()),
        base: v.get("base").and_then(|x| x.as_u64()).map(|b| b as u32),
        model: None,
    };
    scanned_on(&flat)
}

/// A unit's colour matrices (EEPROM section A): what a roll's colour depends on in its archive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UnitMatrices {
    pub neg: colour::Matrix,
    pub pos: colour::Matrix,
}

/// The colour matrices a raw records: `neg_matrix` and `pos_matrix` in its
/// sidecar's `flat` section, which open-pakon's scans write from the unit's
/// EEPROM. None for older scans and imports, or when either is not 3 x 10
/// finite numbers.
pub fn raw_matrices(raw: &Path) -> Option<UnitMatrices> {
    let v = pakon_sidecar::get(raw, pakon_sidecar::Section::Flat)?;
    let m = |k: &str| -> Option<colour::Matrix> {
        let m: colour::Matrix = serde_json::from_value(v.get(k)?.clone()).ok()?;
        m.iter().flatten().all(|x| x.is_finite()).then_some(m)
    };
    Some(UnitMatrices { neg: m("neg_matrix")?, pos: m("pos_matrix")? })
}

/// Why a roll has the EEPROM archive it has ([`choose_eeprom_dir`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EepromWhy {
    /// `PAKON_EEPROM_DIR`, the manual override.
    Override,
    /// The serial the raw records.
    Raw(u64),
    /// The raw records no serial: the connected scanner's.
    Connected(u64),
    /// The raw records no serial and no scanner is connected: the only unit
    /// with archives here (its serial, None when the archive records none).
    OnlyUnit(Option<u64>),
    /// The raw's unit has no archive here: another unit's stands in (the
    /// connected scanner's, else the newest), which measured closer to the
    /// unit's own colour than no matrix.
    Missing(u64),
    /// No serial known, no scanner connected and several units' archives:
    /// the newest stands in.
    Unknown,
    /// No archive at all.
    None,
}

/// An EEPROM archive for a roll and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EepromChoice {
    pub dir: Option<PathBuf>,
    pub why: EepromWhy,
}

impl EepromChoice {
    /// One line for the log and UI tooltip, e.g. `Using calibration for scanner #1234 (F135PLUS-1234-…)`.
    pub fn describe(&self) -> String {
        let name = self.dir.as_ref().map(|d| d.file_name().unwrap_or(d.as_os_str()).to_string_lossy().into_owned());
        let stand_in_label = || match (self.dir.as_deref(), name.as_deref()) {
            (Some(d), Some(n)) => match archive_serial(d) {
                Some(t) => Some(format!("#{t} ({n})")),
                None => Some(n.to_string()),
            },
            _ => None,
        };
        match &self.why {
            EepromWhy::Override => match name {
                Some(n) => format!("Using {n} (from PAKON_EEPROM_DIR)."),
                None => "PAKON_EEPROM_DIR is set, but that folder was not found.".to_string(),
            },
            EepromWhy::Raw(s) => format!("Using calibration for scanner #{s} ({}).", name.as_deref().unwrap_or("none")),
            EepromWhy::Connected(s) => format!("Using connected scanner #{s} ({}) — scan didn't record a serial.", name.as_deref().unwrap_or("none")),
            EepromWhy::OnlyUnit(Some(s)) => format!("Using scanner #{s} ({}), the only saved calibration — scan didn't record a serial.", name.as_deref().unwrap_or("none")),
            EepromWhy::OnlyUnit(None) => format!("Using {}, the only saved calibration — scan didn't record a serial.", name.as_deref().unwrap_or("none")),
            EepromWhy::Missing(s) => match stand_in_label() {
                Some(other) => format!("No saved calibration for scanner #{s} — using {other} instead."),
                None => format!("No saved calibration for scanner #{s}, and no other scanner is saved here."),
            },
            EepromWhy::Unknown => match stand_in_label() {
                Some(other) => format!("No scanner serial in this scan, and multiple scanners are saved here — using {other}."),
                None => "No scanner serial in this scan, and no scanner calibration is saved here.".to_string(),
            },
            EepromWhy::None => "No scanner calibration saved here.".to_string(),
        }
    }

    /// The roll's own unit's archive was not found, or no archive is saved, or the unit is not
    /// known: it renders with another unit's or a default colour matrix.
    pub fn is_missing(&self) -> bool {
        matches!(self.why, EepromWhy::Missing(_) | EepromWhy::Unknown | EepromWhy::None)
    }

    /// The scanner serial whose calibration is missing, when the scan recorded one.
    pub fn missing_serial(&self) -> Option<u64> {
        match self.why {
            EepromWhy::Missing(s) => Some(s),
            _ => None,
        }
    }

    /// The archive is known to be another unit's than the roll's
    /// ([`EepromWhy::Missing`] with a stand-in).
    pub fn stands_in(&self) -> bool {
        matches!(self.why, EepromWhy::Missing(_)) && self.dir.is_some()
    }
}

/// The EEPROM archive for a roll: `override_dir` (PAKON_EEPROM_DIR) wins;
/// else the newest archive under `root` for the raw's serial; a raw with no
/// serial takes the connected scanner's, else the only unit's with archives
/// here. When the roll's own unit has no archive here, or is not known,
/// another unit's stands in: the connected scanner's, else the newest
/// (another unit's matrix measured closer than none, see docs/EEPROM.md).
pub fn choose_eeprom_in(override_dir: Option<PathBuf>, root: &Path, raw_serial: Option<u64>, connected_serial: Option<u64>) -> EepromChoice {
    if let Some(p) = override_dir {
        return EepromChoice { dir: p.is_dir().then_some(p), why: EepromWhy::Override };
    }
    let found = archives(root);
    let newest = |s: u64| found.iter().find(|d| archive_serial(d) == Some(s)).cloned();
    if let Some(s) = raw_serial {
        return match newest(s) {
            Some(d) => EepromChoice { dir: Some(d), why: EepromWhy::Raw(s) },
            None => EepromChoice { dir: find_eeprom_dir_in(root, connected_serial), why: EepromWhy::Missing(s) },
        };
    }
    if let Some((c, d)) = connected_serial.and_then(|c| newest(c).map(|d| (c, d))) {
        return EepromChoice { dir: Some(d), why: EepromWhy::Connected(c) };
    }
    let Some(first) = found.first() else { return EepromChoice { dir: None, why: EepromWhy::None } };
    match archive_serial(first) {
        Some(s) if found.iter().all(|d| archive_serial(d) == Some(s)) => EepromChoice { dir: Some(first.clone()), why: EepromWhy::OnlyUnit(Some(s)) },
        // one archive that records no serial (copied in by hand): still the only one
        None if found.len() == 1 => EepromChoice { dir: Some(first.clone()), why: EepromWhy::OnlyUnit(None) },
        _ => EepromChoice { dir: Some(first.clone()), why: EepromWhy::Unknown },
    }
}

fn eeprom_override() -> Option<PathBuf> {
    std::env::var_os("PAKON_EEPROM_DIR").filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// [`choose_eeprom_in`] with PAKON_EEPROM_DIR and [`eeprom_root`].
pub fn choose_eeprom_dir(repo: &Path, raw_serial: Option<u64>, connected_serial: Option<u64>) -> EepromChoice {
    choose_eeprom_in(eeprom_override(), &eeprom_root(repo), raw_serial, connected_serial)
}

/// The scanner's EEPROM archive (`find_eeprom_dir`), for scanning and when
/// no roll is open: PAKON_EEPROM_DIR; else the newest archive for the
/// connected scanner's serial; else the newest.
pub fn find_eeprom_dir(repo: &Path, connected_serial: Option<u64>) -> Option<PathBuf> {
    if let Some(p) = eeprom_override() {
        return p.is_dir().then_some(p);
    }
    find_eeprom_dir_in(&eeprom_root(repo), connected_serial)
}

fn find_eeprom_dir_in(root: &Path, connected_serial: Option<u64>) -> Option<PathBuf> {
    let found = archives(root);
    if let Some(d) = connected_serial.and_then(|s| found.iter().find(|d| archive_serial(d) == Some(s))) {
        return Some(d.clone());
    }
    found.into_iter().next()
}

impl Env {
    /// The Python app's configuration from the environment.
    pub fn from_env(repo: &Path, connected_serial: Option<u64>) -> Env {
        Self::from_env_with_eeprom(repo, find_eeprom_dir(repo, connected_serial))
    }

    /// Like [`Self::from_env`], reusing a caller-supplied (e.g. cached) `eeprom_dir`.
    pub fn from_env_with_eeprom(repo: &Path, eeprom_dir: Option<PathBuf>) -> Env {
        let var = |k: &str| std::env::var(k).ok();
        let layout = var("PAKON_LINEWIDTH").and_then(|v| v.parse::<usize>().ok()).map(|lw| Layout {
            row_samples: lw,
            ir_lane: match var("PAKON_IR_LANE") {
                Some(v) => v != "0",
                None => lw == 8000,
            },
        });
        Env {
            repo: repo.to_path_buf(),
            work_dir: default_work_dir(),
            eeprom_dir,
            unit_matrices: None,
            stand_in: false,
            scan_model: None,
            layout,
            no_flat: var("PAKON_FLAT").as_deref() == Some("0"),
            sba: var("PAKON_OEM_SBA").as_deref() != Some("0"),
            sba_dmin: var("PAKON_SBA_DMIN").as_deref() != Some("0"),
            scp: var("PAKON_OEM_SCP").as_deref() != Some("0"),
            psi3_ebp: var("PAKON_PSI3_EBP").as_deref() == Some("1"),
            ebp_noise: var("PAKON_EBP_NOISE").as_deref() != Some("0"),
            cna: var("PAKON_OEM_CNA").as_deref() == Some("1"),
            citras: var("PAKON_OEM_CITRAS").as_deref() != Some("0"),
            pfd: var("PAKON_OEM_PFD").as_deref() != Some("0"),
            dra: var("PAKON_OEM_DRA").as_deref() != Some("0"),
            contrast_adjust: var("PAKON_OEM_CONTRAST").as_deref() != Some("0"),
            fugc: var("PAKON_OEM_FUGC").as_deref() != Some("0"),
            falloff: var("PAKON_OEM_FALLOFF").as_deref() != Some("0"),
            flesh: var("PAKON_OEM_FLESH").as_deref() != Some("0"),
            nra: var("PAKON_OEM_NRA").as_deref() != Some("0"),
            dice: var("PAKON_OEM_DICE").as_deref() != Some("0"),
            ir_crosstalk: var("PAKON_OEM_IR_CROSSTALK").as_deref() != Some("0"),
            export_threads: var("PAKON_EXPORT_THREADS").and_then(|v| v.parse().ok()).filter(|&n| n > 0),
            low_memory: var("PAKON_LOW_MEMORY").as_deref() == Some("1"),
            generic_matrix: false,
            engine: var("PAKON_ENGINE").filter(|v| !v.is_empty()),
        }
    }

    pub fn ribbon_path(&self) -> PathBuf {
        self.work_dir.join("ribbon.npy")
    }
    pub fn ir_ribbon_path(&self) -> PathBuf {
        self.work_dir.join("ir_ribbon.npy")
    }
    pub fn ir_noise_path(&self) -> PathBuf {
        self.work_dir.join("ir_noise.npy")
    }
    pub fn preview_path(&self) -> PathBuf {
        self.work_dir.join("preview.jpg")
    }
    fn profiles(&self) -> PathBuf {
        self.repo.join("profiles")
    }
    pub fn rpd_profile(&self) -> PathBuf {
        self.profiles().join("rpd.pf")
    }

    /// The OEM scene balance can run: on, and its parameters exist.
    pub fn sba_on(&self) -> bool {
        self.sba && sba::sba_dir(&self.repo).is_dir()
    }

    /// PSI 2.4 KCDFS scene balance can run: SBA on, and its parameters (`oem/psi24/KCDFS`) exist.
    pub fn kcdfs_on(&self) -> bool {
        self.sba && kcdfs::kcdfs_dir(&self.repo).is_dir()
    }

    /// (NegMatrix, LUT, rpd.pf table) for the OEM colour path, or None
    /// without an EEPROM archive or rpd profile (`_oem_path`).
    pub fn oem_path(&self) -> Option<Oem> {
        self.oem_path_for(ColorEngine::Psi3)
    }

    /// Like [`oem_path`](Self::oem_path), selecting the RPD profile and table
    /// for `engine`. When no EEPROM archive is present, an engine with a
    /// generic matrix (PSI 2.4: `_ClientColNegMat.txt`) uses it, so offline
    /// `.raw` rolls still render; the others have no OEM path.
    /// The unit's EEPROM archive decoded: None without one, `Err(dir)` when
    /// it does not decode.
    fn eeprom(&self) -> Option<Result<pakon_proto::eeprom::Eeprom, String>> {
        let dir = self.eeprom_dir.as_ref()?;
        let copies = pakon_proto::eeprom::load_dir(dir);
        let e = pakon_proto::eeprom::decode(pakon_proto::eeprom::as_refs(&copies));
        Some(if e.decodable { Ok(e) } else { Err(dir.display().to_string()) })
    }

    /// The roll's colour matrices: the raw's own ([`Env::unit_matrices`]),
    /// else its archive's; None without either, `Err(dir)` when the archive
    /// does not decode.
    fn matrices(&self) -> Option<Result<UnitMatrices, String>> {
        if let Some(m) = self.unit_matrices {
            return Some(Ok(m));
        }
        self.eeprom().map(|e| e.map(|e| UnitMatrices { neg: e.neg_matrix, pos: e.pos_matrix }))
    }

    /// Colour-only fallback NegMatrix when neither the scan's sidecar nor any EEPROM archive
    /// supplies one (never used for hardware scanning). Picks F-135 vs F-135+ when the scan's
    /// model is known, else F-135+.
    pub fn default_neg_matrix(&self) -> colour::Matrix {
        match self.scan_model {
            Some(Model::F135) => colour::f135_neg_matrix_default(),
            Some(Model::F135Plus) | None => colour::f135plus_neg_matrix_default(),
        }
    }

    /// The NegMatrix to pass to a registered colour engine (`EngineCtx::neg_matrix`): the scan's
    /// recorded matrix, else (only when no EEPROM archive is present and the scan is known to be
    /// from a base F-135) the F-135 fallback matrix; F-135+ / unknown leaves it `None` so engines
    /// like Frontier use their own fitted reference matrix.
    fn ext_neg_matrix(&self) -> Option<colour::Matrix> {
        self.unit_matrices
            .map(|u| u.neg)
            .or_else(|| (self.eeprom_dir.is_none() && self.scan_model == Some(Model::F135)).then(colour::f135_neg_matrix_default))
    }

    pub fn oem_path_for(&self, engine: ColorEngine) -> Option<Oem> {
        let engine = engine.engine();
        if !self.profiles().join(engine.rpd_profile()).is_file() {
            return None;
        }
        let negmat = match self.matrices() {
            Some(m) => m.ok()?.neg,
            None if self.generic_matrix => colour::psi24_neg_matrix_default(),
            None => {
                let m = engine.generic_neg_matrix(self)?;
                static WARN: std::sync::Once = std::sync::Once::new();
                WARN.call_once(|| eprintln!("WARNING: no scanner calibration archive found: using default Pakon colour matrix; colours will differ slightly from your unit's own"));
                m
            }
        };
        Some(Oem { negmat, lut: colour::c41_lut(), table: Table::from_u8(52, engine.rpd_table()).ok()?, cmm: engine.rpd_cmm() })
    }

    /// Whether [`oem_path_for`](Self::oem_path_for) gives `engine` a colour
    /// path, without its no-archive warning.
    pub fn adjustable(&self, engine: ColorEngine) -> bool {
        let engine = engine.engine();
        self.profiles().join(engine.rpd_profile()).is_file()
            && match self.matrices() {
                Some(m) => m.is_ok(),
                None => self.generic_matrix || engine.generic_neg_matrix(self).is_some(),
            }
    }

    /// The slide path: the unit's PosMatrix when its archive decodes, else
    /// the factory one (`_slide_path`).
    pub fn slide_path(&self) -> Result<slide::SlidePath, String> {
        let posmat = match self.matrices() {
            None => colour::pos_matrix_default(),
            Some(m) => m.map_err(|dir| format!("no usable positive_matrix in {dir}"))?.pos,
        };
        slide::SlidePath::load(posmat, &self.profiles())
    }

    /// Frames exported at once: at most [`MOST_WORKERS`], as many as fit in half
    /// the physical memory ([`workers_for`]), and 2 with [`Self::low_memory`];
    /// PAKON_EXPORT_THREADS overrides it, up to one per core.
    pub fn export_workers(&self) -> usize {
        if let Some(n) = self.export_threads {
            return n;
        }
        if self.low_memory {
            return 2;
        }
        match total_ram() {
            None => 2,
            Some(ram) => workers_for(ram, std::thread::available_parallelism().map_or(2, |n| n.get())),
        }
    }

    /// Delete the exported frames, or with `everything` the whole work
    /// folder (`clear_work`).
    pub fn clear_work(&self, everything: bool) {
        let Ok(rd) = std::fs::read_dir(&self.work_dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let frame_file = name.starts_with("frame_")
                || name.starts_with("thumb_")
                || name == "contact_sheet.jpg"
                || (name.starts_with("export_") && name.ends_with(".zip"));
            if p.is_file() && (everything || frame_file) {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}

/// Physical memory in bytes.
pub fn total_ram() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn sysctlbyname(name: *const std::ffi::c_char, old: *mut std::ffi::c_void, oldlen: *mut usize, new: *mut std::ffi::c_void, newlen: usize) -> i32;
        }
        let (mut v, mut len) = (0u64, std::mem::size_of::<u64>());
        // SAFETY: a NUL-terminated name, and a u64 with its size for the answer.
        let r = unsafe { sysctlbyname(c"hw.memsize".as_ptr(), (&mut v as *mut u64).cast(), &mut len, std::ptr::null_mut(), 0) };
        (r == 0 && v > 0).then_some(v)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mi = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb: u64 = mi.lines().find(|l| l.starts_with("MemTotal:"))?.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: a zeroed MEMORYSTATUSEX with its length set, as the call asks.
        let mut s: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        s.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        (unsafe { GlobalMemoryStatusEx(&mut s) } != 0 && s.ullTotalPhys > 0).then_some(s.ullTotalPhys)
    }
    #[cfg(not(any(unix, windows)))]
    None
}

/// The OEM colour-negative path's inputs.
pub struct Oem {
    pub negmat: Matrix,
    pub lut: Vec<f32>,
    pub table: Table,
    /// Kodak's exact 31³ CMM (used on neutral PSI 3 renders when present; `None` falls back to `table`).
    pub cmm: Option<&'static pakon_image::cmm::Cmm31>,
}

/// What `prescan` returns (the JSON the web app keeps).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Meta {
    pub ribbon: String,
    pub base: [f64; 3],
    pub rpd_balance: Option<[[f64; 3]; 2]>,
    pub rows: usize,
    pub cols: usize,
    pub pitch: usize,
    pub frame_w: usize,
    pub box_w: HashMap<String, usize>,
    pub format: Format,
    pub centres: Vec<i64>,
    pub preview_w: usize,
    pub preview_h: usize,
    pub scale: f64,
    pub film: FilmKind,
    pub flare: Option<[f64; 3]>,
    pub ice: bool,
    pub sba_dpi: Option<String>,
    pub scene_dmin: Option<[i64; 3]>,
    /// Strip mode: the strips on the ribbon, in film order (empty for a
    /// full roll).
    #[serde(default)]
    pub strips: Vec<StripInfo>,
    /// The strips were put in film order from their DX codes.
    #[serde(default)]
    pub dx_order: bool,
    /// The row where the first picture found starts (None: none found).
    /// Frames hides the unexposed film before it.
    #[serde(default)]
    pub first_frame: Option<usize>,
    /// The clear leader's film base (`picture::film_base`, ribbon samples; negatives only), for engines that take the
    /// roll's base from the leader. None: no clear leader before the first frame, or a slide.
    #[serde(default)]
    pub leader: Option<[f64; 3]>,
    /// RGB scan-to-calibration LED duty ratio (`scan_duties / cal_duties`) from the raw's flat field, for open-gate
    /// film-base calibration on live C-41 scans. None: TLX import, slide, or duties absent.
    #[serde(default)]
    pub duty_ratio: Option<[f64; 3]>,
    /// Leader dropped: from the ribbon older builds made of this raw, for
    /// the boxes saved on it.
    #[serde(skip)]
    pub moved: Option<strips::RowMap>,
    /// The per-picture adjustments and sharpening render with the default
    /// engine or the slide path. The fallback (no EEPROM archive or rpd.pf)
    /// has none, only the turn and flips.
    #[serde(default)]
    pub adjustable: bool,
    /// The colour engines this roll can use ([`engines`]); none for slide.
    #[serde(default)]
    pub engines: Vec<EngineInfo>,
}

/// Whether `flat` leaves the open gate at 64300, as [`picture::strip_film_base`] expects: false when no
/// flat field ran (replayed OEM scans, ~48900) or for a slide scan processed as negative (gain scaled down,
/// ~49700), whose open gate would sit below `BARE_LIGHT` and be taken for film.
fn gate_at_full_scale(flat: Option<&FlatJson>) -> bool {
    flat.is_some_and(|f| f.film.as_deref() != Some("slide"))
}

/// The SBA parameter file for the raw's DX code, and the film base in RPD: that of the first strip long
/// enough to measure (the OEM measures and balances each strip on its own), or None when `measure_dmin` is
/// false (open gate not at 64300).
fn sba_inputs(
    env: &Env,
    raw: &Path,
    rgb: ArrayView3<u16>,
    strips: &[StripInfo],
    fmt: Format,
    oem: Option<&Oem>,
    measure_dmin: bool,
) -> (Option<String>, Option<[i64; 3]>) {
    let dir = sba::sba_dir(&env.repo);
    let code = film::code_for_raw(raw);
    let dpi = sba::dpi_for(&dir, code.map(|c| c.0), code.map(|c| c.1), sba::SOURCE_NEGATIVE_35).ok();
    let dmin = oem.filter(|_| env.sba_dmin && measure_dmin).and_then(|oem| {
        let (_, _, pitch) = framing::geometry(rgb.len_of(Axis(1)), fmt);
        let base = if strips.is_empty() {
            picture::strip_film_base(rgb, pitch)
        } else {
            strips.iter().find_map(|s| picture::strip_film_base(rgb.slice(s![s.start..s.end, .., ..]), pitch))
        };
        base.map(|b| picture::film_base_rpd(b, &oem.negmat, &oem.lut))
    });
    (dpi, dmin)
}

/// The OEM scene balance of a set of frames: the per-frame RPD shifts, the roll's SCP LUTs and the
/// per-frame CNA tone scales, when those stages ran.
pub(crate) struct OemBalance {
    /// With the skin's part in.
    pub shifts: Vec<[f32; 3]>,
    /// Each frame's film base and exposure level, for FUGC and the lens falloff.
    pub frames: Vec<FrameBalance>,
    pub scp: Option<scp::ScpLuts>,
    pub tones: Option<Vec<Box<[f32; 4096]>>>,
    /// Per-frame AutoTone aggressiveness (1 low, 2 high) with the tones.
    pub aggr: Option<Vec<u8>>,
}

/// Compute analysis images for `crops` and optional `roll` in parallel, deduplicating identical
/// ribbon slices (e.g. full-roll previews/exports where `roll` equals `crops`). When `roll` is
/// element-for-element identical to `crops`, returns `None` for `roll` so OEM balancers take their
/// fast self-roll path without redundant `pass1`/`step1` passes.
pub(crate) fn analysis_images_dedup<'a, 'b>(
    crops: &[ArrayView3<'a, u16>],
    roll: Option<&[ArrayView3<'b, u16>]>,
    make: impl Fn(ArrayView3<'_, u16>) -> Array3<i16> + Sync + Send,
) -> (Vec<Array3<i16>>, Option<Vec<Array3<i16>>>) {
    use rayon::prelude::*;
    type Key = (usize, (usize, usize, usize), [isize; 3]);
    fn key_of(v: &ArrayView3<'_, u16>) -> Key {
        let s = v.strides();
        (v.as_ptr() as usize, v.dim(), [s[0], s[1], s[2]])
    }
    enum Src<'a, 'b> {
        Crop(ArrayView3<'a, u16>),
        Roll(ArrayView3<'b, u16>),
    }
    let same_roll = roll.is_some_and(|r| r.len() == crops.len() && r.iter().zip(crops).all(|(a, b)| key_of(a) == key_of(b)));
    let mut index_of: HashMap<Key, usize> = HashMap::with_capacity(crops.len());
    let mut unique: Vec<Src<'a, 'b>> = Vec::with_capacity(crops.len());
    let crop_idx: Vec<usize> = crops
        .iter()
        .map(|&c| {
            let k = key_of(&c);
            *index_of.entry(k).or_insert_with(|| {
                let idx = unique.len();
                unique.push(Src::Crop(c));
                idx
            })
        })
        .collect();
    let roll_idx: Option<Vec<usize>> = if same_roll {
        None
    } else {
        roll.map(|r| {
            r.iter()
                .map(|&c| {
                    let k = key_of(&c);
                    *index_of.entry(k).or_insert_with(|| {
                        let idx = unique.len();
                        unique.push(Src::Roll(c));
                        idx
                    })
                })
                .collect()
        })
    };
    let computed: Vec<Array3<i16>> = unique
        .into_par_iter()
        .map(|s| match s {
            Src::Crop(v) => make(v),
            Src::Roll(v) => make(v),
        })
        .collect();
    if let Some(r_idx) = roll_idx {
        let crop_imgs = crop_idx.into_iter().map(|i| computed[i].clone()).collect();
        let roll_imgs = r_idx.into_iter().map(|i| computed[i].clone()).collect();
        (crop_imgs, Some(roll_imgs))
    } else if crop_idx.len() == computed.len() && crop_idx.iter().enumerate().all(|(i, &k)| i == k) {
        (computed, None)
    } else {
        (crop_idx.into_iter().map(|i| computed[i].clone()).collect(), None)
    }
}

/// A frame's scene-balance shifts as the analyses take them.
fn whole(shifts: &[f32; 3]) -> [i16; 3] {
    shifts.map(|v| v.round() as i16)
}

/// Flesh: one exposure shift per frame from its skin, to add to the balance (PSI 3's
/// analyzePostBalance adds it to the SBA shifts before anything reads them).
fn flesh_shifts(env: &Env, mapped_imgs: &[Array3<i16>], shifts: &[[f32; 3]], frames: &[FrameBalance]) -> Result<Vec<[i16; 3]>, String> {
    use rayon::prelude::*;
    let f = flesh::Flesh::read(&flesh::flesh_dir(&env.repo))?;
    let out: Vec<[i16; 3]> =
        mapped_imgs.par_iter().zip(shifts).zip(frames).map(|((img, s), b)| Ok(f.analyze(img.view(), whole(s), b.exposure)?.shift)).collect::<Result<_, String>>()?;
    let found: Vec<String> = out.iter().enumerate().filter(|(_, s)| **s != [0; 3]).map(|(i, s)| format!("{}: {}", i + 1, s[1])).collect();
    eprintln!("OEM flesh: {} of {} frames shifted ({})", found.len(), mapped_imgs.len(), found.join(", "));
    Ok(out)
}

/// AutoTone (analyzeAutoTone's order): CNA's tone scale per frame, refined by DRA from CNA's own
/// histograms, then held by ContrastAdjust to the aggressiveness level's slope limits. Returns the
/// tone scales and each frame's aggressiveness (1 low, 2 high). DRA or ContrastAdjust without its
/// parameters is left out for every frame.
///
/// CNA measures the picture as the render will have it, less the noise reduction: balance, FUGC and lens falloff
/// in ([`fugc::analysis_picture`]).
fn auto_tone(env: &Env, mapped_imgs: &[Array3<i16>], shifts: &[[f32; 3]], frames: &[FrameBalance]) -> Result<(Vec<Box<[f32; 4096]>>, Vec<u8>), String> {
    use rayon::prelude::*;
    let cna = cna::Cna::from_dpi(&read_dpi(&cna::cna_dpi(&env.repo))?)?;
    let off = |stage: &str, e: String| eprintln!("WARNING: OEM {stage} off ({e})");
    let dra = env.dra.then(|| read_dpi(&dra::dra_dpi(&env.repo)).and_then(|d| dra::Dra::from_dpi(&d)).map_err(|e| off("DRA", e)).ok()).flatten();
    let contrast = env
        .contrast_adjust
        .then(|| read_dpi(&contrast::contrast_dpi(&env.repo)).and_then(|d| contrast::Settings::from_dpi(&d)).map_err(|e| off("ContrastAdjust", e)).ok())
        .flatten();

    struct Tone {
        lut: Box<[f32; 4096]>,
        aggr: u8,
        range: Option<(i16, i16)>,
        held: bool,
    }
    let (curve, falloff) = (film_curve(env), lens_falloff(env));
    let one = |img: &Array3<i16>, s: &[f32; 3], f: &FrameBalance| -> Result<Tone, String> {
        let curves = curve.as_ref().map(|k| k.curves(f.dmin, whole(s)));
        let field = falloff.filter(|l| l.runs_at(f.exposure)).map(|l| l.field(img.dim().1, img.dim().0));
        let fall = |x: usize, y: usize| field.as_ref().map_or(0, |l| l.analysis_at(x, y) as i32);
        let c = cna.analyze(fugc::analysis_picture(img.view(), whole(s), curves.as_deref(), fall).view(), [0; 3])?;
        let (mut lut, mut range, mut held) = (c.lut, None, false);
        if let Some(d) = &dra {
            let (l, r) = d.lut(&c.lum, &c.edge, &lut);
            (lut, range) = (l, Some(r));
        }
        let aggr = contrast::aggressiveness(&c.lum[..4096], &c.edge[..4096], &lut, c.elmo);
        if let Some(k) = &contrast {
            let (l, hit) = k.constrain(&lut, 0, aggr as u32);
            (lut, held) = (l, hit.iter().any(|&x| x));
        }
        Ok(Tone { lut: Box::new(lut.map(|v| v as f32)), aggr, range, held })
    };
    let tones: Vec<Tone> = mapped_imgs.par_iter().zip(shifts).zip(frames).map(|((img, s), f)| one(img, s, f)).collect::<Result<_, String>>()?;

    let ranges: Vec<String> = tones.iter().filter_map(|t| t.range).map(|r| format!("{r:?}")).collect();
    if !ranges.is_empty() {
        eprintln!("OEM DRA ranges: {}", ranges.join(" "));
    }
    let held = tones.iter().filter(|t| t.held).count();
    let low: Vec<String> = tones.iter().enumerate().filter(|(_, t)| t.aggr < 2).map(|(i, _)| (i + 1).to_string()).collect();
    eprintln!("OEM AutoTone: {} of {} frames low aggressiveness ({}); ContrastAdjust held {held}", low.len(), tones.len(), low.join(", "));
    Ok(tones.into_iter().map(|t| (t.lut, t.aggr)).unzip())
}

/// The colour of scene balance `shifts` on average: each frame's shifts less their mean (its density),
/// averaged over the frames. None without frames.
fn mean_colour(shifts: &[[f32; 3]]) -> Option<[f32; 3]> {
    if shifts.is_empty() {
        return None;
    }
    let mut c = [0.0f32; 3];
    for s in shifts {
        let n = (s[0] + s[1] + s[2]) / 3.0;
        for k in 0..3 {
            c[k] += (s[k] - n) / shifts.len() as f32;
        }
    }
    Some(c)
}

/// OEM SBA per-frame RPD shifts for raw crops, balanced against `roll`
/// (default the crops), and the roll's SCP LUTs when that stage is on and
/// ran; None when the balance cannot run or fails (`_sba_shifts`). Flesh, CNA,
/// DRA and ContrastAdjust are optional: one that fails is left out for the
/// whole roll, with a warning, and the balance is kept.
/// A ribbon's preview strip through the OEM colour path, as the prescan renders it: `small` (the ribbon
/// shrunk for the strip) with the roll's mean OEM scene balance shift over its frames (`rgb` in full, frames
/// `fw` rows wide about `centres`, each measured inside `inset`: [`measured`]), else the roll balance; the
/// export applies each frame's own. Gives the strip, and the roll balance (RPD) for the export.
#[allow(clippy::too_many_arguments)]
pub fn oem_strip(
    env: &Env,
    rgb: ArrayView3<u16>,
    small: ArrayView3<u16>,
    centres: &[i64],
    fw: i64,
    inset: f32,
    o: &Oem,
    sba_dpi: Option<&str>,
    scene_dmin: Option<[i64; 3]>,
    grey: bool,
) -> (Array3<u16>, Balance) {
    let rows = rgb.len_of(Axis(0));
    let bal = balance::roll_balance(small, &o.negmat, &o.lut, balance::OEM_BALANCE);
    let crops: Vec<ArrayView3<u16>> =
        centres.iter().map(|&c| measured(rgb.slice(s![(c - fw / 2).max(0) as usize..((c + fw / 2).max(0) as usize).min(rows), .., ..]), inset)).collect();
    // Preview strip uses only the roll's mean balance and SCP LUTs, never per-frame AutoTone.
    let strip_env;
    let strip_env = if env.cna {
        strip_env = Env { cna: false, ..env.clone() };
        &strip_env
    } else {
        env
    };
    let oemb = sba_shifts(strip_env, &crops, Some(o), None, sba_dpi, scene_dmin);
    let (shifts, scp) = match oemb {
        Some(b) => (Some(b.shifts), b.scp),
        None => (None, None),
    };
    let b = match &shifts {
        None => bal,
        Some(s) => {
            let mut sum = [0.0f32; 3];
            for v in s {
                for c in 0..3 {
                    sum[c] += v[c];
                }
            }
            Balance { gain: [1.0; 3], offset: sum.map(|v| v / s.len() as f32) }
        }
    };
    let stages = colour::Stages { scp_luts: scp.as_deref(), bal: Some(&b), ..Default::default() };
    let out = match o.cmm {
        Some(cmm) => colour::render_stages_with(small, &o.negmat, &o.lut, &stages, None, grey, |p| cmm.eval_f32(p)),
        None => colour::render_stages(small, &o.negmat, &o.lut, &o.table, &stages, None, grey),
    };
    (out, bal)
}

fn sba_shifts(env: &Env, crops: &[ArrayView3<u16>], oem: Option<&Oem>, roll: Option<&[ArrayView3<u16>]>, dpi: Option<&str>, dmin: Option<[i64; 3]>) -> Option<OemBalance> {
    let oem = oem?;
    if crops.is_empty() || !env.sba_on() {
        return None;
    }
    let dir = sba::sba_dir(&env.repo);
    let scp = match scp::ScpParams::read(&scp::scp_dpi(&dir)) {
        Ok(p) => Some(scp::ScpParams { use_scp: p.use_scp && env.scp, ..p }),
        Err(e) => {
            eprintln!("OEM SCP stage off: {e}");
            None
        }
    };
    let run = || -> Result<OemBalance, String> {
        let (imgs, roll) = analysis_images_dedup(crops, roll, |c| picture::lores_image(c, &oem.negmat, &oem.lut));
        let dpi = match dpi {
            Some(d) => d.to_string(),
            None => sba::dpi_for(&dir, None, None, sba::SOURCE_NEGATIVE_35)?,
        };
        let (frames, scp) = sba::roll_balance(&dir, &imgs, &dpi, roll.as_deref(), dmin, scp.as_ref())?;
        let mut shifts: Vec<[f32; 3]> = frames.iter().map(|f| f.shift.map(f32::from)).collect();
        // The analysis images as the balance saw them (after the SCP LUTs), mapped once for Flesh & AutoTone.
        let mapped_storage: Option<Vec<Array3<i16>>> = if env.flesh || env.cna {
            scp.as_ref().map(|l| {
                use rayon::prelude::*;
                imgs.par_iter().map(|img| scp::apply(img.view(), l)).collect()
            })
        } else {
            None
        };
        let mapped_imgs: &[Array3<i16>] = mapped_storage.as_deref().unwrap_or(&imgs);
        if env.flesh {
            match flesh_shifts(env, mapped_imgs, &shifts, &frames) {
                Ok(f) => shifts.iter_mut().zip(f).for_each(|(s, d)| s.iter_mut().zip(d).for_each(|(v, d)| *v += d as f32)),
                Err(e) => eprintln!("WARNING: OEM flesh off ({e})"),
            }
        }
        let (tones, aggr) = if env.cna {
            match auto_tone(env, mapped_imgs, &shifts, &frames) {
                Ok((t, a)) => (Some(t), Some(a)),
                Err(e) => {
                    eprintln!("WARNING: OEM CNA off ({e})");
                    (None, None)
                }
            }
        } else {
            (None, None)
        };
        Ok(OemBalance { shifts, frames, scp, tones, aggr })
    };
    match run() {
        Ok(s) => {
            if let Some(t) = &s.tones {
                let at = |i: usize| t.iter().map(|l| l[i]).sum::<f32>() / t.len() as f32;
                eprintln!("OEM CNA mean tone scale: 1000 -> {:.0}, 1550 -> {:.0}, 2200 -> {:.0}", at(1000), at(1550), at(2200));
            }
            if let Some(l) = &s.scp {
                eprintln!("OEM SCP gains at RPD 2048: {:?}", l.iter().map(|c| c[2048] as f32 / 2048.0).collect::<Vec<_>>());
            }
            Some(s)
        }
        Err(e) => {
            eprintln!("OEM SBA failed, using the roll balance: {e}");
            None
        }
    }
}

/// `rgb[max(0, r1 - fw):r1]`, `r1 = min(rows, max(0, centre - fw // 2) + fw)`.
fn crop_rows(rows: usize, centre: i64, fw: usize) -> (usize, usize) {
    let r1 = ((centre - (fw as i64).div_euclid(2)).max(0) + fw as i64).min(rows as i64);
    ((r1 - fw as i64).max(0) as usize, r1.max(0) as usize)
}

/// `np.rot90(a, k)` as a view.
fn rot90<T>(a: ArrayView3<T>, k: usize) -> ArrayView3<T> {
    let mut v = a;
    match k % 4 {
        1 => {
            v.swap_axes(0, 1);
            v.invert_axis(Axis(0));
        }
        2 => {
            v.invert_axis(Axis(0));
            v.invert_axis(Axis(1));
        }
        3 => {
            v.swap_axes(0, 1);
            v.invert_axis(Axis(1));
        }
        _ => {}
    }
    v
}

/// A ribbon-sized array cached as .npy, memory-mapped.
pub struct Npy {
    map: memmap2::Mmap,
}

impl Npy {
    pub fn open(path: &Path) -> Result<Npy, String> {
        let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        // SAFETY: the work folder's caches are only rewritten by a new prescan.
        let map = unsafe { memmap2::Mmap::map(&f) }.map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Npy { map })
    }
    pub fn view3(&self) -> Result<ArrayView3<'_, u16>, String> {
        ArrayView3::<u16>::view_npy(&self.map).map_err(|e| e.to_string())
    }
    pub fn view2(&self) -> Result<ArrayView2<'_, u16>, String> {
        ArrayView2::<u16>::view_npy(&self.map).map_err(|e| e.to_string())
    }
}

fn write_npy<A: WriteNpyExt>(path: &Path, a: &A) -> Result<(), String> {
    let f = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    a.write_npy(std::io::BufWriter::with_capacity(1 << 20, f)).map_err(|e| format!("{}: {e}", path.display()))
}

/// The OEM's default `IrCrossTalkFactor`: a tenth of red comes out of the infrared.
const IR_CROSSTALK_FACTOR: u32 = 10;

/// The model a scan was made on, from its calibration record: as recorded, else (scans made with
/// releases up to 1.4.1) a base F-135 when an LED was on for longer than the F-135+'s line period, about a
/// third of the base's with IR on, allows. Records without a base are from before 2026-10-13, when every
/// scan was a Base 16 + IR one. None: not known.
pub fn scanned_on(flat: &FlatJson) -> Option<Model> {
    if let Some(name) = &flat.model {
        return [Model::F135, Model::F135Plus].into_iter().find(|m| m.name() == name);
    }
    let mode = setup::scan_mode(Model::F135Plus, flat.base.unwrap_or(16), flat.ir_lane.unwrap_or(true), 0).ok()?;
    let longest = setup::led_period(Model::F135Plus, mode.integration) as f64 - 2.0;
    let duties = flat.duties.iter().chain(&flat.scan_duties).flatten();
    duties.into_iter().any(|&d| d > longest).then_some(Model::F135)
}

/// Whether the infrared of this scan carries a share of red the OEM takes out before Digital ICE: on the base
/// F-135 only. The OEM does it for every film; here colour negatives only, as slides are open
/// (docs/SLIDE_ICE.md) and chromogenic B&W is not measured.
fn red_in_ir(env: &Env, film: FilmKind, flat: &FlatJson) -> bool {
    env.dice && env.ir_crosstalk && film == FilmKind::C41 && scanned_on(flat) == Some(Model::F135)
}

/// Stage 1: build the ribbon, measure the film base, find the frames, cache
/// the ribbon (and IR plane), render the preview strip.
pub fn prescan(env: &Env, raw: &Path, film: FilmKind, fmt: Format, progress: Option<Progress>) -> Result<Meta, String> {
    let grey = film.grey();
    std::fs::create_dir_all(&env.work_dir).map_err(|e| format!("{}: {e}", env.work_dir.display()))?;
    env.clear_work(false);

    // a stand-in archive lends its colour matrices, never its flat field to another scanner's raw
    let flat_dir = if env.stand_in { None } else { env.eeprom_dir.clone() };
    let opt = ribbon::Options { layout: env.layout, eeprom_dir: flat_dir, no_flat: env.no_flat };
    let mut prog = |s: &str, p: f64| emit(progress, s, p);
    let mut r = ribbon::build(raw, &opt, &mut prog)?;
    if let (Some(ir), Some(flat)) = (&mut r.ir, &r.flat) {
        if red_in_ir(env, film, flat) {
            ice::take_out_red(ir, r.rgb.view(), IR_CROSSTALK_FACTOR);
            eprintln!("infrared: a tenth of red taken out (base F-135)");
        }
    }
    let plan = strips::plan_for_raw(raw, r.rgb.len_of(Axis(0)), r.info.layout.row_samples);
    let duty_ratio = r.flat.as_ref().and_then(|f| {
        if f.film.as_deref() == Some("slide") {
            return None;
        }
        let (cal, scan) = (f.duties.as_deref()?, f.scan_duties.as_deref()?);
        if cal.len() < 3 || scan.len() < 3 {
            return None;
        }
        let ratio = [scan[0] / cal[0], scan[1] / cal[1], scan[2] / cal[2]];
        ratio.iter().all(|v| v.is_finite() && *v > 0.0).then_some(ratio)
    });
    // Strips fed out of film order or with leader dropped: the cached
    // ribbon is written from the plan's row ranges, streamed into the .npy,
    // and used from there.
    let reorder = plan.as_ref().filter(|p| p.repacked());
    let ribbon_npy;
    let owned;
    let rgb: ArrayView3<u16> = match reorder {
        Some(p) => {
            emit(progress, if p.reordered { "Putting the strips in film order" } else { "Trimming the strips" }, 0.58);
            strips::write_rows3(&env.ribbon_path(), r.rgb.view(), &p.ranges)?;
            drop(r.rgb);
            ribbon_npy = Npy::open(&env.ribbon_path())?;
            ribbon_npy.view3()?
        }
        None => {
            owned = r.rgb;
            owned.view()
        }
    };
    let strip_list: Vec<StripInfo> = plan.as_ref().map(|p| p.strips.clone()).unwrap_or_default();
    let (rows, cols, _) = rgb.dim();
    // Silver B&W gets no dust removal: the silver image blocks infrared as
    // dust does, so a B&W raw scanned with the IR channel (or processed as
    // B&W afterwards) came out wrecked. Slides get it as colour negative
    // does; one known roll over-cleans its blown highlights
    // (docs/SLIDE_ICE.md).
    let full_gate = gate_at_full_scale(r.flat.as_ref());
    let ice_plane = if film == FilmKind::Bw { None } else { r.ir.zip(r.flat) };

    emit(progress, "Measuring film base", 0.62);
    let base = balance::dmin(rgb.view());

    emit(progress, "Detecting frames", 0.68);
    let box_w: HashMap<String, usize> = Format::ALL.iter().map(|f| (f.name().to_string(), framing::geometry(cols, *f).1)).collect();
    let (starts, mut frame_w, mut pitch) = strips::frame_strips(rgb.view(), &strip_list, film == FilmKind::Slide, fmt);
    let first_frame = starts.iter().min().copied();
    // the clear leader's film base, for external engines (Meta::leader); the OEM scene balance measures its own
    // (sba_inputs)
    let leader = match (film, starts.first()) {
        (FilmKind::Slide, _) | (_, None) => None,
        (_, Some(&ff)) => picture::film_base(rgb.view(), ff, framing::geometry(cols, Format::Full).1 as f64 / 36.0, 1.0, 2.0),
    };
    let mut centres: Vec<i64> = starts.iter().map(|&s| (s + frame_w / 2) as i64).collect();
    if centres.is_empty() {
        centres = vec![(rows / 2) as i64];
        pitch = rows;
    }
    if frame_w == 0 {
        frame_w = framing::geometry(cols, fmt).1;
    }

    emit(progress, "Caching ribbon", 0.75);
    if reorder.is_none() {
        strips::write_rows3(&env.ribbon_path(), rgb.view(), &[0..rows])?;
    }
    match &ice_plane {
        Some((ir, flat)) => {
            match reorder {
                Some(p) => strips::write_rows2(&env.ir_ribbon_path(), ir.view(), &p.ranges)?,
                None => strips::write_rows2(&env.ir_ribbon_path(), ir.view(), &[0..ir.nrows()])?,
            }
            write_npy(&env.ir_noise_path(), &ndarray::Array1::from(ice::ir_noise_factor(flat, cols)))?;
        }
        None => {
            let _ = std::fs::remove_file(env.ir_ribbon_path());
            let _ = std::fs::remove_file(env.ir_noise_path());
        }
    }

    emit(progress, "Rendering preview", 0.85);
    let ds = ((cols as f64 / PREVIEW_H).round_ties_even() as usize).max(1);
    let small = rgb.slice(s![..;ds, ..;ds, ..]).to_owned();
    let oem = env.oem_path();
    let (sba_dpi, scene_dmin) =
        if film != FilmKind::Slide { sba_inputs(env, raw, rgb.view(), &strip_list, fmt, oem.as_ref(), full_gate) } else { (None, None) };
    let mut rpd_balance = None;
    let mut flare = None;
    let pos: Picture16Owned = if film == FilmKind::Slide {
        let fl = slide::measure_slide_flare(rgb.view(), slide::SLIDE_FLARE, None);
        flare = Some(fl);
        Picture16Owned::Rgb(slide::render_slide(small.view(), &env.slide_path()?, Some(fl)))
    } else if let Some(o) = &oem {
        let fw = frame_w.min(pitch) as i64;
        let (out, bal) = oem_strip(env, rgb.view(), small.view(), &centres, fw, 0.0, o, sba_dpi.as_deref(), scene_dmin, grey);
        rpd_balance = Some(bal);
        if grey {
            Picture16Owned::Grey(colour::to_grey(out.view()))
        } else {
            Picture16Owned::Rgb(out)
        }
    } else {
        let p = fallback::invert_c41(small.view(), base, &colour::c41_lut());
        if grey {
            Picture16Owned::Grey(colour::to_grey(p.view()))
        } else {
            Picture16Owned::Rgb(p)
        }
    };
    let strip = output::preview_strip(output::to_u8(&pos.picture()).view());
    output::write_jpeg(&env.preview_path(), strip.view(), 85, None)?;
    let (prev_h, prev_w, _) = strip.dim();

    emit(progress, "Done", 1.0);
    Ok(Meta {
        ribbon: env.ribbon_path().to_string_lossy().into_owned(),
        base: base.map(|v| v as f64),
        rpd_balance: rpd_balance.map(|b| [b.gain.map(|v| v as f64), b.offset.map(|v| v as f64)]),
        rows,
        cols,
        pitch,
        frame_w,
        box_w,
        format: fmt,
        centres,
        preview_w: prev_w,
        preview_h: prev_h,
        scale: prev_w as f64 / rows as f64,
        film,
        flare: flare.map(|f| f.map(|v| v as f64)),
        ice: ice_plane.is_some(),
        sba_dpi,
        scene_dmin,
        dx_order: plan.as_ref().is_some_and(|p| p.reordered),
        first_frame,
        leader,
        duty_ratio,
        moved: plan.and_then(|p| p.moved),
        strips: strip_list,
        adjustable: film == FilmKind::Slide || oem.is_some(),
        engines: engines(env, film),
    })
}

enum Picture16Owned {
    Rgb(Array3<u16>),
    Grey(Array2<u16>),
}

impl Picture16Owned {
    fn picture(&self) -> Picture16<'_> {
        match self {
            Picture16Owned::Rgb(a) => Picture16::Rgb(a.view()),
            Picture16Owned::Grey(a) => Picture16::Grey(a.view()),
        }
    }
}

/// The OEM framing on the cached ribbon.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Autoframe {
    pub centres: Vec<i64>,
    pub frame_w: usize,
    pub pitch: usize,
    pub format: Format,
}

/// `strips`: the roll's strips ([`Meta::strips`]), framed one by one.
pub fn autoframe(ribbon: &Path, film: FilmKind, fmt: Format, strips: &[StripInfo]) -> Result<Autoframe, String> {
    let npy = Npy::open(ribbon)?;
    let rgb = npy.view3()?;
    let (starts, frame_w, pitch) = strips::frame_strips(rgb, strips, film == FilmKind::Slide, fmt);
    Ok(Autoframe { centres: starts.iter().map(|&s| (s + frame_w / 2) as i64).collect(), frame_w, pitch, format: fmt })
}

/// A frame's per-picture adjustments from the web app's JSON
/// (`clean_adjust`): numbers rounded half to even and clamped, an unknown
/// tone ignored; None when nothing changes.
pub fn adjust_from_json(v: &serde_json::Value) -> Option<Adjust> {
    let obj = v.as_object()?;
    let num = |k: &str| -> f64 {
        match obj.get(k) {
            Some(serde_json::Value::Number(n)) => n.as_f64().unwrap_or(0.0),
            Some(serde_json::Value::String(s)) => s.trim().parse().unwrap_or(0.0),
            Some(serde_json::Value::Bool(b)) => *b as i32 as f64,
            _ => 0.0,
        }
    };
    let r = |k: &str, lim: f64| num(k).round_ties_even().clamp(-lim, lim) as i32;
    let tone = match obj.get("tone").and_then(|t| t.as_str()) {
        Some("warm") => Tone::Warm,
        Some("cold") => Tone::Cold,
        Some("sepia") => Tone::Sepia,
        _ => Tone::None,
    };
    // a registered engine's own controls: a list, or the same comma-separated (a preview's query string)
    let mut extra = [0; EXTRA];
    let vals: Vec<f64> = match obj.get("extra") {
        Some(serde_json::Value::Array(l)) => l.iter().map(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).unwrap_or(0.0)).collect(),
        Some(serde_json::Value::String(s)) => s.split(',').map(|v| v.trim().parse().unwrap_or(0.0)).collect(),
        _ => vec![],
    };
    for (x, v) in extra.iter_mut().zip(vals) {
        *x = v.round_ties_even().clamp(-1000.0, 1000.0) as i32;
    }
    let a = Adjust {
        red: r("red", 1000.0),
        green: r("green", 1000.0),
        blue: r("blue", 1000.0),
        brightness: r("brightness", 1000.0),
        contrast: r("contrast", 1000.0),
        sharpness: r("sharpness", 1000.0),
        saturation: r("saturation", 5.0),
        tone,
        black: r("black", colour::LEVELS_MAX as f64),
        white: r("white", colour::LEVELS_MAX as f64),
        extra,
    };
    a.clean()
}

/// `rgb`'s rows `[a, b)` for each of `rows`.
fn row_views<'a>(rgb: ArrayView3<'a, u16>, rows: &[(usize, usize)]) -> Vec<ArrayView3<'a, u16>> {
    rows.iter().map(|&(a, b)| rgb.slice_move(s![a..b, .., ..])).collect()
}

/// `a` with `inset` (0..0.45) of its height and width taken off each side: the part of a frame that is
/// measured ([`ExportRequest::measure_inset`]).
pub fn measured(a: ArrayView3<u16>, inset: f32) -> ArrayView3<u16> {
    let (h, w, _) = a.dim();
    let (dy, dx) = (output::inset_px(h, inset), output::inset_px(w, inset));
    a.slice_move(s![dy..h - dy, dx..w - dx, ..])
}

/// What `export_frames` takes (the prescan's meta plus the operator's
/// boxes and choices).
#[derive(Debug, Clone, Default)]
pub struct ExportRequest {
    pub ribbon: PathBuf,
    pub base: [f32; 3],
    pub centres: Vec<i64>,
    /// Per-frame crop widths (full, half and pano boxes mixed), or None for
    /// `frame_w` everywhere.
    pub widths: Option<Vec<usize>>,
    /// Degrees, a multiple of 90 (default 90).
    pub rotate: i32,
    pub frame_w: usize,
    pub rpd_balance: Option<[[f32; 3]; 2]>,
    /// The prescan's frames: the scene balance weighs against the roll.
    pub roll_centres: Option<Vec<i64>>,
    /// The prescan's leader film base (`Meta::leader`), handed to an external engine.
    pub leader: Option<[f32; 3]>,
    /// RGB scan-to-calibration LED duty ratio (`Meta::duty_ratio`), handed to an external engine.
    pub duty_ratio: Option<[f32; 3]>,
    pub film: FilmKind,
    pub flare: Option<[f32; 3]>,
    pub dx_film: Option<Film>,
    pub ice: bool,
    pub sba_dpi: Option<String>,
    pub scene_dmin: Option<[i64; 3]>,
    pub adjustments: Option<Vec<Option<Adjust>>>,
    /// Per-frame turn and flip (none: as scanned).
    pub orient: Option<Vec<Orient>>,
    /// Colour engine (PSI 3.x Ansel or PSI 2.4 KCDFS).
    pub color_engine: ColorEngine,
    /// The automatic black point after the render ([`output::auto_black_point`]): the shadows of each
    /// channel lifted to black (other scanners' files and camera photos of film).
    pub black_point: bool,
    /// What is measured of each frame (its scene balance, black point and PSI 2.4's decisions) is measured
    /// only inside it with this share (0..0.45) of each side taken off: a box that takes in the sprocket holes
    /// and rebate on purpose. The whole frame is still rendered. 0: all of it.
    pub measure_inset: f32,
    /// One colour balance for the roll: each frame keeps its scene balance's density (the mean of its
    /// three shifts) and takes this colour (RPD, per channel, summing to 0) instead of its own. None: each
    /// frame its own ([`Previewer::roll_colour`] gives the roll's, so an export of some frames matches).
    pub colour_lock: Option<[f32; 3]>,
    /// A registered colour engine by id ([`engine::register`]), in place of `color_engine` for colour
    /// negatives; None: [`Env::engine`].
    pub engine: Option<String>,
}

impl ExportRequest {
    /// Populate an export or preview request from a processed roll's [`Meta`],
    /// leaving caller-specific options (`rotate`, `dx_film`, `ice`, `black_point`,
    /// `measure_inset`, `colour_lock`) at their defaults (`rotate: 90`).
    pub fn from_meta(meta: &Meta, centres: Vec<i64>, widths: Option<Vec<usize>>, color_engine: ColorEngine) -> ExportRequest {
        let f32s = |v: [f64; 3]| v.map(|x| x as f32);
        ExportRequest {
            ribbon: PathBuf::from(&meta.ribbon),
            base: f32s(meta.base),
            centres,
            widths,
            rotate: 90,
            frame_w: meta.frame_w,
            rpd_balance: meta.rpd_balance.map(|b| b.map(f32s)),
            roll_centres: Some(meta.centres.clone()),
            leader: meta.leader.map(f32s),
            duty_ratio: meta.duty_ratio.map(f32s),
            film: meta.film,
            flare: meta.flare.map(f32s),
            dx_film: None,
            ice: false,
            sba_dpi: meta.sba_dpi.clone(),
            scene_dmin: meta.scene_dmin,
            adjustments: None,
            orient: None,
            color_engine,
            black_point: false,
            measure_inset: 0.0,
            colour_lock: None,
            engine: None,
        }
    }

    /// Each box's rows on a ribbon of `rows` rows: its own width, else
    /// `frame_w`.
    fn frame_rows(&self, rows: usize) -> Vec<(usize, usize)> {
        let width = |i: usize| self.widths.as_ref().and_then(|w| w.get(i).copied()).unwrap_or(self.frame_w);
        self.centres.iter().enumerate().map(|(i, &c)| crop_rows(rows, c, width(i))).collect()
    }

    /// The rows of the prescan's frames, which the scene balance weighs the
    /// boxes against.
    fn roll_rows(&self, rows: usize) -> Option<Vec<(usize, usize)>> {
        self.roll_centres.as_ref().map(|rc| rc.iter().map(|&c| crop_rows(rows, c, self.frame_w)).collect())
    }
}

/// The files written for one frame.
#[derive(Debug, Clone, Serialize)]
pub struct FrameFiles {
    pub index: usize,
    pub raw_tiff: PathBuf,
    pub tiff: PathBuf,
    pub jpg: PathBuf,
    pub thumb: PathBuf,
    /// Degrees clockwise that put the JPEG back as it lies on the negative
    /// for the contact sheet ([`Orient::sheet_turn`]).
    pub sheet_turn: i32,
}

/// The film named by a raw's DX code (`dx.for_raw`).
pub fn dx_for_raw(repo: &Path, raw: &Path) -> Option<Film> {
    let (p, g) = film::code_for_raw(raw)?;
    ProdTable::read(&ProdTable::path(repo)).lookup(p, g)
}

/// One frame's turn and flip, on top of the export's rotation: `rotate`
/// in degrees clockwise (a multiple of 90), then the mirrors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Orient {
    pub rotate: i32,
    pub flip_h: bool,
    pub flip_v: bool,
}

impl Orient {
    /// Turn and flips from a JSON object (numbers or booleans, or their string
    /// query-parameter forms `"1"` / `"true"`).
    pub fn from_json(v: &serde_json::Value) -> Orient {
        let flag = |k: &str| match v.get(k) {
            Some(serde_json::Value::Bool(b)) => *b,
            Some(serde_json::Value::String(s)) => s == "1" || s == "true",
            Some(serde_json::Value::Number(n)) => n.as_i64() == Some(1),
            _ => false,
        };
        let rotate = match v.get("rotate") {
            Some(serde_json::Value::Number(n)) => n.as_i64().unwrap_or(0),
            Some(serde_json::Value::String(s)) => s.trim().parse().unwrap_or(0),
            _ => 0,
        };
        Orient { rotate: (rotate.div_euclid(90).rem_euclid(4) * 90) as i32, flip_h: flag("flip_h"), flip_v: flag("flip_v") }
    }

    /// Degrees clockwise that bring a picture turned by this back to how it
    /// lies on the negative, as a contact sheet shows it: a quarter turn
    /// undone, a half turn and the flips kept. (Undoing turn `r` under
    /// flips `F` is `F R(-r) F`; one flip reverses a turn's direction.)
    pub fn sheet_turn(self) -> i32 {
        let undo: i32 = match self.rotate.rem_euclid(360) {
            90 => -90,
            270 => 90,
            _ => 0,
        };
        (if self.flip_h != self.flip_v { -undo } else { undo }).rem_euclid(360)
    }

    /// `a` turned by the export's `base_k` quarter turns (counter-clockwise,
    /// as `np.rot90`), then by this.
    pub fn apply<T>(self, a: ArrayView3<T>, base_k: usize) -> ArrayView3<T> {
        let cw = self.rotate.div_euclid(90).rem_euclid(4) as usize;
        let mut v = rot90(a, base_k + 4 - cw);
        if self.flip_h {
            v.invert_axis(Axis(1));
        }
        if self.flip_v {
            v.invert_axis(Axis(0));
        }
        v
    }
}

/// A registered engine opened on a roll, and each export frame's index in the roll it analysed.
type SharedExt = (std::sync::Arc<dyn engine::RollEngine>, Vec<usize>);

#[derive(Clone, PartialEq)]
struct ExtKey {
    id: String,
    film: FilmKind,
    eeprom_dir: Option<PathBuf>,
    neg_matrix: Option<[[f32; 10]; 3]>,
    roll_centres: Option<Vec<i64>>,
    frame_w: usize,
    leader: Option<[f32; 3]>,
    duty_ratio: Option<[f32; 3]>,
}

impl ExtKey {
    fn from_req(env: &Env, req: &ExportRequest) -> Option<Self> {
        let id = req.engine.as_ref().or(env.engine.as_ref())?;
        if req.film != FilmKind::C41 {
            return None;
        }
        Some(ExtKey {
            id: id.clone(),
            film: req.film,
            eeprom_dir: env.eeprom_dir.clone(),
            neg_matrix: env.ext_neg_matrix(),
            roll_centres: req.roll_centres.clone(),
            frame_w: req.frame_w,
            leader: req.leader,
            duty_ratio: req.duty_ratio,
        })
    }
}

/// What turns a cropped negative into the picture: the film's colour path,
/// the scene balance of the roll and the per-picture tables. Shared by the
/// export and the Adjust previews, so both render the same.
struct Renderer {
    engine: &'static dyn Engine,
    grey: bool,
    base: [f32; 3],
    flare: Option<[f32; 3]>,
    rpd_balance: Option<[[f32; 3]; 2]>,
    profiles: PathBuf,
    slide: Option<slide::SlidePath>,
    oem: Option<Oem>,
    lut: Vec<f32>,
    rpd_jpeg: Option<Table>,
    shifts: Option<Vec<[f32; 3]>>,
    /// [`ExportRequest::colour_lock`]'s colour, else the mean colour of `shifts`.
    roll_colour: Option<[f32; 3]>,
    /// Frames take `roll_colour` instead of their own ([`Previewer::set_colour_lock`]).
    colour_locked: std::sync::atomic::AtomicBool,
    scp_luts: Option<Box<[[u16; 4096]; 3]>>,
    /// The same LUTs with their integer rounding removed, for the 16-bit PSI 2.4 render.
    scp_smooth: Option<Box<[[f32; 4096]; 3]>>,
    /// Per-frame OEM CNA tone scales ([`engine::SceneBalance::tones`]).
    tones: Option<Vec<Box<[f32; 4096]>>>,
    /// Per-frame AutoTone aggressiveness ([`engine::SceneBalance::aggr`]).
    aggr: Option<Vec<u8>>,
    /// Apply [`Self::tones`] through Citras ([`Env::citras`]).
    citras: bool,
    /// High-aggressiveness frames through PFD ([`Env::pfd`]).
    pfd: bool,
    /// Each frame's film base and exposure level ([`engine::SceneBalance::frames`]).
    frames: Option<Vec<FrameBalance>>,
    /// The engine's film curve ([`engine::Engine::fugc`]).
    fugc: Option<fugc::Fugc>,
    /// The engine's lens falloff ([`engine::Engine::falloff`]).
    falloff: Option<colour::Falloff>,
    /// The engine's noise reduction ([`engine::Engine::nra`]).
    nra: Option<pakon_image::nra::Nra>,
    /// Saturation / tone tables, built once per (saturation, tone) (the last [`TABLES_KEPT`]).
    tables: TableCache,
    /// PSI 2.4 saturation / tone as an sRGB -> sRGB correction after EBP, the same way.
    srgb_tables: TableCache,
    /// EBP after the PSI 3 table render ([`Env::psi3_ebp`]).
    psi3_ebp: bool,
    /// [`Env::ebp_noise`].
    ebp_noise: bool,
    /// [`ExportRequest::black_point`].
    black_point: bool,
    /// [`ExportRequest::measure_inset`].
    measure_inset: f32,
    /// A registered engine rendering this roll's colour negatives.
    ext: Option<SharedExt>,
}

/// Saturation / tone tables a renderer keeps of each kind (least recently used dropped first): ~1.7 MB each,
/// and a slider drag goes through a handful.
const TABLES_KEPT: usize = 16;

/// Tables per (saturation, tone), and the keys being built right now.
struct TableCache {
    kept: Mutex<Lru<(i32, Tone), std::sync::Arc<Table>>>,
    busy: InFlight<(i32, Tone)>,
}

impl TableCache {
    fn new() -> Self {
        TableCache { kept: Mutex::new(Lru::new(TABLES_KEPT)), busy: InFlight::new() }
    }

    /// `a`'s table, built by `make` once.
    fn get(&self, a: &Adjust, make: impl FnOnce() -> Result<Table, String>) -> Result<std::sync::Arc<Table>, String> {
        cached(&self.kept, &self.busy, (a.saturation, a.tone), || make().map(std::sync::Arc::new))
    }
}

/// Decisions kept by the previewer (least recently used dropped first).
const DECISIONS_KEPT: usize = 512;

/// A map that keeps at most `cap` entries and drops the least recently used one first.
struct Lru<K, V> {
    map: HashMap<K, V>,
    order: std::collections::VecDeque<K>,
    cap: usize,
}

impl<K: std::hash::Hash + Eq + Copy, V: Clone> Lru<K, V> {
    fn new(cap: usize) -> Self {
        Lru { map: HashMap::new(), order: std::collections::VecDeque::new(), cap }
    }

    /// The value of `k`, which becomes the most recently used.
    fn get(&mut self, k: &K) -> Option<V> {
        let v = self.map.get(k)?.clone();
        if let Some(p) = self.order.iter().position(|o| o == k) {
            self.order.remove(p);
            self.order.push_back(*k);
        }
        Some(v)
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    /// Store `v` under `k` (two threads may compute the same key: the second one only overwrites).
    fn insert(&mut self, k: K, v: V) {
        if self.map.insert(k, v).is_none() {
            self.order.push_back(k);
            while self.order.len() > self.cap {
                if let Some(old) = self.order.pop_front() {
                    self.map.remove(&old);
                }
            }
        }
    }
}

/// The keys some thread is computing right now, so a second thread that misses the same key waits for the
/// first one's result instead of computing it again ([`cached`]).
struct InFlight<K> {
    keys: Mutex<std::collections::HashSet<K>>,
    done: Condvar,
}

/// A key claimed in an [`InFlight`]: released, and the threads waiting on it woken, when dropped (also when the
/// computation fails or panics, so nobody waits forever).
struct Claim<'a, K: std::hash::Hash + Eq + Copy> {
    of: &'a InFlight<K>,
    key: K,
}

impl<K: std::hash::Hash + Eq + Copy> InFlight<K> {
    fn new() -> Self {
        InFlight { keys: Mutex::new(std::collections::HashSet::new()), done: Condvar::new() }
    }

    /// Wait while another thread holds `key`, then claim it.
    fn claim(&self, key: K) -> Claim<'_, K> {
        let mut keys = lock(&self.keys);
        while keys.contains(&key) {
            keys = self.done.wait(keys).unwrap_or_else(|e| e.into_inner());
        }
        keys.insert(key);
        Claim { of: self, key }
    }
}

impl<K: std::hash::Hash + Eq + Copy> Drop for Claim<'_, K> {
    fn drop(&mut self) {
        lock(&self.of.keys).remove(&self.key);
        self.of.done.notify_all();
    }
}

/// `k`'s value in `cache`, else `compute`d and kept. Threads that miss the same key at once compute it once:
/// the others wait for that result (and compute it themselves only if it failed). No lock is held while
/// computing.
fn cached<K: std::hash::Hash + Eq + Copy, V: Clone, E>(cache: &Mutex<Lru<K, V>>, busy: &InFlight<K>, k: K, compute: impl FnOnce() -> Result<V, E>) -> Result<V, E> {
    if let Some(v) = lock(cache).get(&k) {
        return Ok(v);
    }
    let _claim = busy.claim(k);
    // the thread this one waited for kept it before releasing the key, so this finds it (unless that one
    // failed, or the value was already dropped from a small cache)
    if let Some(v) = lock(cache).get(&k) {
        return Ok(v);
    }
    let v = compute()?;
    lock(cache).insert(k, v.clone());
    Ok(v)
}

/// [`cached`], but `compute`'s value is kept only while `current` is still at `epoch`: one started before
/// the cache was cleared for a new setting is not written back into it.
fn cached_epoch<K: std::hash::Hash + Eq + Copy, V: Clone, E>(
    cache: &Mutex<Lru<K, V>>,
    busy: &InFlight<K>,
    current: &std::sync::atomic::AtomicU64,
    epoch: u64,
    k: K,
    compute: impl FnOnce() -> Result<V, E>,
) -> Result<V, E> {
    if let Some(v) = lock(cache).get(&k) {
        return Ok(v);
    }
    let _claim = busy.claim(k);
    if let Some(v) = lock(cache).get(&k) {
        return Ok(v);
    }
    let v = compute()?;
    let mut kept = lock(cache);
    if current.load(std::sync::atomic::Ordering::SeqCst) == epoch {
        kept.insert(k, v.clone());
    }
    Ok(v)
}

impl Renderer {
    /// `crops`: the frames to render; the scene balance weighs them against
    /// `roll` (the prescan's frames). `oem`: the engine's colour path
    /// ([`Env::oem_path_for`]). `reused_ext`, when given, skips opening
    /// a fresh registered engine (used when exporting from Adjust).
    fn new(
        env: &Env,
        req: &ExportRequest,
        crops: &[ArrayView3<u16>],
        roll: Option<&[ArrayView3<u16>]>,
        oem: Option<Oem>,
        reused_ext: Option<SharedExt>,
        progress: Option<Progress>,
    ) -> Result<Renderer, String> {
        let engine = req.color_engine.engine();
        let slide = if req.film == FilmKind::Slide { Some(env.slide_path()?) } else { None };
        let ext = match (reused_ext, req.engine.as_ref().or(env.engine.as_ref()), req.film) {
            (Some(reused), Some(_), FilmKind::C41) => Some(reused),
            (None, Some(id), FilmKind::C41) => {
                let f = engine::get(id).ok_or_else(|| format!("no colour engine {id:?} in this program"))?;
                if !f.available() {
                    return Err(format!("colour engine {id:?}: its data is missing"));
                }
                emit(progress, &format!("{}: analysing the roll", f.name()), 0.0);
                let k = rot_k(req.rotate);
                // the whole roll, each export crop in place of the roll frame it sits on
                let (order, map) = analysis_set(&req.centres, req.roll_centres.as_deref().filter(|_| roll.is_some()), req.frame_w);
                let upright: Vec<ArrayView3<u16>> = order
                    .iter()
                    .map(|s| match *s {
                        AnalysisFrame::Crop(i) => rot90(crops[i].view(), k),
                        AnalysisFrame::Roll(j) => rot90(roll.unwrap()[j].view(), k),
                    })
                    .collect();
                let ctx = engine::EngineCtx {
                    eeprom_dir: env.eeprom_dir.clone(),
                    neg_matrix: env.ext_neg_matrix(),
                    leader: req.leader.map(|b| b.map(f64::from)),
                    duty_ratio: req.duty_ratio.map(|r| r.map(f64::from)),
                    progress,
                };
                let opened: std::sync::Arc<dyn engine::RollEngine> = std::sync::Arc::from(f.open(&ctx, &upright)?);
                Some((opened, map))
            }
            _ => None,
        };
        let mut balance = engine::SceneBalance::default();
        if slide.is_none() && ext.is_none() {
            if oem.is_some() && engine.balance_on(env) {
                emit(progress, "Balancing colour", 0.0);
            }
            let inner: Vec<ArrayView3<u16>> = crops.iter().map(|c| measured(c.view(), req.measure_inset)).collect();
            let roll_inner: Option<Vec<ArrayView3<u16>>> = roll.map(|r| r.iter().map(|c| measured(c.view(), req.measure_inset)).collect());
            balance = engine.balance(env, req, &inner, oem.as_ref(), roll_inner.as_deref());
        }
        let engine::SceneBalance { shifts, frames, scp_luts, tones, aggr } = balance;
        let roll_colour = req.colour_lock.or_else(|| shifts.as_ref().and_then(|s| mean_colour(s)));
        let falloff = if slide.is_none() { engine.falloff(env) } else { None };
        let fugc = if slide.is_none() { engine.fugc(env) } else { None };
        let nra = if slide.is_none() { engine.nra(env, req.dx_film.as_ref().map_or(0, |f| f.iso)) } else { None };
        Ok(Renderer {
            engine,
            grey: req.film.grey(),
            base: req.base,
            flare: req.flare,
            rpd_balance: req.rpd_balance,
            profiles: env.profiles(),
            slide,
            oem,
            lut: colour::c41_lut(),
            rpd_jpeg: env.profiles().join(engine.rpd_profile()).is_file().then(|| Table::from_u8(52, engine.rpd_table()).ok()).flatten(),
            shifts,
            roll_colour,
            colour_locked: std::sync::atomic::AtomicBool::new(req.colour_lock.is_some()),
            scp_smooth: scp_luts.as_deref().map(|l| colour::smooth_scp(l, 9)),
            scp_luts,
            tones,
            aggr,
            citras: env.citras,
            pfd: env.pfd,
            frames,
            fugc,
            falloff,
            nra,
            tables: TableCache::new(),
            srgb_tables: TableCache::new(),
            psi3_ebp: env.psi3_ebp,
            ebp_noise: env.ebp_noise,
            black_point: req.black_point,
            measure_inset: req.measure_inset,
            ext,
        })
    }

    /// The saturation / tone chain on finished sRGB (PSI 2.4 float render).
    fn srgb_table_for(&self, a: &Adjust) -> Result<std::sync::Arc<Table>, String> {
        self.srgb_tables.get(a, || adjust::srgb_adjust_table(&self.profiles, a.saturation, a.tone, 33))
    }

    /// `base` (the render's RPD or ROMM table, from `profile`) re-linked for `a`'s saturation and tone. One
    /// renderer has one base (the film's path), so the cache keys on the adjustment alone.
    fn table_for(&self, base: &Table, profile: &Path, a: &Adjust) -> Result<std::sync::Arc<Table>, String> {
        self.tables.get(a, || adjust::adjusted_table(base, profile, a.saturation, a.tone))
    }

    /// Frame `i`'s negative `part` (turned) -> the 16-bit positive and its
    /// 8-bit rendering.
    fn render(&self, i: usize, part: ArrayView3<u16>, adj: Option<&Adjust>) -> Result<(Picture16Owned, Array3<u8>), String> {
        self.render_with(i, part, adj, None)
    }

    /// Whether renders have per-frame decisions the previews share (PSI 2.4's EBP): the OEM path, no
    /// slide, and an engine that makes them for this film.
    fn has_decisions(&self) -> bool {
        self.oem.is_some() && self.slide.is_none() && self.engine.has_decisions(self.grey)
    }

    /// The field frame `i`'s decisions are made on, when renders have decisions, else None: only the part
    /// inside [`ExportRequest::measure_inset`].
    fn field(&self, i: usize, part: ArrayView3<u16>, adj: Option<&Adjust>) -> Option<Vec<Vec<f32>>> {
        if !self.has_decisions() {
            return None;
        }
        self.engine.field(self, self.oem.as_ref()?, i, measured(part, self.measure_inset), adj)
    }

    /// PSI 2.4's decisions of frame `i`'s full-resolution `part` with `adj`, from a field made with the
    /// offsets in. The previewer goes through [`Renderer::decisions_from`] with a kept field instead; this is
    /// its reference.
    #[cfg(test)]
    fn decisions(&self, i: usize, part: ArrayView3<u16>, adj: Option<&Adjust>) -> Option<pakon_image::ebp::HqParams> {
        let field = self.field(i, part, adj)?;
        Some(pakon_image::psi24::hq_decisions(&field, pakon_image::ebp::Gamma::Auto { cap: pakon_image::psi24::GAMMA_CAP }))
    }

    /// [`Renderer::decisions`] from `base`, the frame's field with no adjustment (`field(i, part, None)`),
    /// and `adj`'s red / green / blue + brightness offsets (`adj` holds nothing else, see
    /// [`Previewer::decisions_for`]).
    fn decisions_from(&self, base: &[Vec<f32>], adj: Option<&Adjust>) -> Option<pakon_image::ebp::HqParams> {
        self.engine.decisions_from(base, adj)
    }

    /// Frame `i`'s `part` through the registered engine, shrunk `shrink` times (`adj` as the operator set it).
    fn render_ext(&self, (e, map): &SharedExt, i: usize, part: ArrayView3<u16>, adj: Option<&Adjust>, shrink: usize) -> Result<(Picture16Owned, Array3<u8>), String> {
        let (p, r) = e.render(map[i], part, adj, shrink)?;
        Ok((Picture16Owned::Rgb(p), r))
    }

    /// [`Renderer::render`], with the engine's decisions taken from `decisions` when given (and it has them).
    fn render_with(&self, i: usize, part: ArrayView3<u16>, adj: Option<&Adjust>, decisions: Option<&pakon_image::ebp::HqParams>) -> Result<(Picture16Owned, Array3<u8>), String> {
        let colour_adj = adj.and_then(|a| a.without_levels());
        let (mut pos, mut u8s) = self.render_colour(i, part, colour_adj.as_ref(), decisions)?;
        if let Some(f) = adj.and_then(|a| a.levels()) {
            use rayon::prelude::*;
            let t16: Vec<u16> = (0..=65535u32).map(|v| (f(v as f32 / 65535.0) * 65535.0).round() as u16).collect();
            let t8: Vec<u8> = (0..=255u32).map(|v| (f(v as f32 / 255.0) * 255.0).round() as u8).collect();
            match &mut pos {
                Picture16Owned::Rgb(a) => match a.as_slice_memory_order_mut() {
                    Some(sl) => sl.par_iter_mut().for_each(|v| *v = t16[*v as usize]),
                    None => a.mapv_inplace(|v| t16[v as usize]),
                },
                Picture16Owned::Grey(a) => match a.as_slice_memory_order_mut() {
                    Some(sl) => sl.par_iter_mut().for_each(|v| *v = t16[*v as usize]),
                    None => a.mapv_inplace(|v| t16[v as usize]),
                },
            }
            match u8s.as_slice_memory_order_mut() {
                Some(sl) => sl.par_iter_mut().for_each(|v| *v = t8[*v as usize]),
                None => u8s.mapv_inplace(|v| t8[v as usize]),
            }
        }
        Ok((pos, u8s))
    }

    /// [`Self::render_with`] before the levels.
    fn render_colour(&self, i: usize, part: ArrayView3<u16>, adj: Option<&Adjust>, decisions: Option<&pakon_image::ebp::HqParams>) -> Result<(Picture16Owned, Array3<u8>), String> {
        if let Some(e) = &self.ext {
            return self.render_ext(e, i, part, adj, 1);
        }
        let adj = adj.and_then(|a| a.built_in());
        let adj = adj.as_ref();
        let grey = self.grey;
        if let Some(sp) = &self.slide {
            let p = match adj {
                None => slide::render_slide(part, sp, self.flare),
                Some(a) => {
                    let t = if a.saturation != 0 || a.tone != Tone::None { Some(self.table_for(&sp.romm, &self.profiles.join("romm.pf"), a)?) } else { None };
                    slide::render_slide_adjusted(part, sp, self.flare, a, t.as_deref().unwrap_or(&sp.romm))
                }
            };
            let pos = Picture16Owned::Rgb(p);
            let r = output::to_u8(&pos.picture());
            return Ok((pos, r));
        }
        if let Some(o) = &self.oem {
            let (mut pos, u8s) = self.engine.render(self, o, i, part, adj, decisions)?;
            if !self.black_point {
                return Ok((pos, u8s));
            }
            match &mut pos {
                Picture16Owned::Rgb(a) => a.axis_iter_mut(Axis(2)).for_each(|ch| output::auto_black_point_within(ch, self.measure_inset)),
                Picture16Owned::Grey(a) => output::auto_black_point_within(a.view_mut(), self.measure_inset),
            }
            let u8s = output::to_u8(&pos.picture());
            return Ok((pos, u8s));
        }
        let p = fallback::invert_c41(part, self.base, &self.lut);
        if grey {
            let pos = Picture16Owned::Grey(colour::to_grey(p.view()));
            let r = output::to_u8(&pos.picture());
            return Ok((pos, r));
        }
        let r = match &self.rpd_jpeg {
            Some(t) => fallback::render_jpeg_default(p.view(), t),
            None => output::to_u8(&Picture16::Rgb(p.view())),
        };
        Ok((Picture16Owned::Rgb(p), r))
    }
}

/// A frame of the roll an engine analyses: an export crop, or a roll frame
/// no crop sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnalysisFrame {
    Crop(usize),
    Roll(usize),
}

/// The frames an engine analyses, in roll order, and each export crop's
/// index among them: every roll frame, the one an export crop sits on
/// (centres within half a frame, nearest first, one crop each) replaced by
/// that crop; crops on no roll frame added where their centres fall.
/// Without the roll, the crops alone.
fn analysis_set(centres: &[i64], roll: Option<&[i64]>, frame_w: usize) -> (Vec<AnalysisFrame>, Vec<usize>) {
    let roll = roll.unwrap_or(&[]);
    let mut pairs: Vec<(i64, usize, usize)> = (0..centres.len())
        .flat_map(|i| (0..roll.len()).map(move |j| (i, j)))
        .map(|(i, j)| ((centres[i] - roll[j]).abs(), i, j))
        .filter(|&(d, _, _)| d <= frame_w as i64 / 2)
        .collect();
    pairs.sort();
    let (mut on, mut taken) = (vec![None; centres.len()], vec![false; roll.len()]);
    for (_, i, j) in pairs {
        if on[i].is_none() && !taken[j] {
            on[i] = Some(j);
            taken[j] = true;
        }
    }
    // (position along the ribbon, frame)
    let mut all: Vec<(i64, AnalysisFrame)> = (0..roll.len()).filter(|&j| !taken[j]).map(|j| (roll[j], AnalysisFrame::Roll(j))).collect();
    all.extend((0..centres.len()).map(|i| (on[i].map_or(centres[i], |j| roll[j]), AnalysisFrame::Crop(i))));
    all.sort_by_key(|&(c, f)| (c, matches!(f, AnalysisFrame::Roll(_))));
    let order: Vec<AnalysisFrame> = all.into_iter().map(|(_, f)| f).collect();
    let mut map = vec![0; centres.len()];
    for (k, f) in order.iter().enumerate() {
        if let AnalysisFrame::Crop(i) = *f {
            map[i] = k;
        }
    }
    (order, map)
}

/// The export's quarter turns (counter-clockwise) from its `rotate`.
fn rot_k(rotate: i32) -> usize {
    rotate.div_euclid(90).rem_euclid(4) as usize
}

/// One exported frame, as [`export_frames_with`] hands it over.
pub struct Exported<'a> {
    /// 1-based, in the request's order.
    pub index: usize,
    /// The negative as rendered (cleaned and turned, 16-bit, uninverted).
    pub negative: ArrayView3<'a, u16>,
    /// The 16-bit positive.
    pub positive: Picture16<'a>,
    /// Its 8-bit rendering.
    pub rendered: ArrayView3<'a, u8>,
    /// Degrees clockwise that put it back as it lies on the negative ([`Orient::sheet_turn`]).
    pub sheet_turn: i32,
    /// The request's film, for the files' metadata.
    pub dx: Option<&'a Film>,
}

/// Stage 2: crop the cached ribbon at each centre, remove dust, balance,
/// render and write the TIFFs and JPEGs. Frames render in parallel, as many
/// as memory allows.
pub fn export_frames(env: &Env, req: &ExportRequest, progress: Option<Progress>) -> Result<Vec<FrameFiles>, String> {
    export_frames_reusing(env, req, None, progress)
}

/// As [`export_frames`], reusing `reuse`'s already-opened registered colour
/// engine when it matches `req` (same ribbon, boxes, rotation, engine, EEPROM,
/// and roll framing).
pub fn export_frames_reusing(
    env: &Env,
    req: &ExportRequest,
    reuse: Option<&Previewer>,
    progress: Option<Progress>,
) -> Result<Vec<FrameFiles>, String> {
    std::fs::create_dir_all(&env.work_dir).map_err(|e| format!("{}: {e}", env.work_dir.display()))?;
    env.clear_work(false);
    export_frames_with_reusing(env, req, reuse, progress, |f| {
        let k = f.index;
        let files = FrameFiles {
            index: k,
            raw_tiff: env.work_dir.join(format!("frame_{k:02}_raw.tif")),
            tiff: env.work_dir.join(format!("frame_{k:02}.tif")),
            jpg: env.work_dir.join(format!("frame_{k:02}.jpg")),
            thumb: env.work_dir.join(format!("thumb_{k:02}.jpg")),
            sheet_turn: f.sheet_turn,
        };
        // raw negative (uninverted, 16-bit), for inverting in another tool
        output::write_tiff16(&files.raw_tiff, &Picture16::Rgb(f.negative), f.dx)?;
        output::write_tiff16(&files.tiff, &f.positive, f.dx)?;
        output::write_jpeg(&files.jpg, f.rendered, 92, f.dx)?;
        output::write_jpeg(&files.thumb, output::thumbnail(f.rendered).view(), 85, None)?;
        Ok(files)
    })
}

/// [`export_frames`] with each frame handed to `save` as it is rendered (on the worker that rendered it),
/// instead of written into the work folder: the caller writes what it needs, where it needs it. Gives what
/// `save` gave, in the request's order.
pub fn export_frames_with<T: Send>(
    env: &Env,
    req: &ExportRequest,
    progress: Option<Progress>,
    save: impl Fn(&Exported) -> Result<T, String> + Sync,
) -> Result<Vec<T>, String> {
    export_frames_with_reusing(env, req, None, progress, save)
}

/// [`export_frames_with`], taking the registered engine's analysed roll from `reuse` when it fits.
fn export_frames_with_reusing<T: Send>(
    env: &Env,
    req: &ExportRequest,
    reuse: Option<&Previewer>,
    progress: Option<Progress>,
    save: impl Fn(&Exported) -> Result<T, String> + Sync,
) -> Result<Vec<T>, String> {
    export_frames_through(env, req, env.oem_path_for(req.color_engine), reuse, progress, save)
}

/// [`export_frames_with_reusing`] through `oem`.
fn export_frames_through<T: Send>(
    env: &Env,
    req: &ExportRequest,
    oem: Option<Oem>,
    reuse: Option<&Previewer>,
    progress: Option<Progress>,
    save: impl Fn(&Exported) -> Result<T, String> + Sync,
) -> Result<Vec<T>, String> {
    let npy = Npy::open(&req.ribbon)?;
    let rgb = npy.view3()?;
    let base_k = rot_k(req.rotate);
    let n = req.centres.len();
    let ribbon_rows = rgb.len_of(Axis(0));
    let frame_rows = req.frame_rows(ribbon_rows);
    let crops = row_views(rgb, &frame_rows);

    let ir_npy = if req.ice && env.ir_ribbon_path().is_file() { Some(Npy::open(&env.ir_ribbon_path())?) } else { None };
    let ir_rib = ir_npy.as_ref().map(|n| n.view2()).transpose()?;
    let ir_noise: Vec<f32> = if ir_rib.is_some() {
        ndarray_npy::read_npy::<_, ndarray::Array1<f32>>(env.ir_noise_path()).map_err(|e| e.to_string())?.to_vec()
    } else {
        vec![]
    };
    let dpi = ice::pakon_dpi(rgb.len_of(Axis(1)));

    // OEM scene balance of the confirmed frames against the whole roll.
    let roll = req.roll_rows(ribbon_rows).map(|r| row_views(rgb, &r));
    let reused_ext = reuse.and_then(|p| p.reusable_ext(env, req, ribbon_rows));
    let renderer = Renderer::new(env, req, &crops, roll.as_deref(), oem, reused_ext, progress)?;

    // frame `i` with its dust removed (when there is an IR plane), None without.
    let clean = |i: usize, part: ArrayView3<u16>| -> Option<Array3<u16>> {
        let ir_rib = ir_rib.as_ref()?;
        let (a, b) = frame_rows[i];
        let ir = ir_rib.slice(s![a..b, ..]);
        let (out, mask) = if env.dice { dice::clean_frame(part, ir) } else { ice::clean_frame(part, ir, &ir_noise, dpi) };
        let pct = 100.0 * mask.iter().filter(|&&m| m).count() as f64 / mask.len().max(1) as f64;
        eprintln!("ICE frame {} ({}): {pct:.2}% rebuilt", i + 1, if env.dice { "OEM" } else { "ours" });
        Some(out)
    };

    let render = |i: usize| -> Result<T, String> {
        let orient = req.orient.as_ref().and_then(|o| o.get(i).copied()).unwrap_or_default();
        // one copy of the frame: turned straight from the ribbon (or from the cleaned frame)
        let part = match clean(i, crops[i]) {
            Some(cleaned) => orient.apply(cleaned.view(), base_k).as_standard_layout().into_owned(),
            None => orient.apply(crops[i], base_k).as_standard_layout().into_owned(),
        };
        let adj = req.adjustments.as_ref().and_then(|a| a.get(i).copied().flatten());
        let (pos, rendered) = renderer.render(i, part.view(), adj.as_ref())?;
        save(&Exported {
            index: i + 1,
            negative: part.view(),
            positive: pos.picture(),
            rendered: rendered.view(),
            sheet_turn: orient.sheet_turn(),
            dx: req.dx_film.as_ref(),
        })
    };

    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let workers = n.min(cpus).min(env.export_workers()).max(1);
    let what = if ir_rib.is_some() { " (removing dust)" } else { "" };
    emit(progress, &format!("Exporting {n} frames{what}"), 0.0);
    let done = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<Result<T, String>> = {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let slots: Vec<Mutex<Option<Result<T, String>>>> = (0..n).map(|_| Mutex::new(None)).collect();
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    let r = render(i);
                    *lock(&slots[i]) = Some(r);
                    let d = done.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    emit(progress, &format!("Exported frame {d}/{n}{what}"), d as f64 / n.max(1) as f64);
                });
            }
        });
        slots.into_iter().map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()).expect("slot filled")).collect()
    };
    let frames = results.into_iter().collect::<Result<Vec<_>, _>>()?;
    emit(progress, "Done", 1.0);
    Ok(frames)
}

/// The long side, in pixels, the Adjust previews keep in memory (at most;
/// a crop is shrunk by a whole factor). Larger previews are shrunk from the
/// ribbon when asked for.
pub const PREVIEW_PX: usize = 1000;

/// `a` shrunk by `f` in both directions, each pixel the mean of its f×f
/// block (a partial block at the edges dropped; a side shorter than f is
/// one block).
fn shrink(a: ArrayView3<u16>, f: usize) -> Array3<u16> {
    let (h, w, c) = a.dim();
    if f <= 1 {
        return a.to_owned();
    }
    let (oh, ow) = ((h / f).max(1), (w / f).max(1));
    let (fh, fw) = (f.min(h), f.min(w));
    // a crop smaller than f in a direction adds up only what it has
    let area = (fh * fw) as u32;
    let mut out = Array3::<u16>::zeros((oh, ow, c));
    {
        use rayon::prelude::*;
        if c == 3 {
            if let Some(src) = a.as_slice() {
                let dst = out.as_slice_mut().expect("contiguous");
                let row_stride = w * 3;
                dst.par_chunks_exact_mut(ow * 3).enumerate().for_each(|(y, orow)| {
                    let y0 = y * f;
                    for x in 0..ow {
                        let x0 = x * f;
                        let mut sum = [0u32; 3];
                        for dy in 0..fh {
                            let base = (y0 + dy) * row_stride + x0 * 3;
                            for dx in 0..fw {
                                let p = base + dx * 3;
                                sum[0] += src[p] as u32;
                                sum[1] += src[p + 1] as u32;
                                sum[2] += src[p + 2] as u32;
                            }
                        }
                        orow[x * 3] = (sum[0] / area) as u16;
                        orow[x * 3 + 1] = (sum[1] / area) as u16;
                        orow[x * 3 + 2] = (sum[2] / area) as u16;
                    }
                });
                return out;
            }
        }
        out.axis_iter_mut(Axis(0)).into_par_iter().enumerate().for_each(|(y, mut row)| {
            for x in 0..ow {
                for k in 0..c {
                    let mut sum = 0u32;
                    for dy in 0..fh {
                        for dx in 0..fw {
                            sum += a[(y * f + dy, x * f + dx, k)] as u32;
                        }
                    }
                    row[(x, k)] = (sum / area) as u16;
                }
            }
        });
    }
    out
}

/// The whole factor that brings a crop's long side to `px` or under.
fn factor(dim: (usize, usize, usize), px: usize) -> usize {
    dim.0.max(dim.1).div_ceil(px.max(1)).max(1)
}

/// A crop shrunk from the ribbon for a large preview.
type BigCrop = std::sync::Arc<Array3<u16>>;

/// How many larger crops a [`Previewer`] keeps: a 2×2 page of them and a
/// few more for paging back and forth (~9 MB each at Base 16, factor 2).
const BIG_KEPT: usize = 8;

/// PSI 2.4: full-resolution RPD fields kept by the previewer, one per frame (~72 MB each as f32, about twice
/// that for a panorama): 2 with 8 GB of RAM or less (or unknown), 3 under 16 GB, 4 from 16 GB (a 2x2 view
/// then cycles through its frames without reading them again). Linux and Windows report a 16 GB machine as
/// ~15.3-15.8 GiB (firmware and GPU carve-outs), hence the 15 GiB threshold.
fn fields_kept(ram: Option<u64>) -> usize {
    match ram {
        Some(r) if r >= 15 << 30 => 4,
        Some(r) if r > 8 << 30 => 3,
        _ => 2,
    }
}

/// A frame's full-resolution RPD field (rows of interleaved R, G, B), shared between threads.
type Field = std::sync::Arc<Vec<Vec<f32>>>;

/// Renders of the export's frames, for adjusting them live: the crops
/// shrunk once, the scene balance of the roll worked out once, then any
/// frame rendered with any adjustment in milliseconds. No dust removal.
pub struct Previewer {
    renderer: Renderer,
    ribbon: PathBuf,
    /// Each box's ribbon rows.
    rows: Vec<(usize, usize)>,
    /// The ribbon's width (samples per row).
    cols: usize,
    /// Each crop shrunk to [`PREVIEW_PX`], and by what factor.
    small: Vec<(std::sync::Arc<Array3<u16>>, usize)>,
    /// The larger crops asked for last, per (frame, factor) (the last [`BIG_KEPT`]).
    big: Mutex<Lru<(usize, usize), BigCrop>>,
    /// The (frame, factor) crops being shrunk right now.
    big_busy: InFlight<(usize, usize)>,
    base_k: usize,
    /// Inputs `renderer.ext` was opened with, so `export_frames_reusing` can safely share it.
    ext_key: Option<ExtKey>,
    /// PSI 2.4: the EBP decisions of each frame's full-resolution render, per adjustment (lazily, once):
    /// a preview shrunk f times has no grain, so estimating on it gives other gamma / noise decisions
    /// than the export.
    /// At most [`DECISIONS_KEPT`], least recently used dropped first.
    decisions: Mutex<Lru<(usize, Adjust), Option<pakon_image::ebp::HqParams>>>,
    /// The (frame, adjustment) decisions being computed right now.
    decisions_busy: InFlight<(usize, Adjust)>,
    /// PSI 2.4: each frame's full-resolution RPD field before the slider offsets (density, matrix, SCP LUT
    /// and KCDFS shift: the slow part, and the ribbon read), for the last [`fields_kept`] frames.
    fields: Mutex<Lru<usize, Option<Field>>>,
    fields_busy: InFlight<usize>,
    /// Counts the [`Previewer::set_colour_lock`] changes: `fields` and `decisions` keep only what was
    /// computed under the current one.
    colour_epoch: std::sync::atomic::AtomicU64,
}

/// The previews of `req`'s frames.
pub fn previewer(env: &Env, req: &ExportRequest, progress: Option<Progress>) -> Result<Previewer, String> {
    let npy = Npy::open(&req.ribbon)?;
    let rgb = npy.view3()?;
    let rows = req.frame_rows(rgb.len_of(Axis(0)));
    let crops = row_views(rgb, &rows);
    let roll = req.roll_rows(rgb.len_of(Axis(0))).map(|r| row_views(rgb, &r));
    let renderer = Renderer::new(env, req, &crops, roll.as_deref(), env.oem_path_for(req.color_engine), None, progress)?;
    let ext_key = renderer.ext.as_ref().and_then(|_| ExtKey::from_req(env, req));
    emit(progress, "Preparing the previews", 0.5);
    let small = crops
        .iter()
        .map(|c| {
            let f = factor(c.dim(), PREVIEW_PX);
            (std::sync::Arc::new(shrink(c.view(), f)), f)
        })
        .collect();
    emit(progress, "Done", 1.0);
    Ok(Previewer {
        renderer,
        ribbon: req.ribbon.clone(),
        cols: rgb.len_of(Axis(1)),
        rows,
        small,
        big: Mutex::new(Lru::new(if env.low_memory { 1 } else { BIG_KEPT })),
        big_busy: InFlight::new(),
        base_k: rot_k(req.rotate),
        ext_key,
        decisions: Mutex::new(Lru::new(DECISIONS_KEPT)),
        decisions_busy: InFlight::new(),
        fields: Mutex::new(Lru::new(if env.low_memory { 1 } else { fields_kept(total_ram()) })),
        fields_busy: InFlight::new(),
        colour_epoch: std::sync::atomic::AtomicU64::new(0),
    })
}

impl Previewer {
    pub fn len(&self) -> usize {
        self.small.len()
    }
    pub fn is_empty(&self) -> bool {
        self.small.is_empty()
    }

    /// The roll's colour balance (the scene balance's colour, averaged over the frames), for
    /// [`ExportRequest::colour_lock`]; None without a scene balance.
    pub fn roll_colour(&self) -> Option<[f32; 3]> {
        self.renderer.roll_colour
    }

    /// Render every frame with the roll's colour balance ([`ExportRequest::colour_lock`]) or each with its own.
    /// What was kept from the other setting is dropped.
    pub fn set_colour_lock(&self, on: bool) {
        let mut fields = lock(&self.fields);
        let mut decisions = lock(&self.decisions);
        if self.renderer.colour_locked.swap(on, std::sync::atomic::Ordering::SeqCst) != on {
            self.colour_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            fields.clear();
            decisions.clear();
        }
    }

    /// Drop the full-resolution fields and the larger crops kept for previews (an export is about to need the
    /// memory); they are made again when a preview asks for them.
    pub fn release_kept(&self) {
        lock(&self.fields).clear();
        lock(&self.big).clear();
        if let Some((e, _)) = &self.renderer.ext {
            e.release_kept();
        }
    }

    /// Return the already-opened registered colour engine if it was built for the same
    /// ribbon, rotation, engine, EEPROM, and roll framing as `req`, and every requested
    /// box matches a box in `self.rows` (exact match or subset export).
    fn reusable_ext(&self, env: &Env, req: &ExportRequest, ribbon_rows: usize) -> Option<SharedExt> {
        let (eng, map) = self.renderer.ext.as_ref()?;
        let want_key = ExtKey::from_req(env, req)?;
        if self.ext_key.as_ref() != Some(&want_key)
            || self.ribbon != req.ribbon
            || self.base_k != rot_k(req.rotate)
        {
            return None;
        }
        let want_rows = req.frame_rows(ribbon_rows);
        if self.rows == want_rows {
            return Some((eng.clone(), map.clone()));
        }
        let mut sub_map = Vec::with_capacity(want_rows.len());
        for box_rows in &want_rows {
            let j = self.rows.iter().position(|r| r == box_rows)?;
            sub_map.push(map[j]);
        }
        Some((eng.clone(), sub_map))
    }

    /// Frame `i`'s negative with its long side at `px` or under: the kept
    /// one when that is enough, else shrunk from the ribbon (the last
    /// [`BIG_KEPT`] of those kept). The shrinking runs outside the lock, so
    /// frames shrink side by side; two asks for the same one shrink it once.
    fn crop(&self, i: usize, px: usize) -> Result<(std::sync::Arc<Array3<u16>>, usize), String> {
        let (small, small_f) = self.small.get(i).ok_or_else(|| format!("no frame {}", i + 1))?;
        let (a, b) = self.rows[i];
        let f = factor((b - a, self.cols, 3), px);
        if f >= *small_f {
            return Ok((small.clone(), *small_f));
        }
        let c = cached(&self.big, &self.big_busy, (i, f), || {
            let npy = Npy::open(&self.ribbon)?;
            let rgb = npy.view3()?;
            Ok::<_, String>(std::sync::Arc::new(shrink(rgb.slice(s![a..b, .., ..]), f)))
        })?;
        Ok((c, f))
    }

    /// The EBP decisions of frame `i`'s full-resolution render with `adj` (sharpness left out: it hardly
    /// moves them), computed once per (frame, adjustment).
    fn decisions_for(&self, i: usize, adj: Option<&Adjust>) -> Result<Option<pakon_image::ebp::HqParams>, String> {
        if !self.renderer.has_decisions() {
            return Ok(None);
        }
        // The field the decisions come from moves only with the red / green / blue + brightness offsets
        // (contrast and sharpness are zeroed by the caller): key and compute on those alone, so equivalent
        // slider combinations share one entry. The sums reach +-2000: nothing downstream may `clean()` them
        // (that clamps each to +-1000); `Adjust::offsets` takes them as they are.
        let adj = adj
            .map(|a| Adjust { red: a.red + a.brightness, green: a.green + a.brightness, blue: a.blue + a.brightness, ..Adjust::default() })
            .filter(|a| *a != Adjust::default());
        let adj = adj.as_ref();
        let key = (i, adj.copied().unwrap_or_default());
        // A decision is ~160 bytes: keep many, and drop the least recently used first (a settled frame stays
        // while drag steps age out). The main pane and the filmstrip ask for the same key at once: one computes.
        let epoch = self.colour_epoch.load(std::sync::atomic::Ordering::SeqCst);
        cached_epoch(&self.decisions, &self.decisions_busy, &self.colour_epoch, epoch, key, || {
            let Some(base) = self.field_for(i, epoch)? else { return Ok(None) };
            Ok(self.renderer.decisions_from(&base, adj))
        })
    }

    /// Frame `i`'s full-resolution PSI 2.4 RPD field with no adjustment, which [`Previewer::decisions_for`]
    /// shifts by the sliders' offsets: read from the ribbon once per frame (while kept).
    fn field_for(&self, i: usize, epoch: u64) -> Result<Option<Field>, String> {
        cached_epoch(&self.fields, &self.fields_busy, &self.colour_epoch, epoch, i, || {
            let (a, b) = self.rows[i];
            let npy = Npy::open(&self.ribbon)?;
            let rgb = npy.view3()?;
            let full = rgb.slice(s![a..b, .., ..]);
            let oriented = Orient::default().apply(full, self.base_k);
            let part = oriented.as_standard_layout();
            Ok(self.renderer.field(i, part.view(), None).map(std::sync::Arc::new))
        })
    }

    /// Frame `i` (0-based) rendered with `adj` and `orient`, its long side
    /// at `px` or under, as 8-bit `(H, W, 3)` (or `(H, W, 1)` for grey). The
    /// 3×3 sharpening mask on a picture shrunk f times reaches f times further
    /// across it, so its amount is divided by f: close to what the full frame
    /// shows, not the same.
    pub fn render_rgb(&self, i: usize, adj: Option<&Adjust>, orient: Orient, px: usize) -> Result<Array3<u8>, String> {
        let (crop, f) = self.crop(i, px)?;
        if let Some((e, map)) = &self.renderer.ext {
            let part = orient.apply(crop.view(), self.base_k).as_standard_layout().into_owned();
            // the engine renders the colour; the levels come after, as in Renderer::render_with
            let colour_adj = adj.and_then(|a| a.without_levels());
            let mut rendered = e.render_preview_u8(map[i], part.view(), colour_adj.as_ref(), f)?;
            if let Some(lv) = adj.and_then(|a| a.levels()) {
                let t8: Vec<u8> = (0..=255u32).map(|v| (lv(v as f32 / 255.0) * 255.0).round() as u8).collect();
                rendered.mapv_inplace(|v| t8[v as usize]);
            }
            return Ok(rendered);
        }
        let adj = adj.and_then(|a| a.built_in());
        let adj_full = adj.and_then(|a| Adjust { sharpness: 0, contrast: 0, saturation: 0, tone: Tone::None, ..a }.clean());
        let adj = adj.and_then(|a| Adjust { sharpness: a.sharpness / f as i32, ..a }.clean());
        let adj = adj.as_ref();
        let oriented = orient.apply(crop.view(), self.base_k);
        let part = oriented.as_standard_layout();
        let decisions = if f > 1 { self.decisions_for(i, adj_full.as_ref())? } else { None };
        let (_, rendered) = self.renderer.render_with(i, part.view(), adj, decisions.as_ref())?;
        Ok(rendered)
    }

    /// Frame `i` (0-based) rendered with `adj` and `orient`, its long side
    /// at `px` or under, as a JPEG.
    pub fn jpeg(&self, i: usize, adj: Option<&Adjust>, orient: Orient, px: usize) -> Result<Vec<u8>, String> {
        let rendered = self.render_rgb(i, adj, orient, px)?;
        output::jpeg_bytes(rendered.view(), 88, None)
    }
}

/// `make_contact_sheet` into the work folder; the path, or None with no frames.
pub fn contact_sheet(env: &Env, frames: &[FrameFiles]) -> Result<Option<PathBuf>, String> {
    let items: Vec<(usize, &Path, i32)> = frames.iter().map(|f| (f.index, f.jpg.as_path(), f.sheet_turn)).collect();
    let path = env.work_dir.join("contact_sheet.jpg");
    Ok(output::write_contact_sheet(&path, &items)?.then_some(path))
}

#[cfg(test)]
mod colour_lock_tests {
    use super::mean_colour;

    #[test]
    fn mean_colour_is_the_shifts_less_their_density() {
        // frame 1: density 10, colour (+5, 0, -5); frame 2: density -20, colour (-1, +2, -1)
        let c = mean_colour(&[[15.0, 10.0, 5.0], [-21.0, -18.0, -21.0]]).unwrap();
        for (got, want) in c.iter().zip([2.0, 1.0, -3.0]) {
            assert!((got - want).abs() < 1e-4, "{c:?}");
        }
        assert!((c.iter().sum::<f32>()).abs() < 1e-4);
        assert!(mean_colour(&[]).is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The scanner's model from a calibration record, and which scans get the red-to-infrared correction.
    #[test]
    fn red_comes_out_of_the_base_f135s_infrared_only() {
        let flat = |v: serde_json::Value| -> FlatJson {
            let mut o = serde_json::json!({"line_px": 0, "px0": 0, "black_px": 0, "dark": [], "bright": [], "base": 16, "ir_lane": true});
            o.as_object_mut().unwrap().extend(v.as_object().unwrap().clone());
            serde_json::from_value(o).unwrap()
        };
        // before the model was recorded: the duties of serial 2233 (F-135) and 17157 (F-135+)
        let base = flat(serde_json::json!({"duties": [1183, 654, 303, 1476], "scan_duties": [1648, 1643, 1572, 1476]}));
        let plus = flat(serde_json::json!({"duties": [378, 235, 81, 545], "scan_duties": [527, 590, 420, 545]}));
        assert_eq!((scanned_on(&base), scanned_on(&plus)), (Some(Model::F135), None));
        // the F-135+'s longest: its line period 599 less 2
        let at = |d: u32| scanned_on(&flat(serde_json::json!({"scan_duties": [d, 1, 1, 1]})));
        assert_eq!((at(597), at(598)), (None, Some(Model::F135)));
        // the recorded model wins
        let named = |m: &str| scanned_on(&flat(serde_json::json!({"model": m, "scan_duties": [1648, 1643, 1572, 1476]})));
        assert_eq!((named("F-135"), named("F-135+"), named("?")), (Some(Model::F135), Some(Model::F135Plus), None));
        // the first records name neither base nor layout
        let mut first = base.clone();
        (first.base, first.ir_lane, first.scan_duties) = (None, None, None);
        assert_eq!(scanned_on(&first), Some(Model::F135));
        // nothing to go by
        assert_eq!(scanned_on(&flat(serde_json::json!({}))), None);

        let mut env = Env::from_env_with_eeprom(Path::new("."), None);
        (env.dice, env.ir_crosstalk) = (true, true);
        let all = [FilmKind::C41, FilmKind::Bw, FilmKind::Bwc41, FilmKind::Slide];
        assert_eq!(all.map(|f| red_in_ir(&env, f, &base)), [true, false, false, false]);
        assert_eq!(all.map(|f| red_in_ir(&env, f, &plus)), [false; 4]);
        env.dice = false; // our own dust removal
        assert!(!red_in_ir(&env, FilmKind::C41, &base));
        (env.dice, env.ir_crosstalk) = (true, false);
        assert!(!red_in_ir(&env, FilmKind::C41, &base));
    }

    /// Scene film base is skipped when no flat field ran or the scan was a slide (open gate below 64300).
    #[test]
    fn scene_film_base_needs_a_full_scale_open_gate() {
        let with_film = |film: Option<&str>| -> FlatJson {
            let mut o = serde_json::json!({"line_px": 0, "px0": 0, "black_px": 0, "dark": [], "bright": []});
            if let Some(f) = film {
                o.as_object_mut().unwrap().insert("film".into(), f.into());
            }
            serde_json::from_value(o).unwrap()
        };
        assert!(!gate_at_full_scale(None), "no flat field (e.g. replayed OEM scan)");
        assert!(!gate_at_full_scale(Some(&with_film(Some("slide")))), "slide processed as negative");
        for film in [None, Some("c41"), Some("bw"), Some("bwc41")] {
            assert!(gate_at_full_scale(Some(&with_film(film))), "film={film:?}");
        }
        // with measure_dmin false, sba_inputs returns no dmin even on a strip full of 48900 open gate
        let env = Env::from_env_with_eeprom(Path::new("."), None);
        let oem = plain_oem();
        let strip = Array3::from_elem((4000, 1000, 3), 48900u16);
        assert!(sba_inputs(&env, Path::new("x.raw"), strip.view(), &[], Format::Full, Some(&oem), true).1.is_some());
        assert_eq!(sba_inputs(&env, Path::new("x.raw"), strip.view(), &[], Format::Full, Some(&oem), false).1, None);
    }

    #[test]
    fn analysis_set_takes_the_roll() {
        use AnalysisFrame::*;
        // crops on roll frames 1 and 3 (one moved a little), one between frames, none for 0 and 2
        let (order, map) = analysis_set(&[2000, 4100, 3600], Some(&[0, 1000, 2000, 3000, 4000]), 1000);
        assert_eq!(order, vec![Roll(0), Roll(1), Crop(0), Roll(3), Crop(2), Crop(1)]);
        assert_eq!(map, vec![2, 5, 4]);
        // crops matching the roll exactly: the roll itself
        let (order, map) = analysis_set(&[0, 1000], Some(&[0, 1000]), 1000);
        assert_eq!((order, map), (vec![Crop(0), Crop(1)], vec![0, 1]));
        // no roll: the crops
        assert_eq!(analysis_set(&[5, 1], None, 1000).1, vec![1, 0]);
    }

    /// A fake decodable archive for `serial`, `age` seconds old.
    #[cfg(unix)] // its tests set a folder's mtime
    fn fake_archive(root: &Path, name: &str, serial: u64, age: u64) -> PathBuf {
        let d = root.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("eeprom_0x52_sectionA_primary.bin"), [0u8; 4]).unwrap();
        std::fs::write(d.join("report.json"), format!(r#"{{"decodable": true, "decoded": {{"serial": {serial}}}}}"#)).unwrap();
        let t = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
        std::fs::File::open(&d).unwrap().set_modified(t).unwrap();
        d
    }

    #[test]
    fn raw_serial_reads_the_flat_section() {
        let dir = std::env::temp_dir().join(format!("pakon-roll-raw-serial-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("scan.raw");
        assert_eq!(raw_serial(&raw), None); // no flat.json (PakonScan, TLX, TIFF)
        std::fs::write(dir.join("scan.raw.flat.json"), r#"{"version": 1, "serial": 1111, "base": 16}"#).unwrap();
        assert_eq!(raw_serial(&raw), Some(1111));
        std::fs::write(dir.join("scan.raw.flat.json"), r#"{"film": "slide"}"#).unwrap();
        assert_eq!(raw_serial(&raw), None);
        std::fs::write(dir.join("scan.raw.flat.json"), "not json").unwrap();
        assert_eq!(raw_serial(&raw), None);
        std::fs::remove_file(dir.join("scan.raw.flat.json")).unwrap();
        pakon_sidecar::set(&raw, pakon_sidecar::Section::Flat, serde_json::json!({"serial": 2222, "base": 16})).unwrap();
        assert_eq!(raw_serial(&raw), Some(2222)); // the sidecar's flat section
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)] // sets a folder's mtime
    #[test]
    fn eeprom_choice_order() {
        let root = std::env::temp_dir().join(format!("pakon-roll-eeprom-choice-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let a = fake_archive(&root, "F135PLUS-1111-20261125", 1111, 3600);
        let choose = |raw, conn| choose_eeprom_in(None, &root, raw, conn);
        // one unit here: a raw with no serial takes it; a raw from another unit borrows it, with a warning
        assert_eq!(choose(None, None), EepromChoice { dir: Some(a.clone()), why: EepromWhy::OnlyUnit(Some(1111)) });
        let c = choose(Some(999), None);
        assert_eq!(c, EepromChoice { dir: Some(a.clone()), why: EepromWhy::Missing(999) });
        assert_eq!(c.missing_serial(), Some(999));
        assert!(c.is_missing() && c.stands_in() && c.describe().contains("No saved calibration for scanner #999 — using #1111 (F135PLUS-1111-20261125) instead."));
        let b = fake_archive(&root, "F135-2222-20261207", 2222, 60);
        // the raw's serial first, over the connected scanner's and the newest
        assert_eq!(choose(Some(1111), Some(2222)), EepromChoice { dir: Some(a.clone()), why: EepromWhy::Raw(1111) });
        assert!(choose(Some(1111), None).describe().contains("Using calibration for scanner #1111"));
        assert!(!choose(Some(1111), None).is_missing() && !choose(Some(1111), None).stands_in());
        // no serial in the raw: the connected scanner's
        assert_eq!(choose(None, Some(1111)), EepromChoice { dir: Some(a.clone()), why: EepromWhy::Connected(1111) });
        // the raw's unit has no archive: the connected scanner's stands in, else the newest
        assert_eq!(choose(Some(999), Some(1111)), EepromChoice { dir: Some(a.clone()), why: EepromWhy::Missing(999) });
        assert_eq!(choose(Some(999), None), EepromChoice { dir: Some(b.clone()), why: EepromWhy::Missing(999) });
        // no serial, no scanner, two units: the newest, with a warning
        let c = choose(None, None);
        assert_eq!(c, EepromChoice { dir: Some(b.clone()), why: EepromWhy::Unknown });
        assert!(c.is_missing() && !c.stands_in()); // the roll's unit is not known: it may be this one
        assert_eq!(choose(None, Some(999)).why, EepromWhy::Unknown);
        // the scanner's own archive keeps the newest fallback
        assert_eq!(find_eeprom_dir_in(&root, None), Some(b.clone()));
        // the override wins over everything
        let c = choose_eeprom_in(Some(a.clone()), &root, Some(2222), Some(2222));
        assert_eq!(c, EepromChoice { dir: Some(a.clone()), why: EepromWhy::Override });
        // no archives at all
        let c = choose_eeprom_in(None, &root.join("none"), Some(2222), None);
        assert_eq!(c, EepromChoice { dir: None, why: EepromWhy::Missing(2222) });
        assert!(c.describe().ends_with("no other scanner is saved here."));
        assert_eq!(choose_eeprom_in(None, &root.join("none"), None, None), EepromChoice { dir: None, why: EepromWhy::None });
        // one archive with no report.json (copied in by hand): the only one, and named as the stand-in
        let solo = root.join("solo");
        let s = solo.join("F135-copied");
        std::fs::create_dir_all(&s).unwrap();
        std::fs::write(s.join("eeprom_0x52_sectionA_primary.bin"), [0u8; 4]).unwrap();
        assert_eq!(choose_eeprom_in(None, &solo, None, None), EepromChoice { dir: Some(s.clone()), why: EepromWhy::OnlyUnit(None) });
        assert!(choose_eeprom_in(None, &solo, Some(9999), None).describe().ends_with("No saved calibration for scanner #9999 — using F135-copied instead."));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn raw_matrices_from_the_flat_section() {
        let dir = std::env::temp_dir().join(format!("pakon-roll-raw-matrices-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("scan.raw");
        let mut neg = colour::psi24_neg_matrix_default();
        neg[1][7] = 1.0e-7 / 3.0; // an f32 that needs all its digits
        let pos = colour::pos_matrix_default();
        pakon_sidecar::set(&raw, pakon_sidecar::Section::Flat, serde_json::json!({"serial": 1111})).unwrap();
        assert_eq!(raw_matrices(&raw), None); // an older scan
        let mut env = Env::from_env_with_eeprom(&dir, None);
        assert!(env.matrices().is_none());
        pakon_sidecar::set(&raw, pakon_sidecar::Section::Flat, serde_json::json!({"serial": 1111, "neg_matrix": neg, "pos_matrix": pos})).unwrap();
        let m = raw_matrices(&raw).unwrap();
        assert_eq!(m, UnitMatrices { neg, pos }); // bit for bit through the JSON
        env.unit_matrices = Some(m);
        assert_eq!(env.matrices(), Some(Ok(m)));
        pakon_sidecar::set(&raw, pakon_sidecar::Section::Flat, serde_json::json!({"neg_matrix": [[1.0]], "pos_matrix": pos})).unwrap();
        assert_eq!(raw_matrices(&raw), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lru_drops_only_the_least_recently_used() {
        let mut c = Lru::new(3);
        for k in 0..3 {
            c.insert(k, k * 10);
        }
        assert_eq!(c.get(&0), Some(0)); // 0 is now the most recent
        c.insert(1, 11); // a second compute of the same key: no duplicate in the order
        assert_eq!((c.map.len(), c.order.len()), (3, 3));
        c.insert(3, 30); // drops 1, the least recently used
        assert_eq!((c.get(&1), c.get(&0), c.get(&2), c.get(&3)), (None, Some(0), Some(20), Some(30)));
        assert_eq!((c.map.len(), c.order.len()), (3, 3));
    }

    /// A second thread that misses a key the first one is computing waits for that result (no second
    /// compute); when the first one fails or panics, the second computes it itself instead of waiting forever.
    #[test]
    fn cached_computes_a_key_once_for_threads_that_miss_it_at_once() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        use std::sync::mpsc;
        use std::time::Duration;
        // how the first computation ends: 0 its value, 1 an error, 2 a panic
        for ending in 0..3 {
            let (cache, busy, calls) = (Mutex::new(Lru::new(4)), InFlight::new(), AtomicUsize::new(0));
            let (cache, busy, calls) = (&cache, &busy, &calls);
            let (started_tx, started_rx) = mpsc::channel();
            let (go_tx, go_rx) = mpsc::channel::<()>();
            std::thread::scope(|s| {
                let first = s.spawn(move || {
                    cached(cache, busy, 7, || {
                        calls.fetch_add(1, SeqCst);
                        started_tx.send(()).unwrap();
                        go_rx.recv().unwrap();
                        match ending {
                            0 => Ok(70),
                            1 => Err("failed".to_string()),
                            _ => panic!("first computation panics (expected by the test)"),
                        }
                    })
                });
                started_rx.recv().unwrap();
                let second = s.spawn(move || {
                    cached(cache, busy, 7, || {
                        calls.fetch_add(1, SeqCst);
                        Ok::<i32, String>(71)
                    })
                });
                // the second one waits on the key, it does not compute
                std::thread::sleep(Duration::from_millis(200));
                assert!(!second.is_finished(), "ending {ending}: the second request did not wait");
                assert_eq!(calls.load(SeqCst), 1);
                go_tx.send(()).unwrap();
                let first = first.join();
                let second = second.join().expect("the second request returns");
                match ending {
                    0 => {
                        assert_eq!(first.unwrap(), Ok(70));
                        assert_eq!((second, calls.load(SeqCst)), (Ok(70), 1));
                    }
                    1 => {
                        assert_eq!(first.unwrap(), Err("failed".to_string()));
                        assert_eq!((second, calls.load(SeqCst)), (Ok(71), 2));
                    }
                    _ => {
                        assert!(first.is_err());
                        assert_eq!((second, calls.load(SeqCst)), (Ok(71), 2));
                    }
                }
            });
            assert!(busy.keys.lock().unwrap().is_empty(), "ending {ending}: a key is left claimed");
            // and now it is kept
            assert_eq!(cached(cache, busy, 7, || Err("not again".to_string())), Ok(if ending == 0 { 70 } else { 71 }));
        }
    }

    #[test]
    fn cached_epoch_rejects_stale_insert_after_epoch_bump() {
        use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
        use std::sync::mpsc;

        let cache = Mutex::new(Lru::new(4));
        let busy = InFlight::new();
        let epoch = AtomicU64::new(0);
        let (started_tx, started_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel();

        let (cache, busy, epoch) = (&cache, &busy, &epoch);
        std::thread::scope(|s| {
            let e0 = epoch.load(SeqCst);
            let h = s.spawn(move || {
                cached_epoch(cache, busy, epoch, e0, 1usize, || {
                    started_tx.send(()).unwrap();
                    go_rx.recv().unwrap();
                    Ok::<_, String>("stale")
                })
            });
            started_rx.recv().unwrap();
            // Simulate set_colour_lock bumping the epoch and clearing cache while compute is in flight
            {
                let mut g = lock(cache);
                epoch.fetch_add(1, SeqCst);
                g.clear();
            }
            go_tx.send(()).unwrap();
            assert_eq!(h.join().unwrap(), Ok("stale"));
        });
        assert!(lock(cache).get(&1usize).is_none(), "stale computation must not poison cache");

        // Fresh epoch computes and caches normally
        let e1 = epoch.load(SeqCst);
        assert_eq!(cached_epoch(cache, busy, epoch, e1, 1usize, || Ok::<_, String>("fresh")), Ok("fresh"));
        assert_eq!(lock(cache).get(&1usize), Some("fresh"));
    }

    /// A PSI 2.4 renderer on made-up OEM data (a curved matrix, SCP LUTs, per-frame KCDFS shifts), enough
    /// to run its field and decisions.
    pub(crate) fn psi24_test_renderer(frames: usize) -> Renderer {
        let mut negmat: Matrix = [[0.0; 10]; 3];
        for c in 0..3 {
            negmat[c][c] = 0.55 + 0.05 * c as f32;
            negmat[c][(c + 1) % 3] = -0.04;
            negmat[c][3 + c] = 0.000_02;
            negmat[c][9] = -600.0 + 150.0 * c as f32;
        }
        let mut scp = Box::new([[0u16; 4096]; 3]);
        for c in 0..3 {
            for (i, v) in scp[c].iter_mut().enumerate() {
                let x = i as f64 / 4095.0;
                *v = (4095.0 * x.powf(0.8 + 0.1 * c as f64)).round() as u16;
            }
        }
        let shifts = (0..frames).map(|i| [40.0 * i as f32 - 90.0, 25.5, 130.25 - 10.0 * i as f32]).collect();
        Renderer {
            engine: ColorEngine::Psi24.engine(),
            grey: false,
            base: [60000.0, 50000.0, 40000.0],
            flare: None,
            rpd_balance: None,
            profiles: PathBuf::new(),
            slide: None,
            oem: Some(Oem { negmat, lut: colour::c41_lut(), table: Table::from_u8(52, ColorEngine::Psi24.rpd_table_bytes()).unwrap(), cmm: None }),
            lut: colour::c41_lut(),
            rpd_jpeg: None,
            shifts: Some(shifts),
            roll_colour: None,
            colour_locked: std::sync::atomic::AtomicBool::new(false),
            scp_smooth: Some(colour::smooth_scp(&scp, 9)),
            scp_luts: Some(scp),
            tables: TableCache::new(),
            srgb_tables: TableCache::new(),
            tones: None,
            aggr: None,
            citras: false,
            pfd: false,
            frames: None,
            fugc: None,
            falloff: None,
            nra: None,
            psi3_ebp: false,
            ebp_noise: true,
            black_point: false,
            measure_inset: 0.0,
            ext: None,
        }
    }

    /// The previewer's decisions, from a kept per-frame field shifted by the sliders, are bit-identical to
    /// computing the field with the offsets in from the ribbon (what it did before), including offsets that
    /// push the field into both clamps.
    #[test]
    fn psi24_decisions_from_a_kept_field_are_bit_identical() {
        let (frame_h, cols, frames) = (140, 96, 2);
        let ribbon = Array3::from_shape_fn((frame_h * frames, cols, 3), |(y, x, c)| {
            // a gradient across the full raw range, with a hash for texture
            let h = (y * 7919 + x * 104_729 + c * 1_299_709) % 9973;
            (300 + (y * 230 + x * 410 + c * 3000) % 60000 + h) as u16
        });
        let dir = std::env::temp_dir().join(format!("pakon-roll-test-{}-psi24-fields", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ribbon.npy");
        write_npy(&path, &ribbon).unwrap();
        let base_k = 1;
        let p = Previewer {
            renderer: psi24_test_renderer(frames),
            ribbon: path.clone(),
            rows: (0..frames).map(|i| (i * frame_h, (i + 1) * frame_h)).collect(),
            cols,
            small: (0..frames).map(|_| (std::sync::Arc::new(Array3::zeros((1, 1, 3))), 1)).collect(),
            big: Mutex::new(Lru::new(BIG_KEPT)),
        big_busy: InFlight::new(),
            base_k,
            ext_key: None,
            decisions: Mutex::new(Lru::new(DECISIONS_KEPT)),
            decisions_busy: InFlight::new(),
            fields: Mutex::new(Lru::new(2)),
            fields_busy: InFlight::new(),
            colour_epoch: std::sync::atomic::AtomicU64::new(0),
        };
        let adjs = [
            None,
            Some(Adjust { red: 100, ..Default::default() }),
            Some(Adjust { red: 900, green: -40, blue: 3, brightness: 1000, ..Default::default() }),
            Some(Adjust { red: -1000, green: -1000, blue: -1000, brightness: -1000, ..Default::default() }),
            Some(Adjust { green: 7, brightness: -350, ..Default::default() }),
            Some(Adjust { red: 50, brightness: -50, ..Default::default() }), // no offset at all
        ];
        for i in 0..frames {
            let (a, b) = p.rows[i];
            let part = Orient::default().apply(ribbon.slice(s![a..b, .., ..]), base_k).as_standard_layout().into_owned();
            for adj in &adjs {
                // decisions_for's key: the offsets alone
                let folded = adj
                    .map(|a| Adjust { red: a.red + a.brightness, green: a.green + a.brightness, blue: a.blue + a.brightness, ..Adjust::default() })
                    .filter(|a| *a != Adjust::default());
                // the 8-bit planes entering EBP, value for value: from the field with the offsets in, and from
                // the unshifted field shifted while the CMM reads it
                let direct = pakon_image::psi24::pre_ebp(&p.renderer.field(i, part.view(), folded.as_ref()).unwrap());
                let base = p.renderer.field(i, part.view(), None).unwrap();
                let shifted = match &folded {
                    Some(f) => pakon_image::psi24::pre_ebp_shifted(&base, f.offsets()),
                    None => pakon_image::psi24::pre_ebp(&base),
                };
                assert!(direct.p == shifted.p, "frame {i} {adj:?}: the 8-bit planes differ");
                // and the decisions, through the previewer (kept field, cache) against the reference
                let want = p.renderer.decisions(i, part.view(), folded.as_ref()).unwrap();
                let got = p.decisions_for(i, adj.as_ref()).unwrap().unwrap();
                assert_eq!(format!("{got:?}"), format!("{want:?}"), "frame {i} {adj:?}");
                assert_eq!((got.gamma.to_bits(), got.nv.to_bits(), got.bp_mean.to_bits()), (want.gamma.to_bits(), want.nv.to_bits(), want.bp_mean.to_bits()));
            }
        }
        // one field per frame, read once
        assert_eq!(p.fields.lock().unwrap().map.len(), frames);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Without the unit's archive PSI 2.4 renders through its generic matrix and PSI 3 has no OEM path; an
    /// archive that does not decode gives neither one.
    #[test]
    fn engines_without_the_units_archive() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut env = Env::from_env(&repo, None);
        env.eeprom_dir = None;
        // Without an archive, both PSI 3 and PSI 2.4 fall back to the per-model Pakon default matrix (F-135+ by default).
        for e in ColorEngine::ALL {
            assert!(env.adjustable(e), "{e:?}");
            assert_eq!(env.oem_path_for(e).unwrap().negmat, colour::f135plus_neg_matrix_default(), "{e:?}");
        }
        // When the scan is known to be from a base F-135, the F-135 default matrix is chosen.
        env.scan_model = Some(Model::F135);
        for e in ColorEngine::ALL {
            assert_eq!(env.oem_path_for(e).unwrap().negmat, colour::f135_neg_matrix_default(), "{e:?}");
        }
        assert_eq!(env.ext_neg_matrix(), Some(colour::f135_neg_matrix_default()));
        // pakon-invert (generic_matrix = true) keeps Kodak's linear matrix for non-Pakon scans.
        env.generic_matrix = true;
        assert_eq!(env.oem_path_for(ColorEngine::Psi3).unwrap().negmat, colour::psi24_neg_matrix_default());
        env.generic_matrix = false;
        // A broken / empty explicit archive directory still refuses rather than silently ignoring it.
        let dir = std::env::temp_dir().join(format!("pakon-roll-no-archive-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        env.eeprom_dir = Some(dir.clone());
        for e in ColorEngine::ALL {
            assert!(!env.adjustable(e) && env.oem_path_for(e).is_none(), "{e:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn raw_model_reads_model_or_duties() {
        let dir = std::env::temp_dir().join(format!("pakon-roll-raw-model-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("scan.raw");
        assert_eq!(raw_model(&raw), None);
        pakon_sidecar::set(&raw, pakon_sidecar::Section::Flat, serde_json::json!({"model": "F-135"})).unwrap();
        assert_eq!(raw_model(&raw), Some(Model::F135));
        pakon_sidecar::set(&raw, pakon_sidecar::Section::Flat, serde_json::json!({"model": "F-135+"})).unwrap();
        assert_eq!(raw_model(&raw), Some(Model::F135Plus));
        // Older scan without model: inferred from base F-135 scan duties
        pakon_sidecar::set(&raw, pakon_sidecar::Section::Flat, serde_json::json!({"base": 16, "ir_lane": true, "scan_duties": [1648, 1643, 1572, 1476]})).unwrap();
        assert_eq!(raw_model(&raw), Some(Model::F135));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A thread that panics while holding a cache leaves it usable: the next ask computes and keeps as usual.
    #[test]
    fn cached_works_after_a_panic_poisoned_the_cache() {
        let cache = Mutex::new(Lru::new(4));
        let busy = InFlight::new();
        cached(&cache, &busy, 1, || Ok::<_, String>(10)).unwrap();
        std::thread::scope(|t| {
            let r = t.spawn(|| {
                let _g = cache.lock().unwrap();
                panic!("a render failed");
            });
            assert!(r.join().is_err());
        });
        assert!(cache.is_poisoned());
        assert_eq!(cached(&cache, &busy, 1, || Err("kept".to_string())), Ok(10));
        assert_eq!(cached(&cache, &busy, 2, || Ok::<_, String>(20)), Ok(20));
    }

    #[test]
    fn fields_kept_by_memory() {
        let gb = |n: u64| Some(n << 30);
        assert_eq!([None, gb(4), gb(8), gb(12), gb(15), gb(16), gb(64)].map(fields_kept), [2, 2, 2, 3, 4, 4, 4]);
    }

    #[test]
    fn frames_at_once_by_memory() {
        let gb = |n: u64| n << 30;
        for (ram, cpus, want) in [(2, 8, 2), (3, 8, 3), (4, 8, 4), (8, 2, 2), (48, 14, 4), (8, 1, 1)] {
            assert_eq!(workers_for(gb(ram), cpus), want, "{ram} GB, {cpus} cores");
        }
        let mut env = Env::from_env(Path::new("."), None);
        env.export_threads = None;
        env.low_memory = true;
        assert_eq!(env.export_workers(), 2);
        env.export_threads = Some(8);
        assert_eq!(env.export_workers(), 8);
    }

    #[test]
    fn crop_rows_like_python() {
        assert_eq!(crop_rows(10000, 5000, 3000), (3500, 6500));
        assert_eq!(crop_rows(10000, 100, 3000), (0, 3000));
        assert_eq!(crop_rows(10000, 9900, 3000), (7000, 10000));
        assert_eq!(crop_rows(2000, 1000, 3000), (0, 2000));
        assert_eq!(crop_rows(10000, 5001, 3001), (3501, 6502));
    }

    #[test]
    fn rot90_like_numpy() {
        let a = Array3::from_shape_fn((2, 3, 1), |(y, x, _)| 10 * y + x);
        let r1 = rot90(a.view(), 1);
        assert_eq!(r1.dim(), (3, 2, 1));
        assert_eq!(r1[(0, 0, 0)], a[(0, 2, 0)]);
        let r3 = rot90(a.view(), 3);
        assert_eq!(r3[(0, 0, 0)], a[(1, 0, 0)]);
        let r2 = rot90(a.view(), 2);
        assert_eq!(r2[(0, 0, 0)], a[(1, 2, 0)]);
    }

    #[test]
    fn orient_turns_clockwise_then_mirrors() {
        // a 2×3 picture, columns 0..2 left to right
        let a = Array3::from_shape_fn((2, 3, 1), |(y, x, _)| 10 * y + x);
        assert_eq!(Orient::default().apply(a.view(), 0), a.view());
        // a quarter turn clockwise: the bottom-left corner goes to the top left
        let r = Orient { rotate: 90, ..Default::default() }.apply(a.view(), 0);
        assert_eq!(r.dim(), (3, 2, 1));
        assert_eq!(r[(0, 0, 0)], a[(1, 0, 0)]);
        // on top of the export's own turn: 90 cw undoes one ccw quarter turn
        let r = Orient { rotate: 90, ..Default::default() }.apply(a.view(), 1);
        assert_eq!(r, a.view());
        assert_eq!(Orient { rotate: -90, ..Default::default() }.apply(a.view(), 0), rot90(a.view(), 1));
        let h = Orient { flip_h: true, ..Default::default() }.apply(a.view(), 0);
        assert_eq!(h[(0, 0, 0)], a[(0, 2, 0)]);
        let v = Orient { flip_v: true, ..Default::default() }.apply(a.view(), 0);
        assert_eq!(v[(0, 0, 0)], a[(1, 0, 0)]);
    }

    #[test]
    fn the_sheet_turn_undoes_quarter_turns_only() {
        let a = Array3::from_shape_fn((2, 3, 1), |(y, x, _)| 10 * y + x);
        for rotate in [0, 90, 180, 270] {
            for (flip_h, flip_v) in [(false, false), (true, false), (false, true), (true, true)] {
                let o = Orient { rotate, flip_h, flip_v };
                let shown = o.apply(a.view(), 0).to_owned();
                let back = Orient { rotate: o.sheet_turn(), ..Default::default() }.apply(shown.view(), 0).to_owned();
                // as on the negative: the half turn and the flips stay
                let want = Orient { rotate: if rotate == 180 { 180 } else { 0 }, flip_h, flip_v }.apply(a.view(), 0).to_owned();
                assert_eq!(back, want, "{o:?}");
            }
        }
    }

    #[test]
    fn shrink_averages_whole_blocks() {
        let a = Array3::from_shape_fn((5, 4, 1), |(y, x, _)| (10 * y + x) as u16);
        let s = shrink(a.view(), 2);
        assert_eq!(s.dim(), (2, 2, 1));
        // (0+1+10+11)/4, (2+3+12+13)/4, (20+21+30+31)/4
        assert_eq!([s[(0, 0, 0)], s[(0, 1, 0)], s[(1, 0, 0)]], [5, 7, 25]);
        assert_eq!(shrink(a.view(), 1), a);
        // a factor larger than a side: the mean of what is there, not darker
        let flat = Array3::from_elem((3, 9, 1), 1000u16);
        assert_eq!(shrink(flat.view(), 4), Array3::from_elem((1, 2, 1), 1000u16));
    }

    #[test]
    fn adjust_json_like_clean_adjust() {
        let v: serde_json::Value = serde_json::json!({"red": 12.5, "blue": "-30", "saturation": 9, "tone": "blue"});
        let a = adjust_from_json(&v).unwrap();
        assert_eq!((a.red, a.blue, a.saturation, a.tone), (12, -30, 5, Tone::None));
        assert_eq!(adjust_from_json(&serde_json::json!({"red": 0.4})), None);
        assert_eq!(adjust_from_json(&serde_json::Value::Null), None);
        // a registered engine's controls: JSON lists and query strings alike; dropped on built-in paths
        for v in [serde_json::json!({"extra": [0, 6, "-2"]}), serde_json::json!({"extra": "0, 6,-2"})] {
            let a = adjust_from_json(&v).unwrap();
            assert_eq!(a.extra, [0, 6, -2, 0, 0, 0, 0, 0]);
            assert_eq!(a.built_in(), None);
        }
        assert_eq!(adjust_from_json(&serde_json::json!({"extra": [0, 0]})), None);
        let a = adjust_from_json(&serde_json::json!({"extra": [5000, 1, 2, 3, 4, 5, 6, 7, 8, 9], "red": 25})).unwrap();
        assert_eq!(a.extra, [1000, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(a.built_in(), Some(Adjust { red: 25, ..Default::default() }));
    }

    #[test]
    fn export_reuses_previewer_ext_engine_when_matching() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        struct CountingEngine {
            opens: Arc<AtomicUsize>,
            releases: Arc<AtomicUsize>,
        }
        struct DummyRoll {
            releases: Arc<AtomicUsize>,
        }
        impl engine::RollEngine for DummyRoll {
            fn render(&self, _i: usize, part: ArrayView3<u16>, _adj: Option<&Adjust>, _shrink: usize) -> Result<(Array3<u16>, Array3<u8>), String> {
                let (h, w, c) = part.dim();
                Ok((Array3::zeros((h, w, c)), Array3::zeros((h, w, c))))
            }
            fn release_kept(&self) {
                self.releases.fetch_add(1, Ordering::SeqCst);
            }
        }
        impl engine::EngineFactory for CountingEngine {
            fn id(&self) -> &'static str { "test_reuse_ext" }
            fn name(&self) -> &'static str { "Test Reuse Ext" }
            fn available(&self) -> bool { true }
            fn open(&self, _ctx: &engine::EngineCtx, _frames: &[ArrayView3<u16>]) -> Result<Box<dyn engine::RollEngine>, String> {
                self.opens.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(DummyRoll { releases: self.releases.clone() }))
            }
        }

        let opens = Arc::new(AtomicUsize::new(0));
        let releases = Arc::new(AtomicUsize::new(0));
        engine::register(Arc::new(CountingEngine { opens: opens.clone(), releases: releases.clone() }));

        let dir = std::env::temp_dir().join(format!("pakon_roll_reuse_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ribbon = dir.join("ribbon.npy");
        let arr = Array3::<u16>::from_elem((40, 20, 3), 1000);
        ndarray_npy::write_npy(&ribbon, &arr).unwrap();

        let env = Env::from_env(&dir, None);
        let mut req = ExportRequest {
            ribbon: ribbon.clone(),
            base: [1000.0; 3],
            centres: vec![10, 30],
            widths: Some(vec![16, 16]),
            rotate: 90,
            frame_w: 16,
            rpd_balance: None,
            roll_centres: Some(vec![10, 30]),
            leader: None,
            duty_ratio: None,
            film: FilmKind::C41,
            flare: None,
            dx_film: None,
            ice: false,
            sba_dpi: None,
            scene_dmin: None,
            adjustments: None,
            orient: None,
            color_engine: ColorEngine::Psi3,
            black_point: false,
            colour_lock: None,
            engine: Some("test_reuse_ext".into()),
            measure_inset: 0.0,
        };

        let prev = previewer(&env, &req, None).unwrap();
        assert_eq!(opens.load(Ordering::SeqCst), 1);
        prev.release_kept();
        assert_eq!(releases.load(Ordering::SeqCst), 1);

        // Matching export reuses Previewer's RollEngine (0 extra opens)
        let out = export_frames_with_reusing(&env, &req, Some(&prev), None, |f| Ok(f.index)).unwrap();
        assert_eq!(out, vec![1, 2]);
        assert_eq!(opens.load(Ordering::SeqCst), 1);

        // Subset export (only the 2nd frame) also reuses Previewer's RollEngine (0 extra opens)
        let mut sub_req = req.clone();
        sub_req.centres = vec![30];
        sub_req.widths = Some(vec![16]);
        let out_sub = export_frames_with_reusing(&env, &sub_req, Some(&prev), None, |f| Ok(f.index)).unwrap();
        assert_eq!(out_sub, vec![1]);
        assert_eq!(opens.load(Ordering::SeqCst), 1);

        // Changed crop boxes force a fresh open
        req.centres = vec![12, 30];
        let _ = export_frames_with_reusing(&env, &req, Some(&prev), None, |f| Ok(f.index)).unwrap();
        assert_eq!(opens.load(Ordering::SeqCst), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 16-bit samples of one of the DLL's files.
    fn u16s(path: &Path) -> Vec<u16> {
        let b = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        b.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect()
    }

    /// A colour path on which a raw sample of `RAW_BLACK + 4 (v + 1)` is the 12-bit RPD value `v` and the render's
    /// 16-bit samples are its RPD, so that [`export_frames`] can be given the DLL's own pictures and its result
    /// read back exactly.
    fn plain_oem() -> Oem {
        let mut negmat: Matrix = [[0.0; 10]; 3];
        (0..3).for_each(|c| negmat[c][c] = 1.0);
        let corners = (0..8).flat_map(|i| [i >> 2 & 1, i >> 1 & 1, i & 1].map(|v| v as f32)).collect();
        Oem { negmat, lut: (0..16384).map(|i| i as f32 - 1.0).collect(), table: Table { n: 2, data: corners }, cmm: None }
    }

    /// Whole exports against the real `PakonIMAu.dll`: the pictures it was given laid on a ribbon as a scan lies,
    /// through the export the app runs, against the pictures it gave back. `pakon-image`'s `psi3_real` test has
    /// each stage; this one has what this crate hands them (shift, film base, exposure level, film speed, order).
    /// Set `PAKON_PSI3_REAL` to the captures' folder (see that test); without it the test does nothing.
    #[test]
    fn psi3_exports_match_the_real_dll() {
        let Some(captures) = std::env::var_os("PAKON_PSI3_REAL") else { return };
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut rolls: Vec<PathBuf> = std::fs::read_dir(&captures).unwrap().map(|e| e.unwrap().path()).filter(|p| p.join("roll.txt").is_file()).collect();
        rolls.sort();
        assert!(!rolls.is_empty());
        let mut wrong = Vec::new();
        let mut srgb_checked = 0usize;
        for dir in &rolls {
            let name = dir.file_name().unwrap().to_string_lossy().into_owned();
            let given = std::fs::read_to_string(dir.join("roll.txt")).unwrap();
            let given: Vec<i64> = given.split_whitespace().map(|v| v.parse().unwrap()).collect();
            let [w, h, frames, mode, r, g, b, product, generation] = given[..] else { panic!("{name}: roll.txt") };
            // A capture's own SCP settings: the stage off, which the app can do too, or others, which it cannot
            // (`psi3_real` has those).
            let own = dir.join("SCPLut.dpi");
            let scp = !own.is_file() || pakon_image::ansel::scp::ScpParams::read(&own).unwrap().use_scp;
            if own.is_file() && scp {
                eprintln!("{name}: left out, not the settings the app ships");
                continue;
            }
            let (w, h, frames, code) = (w as usize, h as usize, frames as usize, (product as i32, generation as i32));
            // the frames along the strip, each half round from how the DLL has it, as `lores_image` turns them
            let mut ribbon = Array3::<u16>::zeros((h * frames, w, 3));
            for k in 0..frames {
                let v = u16s(&dir.join(format!("frame_{:02}.u16", k + 1)));
                for ((y, x, c), v) in (0..3 * w * h).map(|i| ((i / w % h, i % w, i / (w * h)), v[i])) {
                    ribbon[(k * h + h - 1 - y, w - 1 - x, c)] = pakon_image::RAW_BLACK as u16 + 4 * (v + 1);
                }
            }
            let work = std::env::temp_dir().join(format!("pakon-roll-test-{}-psi3-{name}", std::process::id()));
            std::fs::create_dir_all(&work).unwrap();
            write_npy(&work.join("ribbon.npy"), &ribbon).unwrap();

            let mut env = Env::from_env_with_eeprom(&repo, None);
            env.work_dir = work.clone();
            env.scp = scp;
            let centres: Vec<i64> = (0..frames).map(|k| (k * h + h / 2) as i64).collect();
            let req = ExportRequest {
                ribbon: work.join("ribbon.npy"),
                base: [60000.0; 3],
                centres: centres.clone(),
                rotate: 180,
                frame_w: h,
                roll_centres: Some(centres.clone()),
                sba_dpi: Some(sba::dpi_for(&sba::sba_dir(&repo), Some(code.0), Some(code.1), sba::SOURCE_NEGATIVE_35).unwrap()),
                scene_dmin: (r != 0).then_some([r, g, b]),
                dx_film: ProdTable::read(&ProdTable::path(&repo)).lookup(code.0, code.1),
                color_engine: if mode == 2 { ColorEngine::Psi3Premium } else { ColorEngine::Psi3 },
                ..Default::default()
            };
            // the whole roll, then some of its frames, which the balance weighs against the whole roll
            let some: Vec<usize> = (0..frames).filter(|k| k % 5 == 1).collect();
            for which in [(0..frames).collect(), some] {
                let req = ExportRequest { centres: which.iter().map(|&k| centres[k]).collect(), ..req.clone() };
                let off = export_frames_through(&env, &req, Some(plain_oem()), None, None, |e| {
                    let real = u16s(&dir.join(format!("out_{:02}.u16", which[e.index - 1] + 1)));
                    let Picture16::Rgb(ours) = e.positive else { panic!("grey") };
                    assert_eq!(ours.dim(), (h, w, 3));
                    Ok(ours.indexed_iter().filter(|&((y, x, c), &v)| (v as f32 / 65535.0 * 4095.0).round() as u16 != real[(c * h + y) * w + x]).count())
                });
                for (k, n) in which.iter().zip(off.unwrap()).filter(|(_, n)| *n > 0) {
                    wrong.push(format!("{name}, {} of {frames} frames: frame {}: {n} values", which.len(), k + 1));
                }
            }
            // The DLL's full-size pictures: analysed small, as above, and rendered large.
            if let Ok(size) = std::fs::read_to_string(dir.join("full.txt")) {
                let (w, h) = size.trim().split_once(' ').map(|(w, h)| (w.parse::<usize>().unwrap(), h.parse::<usize>().unwrap())).unwrap();
                let crops = row_views(ribbon.view(), &req.frame_rows(ribbon.dim().0));
                let renderer = Renderer::new(&env, &req, &crops, None, Some(plain_oem()), None, None).unwrap();
                let srgb_renderer = Renderer::new(&env, &req, &crops, None, Some(Oem { cmm: Some(pakon_image::cmm::psi3()), ..plain_oem() }), None, None).unwrap();
                for k in (0..frames).filter(|k| dir.join(format!("full_{:02}.u16", k + 1)).is_file()) {
                    let v = u16s(&dir.join(format!("full_{:02}.u16", k + 1)));
                    let real = u16s(&dir.join(format!("full_out_{:02}.u16", k + 1)));
                    assert_eq!((v.len(), real.len()), (3 * w * h, 3 * w * h));
                    let part = Array3::from_shape_fn((h, w, 3), |(y, x, c)| pakon_image::RAW_BLACK as u16 + 4 * (v[(c * h + y) * w + x] + 1));
                    let (Picture16Owned::Rgb(ours), _) = renderer.render(k, part.view(), None).unwrap() else { panic!("grey") };
                    let n = ours.indexed_iter().filter(|&((y, x, c), &v)| (v as f32 / 65535.0 * 4095.0).round() as u16 != real[(c * h + y) * w + x]).count();
                    if n > 0 {
                        wrong.push(format!("{name}: full-size frame {}: {n} values", k + 1));
                    }
                    let srgb_path = dir.join(format!("full_srgb_{:02}.u16", k + 1));
                    if let Ok(real_srgb) = std::fs::read(&srgb_path) {
                        let (Picture16Owned::Rgb(ours_16), ours_u8) = srgb_renderer.render(k, part.view(), None).unwrap() else { panic!("grey") };
                        let n = ours_u8.indexed_iter().filter(|&((y, x, c), &v)| v != real_srgb[(c * h + y) * w + x]).count();
                        if n > 0 {
                            wrong.push(format!("{name}: full-size sRGB frame {}: {n} values", k + 1));
                        }
                        let bad16 = ours_16
                            .indexed_iter()
                            .filter(|&((y, x, c), &v)| (v as f32 / 257.0 - ours_u8[(y, x, c)] as f32).abs() > 3.5)
                            .count();
                        if bad16 > 0 {
                            wrong.push(format!("{name}: full-size 16-bit vs 8-bit frame {}: {bad16} values", k + 1));
                        }
                        srgb_checked += 1;
                    }
                }
            }
            std::fs::remove_dir_all(&work).unwrap();
        }
        assert!(wrong.is_empty(), "{} pictures differ from the real DLL's:\n{}", wrong.len(), wrong.join("\n"));
        assert!(srgb_checked >= 6, "expected at least 6 full-size sRGB pictures checked, got {srgb_checked}");
    }

    /// Production PSI 3 path (`Env::oem_path_for` -> `Renderer::new` -> `render`): proves `Psi3::rpd_cmm`
    /// is wired up, 8-bit matches Kodak's CMM (not LittleCMS), 16-bit stays close to 8-bit, and +1
    /// saturation stays on the CMM without an engine-switch jump.
    #[test]
    fn psi3_production_path_uses_kodak_cmm() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut env = Env::from_env_with_eeprom(&repo, None);
        env.generic_matrix = true;
        env.sba = false;
        env.nra = false;
        env.fugc = false;
        env.falloff = false;
        let oem = env.oem_path_for(ColorEngine::Psi3).expect("Psi3 OEM path");
        assert!(oem.cmm.is_some(), "Psi3::rpd_cmm must be Some");
        assert!(env.oem_path_for(ColorEngine::Psi3Premium).unwrap().cmm.is_some());

        // Construct a synthetic negative whose RPD hits a saturated blue/cyan (where LittleCMS gives R > 0
        // and Kodak CMM clips R cleanly to 0) plus a neutral midtone.
        let part = Array3::from_shape_fn((4, 4, 3), |(_, x, c)| match (x % 2, c) {
            (0, 0) => 22000u16,
            (0, 1) => 12000u16,
            (0, 2) => 5500u16,
            _ => 11000u16,
        });
        let req = ExportRequest { color_engine: ColorEngine::Psi3, ..Default::default() };
        let crops = [part.view()];
        let renderer = Renderer::new(&env, &req, &crops, None, Some(oem), None, None).unwrap();
        let (Picture16Owned::Rgb(out16), out8) = renderer.render(0, part.view(), None).unwrap() else { panic!("grey") };

        // Check directly against Kodak's CMM vs LittleCMS on the exact same RPD.
        let oem2 = env.oem_path_for(ColorEngine::Psi3).unwrap();
        let cmm = pakon_image::cmm::psi3();
        let lcms = Table::from_u8(52, pakon_image::RPD_TABLE_U8).unwrap();
        let mut lcms_differs = false;
        for y in 0..4 {
            for x in 0..4 {
                let px = [part[(y, x, 0)] as f32, part[(y, x, 1)] as f32, part[(y, x, 2)] as f32];
                let rpd = colour::rpd(px, &oem2.negmat, &oem2.lut, false);
                let want8 = cmm.eval_u8(rpd.map(|v| (v + 0.5).clamp(0.0, 4095.0) as u16));
                let lcms8 = lcms.lookup(rpd.map(|v| v / 4095.0)).map(|v| (v * 255.0).round() as u8);
                if want8 != lcms8 {
                    lcms_differs = true;
                }
                for c in 0..3 {
                    assert_eq!(out8[(y, x, c)], want8[c], "out8 ({y},{x},{c})");
                    let d = (out16[(y, x, c)] as f32 / 257.0 - out8[(y, x, c)] as f32).abs();
                    assert!(d <= 2.5, "out16 vs out8 ({y},{x},{c}): {d}");
                }
            }
        }
        assert!(lcms_differs, "test pixels did not distinguish Kodak CMM from LittleCMS");

        // +1 saturation must stay on Kodak's CMM (small step from neutral, no jump to LittleCMS).
        let adj = Adjust { saturation: 1, ..Default::default() };
        let (_, sat8) = renderer.render(0, part.view(), Some(&adj)).unwrap();
        let step = out8.iter().zip(sat8.iter()).map(|(&a, &b)| a.abs_diff(b) as f64).sum::<f64>() / out8.len() as f64;
        assert!(step < 2.0, "saturation +1 jumped by {step:.2} levels (switched off Kodak CMM?)");

        // The sliders and B&W through the app's own render.
        let base_t = Table::from_u8(52, pakon_image::RPD_TABLE_U8).unwrap();
        let adj_t = pakon_image::adjust::adjusted_table(&base_t, &repo.join("profiles/rpd.pf"), 1, Tone::None).unwrap();
        let moved = Adjust { brightness: 25, contrast: 100, ..Default::default() };
        let (_, moved8) = renderer.render(0, part.view(), Some(&moved)).unwrap();
        for y in 0..4 {
            for x in 0..4 {
                let px = [part[(y, x, 0)] as f32, part[(y, x, 1)] as f32, part[(y, x, 2)] as f32];
                let rpd = colour::rpd(px, &oem2.negmat, &oem2.lut, false);
                let k = cmm.eval_u8(rpd.map(|v| (v + 0.5).clamp(0.0, 4095.0) as u16));
                let (a, b) = (adj_t.lookup(rpd.map(|v| v / 4095.0)), base_t.lookup(rpd.map(|v| v / 4095.0)));
                let want_moved = cmm.eval_u8(colour::rpd_user_i32(rpd.map(|v| (v + 0.5).clamp(0.0, 4095.0) as i32), Some(&moved)));
                for c in 0..3 {
                    let want = (k[c] as f32 + (a[c] - b[c]) * 255.0).round().clamp(0.0, 255.0) as u8;
                    assert_eq!(sat8[(y, x, c)], want, "saturation +1 ({y},{x},{c})");
                    assert_eq!(moved8[(y, x, c)], want_moved[c], "brightness and contrast ({y},{x},{c})");
                }
            }
        }
        // B&W: one channel, no colour, whatever the negative's.
        let req = ExportRequest { color_engine: ColorEngine::Psi3, film: FilmKind::Bw, ..Default::default() };
        let bw = Renderer::new(&env, &req, &crops, None, env.oem_path_for(ColorEngine::Psi3), None, None).unwrap();
        let (Picture16Owned::Grey(g), _) = bw.render(0, part.view(), None).unwrap() else { panic!("colour") };
        for y in 0..4 {
            for x in 0..4 {
                let px = [part[(y, x, 0)] as f32, part[(y, x, 1)] as f32, part[(y, x, 2)] as f32];
                let r = colour::rpd(px, &oem2.negmat, &oem2.lut, false);
                let want = cmm.eval_f32([(r[0] + r[1] + r[2]) / 3.0; 3]);
                let want = 0.2126 * want[0] + 0.7152 * want[1] + 0.0722 * want[2];
                assert!((g[(y, x)] as f32 / 65535.0 - want).abs() < 0.001, "B&W ({y},{x})");
            }
        }
    }
}
