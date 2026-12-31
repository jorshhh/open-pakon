//! A roll through FDIA: fdia-port's own-scan path (`gui/custom.CustomState`, profile `pakon-pc-oni`, fit `pconi_base`),
//! every stage a call into `fdia-core`.
//!
//! `FdiaRoll::new` takes each frame's linear scan once (`frontier.io.load_pakon` scale: 14-bit `x * 4 / 65535`) in
//! the orientation the frames are rendered in, and keeps only the small images:
//! - Under the default library recipe (`PAKON_FDIA_RECIPE=lib`): area-mean downscale to ~1500 px for film-base
//!   and the 800 px preview, and ~375 px for analysis, class-stage DENSITY, and skin-tone face detection.
//!   Under `PAKON_FDIA_RECIPE=old`: film-base from the full scan and 480 px prescan.
//! - Open-gate pixels are left out of film-base (`guarded_base_level`; a no-op on frames without any) ->
//!   `roll_light(bases, None, C41_BASE_DENSITY, base_level, smalls)`.
//! - Per-frame analysis at the profile's fit (CONTRAST cap 1.15) and `X0` (for the HYPER_TONE flag rule).
//! - Lazily (cached with in-flight deduplication): class-stage DENSITY (`PAKON_FDIA_CLASS=1` default),
//!   skin-tone face detector (`faces_on` default true), and UNDER_OVER compensation (`uo` 0..=3).
//!
//! `render_float` (the UI's FDIA) and `render_ref8` (the 8-bit reference, bit-exact to FDIA's integer engine) take
//! the full scan again.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, Once, OnceLock};

use fdia_core::{
    analysis, chain, face_path, face_roll, fit, float_tables, ht_block, ht_flags, input_codes,
    light, pivot, post_input, render16, render8, tables, units, uo_comp, uo_prior,
};
use rayon::prelude::*;

use crate::assets::FdiaAssets;
use crate::engine;

/// gui/custom.PREVIEW_LONG: the image ht='flags' builds its HYPER_TONE table on.
pub const PREVIEW_LONG: usize = 800;
/// The ribbon's dark level (pakon_image::RAW_BLACK); TLX `.raw` files are already dark-subtracted.
pub const RAW_BLACK: f64 = 300.0;

/// Own-scan downscale recipe (`PAKON_FDIA_RECIPE=lib|old`, default `lib` matching the FDIA GUI).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Recipe {
    /// Library recipe (`det_long=375`, `base_long=1500`): area-mean to ~1500 px for film-base & preview, ~375 px for analysis/face detector.
    #[default]
    Lib,
    /// Legacy recipe (`prescan_long=480`): film-base from full scan, prescan to 480 px.
    Old,
}

impl Recipe {
    pub fn from_env() -> Self {
        if engine::recipe_is_old() { Self::Old } else { Self::Lib }
    }
}

/// An open-pakon 16-bit ribbon sample (dark level RAW_BLACK, open gate ~64300) -> frontier.io.load_pakon's linear scale.
#[inline]
pub fn lin_from_ribbon(v: u16) -> f64 {
    let x14 = ((v as f64 - RAW_BLACK) / 4.0).clamp(1.0, 16383.0);
    (x14 * 4.0 / 65535.0).max(1e-6)
}

/// Exact 65,536-entry LUT for [`lin_from_ribbon`] (512 KB, initialized once).
pub fn lin_from_ribbon_lut() -> &'static [f64; 65536] {
    static LUT: OnceLock<Box<[f64; 65536]>> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut t = vec![0.0f64; 65536].into_boxed_slice();
        for v in 0..=65535u16 {
            t[v as usize] = lin_from_ribbon(v);
        }
        t.try_into().unwrap()
    })
}

/// A TLX `.raw` sample (14-bit, dark already subtracted) -> load_pakon's linear scale.
#[inline]
pub fn lin_from_tlx(v: u16) -> f64 { ((v as u32 * 4).min(65535) as f64 / 65535.0).max(1e-6) }

/// The open gate on load_pakon's linear scale: the flat field puts it at 16000 of 14 bits (ribbon 64300) on every
/// scan, live or TLX.
pub const GATE_LIN: f64 = 16000.0 * 4.0 / 65535.0;
/// A pixel with any channel at or above this is open gate: clear film base reads ~33-38 % of the gate.
pub const GATE_CUT: f64 = 0.9 * GATE_LIN;
/// Minimum linear level for a valid leader base (above `lin_from_ribbon(RAW_BLACK)` = 6.1e-5).
pub const LEADER_MIN_LIN: f64 = 1e-4;
/// Minimum ratio of leader base to the brightest frame's `guarded_base_level` (~-0.14 D tolerance for
/// extreme-value percentile/uniformity variance or a single bright pinhole/scratch frame; rejects light-struck or fogged leaders).
pub const LEADER_MIN_RATIO: f64 = 0.72;

/// Validate a candidate roll `base_level` (e.g. from `EngineCtx::leader`, on `load_pakon`'s linear scale)
/// against open gate, dark/non-finite values, and the frames' `guarded_base_level`s.
/// Returns `Err(reason)` when the leader is out of range so callers can safely fall back to `None`.
pub fn validate_base_level(base_level: [f64; 3], bases: &[[f64; 3]]) -> Result<[f64; 3], String> {
    if base_level.iter().any(|&v| !v.is_finite() || v <= LEADER_MIN_LIN) {
        return Err("non-finite or dark/zero leader".into());
    }
    if base_level.iter().any(|&v| v >= GATE_CUT) {
        return Err(format!("open-gate pixel in leader (>= GATE_CUT {:.4})", GATE_CUT));
    }
    if !bases.is_empty() {
        let mut frame_max = [0.0f64; 3];
        for b in bases {
            for c in 0..3 {
                if b[c].is_finite() && b[c] < GATE_CUT && b[c] > frame_max[c] {
                    frame_max[c] = b[c];
                }
            }
        }
        for c in 0..3 {
            if frame_max[c] > LEADER_MIN_LIN && base_level[c] < LEADER_MIN_RATIO * frame_max[c] {
                let ch = ["R", "G", "B"][c];
                return Err(format!(
                    "leader {ch}={:.5} is denser than {:.0}% of brightest frame base {:.5} (light-struck/fogged)",
                    base_level[c],
                    LEADER_MIN_RATIO * 100.0,
                    frame_max[c],
                ));
            }
        }
    }
    Ok(base_level)
}

/// film_base_level without open-gate pixels (any channel >= GATE_CUT). A frame with none is passed through as it is,
/// so clean crops and TLX raws come out bit for bit as before; a frame that is all gate keeps its plain level.
pub fn guarded_base_level(lin: &[f64], pct: f64) -> Result<[f64; 3], String> {
    let gate = |p: &[f64; 3]| p.iter().any(|&v| v >= GATE_CUT);
    let pixels = lin.as_chunks::<3>().0;
    if !pixels.iter().any(gate) { return light::film_base_level(lin, pct); }
    let kept: Vec<f64> = pixels.iter().filter(|p| !gate(p)).flatten().copied().collect();
    if kept.is_empty() { return light::film_base_level(lin, pct); }
    light::film_base_level(&kept, pct)
}

/// Compute the roll's film-base density in SP-3000 space from a live open-pakon scan's
/// linear film-base `level` (on `load_pakon`'s scale, where open gate is `GATE_LIN`),
/// RGB scan-to-calibration LED `duty_ratio` (`scan_duties / cal_duties`), and active
/// 3x3 input `matrix` (the profile's matrix, `FdiaAssets::profile_matrix`, on the reference unit; `M_U` on other units):
///
///   D_open[c] = -log10(level[c] / GATE_LIN) + log10(duty_ratio[c])
///   D_sp3000  = matrix * D_open
///
/// Passing `D_sp3000` as `base_density` (with `white = None`) into `light::roll_light` makes
/// `density_codes` evaluate `M * D_open(lin)` for every pixel without modifying `fdia-core`,
/// while giving `uo_base()` the stock's true SP-3000 base codes (pre-NegaInput; `uo_base` maps them to lat space).
/// Returns `Err(reason)` when inputs are out of range or `D_sp3000` falls outside `light::BASE_WINDOWS`.
pub fn open_gate_base_density(
    level: [f64; 3],
    duty_ratio: [f64; 3],
    matrix: &[f64; 9],
    codes_per_d: f64,
) -> Result<[f64; 3], String> {
    if level.iter().any(|&v| !v.is_finite() || v <= LEADER_MIN_LIN || v >= GATE_CUT) {
        return Err(format!("film-base level {level:?} out of range ({LEADER_MIN_LIN}..{GATE_CUT:.4})"));
    }
    if duty_ratio.iter().any(|&r| !r.is_finite() || r <= 0.1 || r >= 100.0) {
        return Err(format!("duty_ratio {duty_ratio:?} out of range (0.1..100)"));
    }
    let d_open = [
        -(level[0] / GATE_LIN).log10() + duty_ratio[0].log10(),
        -(level[1] / GATE_LIN).log10() + duty_ratio[1].log10(),
        -(level[2] / GATE_LIN).log10() + duty_ratio[2].log10(),
    ];
    let mut d_sp = [0.0f64; 3];
    for i in 0..3 {
        d_sp[i] = matrix[i * 3] * d_open[0] + matrix[i * 3 + 1] * d_open[1] + matrix[i * 3 + 2] * d_open[2];
    }
    if d_sp.iter().any(|v| !v.is_finite()) {
        return Err(format!("non-finite open-gate base {d_sp:?}"));
    }
    for (c, (&d, (lo, hi))) in d_sp.iter().zip(light::BASE_WINDOWS).enumerate() {
        let code = (d * codes_per_d).round_ties_even() as i64;
        if code < lo || code > hi {
            let ch = ["R", "G", "B"][c];
            return Err(format!("open-gate base {ch}={d:.3} D ({code} codes) outside BASE_WINDOWS [{lo}, {hi}]"));
        }
    }
    Ok(d_sp)
}

/// Scanner profile, mode A ("SetBaseDensity set") and the fit for a roll: see `engine::base_mode_env`. `Default` is profile `pakon-pc-oni` with mode A off; `from_env` gives the shipped defaults
/// (`pakon-pc-oni`, mode A on, fit `pconi_base`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BaseOpts {
    /// Scanner profile. The caller passes this profile's matrix (`FdiaAssets::profile_matrix`);
    /// the roll picks the profile's fit.
    pub profile: crate::assets::Profile,
    /// Mode A requested (PAKON_FDIA_BASE_MODE, else the profile's default). Falls back to off for a roll without class
    /// stage or `uo_base`.
    pub base_mode: bool,
    /// Fit tag override (`pconi_base`; the parity test sets it); `None` = the profile's fit
    /// (`Profile::fit_tag`).
    pub fit: Option<String>,
    /// Caller-supplied SetBaseDensity in D (fdia-port `set_base_mode(True, base_density=...)`): replaces the roll's
    /// base in `uo_base` only; the pixels keep `RollLight`'s base, as in Python. `None` = the roll's base.
    /// (The open-gate path, `PAKON_FDIA_OPEN_GATE`, instead moves both, through `RollLight`.)
    pub base_density: Option<[f64; 3]>,
    /// Caller-supplied film-base density (D) for the pixels and SetBaseDensity alike (fdia-port `CustomState(base_density=...)`,
    /// b65cfa9): goes to `light::roll_light`'s `base_density` (white `None`) at the point where the open-gate base does,
    /// in place of the open-gate or C-41 base. `None` = the open-gate base (duty ratio given) or `c41_base`.
    pub film_base_density: Option<[f64; 3]>,
}

impl BaseOpts {
    /// From the environment, for a bundle `a`. When the bundle lacks the profile's files it is logged once and the
    /// roll fails with the missing file's error rather than switching to a different look.
    pub fn from_env(a: &FdiaAssets) -> Self {
        let profile = crate::assets::Profile::default();
        if !a.has_profile(profile) {
            static LOG: Once = Once::new();
            LOG.call_once(|| eprintln!("FDIA: the bundle has no {} profile (its matrix, NegaInput or fit is missing)", profile.name()));
        }
        let base_mode = engine::base_mode_env().unwrap_or(profile.default_base_mode());
        Self { profile, base_mode, fit: None, base_density: None, film_base_density: None }
    }
}

/// One frame's linear scan, h*w*3 row-major.
pub struct Scan { pub lin: Vec<f64>, pub h: usize, pub w: usize }

/// HYPER_TONE's decision (gui/engine `ht`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HtMode {
    /// 'flags', "on (as fitted)": the X0 rule decides, the table from the preview post.
    #[default]
    Flags,
    /// 'auto', "on (auto rule)": ht_block.make (not forced) decides and builds the table on the statistics image.
    Auto,
    /// No automatic HYPER_TONE: only the manual table (`mht_h` / `mht_s`), if any.
    Off,
}

/// The operator's controls in FDIA units (gui/engine default_params keys). Default = at rest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Controls {
    /// HYPER_TONE decision.
    pub ht: HtMode,
    /// Manual HYPER_TONE (SetManualHyperTone): highlight `mht_h`, shadow `mht_s`, -50..50.
    pub mht_h: i64,
    pub mht_s: i64,
    /// DCMY key presses: d (density), c, m, y.
    pub d: f64, pub c: f64, pub m: f64, pub y: f64,
    /// CONTRAST_KEY.
    pub ck: f64,
    /// saturation (chroma matrix), -9..9 (< -8 is B&W).
    pub sat: i64,
    /// Hyper-Sharpness 0..5.
    pub sharp: i64,
    /// Face detector on (default true).
    pub faces_on: bool,
    /// Under / over correction strength 0..=3 (0=off, 1=weak, 2=normal, 3=strong).
    pub uo: u8,
    /// Under override 0..=3, or None to follow `uo`.
    pub uo_under: Option<u8>,
    /// Over override 0..=3, or None to follow `uo`.
    pub uo_over: Option<u8>,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            ht: HtMode::default(),
            mht_h: 0,
            mht_s: 0,
            d: 0.0,
            c: 0.0,
            m: 0.0,
            y: 0.0,
            ck: 0.0,
            sat: 0,
            sharp: 0,
            faces_on: true,
            uo: 0,
            uo_under: None,
            uo_over: None,
        }
    }
}

impl Controls {
    /// Effective `(under, over)` levels in `0..=3`, each falling back to `self.uo` when `None`.
    pub fn uo_levels(&self) -> (u8, u8) {
        (self.uo_under.unwrap_or(self.uo).min(3), self.uo_over.unwrap_or(self.uo).min(3))
    }
}

/// Shared 3-thread Rayon pool for FdiaRoll's parallel roll-open and HT-info passes
/// (caps peak memory at ~3 full frames ~450 MB at Base 16 regardless of CPU core count).
const ROLL_POOL_THREADS: usize = 3;

fn roll_pool() -> Result<&'static rayon::ThreadPool, String> {
    static POOL: OnceLock<Result<rayon::ThreadPool, String>> = OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(ROLL_POOL_THREADS)
            .build()
            .map_err(|e| format!("FDIA: rayon pool: {e}"))
    })
    .as_ref()
    .map_err(|e| e.clone())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CacheKey {
    ClsOff,
    FaceRoll,
    FfAndHt(bool),
    Uo(u8, u8, bool),
}

/// Deduplicates concurrent lazy computations on `FdiaRoll`: a second thread requesting the same
/// key waits on the condvar instead of recomputing it in parallel.
#[derive(Default)]
struct InFlight {
    keys: Mutex<HashSet<CacheKey>>,
    done: Condvar,
}

struct Claim<'a> {
    of: &'a InFlight,
    key: CacheKey,
}

impl InFlight {
    fn claim(&self, key: CacheKey) -> Claim<'_> {
        let mut keys = self.keys.lock().unwrap_or_else(|e| e.into_inner());
        while keys.contains(&key) {
            keys = self.done.wait(keys).unwrap_or_else(|e| e.into_inner());
        }
        keys.insert(key);
        Claim { of: self, key }
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.of.keys.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.key);
        self.of.done.notify_all();
    }
}

type FfAndHt = (Vec<analysis::FrameFinal>, Vec<Option<ht_block::Info>>);
type UoFrames = Arc<Vec<Option<uo_comp::UoFrame>>>;
/// Cache key for the 800 px chained HT statistics image: (frame, faces_on, u, o, is_auto).
type HtStatKey = (usize, bool, u8, u8, bool);
/// Cache key for the base (pre-manual) HYPER_TONE table: (frame, faces_on, u, o, is_auto, p_ht.to_bits()).
type HtTableKey = (usize, bool, u8, u8, bool, u64);
/// Cache key for preview post codes: (frame, h, w, content_hash_of_crop_and_orient).
/// Roll-level inputs (matrix, light.white, light.base_d, recipe) are fixed per FdiaRoll instance.
type PostCacheKey = (usize, usize, usize, u64);
const POST_CACHE_CAP: usize = 3;

struct FrameTables {
    tab: [Vec<i64>; 3],
    off: f64,
    coff: f64,
    g: f64,
    uo_tab: Option<[Vec<i64>; 3]>,
    gb: Option<[f64; 3]>,
    has_uo: bool,
}

#[derive(Default)]
struct RollCache {
    /// Class-stage DENSITY without face boxes (faces off), lazily computed once.
    cls_off: Option<Vec<f64>>,
    /// Face detector + class-stage DENSITY (both on and off), lazily computed once.
    face_roll: Option<Arc<face_roll::FaceRoll>>,
    /// Per-mode (faces_on) FrameFinal + X0 HYPER_TONE info.
    ff_by_faces: HashMap<bool, Arc<FfAndHt>>,
    /// Per-(under, over, faces_on) UNDER_OVER compensation.
    uo_by_key: HashMap<(u8, u8, bool), UoFrames>,
    /// Per-(frame, faces_on, u, o, is_auto) 800 px chained HT statistics image.
    ht_stat_img: HashMap<HtStatKey, Arc<Vec<i32>>>,
    /// Per-(frame, faces_on, u, o, is_auto, p_ht_bits) base HYPER_TONE table (before manual mht_h/mht_s).
    ht_tables: HashMap<HtTableKey, Option<Vec<i64>>>,
    /// Bounded LRU (cap 3) of preview post_codes (float32) for render16.
    post16_cache: VecDeque<(PostCacheKey, Arc<Vec<f32>>)>,
    /// Bounded LRU (cap 3) of preview post_input (u16) for render8.
    post8_cache: VecDeque<(PostCacheKey, Arc<Vec<u16>>)>,
}

pub struct FdiaRoll {
    pub assets: Arc<FdiaAssets>,
    pub light: light::RollLight,
    pub matrix: [f64; 9],
    pub recipe: Recipe,
    /// Effective class stage switch (true when requested AND `assets.uo` is loaded).
    pub class_stage: bool,
    /// Effective mode A (`BaseOpts::base_mode` and the roll supports it: class stage on and `uo_base` in BASE_WINDOWS).
    pub base_mode: bool,
    /// The roll's scanner profile (`BaseOpts::profile`).
    pub profile: crate::assets::Profile,
    /// The profile's NegaInput matrix K (`FdiaAssets::profile_nega_k`), used everywhere this roll applies NegaInput.
    pub nega_k: [i64; 9],
    /// The roll's fit (the profile's fit for the effective mode A, or `BaseOpts::fit`).
    pub fit: crate::assets::Fit,
    /// `BaseOpts::base_density`: SetBaseDensity override (D) for `uo_base`.
    pub set_base_density: Option<[f64; 3]>,
    /// Base numpy per-frame analysis at `fit` (kept for backwards compatibility; use `ff_for` for class-stage/face-aware values).
    pub ff: Vec<analysis::FrameFinal>,
    lats: Vec<Vec<[i64; 3]>>,
    dims: Vec<(i64, i64)>,
    posts: Vec<(Vec<u16>, usize, usize)>,
    previews: Vec<(Vec<u16>, usize, usize)>,
    an_fit: analysis::Analysis,
    an0: analysis::Analysis,
    cache: Mutex<RollCache>,
    in_flight: InFlight,
    density_lut: OnceLock<Box<[[f64; 65536]; 3]>>,
    /// threads inside one render (Python's par.WORKERS decides the bands; 1 = one band, the export setting).
    pub workers: usize,
    /// threads for roll-level class-stage, face detection, and UNDER_OVER analysis (default 3, clamped to 1..=3).
    pub analysis_workers: usize,
}

fn to_f32_and_back(v: Vec<f64>) -> Vec<f64> { v.into_iter().map(|x| x as f32 as f64).collect() }

fn area_factor(long_side: usize, target: usize) -> usize {
    (long_side as f64 / target as f64).round_ties_even().max(1.0) as usize
}

fn area_mean(lin: &[f64], h: usize, w: usize, f: usize) -> (Vec<f64>, usize, usize) {
    if f <= 1 { return (lin.to_vec(), h, w); }
    let (h2, w2) = (h / f, w / f);
    let mut out = vec![0.0f64; h2 * w2 * 3];
    let inv = 1.0 / ((f * f) as f64);
    for y in 0..h2 {
        for x in 0..w2 {
            let mut s = [0.0f64; 3];
            for dy in 0..f {
                let row = (y * f + dy) * w;
                for dx in 0..f {
                    let o = (row + x * f + dx) * 3;
                    s[0] += lin[o];
                    s[1] += lin[o + 1];
                    s[2] += lin[o + 2];
                }
            }
            let d = (y * w2 + x) * 3;
            out[d] = s[0] * inv;
            out[d + 1] = s[1] * inv;
            out[d + 2] = s[2] * inv;
        }
    }
    (out, h2, w2)
}

/// Fused `lin_from_ribbon` + `area_mean` directly on a `u16` ribbon view (no full-res `Vec<f64>` allocation).
/// Preserves the exact `f64` addition order of `area_mean(&scan_of(part).lin, h, w, f)`.
pub(crate) fn area_mean_from_u16(part: ndarray::ArrayView3<u16>, f: usize) -> (Vec<f64>, usize, usize) {
    let (h, w, _) = part.dim();
    let lut = lin_from_ribbon_lut();
    if f <= 1 {
        let lin = if let Some(s) = part.as_slice() {
            s.iter().map(|&v| lut[v as usize]).collect()
        } else {
            part.iter().map(|&v| lut[v as usize]).collect()
        };
        return (lin, h, w);
    }
    let (h2, w2) = (h / f, w / f);
    let mut out = vec![0.0f64; h2 * w2 * 3];
    let inv = 1.0 / ((f * f) as f64);
    if let Some(s) = part.as_slice() {
        for y in 0..h2 {
            for x in 0..w2 {
                let mut s0 = 0.0f64;
                let mut s1 = 0.0f64;
                let mut s2 = 0.0f64;
                for dy in 0..f {
                    let row = (y * f + dy) * w + x * f;
                    for dx in 0..f {
                        let o = (row + dx) * 3;
                        s0 += lut[s[o] as usize];
                        s1 += lut[s[o + 1] as usize];
                        s2 += lut[s[o + 2] as usize];
                    }
                }
                let d = (y * w2 + x) * 3;
                out[d] = s0 * inv;
                out[d + 1] = s1 * inv;
                out[d + 2] = s2 * inv;
            }
        }
    } else {
        for y in 0..h2 {
            for x in 0..w2 {
                let mut s0 = 0.0f64;
                let mut s1 = 0.0f64;
                let mut s2 = 0.0f64;
                for dy in 0..f {
                    let yy = y * f + dy;
                    for dx in 0..f {
                        let xx = x * f + dx;
                        s0 += lut[part[[yy, xx, 0]] as usize];
                        s1 += lut[part[[yy, xx, 1]] as usize];
                        s2 += lut[part[[yy, xx, 2]] as usize];
                    }
                }
                let d = (y * w2 + x) * 3;
                out[d] = s0 * inv;
                out[d + 1] = s1 * inv;
                out[d + 2] = s2 * inv;
            }
        }
    }
    (out, h2, w2)
}

/// CustomState's preview: prescan(lin, 800) when the long side is over 800, else lin; kept as float32.
fn preview_of_buf(lin: &[f64], h: usize, w: usize) -> Result<(Vec<f64>, usize, usize), String> {
    let (v, ph, pw) = if h.max(w) > PREVIEW_LONG { input_codes::prescan(lin, h, w, PREVIEW_LONG)? } else { (lin.to_vec(), h, w) };
    Ok((to_f32_and_back(v), ph, pw))
}

/// NumPy's pairwise_sum (blocks of 8, unrolled to 128, halved above that) for exact bit-identity with `off.mean()`.
fn pairwise_sum(v: &[f64]) -> f64 {
    let n = v.len();
    if n < 8 {
        let mut res = 0.0;
        for &x in v { res += x; }
        res
    } else if n <= 128 {
        let mut r = [0.0f64; 8];
        r.copy_from_slice(&v[..8]);
        let mut i = 8;
        while i < n - (n % 8) {
            for j in 0..8 { r[j] += v[i + j]; }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        while i < n { res += v[i]; i += 1; }
        res
    } else {
        let mut n2 = n / 2;
        n2 -= n2 % 8;
        pairwise_sum(&v[..n2]) + pairwise_sum(&v[n2..])
    }
}

fn frame_final_with_emu(
    an: &analysis::Analysis,
    an0: &analysis::Analysis,
    emu_off: Option<&[f64]>,
    x: &[f64],
    cap: Option<f64>,
) -> Vec<analysis::FrameFinal> {
    let n = an.tab.len();
    let mut off = Vec::with_capacity(n);
    for i in 0..n {
        let off_base = match emu_off {
            Some(eo) if eo[i].is_finite() => {
                if an.off0[i] == an0.off0[i] { eo[i] } else { an.off0[i] + (eo[i] - an0.off0[i]) }
            }
            _ => an.off0[i],
        };
        let kest = 474.0 - an.ml[i] - off_base;
        off.push(off_base + (1.0 - x[9]) * kest);
    }
    if x[20] != 0.0 && n > 0 {
        let mean = pairwise_sum(&off) / n as f64;
        for o in &mut off {
            *o += x[20] * (mean - *o);
        }
    }
    (0..n).map(|i| {
        let mut g = 1.0 + x[21] * (an.g[i] - 1.0);
        let mut coff = (1.0 - g) * (512.0 + x[22]);
        if let Some(c) = cap {
            if g > c {
                g = c;
                coff = (1.0 - g) * (512.0 + x[22]);
            }
        }
        analysis::FrameFinal { tab: an.tab[i].clone(), off: off[i], g, coff }
    }).collect()
}

struct P1 {
    base: [f64; 3],
    small_base: [f64; 3],
    small: (Vec<f64>, usize, usize),
    preview: (Vec<f64>, usize, usize),
}

impl FdiaRoll {
    /// `n` frames; `load(i)` returns frame i's scan (called once per frame, in parallel, and dropped right after).
    pub fn new<L>(assets: Arc<FdiaAssets>, n: usize, matrix: [f64; 9], load: L) -> Result<FdiaRoll, String>
    where L: Fn(usize) -> Result<Scan, String> + Sync { Self::new_with(assets, n, matrix, None, load) }

    /// As `new`, with roll_light's `base_level` (linear, e.g. the leader's film base) in place of the frames' level.
    pub fn new_with<L>(assets: Arc<FdiaAssets>, n: usize, matrix: [f64; 9], base_level: Option<[f64; 3]>, load: L) -> Result<FdiaRoll, String>
    where L: Fn(usize) -> Result<Scan, String> + Sync {
        Self::new_with_opts(assets, n, matrix, base_level, Recipe::from_env(), engine::class_stage_on(), load)
    }

    /// Open a roll directly from `u16` ribbon views, fusing `lin_from_ribbon` + `area_mean` under `Recipe::Lib`
    /// so no full-res `Vec<f64>` is materialized during Pass 1.
    pub fn new_with_views(
        assets: Arc<FdiaAssets>,
        frames: &[ndarray::ArrayView3<u16>],
        matrix: [f64; 9],
        base_level: Option<[f64; 3]>,
    ) -> Result<FdiaRoll, String> {
        let base = BaseOpts::from_env(&assets);
        Self::new_with_views_duty(assets, frames, matrix, base_level, None, Recipe::from_env(), engine::class_stage_on(), base)
    }

    /// As `new_with_views`, with explicit recipe (`Lib` or `Old`) and `class_stage` switch.
    pub fn new_with_views_opts(
        assets: Arc<FdiaAssets>,
        frames: &[ndarray::ArrayView3<u16>],
        matrix: [f64; 9],
        base_level: Option<[f64; 3]>,
        recipe: Recipe,
        class_stage: bool,
    ) -> Result<FdiaRoll, String> {
        let base = BaseOpts::from_env(&assets);
        Self::new_with_views_duty(assets, frames, matrix, base_level, None, recipe, class_stage, base)
    }

    /// As `new_with_views_opts`, also accepting an optional RGB `duty_ratio` (`scan_duties / cal_duties`)
    /// for open-gate film-base density calibration on live scans, and the mode A / fit options.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_views_duty(
        assets: Arc<FdiaAssets>,
        frames: &[ndarray::ArrayView3<u16>],
        matrix: [f64; 9],
        base_level: Option<[f64; 3]>,
        duty_ratio: Option<[f64; 3]>,
        recipe: Recipe,
        class_stage: bool,
        base: BaseOpts,
    ) -> Result<FdiaRoll, String> {
        if frames.is_empty() { return Err("FDIA: empty roll".into()); }
        let a = &*assets;
        let det_long = a.uo.as_ref().map_or(375, |u| u.det_long);
        let base_long = a.uo.as_ref().map_or(1500, |u| u.base_long);
        let pool = roll_pool()?;
        let p1: Vec<P1> = pool.install(|| {
            frames.par_iter().map(|&part| {
                let (h, w, c) = part.dim();
                if c != 3 { return Err(format!("FDIA: frame has {c} channels, expected 3")); }
                match recipe {
                    Recipe::Old => {
                        let s = engine::scan_of(part);
                        let base = guarded_base_level(&s.lin, a.base_pct)?;
                        let (sm, sh, sw) = input_codes::prescan(&s.lin, s.h, s.w, a.prescan_long)?;
                        let small_base = guarded_base_level(&sm, a.base_pct)?;
                        let preview = preview_of_buf(&s.lin, s.h, s.w)?;
                        Ok(P1 { base, small_base, small: (to_f32_and_back(sm), sh, sw), preview })
                    }
                    Recipe::Lib => {
                        let long = h.max(w);
                        let fb = area_factor(long, base_long);
                        let fd = area_factor(long, det_long);
                        let (b_img, bh, bw) = area_mean_from_u16(part, fb);
                        let base = guarded_base_level(&b_img, a.base_pct)?;
                        let (sm, sh, sw) = if fd.is_multiple_of(fb) {
                            area_mean(&b_img, bh, bw, fd / fb)
                        } else {
                            area_mean_from_u16(part, fd)
                        };
                        let small_base = guarded_base_level(&sm, a.base_pct)?;
                        let preview = preview_of_buf(&b_img, bh, bw)?;
                        Ok(P1 { base, small_base, small: (to_f32_and_back(sm), sh, sw), preview })
                    }
                }
            }).collect::<Result<_, String>>()
        })?;
        Self::from_p1(assets, matrix, base_level, duty_ratio, recipe, class_stage, base, p1)
    }

    /// As `new_with`, with explicit recipe (`Lib` or `Old`) and `class_stage` switch (mode A / fit from the environment).
    pub fn new_with_opts<L>(
        assets: Arc<FdiaAssets>,
        n: usize,
        matrix: [f64; 9],
        base_level: Option<[f64; 3]>,
        recipe: Recipe,
        class_stage: bool,
        load: L,
    ) -> Result<FdiaRoll, String>
    where L: Fn(usize) -> Result<Scan, String> + Sync {
        let base = BaseOpts::from_env(&assets);
        Self::new_with_opts_base(assets, n, matrix, base_level, recipe, class_stage, base, load)
    }

    /// As `new_with_opts`, with explicit mode A / fit options.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_opts_base<L>(
        assets: Arc<FdiaAssets>,
        n: usize,
        matrix: [f64; 9],
        base_level: Option<[f64; 3]>,
        recipe: Recipe,
        class_stage: bool,
        base: BaseOpts,
        load: L,
    ) -> Result<FdiaRoll, String>
    where L: Fn(usize) -> Result<Scan, String> + Sync {
        if n == 0 { return Err("FDIA: empty roll".into()); }
        let a = &*assets;
        let det_long = a.uo.as_ref().map_or(375, |u| u.det_long);
        let base_long = a.uo.as_ref().map_or(1500, |u| u.base_long);
        let pool = roll_pool()?;
        // pass 1: levels and the small images; the full scan is dropped at the end of each closure
        let p1: Vec<P1> = pool.install(|| {
            (0..n).into_par_iter().map(|i| {
                let s = load(i)?;
                if s.lin.len() != s.h * s.w * 3 { return Err(format!("FDIA: frame {} is not {}x{}x3", i, s.h, s.w)); }
                match recipe {
                    Recipe::Old => {
                        let base = guarded_base_level(&s.lin, a.base_pct)?;
                        let (sm, sh, sw) = input_codes::prescan(&s.lin, s.h, s.w, a.prescan_long)?;
                        let small_base = guarded_base_level(&sm, a.base_pct)?;
                        let preview = preview_of_buf(&s.lin, s.h, s.w)?;
                        Ok(P1 { base, small_base, small: (to_f32_and_back(sm), sh, sw), preview })
                    }
                    Recipe::Lib => {
                        let long = s.h.max(s.w);
                        let fb = area_factor(long, base_long);
                        let fd = area_factor(long, det_long);
                        let (b_img, bh, bw) = area_mean(&s.lin, s.h, s.w, fb);
                        let base = guarded_base_level(&b_img, a.base_pct)?;
                        let (sm, sh, sw) = if fd.is_multiple_of(fb) {
                            area_mean(&b_img, bh, bw, fd / fb)
                        } else {
                            area_mean(&s.lin, s.h, s.w, fd)
                        };
                        let small_base = guarded_base_level(&sm, a.base_pct)?;
                        let preview = preview_of_buf(&b_img, bh, bw)?;
                        Ok(P1 { base, small_base, small: (to_f32_and_back(sm), sh, sw), preview })
                    }
                }
            }).collect::<Result<_, String>>()
        })?;
        Self::from_p1(assets, matrix, base_level, None, recipe, class_stage, base, p1)
    }

    /// The fit for `tag` (see `FdiaAssets::fit`).
    fn fit_of(a: &FdiaAssets, tag: &str) -> Result<crate::assets::Fit, String> { a.fit(tag) }

    #[allow(clippy::too_many_arguments)]
    fn from_p1(
        assets: Arc<FdiaAssets>,
        matrix: [f64; 9],
        base_level: Option<[f64; 3]>,
        duty_ratio: Option<[f64; 3]>,
        recipe: Recipe,
        class_stage: bool,
        base: BaseOpts,
        p1: Vec<P1>,
    ) -> Result<FdiaRoll, String> {
        let n = p1.len();
        let a = &*assets;
        let missing = a.profile_inputs_missing(base.profile);
        if !missing.is_empty() {
            return Err(format!("FDIA: profile {} needs {}, which the bundle does not have", base.profile.name(), missing.join(" and ")));
        }
        let nega_k = a.profile_nega_k(base.profile);
        let pool = roll_pool()?;
        let bases: Vec<[f64; 3]> = p1.iter().map(|p| p.base).collect();
        let smalls: Vec<[f64; 3]> = p1.iter().map(|p| p.small_base).collect();
        let base_level = base_level.and_then(|b| match validate_base_level(b, &bases) {
            Ok(valid) => Some(valid),
            Err(reason) => {
                eprintln!("FDIA: ignoring leader base {b:?} ({reason}); falling back to frame-derived base");
                None
            }
        });
        let base_density = match (base.film_base_density, duty_ratio) {
            (Some(d), _) => {
                eprintln!("FDIA: supplied film base = [{:.3}, {:.3}, {:.3}] D", d[0], d[1], d[2]);
                d
            }
            (None, Some(ratio)) => {
                let eff_level = match base_level {
                    Some(b) => b,
                    None => {
                        let mut m = bases[0];
                        for r in &bases[1..] {
                            for c in 0..3 {
                                if r[c] > m[c] || r[c].is_nan() {
                                    m[c] = r[c];
                                }
                            }
                        }
                        m
                    }
                };
                match open_gate_base_density(eff_level, ratio, &matrix, a.codes_per_d) {
                    Ok(d_sp) => {
                        let codes = d_sp.map(|d| (d * a.codes_per_d).round_ties_even() as i64);
                        eprintln!(
                            "FDIA: open-gate base = [{:.3}, {:.3}, {:.3}] D (codes {codes:?})",
                            d_sp[0], d_sp[1], d_sp[2],
                        );
                        d_sp
                    }
                    Err(reason) => {
                        eprintln!("FDIA: ignoring open-gate base ({reason}); falling back to C-41 default base");
                        a.c41_base
                    }
                }
            }
            (None, None) => a.c41_base,
        };
        let lt = light::roll_light(&bases, None, base_density, base_level, Some(&smalls))?;
        // pass 2: posts, lattices
        let mat = Some(matrix);
        let post_of = |img: &[f64], w: usize| -> Result<Vec<u16>, String> {
            post_input::post_input(&input_codes::density_codes(img, w, lt.white, a.codes_per_d, mat, Some(lt.base_d))?, &nega_k, a.nega_gain)
        };
        struct P2 { lat: Vec<[i64; 3]>, dims: (i64, i64), post: (Vec<u16>, usize, usize), preview: (Vec<u16>, usize, usize) }
        let p2: Vec<P2> = pool.install(|| {
            p1.into_par_iter().map(|p| {
                let (sm, h, w) = p.small;
                let post = post_of(&sm, w)?;
                let l = units::lattice(h as i64, w as i64, 5)?;
                let lat = l.ys.iter().zip(&l.xs).map(|(&y, &x)| { let o = (y as usize * w + x as usize) * 3; [post[o] as i64, post[o + 1] as i64, post[o + 2] as i64] }).collect();
                let (pv, ph, pw) = p.preview;
                Ok(P2 { lat, dims: (l.shape.1, l.shape.0), post: (post, h, w), preview: (post_of(&pv, pw)?, ph, pw) })
            }).collect::<Result<_, String>>()
        })?;
        let mut lats = Vec::with_capacity(n);
        let mut dims = Vec::with_capacity(n);
        let mut posts = Vec::with_capacity(n);
        let mut previews = Vec::with_capacity(n);
        for p in p2 {
            lats.push(p.lat);
            dims.push(p.dims);
            posts.push(p.post);
            previews.push(p.preview);
        }
        // Mode A needs the class stage (UoData, posts) and a film base inside FilmAnl's BASE_WINDOWS; otherwise this roll
        // runs with mode A off (logged once per roll). With the base mode on, the base is RollLight's: the measured
        // open-gate base with PAKON_FDIA_OPEN_GATE (mode B), else the pinned C-41 default.
        let cls_ok = class_stage && a.uo.is_some();
        let fit_tag = |on: bool| base.fit.clone().unwrap_or_else(|| base.profile.fit_tag(on).to_string());
        let mut base_mode = base.base_mode;
        let mut fit = Self::fit_of(a, &fit_tag(base_mode))?;
        if base_mode {
            let why = if !cls_ok {
                Some("class stage is off".to_string())
            } else {
                match Self::uo_base_of(a, &nega_k, &lt, base.base_density, &fit.x)? {
                    Some(b) => {
                        eprintln!("FDIA: base mode on (SetBaseDensity set): base d={:?} -> lat {b:?}, fit {}", base.base_density.unwrap_or(lt.base_d), fit.tag);
                        None
                    }
                    None => Some(format!("film base {:?} D is outside BASE_WINDOWS", base.base_density.unwrap_or(lt.base_d))),
                }
            };
            if let Some(why) = why {
                eprintln!("FDIA: base mode requested but {why}; this roll runs with base mode off");
                base_mode = false;
                fit = Self::fit_of(a, &fit_tag(false))?;
            }
        }
        let an_fit = analysis::analysis(&a.fuji, &lats, &dims, &fit.x)?;
        let an0 = analysis::analysis(&a.fuji, &lats, &dims, &ht_flags::X0)?;
        let ff = frame_final_with_emu(&an_fit, &an0, None, &fit.x, fit.cap);
        static LOG_NO_CLASS: Once = Once::new();
        if !class_stage {
            LOG_NO_CLASS.call_once(|| {
                eprintln!("FDIA: class stage disabled (PAKON_FDIA_CLASS=0); Face detector and Under/over are off");
            });
        } else if a.uo.is_none() {
            LOG_NO_CLASS.call_once(|| {
                eprintln!("FDIA: manifest_uo.json not found; class stage, Face detector, and Under/over are off");
            });
        }
        let class_stage = class_stage && a.uo.is_some();
        Ok(FdiaRoll {
            assets,
            light: lt,
            matrix,
            recipe,
            class_stage,
            profile: base.profile,
            nega_k,
            base_mode,
            fit,
            set_base_density: base.base_density,
            ff,
            lats,
            dims,
            posts,
            previews,
            an_fit,
            an0,
            cache: Mutex::new(RollCache::default()),
            in_flight: InFlight::default(),
            density_lut: OnceLock::new(),
            workers: 1,
            analysis_workers: ROLL_POOL_THREADS,
        })
    }

    pub fn len(&self) -> usize { self.ff.len() }
    pub fn is_empty(&self) -> bool { self.ff.is_empty() }

    /// Drop transient preview/statistics caches (post buffers and 800 px chained HT stat images)
    /// before an export or when kept in the background; roll-wide analysis stays so exports reuse it.
    pub fn release_kept(&self) {
        let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        g.post16_cache.clear();
        g.post8_cache.clear();
        g.ht_stat_img.clear();
    }

    fn int_cubes(&self) -> Result<(&fdia_core::cube::Cube, &fdia_core::cube::Cube), String> {
        match (&self.assets.c3d_i, &self.assets.out_i) {
            (Some(c3d), Some(out)) => Ok((c3d, out)),
            _ => Err("FDIA: fdia8 needs the optional 8-bit integer cubes (c3d_i, out_i), which are not in this bundle".into()),
        }
    }

    /// Do the roll-wide work every first render waits on, now, naming each part through `step`: the face detector
    /// (`face_roll`, which also fills `cls_off`), then the exposure (`ff_and_ht(true)`: class-stage DENSITY, the X0
    /// HYPER_TONE information; and the under/over compensation at the default levels `u`, `o`, or in base mode the
    /// base compensation at 0). Errors are logged and left to the renders, which meet them again.
    pub fn warm(&self, u: u8, o: u8, step: &dyn Fn(&str)) {
        if !self.class_stage {
            return;
        }
        step("finding faces");
        if let Err(e) = self.face_roll() {
            eprintln!("FDIA: face detection: {e}");
        }
        step("setting exposure");
        if let Err(e) = self.ff_and_ht(true) {
            eprintln!("FDIA: exposure: {e}");
        }
        if u > 0 || o > 0 || self.base_mode {
            if let Err(e) = self.uo_comp_for(u, o, true) {
                eprintln!("FDIA: under/over compensation: {e}");
            }
        }
    }

    fn analysis_workers(&self) -> usize {
        self.analysis_workers.clamp(1, 3)
    }

    fn post_views(&self) -> Vec<uo_comp::Post<'_>> {
        self.posts.iter().map(|(img, h, w)| uo_comp::Post { img: img.as_slice(), h: *h, w: *w }).collect()
    }

    /// Film base for UNDER_OVER (SetBaseDensity) in the analysis lattice's code space, or `None` when the
    /// roll's film base falls outside FilmAnl's `BASE_WINDOWS` (the machine then passes "not measured" and
    /// the unit is NOP). Port of fdia-port `Session.uo_base(x)` after 118473f.
    ///
    /// FdiaSetup.dll (GetBaseDensity 0x1001a4c1 / 0x100a64fc) copies SetBaseDensity verbatim, and every
    /// consumer (0x1002af50, 0x1002a2a8, 0x10030ff0, 0x10047f10, 0x1004cc7c) compares or subtracts it
    /// directly against the post-NegaInput lattice pixels, so the base is pushed through `post_input`
    /// (NegaInput). Also applying `fe_apply` with the front end of `x` (the fit vector the UO path uses) is
    /// a modelling choice: `fe_apply` is our fitted front end, not a Fuji unit, and this keeps the base in
    /// the same coordinate space as the fitted `fe_apply(lat)` pixels that `uo_prior::roll_prior` runs
    /// `exposure_words` on.
    ///
    /// The `BASE_WINDOWS` check stays on the pre-NegaInput density codes, `round(base_d * codes_per_d)`
    /// (`RollLight.film_base`, falling back to `uo_prior::base_codes`).
    ///
    /// With PAKON_FDIA_OPEN_GATE on, `light.base_d` / `film_base` hold the measured, duty-corrected open-gate base
    /// (`open_gate_base_density` -> `roll_light`), the same base the pixels' `density_codes` use (mode B).
    pub fn uo_base(&self, x: &[f64]) -> Result<Option<[i64; 3]>, String> {
        Self::uo_base_of(&self.assets, &self.nega_k, &self.light, self.set_base_density, x)
    }

    fn uo_base_of(a: &FdiaAssets, nega_k: &[i64; 9], lt: &light::RollLight, set_bd: Option<[f64; 3]>, x: &[f64]) -> Result<Option<[i64; 3]>, String> {
        let pre = match set_bd {
            Some(bd) => uo_prior::base_codes(bd, a.codes_per_d, light::BASE_WINDOWS),
            None => lt.film_base.or_else(|| uo_prior::base_codes(lt.base_d, a.codes_per_d, light::BASE_WINDOWS)),
        };
        let Some(pre) = pre else {
            return Ok(None);
        };
        let pre16 = pre.map(|c| c.clamp(0, 4095) as u16);
        let post = post_input::post_input(&pre16, nega_k, a.nega_gain)?;
        let (fm, fg) = fit::fe_params(x)?;
        let lat = analysis::fe_apply(&[[post[0] as i64, post[1] as i64, post[2] as i64]], &fm, &fg);
        Ok(Some(lat[0]))
    }

    /// Lazily compute and cache class-stage DENSITY without face boxes (`faces_on = false`).
    pub fn cls_off(&self) -> Result<Option<Vec<f64>>, String> {
        if !self.class_stage { return Ok(None); }
        let uo = self.assets.uo.as_ref().ok_or("FDIA: UoAssets not loaded")?;
        {
            let g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref v) = g.cls_off { return Ok(Some(v.clone())); }
            if let Some(ref fr) = g.face_roll { return Ok(Some(fr.off.clone())); }
        }
        let _claim = self.in_flight.claim(CacheKey::ClsOff);
        {
            let g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref v) = g.cls_off { return Ok(Some(v.clone())); }
            if let Some(ref fr) = g.face_roll { return Ok(Some(fr.off.clone())); }
        }
        let pv = self.post_views();
        let res = face_path::analyse_roll(&uo.cls_data, &pv, None, None, 1.0, 0.0, 3, self.analysis_workers())?;
        let off: Vec<f64> = res.frames.iter().map(|f| f.off).collect();
        let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        g.cls_off = Some(off.clone());
        Ok(Some(off))
    }

    /// Lazily compute and cache face detection + class-stage DENSITY (both on and off).
    pub fn face_roll(&self) -> Result<Option<Arc<face_roll::FaceRoll>>, String> {
        if !self.class_stage { return Ok(None); }
        let uo = self.assets.uo.as_ref().ok_or("FDIA: UoAssets not loaded")?;
        {
            let g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref fr) = g.face_roll { return Ok(Some(Arc::clone(fr))); }
        }
        let _claim = self.in_flight.claim(CacheKey::FaceRoll);
        {
            let g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref fr) = g.face_roll { return Ok(Some(Arc::clone(fr))); }
        }
        let pv = self.post_views();
        let faces = uo.faces();
        let fr = Arc::new(face_roll::detect_roll(&uo.cls_data, &uo.conv_lut, &faces, None, &pv, None, self.analysis_workers())?);
        let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        g.cls_off = Some(fr.off.clone());
        g.face_roll = Some(Arc::clone(&fr));
        Ok(Some(fr))
    }

    /// Per-frame `FrameFinal` and X0 HYPER_TONE info for `faces_on` (cached).
    fn ff_and_ht(&self, faces_on: bool) -> Result<Arc<FfAndHt>, String> {
        let key = self.class_stage && faces_on;
        {
            let g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(v) = g.ff_by_faces.get(&key) { return Ok(Arc::clone(v)); }
        }
        let _claim = self.in_flight.claim(CacheKey::FfAndHt(key));
        {
            let g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(v) = g.ff_by_faces.get(&key) { return Ok(Arc::clone(v)); }
        }
        let emu_off: Option<Vec<f64>> = if !self.class_stage {
            None
        } else if faces_on {
            self.face_roll()?.map(|fr| fr.on.clone())
        } else {
            self.cls_off()?
        };
        let a = &*self.assets;
        let ff = frame_final_with_emu(&self.an_fit, &self.an0, emu_off.as_deref(), &self.fit.x, self.fit.cap);
        let f0 = frame_final_with_emu(&self.an0, &self.an0, emu_off.as_deref(), &ht_flags::X0, None);
        let ht_infos: Vec<Option<ht_block::Info>> = {
            let n = self.posts.len();
            let workers = self.analysis_workers().min(n).max(1);
            if workers <= 1 {
                self.posts
                    .iter()
                    .zip(f0.iter())
                    .map(|((post, _, _), f0)| ht_flags::info(post, f0, None, &a.ht_tbl))
                    .collect::<Result<_, String>>()?
            } else {
                // Use std::thread::scope (not roll_pool().install) so an outer Rayon export
                // worker holding InFlight::claim(FfAndHt) cannot self-steal another frame and
                // deadlock on the same claim.
                let next = std::sync::atomic::AtomicUsize::new(0);
                let mut slots: Vec<Option<Result<Option<ht_block::Info>, String>>> =
                    (0..n).map(|_| None).collect();
                let slots_mut = std::sync::Mutex::new(&mut slots);
                std::thread::scope(|s| {
                    for _ in 0..workers {
                        s.spawn(|| loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if i >= n { break; }
                            let r = ht_flags::info(&self.posts[i].0, &f0[i], None, &a.ht_tbl);
                            slots_mut.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(r);
                        });
                    }
                });
                slots.into_iter().map(|o| o.unwrap()).collect::<Result<_, String>>()?
            }
        };
        let val = Arc::new((ff, ht_infos));
        let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        g.ff_by_faces.insert(key, Arc::clone(&val));
        Ok(val)
    }

    /// Per-frame `FrameFinal` for the given `faces_on` setting (cached).
    pub fn ff_for(&self, faces_on: bool) -> Result<Vec<analysis::FrameFinal>, String> {
        Ok(self.ff_and_ht(faces_on)?.0.clone())
    }

    /// Lazily compute and cache UNDER_OVER compensation for `(u, o, faces_on)`: `uo_comp::roll_uo_comp`, or with the
    /// base mode on `uo_comp::roll_base_comp` (for any `u, o` including `0, 0`; `UoFrame.t` is then empty at `0, 0`).
    /// Returns `None` when `class_stage` is off, `u == 0 && o == 0` with the base mode off, `assets.uo` is absent,
    /// or `uo_base` is `None`.
    pub fn uo_comp_for(&self, u: u8, o: u8, faces_on: bool) -> Result<Option<UoFrames>, String> {
        if !self.class_stage || (u == 0 && o == 0 && !self.base_mode) { return Ok(None); }
        let Some(ref uo) = self.assets.uo else { return Ok(None); };
        let Some(base) = self.uo_base(&self.fit.x)? else { return Ok(None); };
        let use_faces = faces_on;
        let key = (u, o, use_faces);
        {
            let g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(v) = g.uo_by_key.get(&key) { return Ok(Some(Arc::clone(v))); }
        }
        let _claim = self.in_flight.claim(CacheKey::Uo(u, o, use_faces));
        {
            let g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(v) = g.uo_by_key.get(&key) { return Ok(Some(Arc::clone(v))); }
        }
        let ff_ht = self.ff_and_ht(use_faces)?;
        let fr = if use_faces { self.face_roll()? } else { None };
        let face_recs = fr.as_ref().map(|f| f.records.as_slice());
        let pv = self.post_views();
        let uo_data = uo.uo_data(self.len());
        if let Some(op) = self.fit.one_pass() {                         // one-pass mode A fit (fdia-port engine.uo_comp, "mode_a")
            let res = Arc::new(uo_comp::roll_base_comp_one(uo_data, &self.lats, &self.dims, &pv, &self.fit.x, base, &ff_ht.0, u as i64, o as i64,
                                                           self.fit.cap, &op, self.base_mode, self.analysis_workers(), face_recs)?);
            let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            g.uo_by_key.insert(key, Arc::clone(&res));
            return Ok(Some(res));
        }
        let comp = if self.base_mode { uo_comp::roll_base_comp } else { uo_comp::roll_uo_comp };
        let res = Arc::new(comp(
            uo_data,
            &self.lats,
            &self.dims,
            &pv,
            &self.fit.x,
            base,
            &ff_ht.0,
            u as i64,
            o as i64,
            self.fit.cap,
            self.analysis_workers(),
            face_recs,
        )?);
        let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        g.uo_by_key.insert(key, Arc::clone(&res));
        Ok(Some(res))
    }

    fn x0_ht_on(ff_ht: &FfAndHt, i: usize, p_ht: f64) -> bool {
        ff_ht.1[i].as_ref().is_some_and(|inf| ht_flags::rule(inf, p_ht))
    }

    fn frame_tables(&self, i: usize, c: &Controls) -> Result<(FrameTables, Arc<FfAndHt>), String> {
        let ff_ht = self.ff_and_ht(c.faces_on)?;
        let (u, o) = c.uo_levels();
        let uo_roll = self.uo_comp_for(u, o, c.faces_on)?;
        let uf = uo_roll.as_ref().and_then(|v| v[i].as_ref());
        let ft = match uf {
            Some(uf) => FrameTables {
                tab: ht_flags::split_tab(&uf.tab1)?,
                off: uf.comp.off,
                coff: uf.comp.coff,
                g: uf.comp.g,
                uo_tab: if uf.t.is_empty() { None } else { Some(ht_flags::split_tab(&uf.t)?) },
                gb: Some(uf.gb.map(|v| v as f64)),
                // HYPER_TONE decides on the compensated statistics image whenever the frame is compensated, base mode at
                // under/over 0 included (FdiaSetup.dll 0x10048584 / 0x10048890: no uo == 0 bypass; fdia-port 49d4abd `comp`).
                has_uo: true,
            },
            None => {
                let f = &ff_ht.0[i];
                FrameTables {
                    tab: ht_flags::split_tab(&f.tab)?,
                    off: f.off,
                    coff: f.coff,
                    g: f.g,
                    uo_tab: None,
                    gb: None,
                    has_uo: false,
                }
            }
        };
        Ok((ft, ff_ht))
    }

    /// HYPER_TONE on for frame i under these controls (Session.ht_flag: the X0 rule, or the compensated
    /// `ht_block::make` decision when UNDER_OVER is active on this frame).
    pub fn ht_on(&self, i: usize, c: &Controls) -> bool {
        if c.ht == HtMode::Off {
            return false;
        }
        let (u, o) = c.uo_levels();
        if u > 0 || o > 0 || self.base_mode {
            if let Ok(Some(uo_roll)) = self.uo_comp_for(u, o, c.faces_on) {
                if uo_roll[i].is_some() {
                    let c_flags = Controls { ht: HtMode::Flags, mht_h: 0, mht_s: 0, ..*c };
                    return self.ht_table(i, &c_flags).ok().flatten().is_some();
                }
            }
        }
        let Ok(ff_ht) = self.ff_and_ht(c.faces_on) else { return false; };
        let p = ht_block::p_of(units::dcmy_offsets(c.d, c.c, c.m, c.y));
        Self::x0_ht_on(&ff_ht, i, p)
    }

    /// Whether frame i's HYPER_TONE goes through [`FdiaRoll::ht_table`] rather than the renders' own 'flags' path
    /// (kept as it was so the parity gate holds): the auto rule or a manual table.
    fn ht_own(c: &Controls) -> bool { c.ht != HtMode::Flags || c.mht_h != 0 || c.mht_s != 0 }

    fn ht_stat_img(&self, i: usize, ft: &FrameTables, key: HtStatKey, use_pivot: bool) -> Result<Arc<Vec<i32>>, String> {
        {
            let g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(img) = g.ht_stat_img.get(&key) {
                return Ok(Arc::clone(img));
            }
        }
        let (pv, ph, pw) = &self.previews[i];
        let (res, x23, fe, post_m) = fit::render_fit(&self.fit.x)?;
        let (ah, bh) = tables::tables(&tables::Params {
            tab: ft.tab.clone(),
            res,
            units: float_tables::units_of(ft.off, ft.coff, ft.g, ft.gb, None, None, 0.0),
            uo: ft.uo_tab.clone(),
            stat: true,
        })?;
        let mid = if use_pivot && x23 != 1.0 { Some((pivot::pivot(pv, *ph, *pw)?, x23)) } else { None };
        let ch = chain::Chain { a: ah, b: bh.map(|t| t.into_iter().map(|v| v as i32).collect()), mid, fe, m: post_m };
        let pv_i32: Vec<i32> = pv.iter().map(|&v| v as i32).collect();
        let img = Arc::new(chain::chain_codes(&pv_i32, &ch)?);
        let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        g.ht_stat_img.insert(key, Arc::clone(&img));
        Ok(img)
    }

    fn ht_table_with(&self, i: usize, c: &Controls, ft: &FrameTables, ff_ht: &FfAndHt) -> Result<Option<Vec<i64>>, String> {
        let a = &*self.assets;
        let p_ht = ht_block::p_of(units::dcmy_offsets(c.d, c.c, c.m, c.y));
        let (u, o) = c.uo_levels();
        let is_auto = c.ht == HtMode::Auto;
        let faces_key = self.class_stage && c.faces_on;
        let tab_key: HtTableKey = (i, faces_key, u, o, is_auto, p_ht.to_bits());

        let ta = if c.ht == HtMode::Off {
            None
        } else {
            let cached = {
                let g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                g.ht_tables.get(&tab_key).cloned()
            };
            match cached {
                Some(t) => t,
                None => {
                    let stat_key: HtStatKey = (i, faces_key, u, o, is_auto);
                    let computed = match c.ht {
                        HtMode::Flags if ft.has_uo => {
                            let img = self.ht_stat_img(i, ft, stat_key, false)?;
                            match ht_block::make(&img, &a.ht_tbl, p_ht, 0.0, 0.0, false)? {
                                Some((true, ta, _)) => Some(ta),
                                _ => None,
                            }
                        }
                        HtMode::Flags => {
                            if Self::x0_ht_on(ff_ht, i, p_ht) {
                                let (pv, _, _) = &self.previews[i];
                                Some(ht_flags::table(pv, &ft.tab, ft.off, ft.coff, ft.g, &self.fit.x, None, &a.ht_tbl, p_ht)?)
                            } else {
                                None
                            }
                        }
                        HtMode::Off => None,
                        HtMode::Auto => {
                            let img = self.ht_stat_img(i, ft, stat_key, true)?;
                            match ht_block::make(&img, &a.ht_tbl, p_ht, 0.0, 0.0, false)? {
                                Some((true, ta, _)) => Some(ta),
                                _ => None,
                            }
                        }
                    };
                    let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                    g.ht_tables.insert(tab_key, computed.clone());
                    computed
                }
            }
        };
        match ht_block::manual_table(&a.mht, c.mht_h, c.mht_s)? {
            None => Ok(ta),
            Some(m) => {
                let sum: Vec<i64> = match ta { Some(t) => t.iter().zip(&m).map(|(x, y)| x + y).collect(), None => m };
                Ok(Some(ht_block::monotone_post(&sum)?))
            }
        }
    }

    /// Frame i's HYPER_TONE table TA (None: off), as Session.ht_table builds it: the decision ('flags': X0 rule, table
    /// on the preview post, or unforced ht_block::make when UO is compensated; 'auto': ht_block.make on the statistics
    /// image), then a manual table added and one monotone post-pass.
    pub fn ht_table(&self, i: usize, c: &Controls) -> Result<Option<Vec<i64>>, String> {
        let (ft, ff_ht) = self.frame_tables(i, c)?;
        self.ht_table_with(i, c, &ft, &ff_ht)
    }

    fn ribbon_density_lut(&self) -> &[[f64; 65536]; 3] {
        self.density_lut.get_or_init(|| input_codes::density_lut(self.light.white, lin_from_ribbon))
    }

    /// The float 16-bit render (Session.render16, smooth tables): scan -> h*w*3 f32 on the 8-bit scale.
    /// `render16::to_uint16` gives the TIFF values.
    pub fn render_float(&self, i: usize, scan: &Scan, c: &Controls) -> Result<Vec<f32>, String> {
        let a = &*self.assets;
        let (ft, ff_ht) = self.frame_tables(i, c)?;
        let p_ht = ht_block::p_of(units::dcmy_offsets(c.d, c.c, c.m, c.y));
        let (pv, _, _) = &self.previews[i];
        let ht = if Self::ht_own(c) {
            self.ht_table_with(i, c, &ft, &ff_ht)?.map_or(render16::Ht::Off, render16::Ht::Table)
        } else if ft.has_uo {
            render16::Ht::Comp { tbl: a.ht_tbl.clone(), p: p_ht, preview: pv.clone() }
        } else if Self::x0_ht_on(&ff_ht, i, p_ht) {
            render16::Ht::Flags { tbl: a.ht_tbl.clone(), p: p_ht, on: true, preview: pv.clone() }
        } else {
            render16::Ht::Off
        };
        let p = render16::Params {
            white: self.light.white, base: Some(self.light.base_d), matrix: Some(self.matrix), k: self.nega_k, gain: a.nega_gain,
            tab: ft.tab, off: ft.off, coff: ft.coff, g: ft.g, fit: self.fit.x.clone(), blsl: None,
            dcmy: [c.d, c.c, c.m, c.y], ck: c.ck,
            ht,
            sharp: c.sharp, tone: None, sat: c.sat, ps: 0.0, pm: 0.0, ph: 0.0, bs: [0.0; 3], bh: [0.0; 3], ci: 0.0,
            stdtone: std::borrow::Cow::Borrowed(&a.stdtone), c3d: std::borrow::Cow::Borrowed(&a.c3d_f), out: std::borrow::Cow::Borrowed(&a.out_f), aza: None, sharp_tabs: fdia_core::sharp::Tables { stat: &a.sharp_static, fuji: None }, smooth: true, uo: ft.uo_tab, gb: ft.gb,
            workers: self.workers,
        };
        Ok(render16::render16(&scan.lin, scan.h, scan.w, &p)?.0)
    }

    /// Full-res float 16-bit render directly from contiguous ribbon `u16` samples via the per-roll density LUT.
    /// Bit-identical to `render_float(i, &scan_of(part), c)`.
    pub fn render_float_u16(&self, i: usize, raw: &[u16], h: usize, w: usize, c: &Controls) -> Result<Vec<f32>, String> {
        let a = &*self.assets;
        let (ft, ff_ht) = self.frame_tables(i, c)?;
        let p_ht = ht_block::p_of(units::dcmy_offsets(c.d, c.c, c.m, c.y));
        let (pv, _, _) = &self.previews[i];
        let ht = if Self::ht_own(c) {
            self.ht_table_with(i, c, &ft, &ff_ht)?.map_or(render16::Ht::Off, render16::Ht::Table)
        } else if ft.has_uo {
            render16::Ht::Comp { tbl: a.ht_tbl.clone(), p: p_ht, preview: pv.clone() }
        } else if Self::x0_ht_on(&ff_ht, i, p_ht) {
            render16::Ht::Flags { tbl: a.ht_tbl.clone(), p: p_ht, on: true, preview: pv.clone() }
        } else {
            render16::Ht::Off
        };
        let p = render16::Params {
            white: self.light.white, base: Some(self.light.base_d), matrix: Some(self.matrix), k: self.nega_k, gain: a.nega_gain,
            tab: ft.tab, off: ft.off, coff: ft.coff, g: ft.g, fit: self.fit.x.clone(), blsl: None,
            dcmy: [c.d, c.c, c.m, c.y], ck: c.ck,
            ht,
            sharp: c.sharp, tone: None, sat: c.sat, ps: 0.0, pm: 0.0, ph: 0.0, bs: [0.0; 3], bh: [0.0; 3], ci: 0.0,
            stdtone: std::borrow::Cow::Borrowed(&a.stdtone), c3d: std::borrow::Cow::Borrowed(&a.c3d_f), out: std::borrow::Cow::Borrowed(&a.out_f), aza: None, sharp_tabs: fdia_core::sharp::Tables { stat: &a.sharp_static, fuji: None }, smooth: true, uo: ft.uo_tab, gb: ft.gb,
            workers: self.workers,
        };
        let post = render16::post_codes_from_u16(raw, h, w, self.ribbon_density_lut(), &p)?;
        Ok(render16::render16_from_post(&post, h, w, &p)?.0)
    }

    /// Preview float 16-bit render directly from ribbon `u16` samples with bounded post-buffer caching.
    pub fn render_float_preview_u16<'a, F>(
        &self,
        i: usize,
        h: usize,
        w: usize,
        part_hash: u64,
        raw_fn: F,
        c: &Controls,
        workers: usize,
    ) -> Result<Vec<f32>, String>
    where
        F: FnOnce() -> std::borrow::Cow<'a, [u16]>,
    {
        let a = &*self.assets;
        let (ft, ff_ht) = self.frame_tables(i, c)?;
        let p_ht = ht_block::p_of(units::dcmy_offsets(c.d, c.c, c.m, c.y));
        let (pv, _, _) = &self.previews[i];
        let ht = if Self::ht_own(c) {
            self.ht_table_with(i, c, &ft, &ff_ht)?.map_or(render16::Ht::Off, render16::Ht::Table)
        } else if ft.has_uo {
            render16::Ht::Comp { tbl: a.ht_tbl.clone(), p: p_ht, preview: pv.clone() }
        } else if Self::x0_ht_on(&ff_ht, i, p_ht) {
            render16::Ht::Flags { tbl: a.ht_tbl.clone(), p: p_ht, on: true, preview: pv.clone() }
        } else {
            render16::Ht::Off
        };
        let p = render16::Params {
            white: self.light.white, base: Some(self.light.base_d), matrix: Some(self.matrix), k: self.nega_k, gain: a.nega_gain,
            tab: ft.tab, off: ft.off, coff: ft.coff, g: ft.g, fit: self.fit.x.clone(), blsl: None,
            dcmy: [c.d, c.c, c.m, c.y], ck: c.ck,
            ht,
            sharp: c.sharp, tone: None, sat: c.sat, ps: 0.0, pm: 0.0, ph: 0.0, bs: [0.0; 3], bh: [0.0; 3], ci: 0.0,
            stdtone: std::borrow::Cow::Borrowed(&a.stdtone), c3d: std::borrow::Cow::Borrowed(&a.c3d_f), out: std::borrow::Cow::Borrowed(&a.out_f), aza: None, sharp_tabs: fdia_core::sharp::Tables { stat: &a.sharp_static, fuji: None }, smooth: true, uo: ft.uo_tab, gb: ft.gb,
            workers,
        };
        let key: PostCacheKey = (i, h, w, part_hash);
        let post = {
            let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = g.post16_cache.iter().position(|(k, _)| *k == key) {
                let entry = g.post16_cache.remove(pos).unwrap();
                let arc = Arc::clone(&entry.1);
                g.post16_cache.push_back(entry);
                Some(arc)
            } else {
                None
            }
        };
        let post = match post {
            Some(arc) => arc,
            None => {
                let raw = raw_fn();
                let computed = Arc::new(render16::post_codes_from_u16(&raw, h, w, self.ribbon_density_lut(), &p)?);
                let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pos) = g.post16_cache.iter().position(|(k, _)| *k == key) {
                    g.post16_cache.remove(pos);
                }
                while g.post16_cache.len() >= POST_CACHE_CAP {
                    g.post16_cache.pop_front();
                }
                g.post16_cache.push_back((key, Arc::clone(&computed)));
                computed
            }
        };
        Ok(render16::render16_from_post(&post, h, w, &p)?.0)
    }

    /// Preview float 16-bit render with bounded post-buffer caching (`scan_of -> density_codes_exact -> post_input_f32`)
    /// keyed by `(i, h, w, part_hash)`. `scan_fn` is only called on a cache miss.
    pub fn render_float_preview<F>(
        &self,
        i: usize,
        h: usize,
        w: usize,
        part_hash: u64,
        scan_fn: F,
        c: &Controls,
        workers: usize,
    ) -> Result<Vec<f32>, String>
    where
        F: FnOnce() -> Scan,
    {
        let a = &*self.assets;
        let (ft, ff_ht) = self.frame_tables(i, c)?;
        let p_ht = ht_block::p_of(units::dcmy_offsets(c.d, c.c, c.m, c.y));
        let (pv, _, _) = &self.previews[i];
        let ht = if Self::ht_own(c) {
            self.ht_table_with(i, c, &ft, &ff_ht)?.map_or(render16::Ht::Off, render16::Ht::Table)
        } else if ft.has_uo {
            render16::Ht::Comp { tbl: a.ht_tbl.clone(), p: p_ht, preview: pv.clone() }
        } else if Self::x0_ht_on(&ff_ht, i, p_ht) {
            render16::Ht::Flags { tbl: a.ht_tbl.clone(), p: p_ht, on: true, preview: pv.clone() }
        } else {
            render16::Ht::Off
        };
        let p = render16::Params {
            white: self.light.white, base: Some(self.light.base_d), matrix: Some(self.matrix), k: self.nega_k, gain: a.nega_gain,
            tab: ft.tab, off: ft.off, coff: ft.coff, g: ft.g, fit: self.fit.x.clone(), blsl: None,
            dcmy: [c.d, c.c, c.m, c.y], ck: c.ck,
            ht,
            sharp: c.sharp, tone: None, sat: c.sat, ps: 0.0, pm: 0.0, ph: 0.0, bs: [0.0; 3], bh: [0.0; 3], ci: 0.0,
            stdtone: std::borrow::Cow::Borrowed(&a.stdtone), c3d: std::borrow::Cow::Borrowed(&a.c3d_f), out: std::borrow::Cow::Borrowed(&a.out_f), aza: None, sharp_tabs: fdia_core::sharp::Tables { stat: &a.sharp_static, fuji: None }, smooth: true, uo: ft.uo_tab, gb: ft.gb,
            workers,
        };
        let key: PostCacheKey = (i, h, w, part_hash);
        let post = {
            let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = g.post16_cache.iter().position(|(k, _)| *k == key) {
                let entry = g.post16_cache.remove(pos).unwrap();
                let arc = Arc::clone(&entry.1);
                g.post16_cache.push_back(entry);
                Some(arc)
            } else {
                None
            }
        };
        let post = match post {
            Some(arc) => arc,
            None => {
                let scan = scan_fn();
                let computed = Arc::new(render16::post_codes(&scan.lin, scan.h, scan.w, &p)?);
                let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pos) = g.post16_cache.iter().position(|(k, _)| *k == key) {
                    g.post16_cache.remove(pos);
                }
                while g.post16_cache.len() >= POST_CACHE_CAP {
                    g.post16_cache.pop_front();
                }
                g.post16_cache.push_back((key, Arc::clone(&computed)));
                computed
            }
        };
        Ok(render16::render16_from_post(&post, h, w, &p)?.0)
    }

    /// Preview 8-bit reference render with bounded post-buffer caching (`scan_of -> density_codes -> post_input`)
    /// keyed by `(i, h, w, part_hash)`. `scan_fn` is only called on a cache miss.
    pub fn render_ref8_preview<F>(
        &self,
        i: usize,
        h: usize,
        w: usize,
        part_hash: u64,
        scan_fn: F,
        c: &Controls,
        workers: usize,
    ) -> Result<Vec<u8>, String>
    where
        F: FnOnce() -> Scan,
    {
        let a = &*self.assets;
        let (c3d_i, out_i) = self.int_cubes()?;
        let (ft, ff_ht) = self.frame_tables(i, c)?;
        let p_ht = ht_block::p_of(units::dcmy_offsets(c.d, c.c, c.m, c.y));
        let key: PostCacheKey = (i, h, w, part_hash);
        let post = {
            let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = g.post8_cache.iter().position(|(k, _)| *k == key) {
                let entry = g.post8_cache.remove(pos).unwrap();
                let arc = Arc::clone(&entry.1);
                g.post8_cache.push_back(entry);
                Some(arc)
            } else {
                None
            }
        };
        let post = match post {
            Some(arc) => arc,
            None => {
                let scan = scan_fn();
                let computed = Arc::new(post_input::post_input(
                    &input_codes::density_codes(&scan.lin, scan.w, self.light.white, a.codes_per_d, Some(self.matrix), Some(self.light.base_d))?,
                    &self.nega_k,
                    a.nega_gain,
                )?);
                let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pos) = g.post8_cache.iter().position(|(k, _)| *k == key) {
                    g.post8_cache.remove(pos);
                }
                while g.post8_cache.len() >= POST_CACHE_CAP {
                    g.post8_cache.pop_front();
                }
                g.post8_cache.push_back((key, Arc::clone(&computed)));
                computed
            }
        };
        let (pv, _, _) = &self.previews[i];
        let (ht, preview) = if Self::ht_own(c) {
            (self.ht_table_with(i, c, &ft, &ff_ht)?.map_or(render8::Ht::Off, |t| render8::Ht::Table(ht_block::unit(&t))), None)
        } else if ft.has_uo {
            (render8::Ht::Comp { tbl: a.ht_tbl.clone(), p: p_ht }, Some(pv.clone()))
        } else if Self::x0_ht_on(&ff_ht, i, p_ht) {
            (render8::Ht::Table(ht_block::unit(&ht_flags::table(pv, &ft.tab, ft.off, ft.coff, ft.g, &self.fit.x, None, &a.ht_tbl, p_ht)?)), None)
        } else {
            (render8::Ht::Off, None)
        };
        let (res, x23, fe, post_m) = fit::render_fit(&self.fit.x)?;
        let p = render8::Params {
            tab: ft.tab, off: ft.off, coff: ft.coff, g: ft.g, res, x23, fe, post_m, fit: Some(self.fit.x.clone()), blsl: None,
            dcmy: [c.d, c.c, c.m, c.y], ck: c.ck, ht, sharp: c.sharp, tone: None, sat: c.sat,
            ps: 0.0, pm: 0.0, ph: 0.0, bs: [0.0; 3], bh: [0.0; 3], ci: 0.0,
            stdtone: std::borrow::Cow::Borrowed(&a.stdtone), c3d: std::borrow::Cow::Borrowed(c3d_i), out: std::borrow::Cow::Borrowed(out_i), aza: Vec::new(), sharp_tabs: fdia_core::sharp::Tables { stat: &a.sharp_static, fuji: None }, uo: ft.uo_tab, gb: ft.gb, preview,
            workers,
        };
        Ok(render8::render8(&post, h, w, &p)?.0)
    }

    /// Preview 8-bit reference render directly from ribbon `u16` samples with bounded post-buffer caching.
    pub fn render_ref8_preview_u16<'a, F>(
        &self,
        i: usize,
        h: usize,
        w: usize,
        part_hash: u64,
        raw_fn: F,
        c: &Controls,
        workers: usize,
    ) -> Result<Vec<u8>, String>
    where
        F: FnOnce() -> std::borrow::Cow<'a, [u16]>,
    {
        let a = &*self.assets;
        let (c3d_i, out_i) = self.int_cubes()?;
        let (ft, ff_ht) = self.frame_tables(i, c)?;
        let p_ht = ht_block::p_of(units::dcmy_offsets(c.d, c.c, c.m, c.y));
        let key: PostCacheKey = (i, h, w, part_hash);
        let post = {
            let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = g.post8_cache.iter().position(|(k, _)| *k == key) {
                let entry = g.post8_cache.remove(pos).unwrap();
                let arc = Arc::clone(&entry.1);
                g.post8_cache.push_back(entry);
                Some(arc)
            } else {
                None
            }
        };
        let post = match post {
            Some(arc) => arc,
            None => {
                let raw = raw_fn();
                let computed = Arc::new(post_input::post_input(
                    &input_codes::density_codes_from_u16(&raw, w, self.ribbon_density_lut(), a.codes_per_d, Some(self.matrix), Some(self.light.base_d))?,
                    &self.nega_k,
                    a.nega_gain,
                )?);
                let mut g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pos) = g.post8_cache.iter().position(|(k, _)| *k == key) {
                    g.post8_cache.remove(pos);
                }
                while g.post8_cache.len() >= POST_CACHE_CAP {
                    g.post8_cache.pop_front();
                }
                g.post8_cache.push_back((key, Arc::clone(&computed)));
                computed
            }
        };
        let (pv, _, _) = &self.previews[i];
        let (ht, preview) = if Self::ht_own(c) {
            (self.ht_table_with(i, c, &ft, &ff_ht)?.map_or(render8::Ht::Off, |t| render8::Ht::Table(ht_block::unit(&t))), None)
        } else if ft.has_uo {
            (render8::Ht::Comp { tbl: a.ht_tbl.clone(), p: p_ht }, Some(pv.clone()))
        } else if Self::x0_ht_on(&ff_ht, i, p_ht) {
            (render8::Ht::Table(ht_block::unit(&ht_flags::table(pv, &ft.tab, ft.off, ft.coff, ft.g, &self.fit.x, None, &a.ht_tbl, p_ht)?)), None)
        } else {
            (render8::Ht::Off, None)
        };
        let (res, x23, fe, post_m) = fit::render_fit(&self.fit.x)?;
        let p = render8::Params {
            tab: ft.tab, off: ft.off, coff: ft.coff, g: ft.g, res, x23, fe, post_m, fit: Some(self.fit.x.clone()), blsl: None,
            dcmy: [c.d, c.c, c.m, c.y], ck: c.ck, ht, sharp: c.sharp, tone: None, sat: c.sat,
            ps: 0.0, pm: 0.0, ph: 0.0, bs: [0.0; 3], bh: [0.0; 3], ci: 0.0,
            stdtone: std::borrow::Cow::Borrowed(&a.stdtone), c3d: std::borrow::Cow::Borrowed(c3d_i), out: std::borrow::Cow::Borrowed(out_i), aza: Vec::new(), sharp_tabs: fdia_core::sharp::Tables { stat: &a.sharp_static, fuji: None }, uo: ft.uo_tab, gb: ft.gb, preview,
            workers,
        };
        Ok(render8::render8(&post, h, w, &p)?.0)
    }

    /// Full-res 8-bit reference render directly from contiguous ribbon `u16` samples via the per-roll density LUT.
    /// Bit-identical to `render_ref8(i, &scan_of(part), c)`.
    pub fn render_ref8_u16(&self, i: usize, raw: &[u16], h: usize, w: usize, c: &Controls) -> Result<Vec<u8>, String> {
        let a = &*self.assets;
        let (c3d_i, out_i) = self.int_cubes()?;
        let (ft, ff_ht) = self.frame_tables(i, c)?;
        let p_ht = ht_block::p_of(units::dcmy_offsets(c.d, c.c, c.m, c.y));
        let post = post_input::post_input(
            &input_codes::density_codes_from_u16(raw, w, self.ribbon_density_lut(), a.codes_per_d, Some(self.matrix), Some(self.light.base_d))?,
            &self.nega_k,
            a.nega_gain,
        )?;
        let (pv, _, _) = &self.previews[i];
        let (ht, preview) = if Self::ht_own(c) {
            (self.ht_table_with(i, c, &ft, &ff_ht)?.map_or(render8::Ht::Off, |t| render8::Ht::Table(ht_block::unit(&t))), None)
        } else if ft.has_uo {
            (render8::Ht::Comp { tbl: a.ht_tbl.clone(), p: p_ht }, Some(pv.clone()))
        } else if Self::x0_ht_on(&ff_ht, i, p_ht) {
            (render8::Ht::Table(ht_block::unit(&ht_flags::table(pv, &ft.tab, ft.off, ft.coff, ft.g, &self.fit.x, None, &a.ht_tbl, p_ht)?)), None)
        } else {
            (render8::Ht::Off, None)
        };
        let (res, x23, fe, post_m) = fit::render_fit(&self.fit.x)?;
        let p = render8::Params {
            tab: ft.tab, off: ft.off, coff: ft.coff, g: ft.g, res, x23, fe, post_m, fit: Some(self.fit.x.clone()), blsl: None,
            dcmy: [c.d, c.c, c.m, c.y], ck: c.ck, ht, sharp: c.sharp, tone: None, sat: c.sat,
            ps: 0.0, pm: 0.0, ph: 0.0, bs: [0.0; 3], bh: [0.0; 3], ci: 0.0,
            stdtone: std::borrow::Cow::Borrowed(&a.stdtone), c3d: std::borrow::Cow::Borrowed(c3d_i), out: std::borrow::Cow::Borrowed(out_i), aza: Vec::new(), sharp_tabs: fdia_core::sharp::Tables { stat: &a.sharp_static, fuji: None }, uo: ft.uo_tab, gb: ft.gb, preview,
            workers: self.workers,
        };
        Ok(render8::render8(&post, h, w, &p)?.0)
    }

    /// The 8-bit reference render (Session.render, full size): scan -> h*w*3 bytes.
    pub fn render_ref8(&self, i: usize, scan: &Scan, c: &Controls) -> Result<Vec<u8>, String> {
        let a = &*self.assets;
        let (c3d_i, out_i) = self.int_cubes()?;
        let (ft, ff_ht) = self.frame_tables(i, c)?;
        let p_ht = ht_block::p_of(units::dcmy_offsets(c.d, c.c, c.m, c.y));
        let post = post_input::post_input(&input_codes::density_codes(&scan.lin, scan.w, self.light.white, a.codes_per_d, Some(self.matrix), Some(self.light.base_d))?, &self.nega_k, a.nega_gain)?;
        let (pv, _, _) = &self.previews[i];
        let (ht, preview) = if Self::ht_own(c) {
            (self.ht_table_with(i, c, &ft, &ff_ht)?.map_or(render8::Ht::Off, |t| render8::Ht::Table(ht_block::unit(&t))), None)
        } else if ft.has_uo {
            (render8::Ht::Comp { tbl: a.ht_tbl.clone(), p: p_ht }, Some(pv.clone()))
        } else if Self::x0_ht_on(&ff_ht, i, p_ht) {
            (render8::Ht::Table(ht_block::unit(&ht_flags::table(pv, &ft.tab, ft.off, ft.coff, ft.g, &self.fit.x, None, &a.ht_tbl, p_ht)?)), None)
        } else {
            (render8::Ht::Off, None)
        };
        let (res, x23, fe, post_m) = fit::render_fit(&self.fit.x)?;
        let p = render8::Params {
            tab: ft.tab, off: ft.off, coff: ft.coff, g: ft.g, res, x23, fe, post_m, fit: Some(self.fit.x.clone()), blsl: None,
            dcmy: [c.d, c.c, c.m, c.y], ck: c.ck, ht, sharp: c.sharp, tone: None, sat: c.sat,
            ps: 0.0, pm: 0.0, ph: 0.0, bs: [0.0; 3], bh: [0.0; 3], ci: 0.0,
            stdtone: std::borrow::Cow::Borrowed(&a.stdtone), c3d: std::borrow::Cow::Borrowed(c3d_i), out: std::borrow::Cow::Borrowed(out_i), aza: Vec::new(), sharp_tabs: fdia_core::sharp::Tables { stat: &a.sharp_static, fuji: None }, uo: ft.uo_tab, gb: ft.gb, preview,
            workers: self.workers,
        };
        Ok(render8::render8(&post, scan.h, scan.w, &p)?.0)
    }
}

#[cfg(test)]
mod gate_tests {
    use super::*;

    fn frame(n: usize, seed: u64) -> Vec<f64> {
        // film-like values well under the gate (0.05..0.45 of full scale)
        let mut x = seed;
        (0..n * 3).map(|_| { x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); 0.05 + 0.4 * ((x >> 11) as f64 / (1u64 << 53) as f64) }).collect()
    }

    #[test]
    fn no_gate_is_bit_identical() {
        let f = frame(5000, 1);
        assert_eq!(guarded_base_level(&f, 99.9).unwrap(), light::film_base_level(&f, 99.9).unwrap());
    }

    #[test]
    fn gate_pixels_are_left_out() {
        let clean = frame(5000, 2);
        let mut with_gate = clean.clone();
        // a 3 % border of open gate (one channel at the gate is enough)
        for p in with_gate.as_chunks_mut::<3>().0.iter_mut().take(150) { p[1] = GATE_LIN; }
        for p in with_gate.as_chunks_mut::<3>().0.iter_mut().skip(4850) { *p = [GATE_LIN; 3]; }
        let kept: Vec<f64> = clean.as_chunks::<3>().0.iter().skip(150).take(4700).flatten().copied().collect();
        assert_eq!(guarded_base_level(&with_gate, 99.9).unwrap(), light::film_base_level(&kept, 99.9).unwrap());
        assert!(light::film_base_level(&with_gate, 99.9).unwrap()[1] > 0.9 * GATE_LIN);   // unguarded: the gate wins
    }

    #[test]
    fn all_gate_keeps_plain_level() {
        let g = vec![GATE_LIN; 300];
        assert_eq!(guarded_base_level(&g, 99.9).unwrap(), light::film_base_level(&g, 99.9).unwrap());
    }

    #[test]
    fn gate_cut_matches_the_ribbon() {
        assert!((lin_from_ribbon(64300) - GATE_LIN).abs() < 1e-12);
        assert!((lin_from_tlx(16000) - GATE_LIN).abs() < 1e-12);
    }

    #[test]
    fn validate_base_level_guardrails() {
        let frames = [[0.46, 0.37, 0.36], [0.42, 0.35, 0.33]];
        // Real clear leader (slightly below frame max in R, slightly above in G/B) -> accepted
        let good = [0.44, 0.385, 0.368];
        assert_eq!(validate_base_level(good, &frames).unwrap(), good);
        // Clean leader still accepted even if one frame has a bright pinhole/scratch (~0.10 D above leader, ratio ~0.79)
        let pinhole_frames = [[0.56, 0.37, 0.36], [0.42, 0.35, 0.33]];
        assert_eq!(validate_base_level(good, &pinhole_frames).unwrap(), good);
        // Overexposed roll where every frame is denser than clear leader -> leader accepted
        let overexp_frames = [[0.15, 0.12, 0.10]];
        assert_eq!(validate_base_level(good, &overexp_frames).unwrap(), good);
        // Open-gate leader (>= GATE_CUT) -> rejected
        assert!(validate_base_level([GATE_CUT, 0.38, 0.36], &frames).is_err());
        assert!(validate_base_level([0.45, GATE_LIN, 0.36], &frames).is_err());
        // Light-struck / fogged leader (denser than 72% of brightest frame) -> rejected
        assert!(validate_base_level([0.30, 0.37, 0.36], &frames).is_err());
        assert!(validate_base_level([0.45, 0.20, 0.36], &frames).is_err());
        // Dark / zero / non-finite leader -> rejected
        assert!(validate_base_level([0.0, 0.37, 0.36], &frames).is_err());
        assert!(validate_base_level([lin_from_ribbon(300), 0.37, 0.36], &frames).is_err());
        assert!(validate_base_level([f64::NAN, 0.37, 0.36], &frames).is_err());
        assert!(validate_base_level([f64::INFINITY, 0.37, 0.36], &frames).is_err());
    }

    #[test]
    fn profile_without_its_inputs_refuses_the_roll() {
        // pakon-pc-oni on a bundle with fit_pconi_base.json but no nega_k_old.i64: an error naming the file, not a
        // roll that quietly uses the installed NegaInput
        let Some(a) = crate::assets::load_without("nega_k_old.i64") else { return };
        let a = Arc::new(a);
        let (h, w) = (64, 96);
        let lin = frame(h * w, 77);
        let base = BaseOpts { profile: crate::assets::Profile::PakonPcOni, base_mode: false, fit: None, base_density: None, film_base_density: None };
        let m = a.profile_matrix(base.profile);  // the reference unit: the matrix as fitted
        let r = FdiaRoll::new_with_opts_base(a, 1, m, None, Recipe::Lib, false, base, |_| Ok(Scan { lin: lin.clone(), h, w }));
        let e = r.err().expect("roll must fail");
        assert!(e.contains("nega_k_old.i64"), "{e}");
    }

    #[test]
    fn bad_leader_falls_back_to_frame_base() {
        if !crate::assets::available() {
            return;
        }
        let assets = Arc::new(FdiaAssets::load(crate::assets::default_dir()).unwrap());
        let (h, w) = (64, 96);
        let lin = frame(h * w, 77);
        let m = assets.profile_matrix(BaseOpts::from_env(&assets).profile);  // the reference unit: the matrix as fitted
        let ref_roll = FdiaRoll::new_with_opts(assets.clone(), 1, m, None, Recipe::Lib, false, |_| {
            Ok(Scan { lin: lin.clone(), h, w })
        })
        .unwrap();

        // Valid clear leader slightly brighter than the synthetic frame -> used
        let good_leader = ref_roll.light.level.map(|v| v * 1.15);
        let good_roll = FdiaRoll::new_with_opts(assets.clone(), 1, m, Some(good_leader), Recipe::Lib, false, |_| {
            Ok(Scan { lin: lin.clone(), h, w })
        })
        .unwrap();
        assert_eq!(good_roll.light.level, good_leader);

        // Bad leaders (open gate, fogged/dark, zero) -> fall back to frame-derived light
        for bad in [[GATE_LIN, 0.45, 0.45], [0.10, 0.10, 0.10], [0.0, 0.0, 0.0]] {
            let fallback = FdiaRoll::new_with_opts(assets.clone(), 1, m, Some(bad), Recipe::Lib, false, |_| {
                Ok(Scan { lin: lin.clone(), h, w })
            })
            .unwrap();
            assert_eq!(fallback.light, ref_roll.light, "bad leader {bad:?} must fall back to frame base");
        }
    }

    #[test]
    fn in_flight_deduplicates_concurrent_callers() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Barrier;
        use std::time::Duration;

        let in_flight = InFlight::default();
        let cached: Mutex<Option<usize>> = Mutex::new(None);
        let runs = AtomicUsize::new(0);
        let barrier = Barrier::new(4);

        let results: Vec<usize> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    s.spawn(|| {
                        barrier.wait();
                        if let Some(v) = *cached.lock().unwrap() {
                            return v;
                        }
                        let _claim = in_flight.claim(CacheKey::FaceRoll);
                        if let Some(v) = *cached.lock().unwrap() {
                            return v;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                        let n = runs.fetch_add(1, Ordering::SeqCst) + 1;
                        *cached.lock().unwrap() = Some(n);
                        n
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(results, vec![1, 1, 1, 1]);
    }

    #[test]
    fn class_stage_off_disables_uo_and_concurrent_access_is_safe() {
        if !crate::assets::available() {
            return;
        }
        let assets = Arc::new(FdiaAssets::load(crate::assets::default_dir()).unwrap());
        let (h, w) = (64, 96);
        let lin = frame(h * w, 42);
        let m = assets.profile_matrix(BaseOpts::from_env(&assets).profile);  // the reference unit: the matrix as fitted

        // class_stage = false must disable uo_comp_for even when u > 0 || o > 0
        let roll_off = FdiaRoll::new_with_opts(
            assets.clone(),
            1,
            m,
            None,
            Recipe::Lib,
            false,
            |_| Ok(Scan { lin: lin.clone(), h, w }),
        )
        .unwrap();
        assert!(!roll_off.class_stage);
        assert!(roll_off.cls_off().unwrap().is_none());
        assert!(roll_off.face_roll().unwrap().is_none());
        assert!(roll_off.uo_comp_for(2, 2, true).unwrap().is_none());
        assert!(roll_off.uo_comp_for(3, 0, false).unwrap().is_none());

        // Concurrent calls on a class_stage = true roll must not deadlock and must agree
        let roll_on = FdiaRoll::new_with_opts(
            assets,
            1,
            m,
            None,
            Recipe::Lib,
            true,
            |_| Ok(Scan { lin: lin.clone(), h, w }),
        )
        .unwrap();
        let barrier = std::sync::Barrier::new(4);
        let offs: Vec<f64> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..4)
                .map(|_| {
                    s.spawn(|| {
                        barrier.wait();
                        let _ = roll_on.uo_comp_for(2, 2, false).unwrap();
                        roll_on.ff_for(false).unwrap()[0].off
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(offs.iter().all(|&v| v == offs[0]));

        // Verify ht_table (HtMode::Flags + UO) matches fdia_core::ht_flags::stat_image_uo (Ht::Comp),
        // catching any swapped arguments in float_tables::units_of.
        let c_uo = Controls { ht: HtMode::Flags, faces_on: false, uo: 2, ..Controls::default() };
        if let Some(uo_frames) = roll_on.uo_comp_for(2, 2, false).unwrap() {
            if let Some(ref uf) = uo_frames[0] {
                let got_ta = roll_on.ht_table(0, &c_uo).unwrap();
                let (res, _, fe, post_m) = fit::render_fit(&roll_on.fit.x).unwrap();
                let tab = ht_flags::split_tab(&uf.tab1).unwrap();
                let uo_tab = ht_flags::split_tab(&uf.t).unwrap();
                let gb = Some(uf.gb.map(|v| v as f64));
                let img = ht_flags::stat_image_uo(
                    &roll_on.previews[0].0,
                    &tab,
                    uf.comp.off,
                    uf.comp.coff,
                    uf.comp.g,
                    None,
                    gb,
                    Some(&uo_tab),
                    res,
                    fe,
                    post_m,
                )
                .unwrap();
                let p_ht = ht_block::p_of(units::dcmy_offsets(0.0, 0.0, 0.0, 0.0));
                let want_ta = match ht_block::make(&img, &roll_on.assets.ht_tbl, p_ht, 0.0, 0.0, false).unwrap() {
                    Some((true, ta, _)) => Some(ta),
                    _ => None,
                };
                assert_eq!(got_ta, want_ta, "ht_table(Flags+UO) must match Ht::Comp stat_image_uo");
            }
        }
    }

    #[test]
    fn open_gate_base_density_math_and_guardrails() {
        // Real 2026-11-25 C-41 scan duties: cal [378, 235, 81], scan [527, 590, 420]
        let duty_ratio = [527.0 / 378.0, 590.0 / 235.0, 420.0 / 81.0];
        let level = [0.44 * GATE_LIN, 0.40 * GATE_LIN, 0.40 * GATE_LIN];
        let m_pakon = [0.65, 0.0, 0.0, 0.0, 0.69, 0.0, 0.0, 0.0, 0.79];

        let d_sp = open_gate_base_density(level, duty_ratio, &m_pakon, light::CODES_PER_D).unwrap();
        let want_d_open = [
            -(0.44f64).log10() + duty_ratio[0].log10(),
            -(0.40f64).log10() + duty_ratio[1].log10(),
            -(0.40f64).log10() + duty_ratio[2].log10(),
        ];
        for c in 0..3 {
            let want = m_pakon[c * 3 + c] * want_d_open[c];
            assert!((d_sp[c] - want).abs() < 1e-12, "ch {c}: got {}, want {want}", d_sp[c]);
        }

        // Verify roll_light + density_codes yields M * D_open(px) for any pixel in the roll
        let lt = light::roll_light(&[level], None, d_sp, Some(level), None).unwrap();
        assert!(lt.film_base.is_some(), "open-gate base must land inside BASE_WINDOWS");
        let px = [0.15 * GATE_LIN, 0.12 * GATE_LIN, 0.08 * GATE_LIN];
        let got_codes = input_codes::density_codes_exact(&px, 1, lt.white, light::CODES_PER_D, Some(m_pakon), Some(lt.base_d)).unwrap();
        for c in 0..3 {
            let d_open_px = -(px[c] / GATE_LIN).log10() + duty_ratio[c].log10();
            let want_code = (m_pakon[c * 3 + c] * d_open_px * light::CODES_PER_D) as f32;
            assert!((got_codes[c] - want_code).abs() < 1e-3, "ch {c}: got {}, want {want_code}", got_codes[c]);
        }

        // Guardrails: out-of-range level, bad duty_ratio, or outside BASE_WINDOWS -> Err
        assert!(open_gate_base_density([0.0, 0.4, 0.4], duty_ratio, &m_pakon, light::CODES_PER_D).is_err());
        assert!(open_gate_base_density([GATE_CUT, 0.4, 0.4], duty_ratio, &m_pakon, light::CODES_PER_D).is_err());
        assert!(open_gate_base_density(level, [0.0, 2.0, 5.0], &m_pakon, light::CODES_PER_D).is_err());
        assert!(open_gate_base_density(level, [f64::NAN, 2.0, 5.0], &m_pakon, light::CODES_PER_D).is_err());
        // Extreme density -> outside BASE_WINDOWS
        assert!(open_gate_base_density([0.005, 0.005, 0.005], duty_ratio, &m_pakon, light::CODES_PER_D).is_err());
    }
}
