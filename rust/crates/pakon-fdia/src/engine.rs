//! FDIA as a `pakon_roll::engine`: `fdia` (render16, the float path) and `fdia8` (render8, the 8-bit reference).
//! [`register`] offers both; `pakon_web::App::new` calls it at start-up.

use std::path::Path;
use std::sync::Arc;

use ndarray::{Array3, ArrayView3};
use pakon_image::colour::Adjust;
use pakon_roll::engine::{self, Control, ControlKind, EngineCtx, EngineFactory, RollEngine};

use crate::roll::{lin_from_ribbon, lin_from_ribbon_lut, Controls, FdiaRoll, HtMode, Scan};
use crate::{assets, unit};

/// Offer `fdia` (shown as Frontier) and `fdia8` to pakon-roll, once per process; the bundle is read from `root`'s
/// `oem/fdia` (see [`crate::assets::default_dir`]). `fdia` is pakon-pc-oni, best of both 0.60, base mode on, no
/// open-gate base.
pub fn register(root: &std::path::Path) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    crate::assets::set_root(root);
    ONCE.call_once(|| {
        engine::register(Arc::new(Fdia { ref8: false }));
        engine::register(Arc::new(Fdia { ref8: true }));
        // load and check the bundle (~17 MB) off the request path; the first page status waits for it only if it
        // asks before this is done
        if crate::assets::available() {
            std::thread::spawn(|| {
                if let Err(e) = crate::assets::shared() {
                    eprintln!("FDIA: bundle not usable, Frontier not offered: {e}");
                }
            });
        }
    });
}

/// The open-pakon Adjust sliders in FDIA units.
/// One click (25) of brightness / colour is 0.0256 D in open-pakon; FDIA's D key is 0.0682 D and its C/M/Y keys
/// 0.0364 D per press, more density / more of the dye (so +red, less cyan, is a negative C). Contrast: open-pakon
/// 1.25 % slope per click, CONTRAST_KEY 1 % per unit. Saturation: one step each (FDIA 6 %, open-pakon 3 %).
/// Sharpness: 0 / 67 / 133 / 200 -> Hyper-Sharpness 0..3, not scaled for a shrunk preview. Tone: not offered.
/// FDIA's own settings (`Adjust::extra`, in the order [`Fdia::controls`] declares them, 0 the default):
/// Hyper Tone highlight / shadow (FDIA's manual HYPER_TONE, -50..50), the Hyper Tone mode (hidden: the page always
/// sends Auto), the face detector, and UNDER_OVER. Faces and under/over come last, so an engine without the class stage drops only them
/// and the slots keep their meaning. Slots 5 and 6 (the old separate under / over overrides) are no longer offered
/// and are ignored.
pub const X_HT_HIGH: usize = 0;
pub const X_HT_SHADOW: usize = 1;
/// 0 auto, 1 as fitted (the FDIA app's default), 2 off. Hidden on the page, which always sends 0; the other modes are
/// for examples and checks (`with_x`).
pub const X_HT_MODE: usize = 2;
/// 0 on, 1 off.
pub const X_FACES: usize = 3;
/// Under/over: 0 (the default) normal, 1 weak, 3 strong, [`UO_OFF`] off (see [`uo_level`]).
pub const X_UO: usize = 4;

/// The under/over menu, Normal the default (value 0). Weak and Strong keep their old values (1, 3) and so does a saved
/// Normal (2); Off moved to 4, so a roll saved at the old default (0, off) now opens at Normal.
const UO_LEVELS: &[(i32, &str)] = &[(UO_OFF, "Off"), (1, "Weak"), (0, "Normal"), (3, "Strong")];
/// The under/over menu's Off.
pub const UO_OFF: i32 = 4;

/// UNDER_OVER strength 0..=3 (off, weak, normal, strong) for the `X_UO` slot: 0 (the default) and 2 normal, 1 weak,
/// 3 strong, [`UO_OFF`] off; anything else normal.
fn uo_level(v: i32) -> u8 {
    match v {
        UO_OFF => 0,
        1 => 1,
        3 => 3,
        _ => 2,
    }
}

/// FDIA's controls for the Adjust page; `class_stage`: with the face detector and under/over.
fn fdia_controls(class_stage: bool) -> Vec<Control> {
    let mut v = vec![
        Control { id: "ht_highlight", name: "Highlights", about: "Soften or harden bright highlights (Frontier Hyper-Tone).", kind: ControlKind::Slider { max: 25, unit: 2, less: "Softer highlights", more: "Harder highlights" } },
        Control { id: "ht_shadow", name: "Shadows", about: "Lift or deepen dark shadows (Frontier Hyper-Tone).", kind: ControlKind::Slider { max: 25, unit: 2, less: "Softer shadows", more: "Harder shadows" } },
        // Hyper Tone is always on (auto) from the page: hidden, its slot kept so faces and under/over keep theirs.
        Control { id: "ht_mode", name: "Hyper Tone", about: "", kind: ControlKind::Hidden {} },
    ];
    if class_stage {
        v.extend([
            Control { id: "faces", name: "Face detector", about: "", kind: ControlKind::Check { on: 0, off: 1 } },
            Control { id: "uo", name: "Under / over", about: "Automatic correction for under- and over-exposed frames.", kind: ControlKind::Choice { options: UO_LEVELS } },
        ]);
    }
    v
}

/// An [`Adjust`] with FDIA's own settings `x` (slot, value) set (for examples and tests).
pub fn with_x(a: Adjust, x: &[(usize, i32)]) -> Adjust {
    let mut a = a;
    for &(k, v) in x {
        a.extra[k] = v;
    }
    a
}

pub fn controls(a: Option<&Adjust>) -> Controls {
    let a = a.copied().unwrap_or_default();
    let click = |v: i32| v as f64 / 25.0;
    let x = a.extra;
    Controls {
        d: -click(a.brightness) * (0.0256 / 0.0682),
        c: -click(a.red) * (0.0256 / 0.0364),
        m: -click(a.green) * (0.0256 / 0.0364),
        y: -click(a.blue) * (0.0256 / 0.0364),
        ck: a.contrast as f64 / 20.0,
        sat: a.saturation.clamp(-5, 5) as i64,
        sharp: ((a.sharpness.max(0) + 33) / 67).clamp(0, 5) as i64,
        ht: match x[X_HT_MODE] { 1 => HtMode::Flags, 2 => HtMode::Off, _ => HtMode::Auto },
        mht_h: x[X_HT_HIGH].clamp(-50, 50) as i64,
        mht_s: x[X_HT_SHADOW].clamp(-50, 50) as i64,
        faces_on: x[X_FACES] != 1,
        uo: uo_level(x[X_UO]),
        uo_under: None,
        uo_over: None,
    }
}

/// A ribbon crop (h, w, 3) -> FDIA's linear scan.
pub fn scan_of(part: ArrayView3<u16>) -> Scan {
    let (h, w, _) = part.dim();
    let lut = lin_from_ribbon_lut();
    let lin = if let Some(s) = part.as_slice() {
        s.iter().map(|&v| lut[v as usize]).collect()
    } else {
        part.iter().map(|&v| lut[v as usize]).collect()
    };
    Scan { lin, h, w }
}

/// The unit's input matrix: from the scan's sidecar `neg_matrix` when recorded, else from its EEPROM archive
/// (the NegMatrix of section A, falling back from primary to backup when primary is missing or corrupt), else
/// the profile's matrix as fitted (no per-unit correction).
fn matrix_for(neg_matrix: Option<&[[f32; 10]; 3]>, dir: Option<&Path>, base: &[f64; 9], j_ref: &[f64; 9]) -> [f64; 9] {
    let neg = neg_matrix.filter(|m| m.iter().flatten().all(|v| v.is_finite())).copied().or_else(|| {
        let m = dir.and_then(|d| {
            let mut last_err = None;
            for name in ["eeprom_0x52_sectionA_primary.bin", "eeprom_0x52_sectionA_backup.bin"] {
                match std::fs::read(d.join(name))
                    .map_err(|e| format!("{name}: {e}"))
                    .and_then(|b| unit::negmatrix_section_a(&b).map_err(|e| format!("{name}: {e}")))
                {
                    Ok(m) => return Some(m),
                    Err(e) => last_err = Some(e),
                }
            }
            if let Some(e) = last_err {
                eprintln!("FDIA: no NegMatrix from {} ({e}); no per-unit colour correction", d.display());
            }
            None
        });
        if dir.is_none() { eprintln!("FDIA: no EEPROM archive; no per-unit colour correction"); }
        m
    });
    unit::input_matrix(neg.as_ref(), base, j_ref)
}

/// PAKON_FDIA_LEADER: take the roll's film base from the clear leader (`EngineCtx::leader`) when the prescan found one
/// (default `true`; `"0"`, `"false"`, `"off"` -> `false`).
pub fn leader_on() -> bool {
    !std::env::var("PAKON_FDIA_LEADER").is_ok_and(|v| {
        let v = v.trim();
        v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off")
    })
}

/// PAKON_FDIA_OPEN_GATE: compute the roll's SP-3000 film-base density from the scan's open-gate LED duty ratio
/// (`EngineCtx::duty_ratio`, `scan_duties / cal_duties`) through the active input matrix (opt-in, default `false`;
/// `"1"`, `"true"`, `"yes"`, `"on"` -> `true`).
pub fn open_gate_on() -> bool {
    std::env::var("PAKON_FDIA_OPEN_GATE").is_ok_and(|v| {
        let v = v.trim();
        v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("on")
    })
}

/// PAKON_FDIA_BASE_MODE: mode A, "SetBaseDensity set" (fdia-port `set_base_mode`): every FdiaSetup.dll base-gated path
/// (FILM_END prior, F[44] base words, CONTRAST on q1, nega_awb trim) runs even at under/over 0, through
/// `uo_comp::roll_base_comp`. `"1"`, `"true"`, `"yes"`, `"on"` -> `Some(true)`; `"0"`, `"false"`, `"no"`, `"off"` ->
/// `Some(false)`; unset or anything else -> `None`, the profile's default (on).
/// The base is the pinned C-41 default, or the measured open-gate base when `PAKON_FDIA_OPEN_GATE` is on too (mode B).
pub fn base_mode_env() -> Option<bool> {
    let v = std::env::var("PAKON_FDIA_BASE_MODE").ok()?;
    let v = v.trim();
    let is = |w: &[&str]| w.iter().any(|x| v.eq_ignore_ascii_case(x));
    if is(&["1", "true", "yes", "on"]) {
        Some(true)
    } else if is(&["0", "false", "no", "off"]) {
        Some(false)
    } else {
        None
    }
}

/// Convert `EngineCtx::leader` (raw 16-bit ribbon samples) to `load_pakon`'s linear scale when `enabled`,
/// returning `None` (with a log message) if any channel is non-finite, dark (`<= RAW_BLACK`), or > 65535.
fn leader_base_level(ctx_leader: Option<[f64; 3]>, enabled: bool) -> Option<[f64; 3]> {
    if !enabled {
        return None;
    }
    ctx_leader.and_then(|b| {
        if b.iter().all(|v| v.is_finite() && *v > crate::roll::RAW_BLACK && *v <= 65535.0) {
            Some(b.map(|v| lin_from_ribbon(v.round() as u16)))
        } else {
            eprintln!("FDIA: ignoring out-of-range leader {b:?}; falling back to frame-derived base");
            None
        }
    })
}

/// PAKON_FDIA_CLASS: enable the scene classification stage (default `true`; `"0"`, `"false"`, `"off"` -> `false`).
pub fn class_stage_on() -> bool {
    !std::env::var("PAKON_FDIA_CLASS").is_ok_and(|v| {
        let v = v.trim();
        v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off")
    })
}

/// PAKON_FDIA_RECIPE: `"old"` selects the old recipe (`true`), `"lib"` or unset selects the library recipe (`false`).
pub fn recipe_is_old() -> bool {
    std::env::var("PAKON_FDIA_RECIPE").is_ok_and(|v| v.trim().eq_ignore_ascii_case("old"))
}

struct Fdia { ref8: bool }

impl EngineFactory for Fdia {
    fn id(&self) -> &'static str {
        if self.ref8 { "fdia8" } else { "fdia" }
    }
    fn name(&self) -> &'static str {
        if self.ref8 { "Frontier (8-bit reference)" } else { "Frontier" }
    }
    fn about(&self) -> &'static str {
        "The look of Fuji's Frontier minilab software, for colour negatives."
    }
    // the bundle loaded and checked, not only its manifest present: a broken bundle is not offered;
    // fdia8 also needs the optional 8-bit integer cubes (c3d_i, out_i).
    fn available(&self) -> bool { assets::shared().is_ok_and(|a| !self.ref8 || a.has_int_cubes()) }
    /// fdia8 is the reference: by id only (PAKON_ENGINE, scripts), not on the page.
    fn listed(&self) -> bool { !self.ref8 }
    fn controls(&self) -> Vec<Control> { fdia_controls(class_stage_on() && assets::shared().is_ok_and(|a| a.uo.is_some())) }
    fn open(&self, ctx: &EngineCtx, frames: &[ArrayView3<u16>]) -> Result<Box<dyn RollEngine>, String> {
        let a = assets::shared()?;
        let base = crate::roll::BaseOpts::from_env(&a);
        let m = matrix_for(ctx.neg_matrix.as_ref(), ctx.eeprom_dir.as_deref(), &a.profile_matrix(base.profile), &a.unit_ref_jacobian);
        // Take the roll's film base from the clear leader by default (PAKON_FDIA_LEADER=0|false|off to opt out);
        // out-of-range, open-gate, or fogged leaders safely fall back to the frame-derived base.
        let base_level = leader_base_level(ctx.leader, leader_on());
        let gate = open_gate_on();
        let duty_ratio = if gate { ctx.duty_ratio } else { None };
        let roll = Arc::new(FdiaRoll::new_with_views_duty(
            a,
            frames,
            m,
            base_level,
            duty_ratio,
            crate::roll::Recipe::from_env(),
            class_stage_on(),
            base,
        )?);
        eprintln!("FDIA: profile {}, fit {}, base mode {}, {}", roll.profile.name(), roll.fit.tag, if roll.base_mode { "on" } else { "off" },
                  match roll.fit.one_pass() { Some(op) => format!("one-pass exposure (s_dark {}, s_bright {}, beta {})", op.s_dark, op.s_bright, op.beta), None => "two-pass exposure".to_string() });
        // the roll-wide work the first renders wait on, done here so the page can name it
        let name = self.name();
        let (u, o) = controls(None).uo_levels();
        roll.warm(u, o, &|s| if let Some(p) = ctx.progress { p(&format!("{name}: {s}"), 0.0) });
        Ok(Box::new(Roll { roll, ref8: self.ref8 }))
    }
}

struct Roll { roll: Arc<FdiaRoll>, ref8: bool }

/// Fast 64-bit content hash of a preview crop (dimensions + all pixel samples).
/// Any change to crop box position, size, rotation, or orientation changes the hash.
fn hash_part(part: ArrayView3<u16>) -> u64 {
    let (h, w, _) = part.dim();
    let mut acc: u64 = 0xcbf29ce484222325u64
        .wrapping_mul(0x100000001b3)
        ^ (h as u64).wrapping_mul(0x9e3779b97f4a7c15)
        ^ (w as u64).wrapping_mul(0xbf58476d1ce4e5b9);
    if let Some(s) = part.as_slice() {
        for chunk in s.chunks_exact(4) {
            let v = (chunk[0] as u64)
                | ((chunk[1] as u64) << 16)
                | ((chunk[2] as u64) << 32)
                | ((chunk[3] as u64) << 48);
            acc = (acc ^ v).wrapping_mul(0x517cc1b727220a95);
        }
        for &rem in s.chunks_exact(4).remainder() {
            acc = (acc ^ rem as u64).wrapping_mul(0x517cc1b727220a95);
        }
    } else {
        for &v in part.iter() {
            acc = (acc ^ v as u64).wrapping_mul(0x517cc1b727220a95);
        }
    }
    acc ^ (acc >> 32)
}

/// Borrow a contiguous slice from `part`, or collect into a compact `Vec<u16>` when rotated/non-contiguous.
fn contiguous_u16<'a>(part: ArrayView3<'a, u16>) -> std::borrow::Cow<'a, [u16]> {
    match part.to_slice() {
        Some(s) => std::borrow::Cow::Borrowed(s),
        None => std::borrow::Cow::Owned(part.iter().copied().collect()),
    }
}

/// Band workers for Adjust previews (`render_preview_u8`, or `render` with `shrink > 1`); full-res exports stay at 1 worker
/// because `pakon-roll` parallelizes across frames. Uses `fdia-core`'s `std::thread::scope`
/// (`par_map`), never Rayon, so it cannot deadlock with export workers or `InFlight`.
const PREVIEW_WORKERS: usize = 4;

impl RollEngine for Roll {
    /// `shrink > 1` indicates an Adjust preview (uses the bounded post-buffer cache + 4 band workers);
    /// `shrink <= 1` is a full-res export (no post cache, `workers = 1`).
    fn render(&self, i: usize, part: ArrayView3<u16>, adj: Option<&Adjust>, shrink: usize) -> Result<(Array3<u16>, Array3<u8>), String> {
        let (h, w, _) = part.dim();
        let c = controls(adj);
        let shape = (h, w, 3);
        let err = |e: ndarray::ShapeError| e.to_string();
        if self.ref8 {
            let b = if shrink > 1 {
                self.roll.render_ref8_preview_u16(i, h, w, hash_part(part), || contiguous_u16(part), &c, PREVIEW_WORKERS)?
            } else {
                let raw = contiguous_u16(part);
                self.roll.render_ref8_u16(i, &raw, h, w, &c)?
            };
            let p = b.iter().map(|&v| v as u16 * 257).collect();
            return Ok((Array3::from_shape_vec(shape, p).map_err(err)?, Array3::from_shape_vec(shape, b).map_err(err)?));
        }
        let f = if shrink > 1 {
            self.roll.render_float_preview_u16(i, h, w, hash_part(part), || contiguous_u16(part), &c, PREVIEW_WORKERS)?
        } else {
            let raw = contiguous_u16(part);
            self.roll.render_float_u16(i, &raw, h, w, &c)?
        };
        let r: Vec<u8> = f.iter().map(|&v| v.clamp(0.0, 255.0).round() as u8).collect();
        let p = fdia_core::render16::to_uint16(&f);
        Ok((Array3::from_shape_vec(shape, p).map_err(err)?, Array3::from_shape_vec(shape, r).map_err(err)?))
    }

    /// Only Adjust's previews come here, so always the preview path (post-buffer cache, band workers), at a
    /// preview's full size (`shrink` 1: 1-up on a large screen, a small scan) too.
    fn render_preview_u8(&self, i: usize, part: ArrayView3<u16>, adj: Option<&Adjust>, _shrink: usize) -> Result<Array3<u8>, String> {
        let (h, w, _) = part.dim();
        let c = controls(adj);
        let shape = (h, w, 3);
        let err = |e: ndarray::ShapeError| e.to_string();
        if self.ref8 {
            let b = self.roll.render_ref8_preview_u16(i, h, w, hash_part(part), || contiguous_u16(part), &c, PREVIEW_WORKERS)?;
            return Array3::from_shape_vec(shape, b).map_err(err);
        }
        let f = self.roll.render_float_preview_u16(i, h, w, hash_part(part), || contiguous_u16(part), &c, PREVIEW_WORKERS)?;
        let r: Vec<u8> = f.iter().map(|&v| v.clamp(0.0, 255.0).round() as u8).collect();
        Array3::from_shape_vec(shape, r).map_err(err)
    }

    fn release_kept(&self) {
        self.roll.release_kept();
    }
}

#[cfg(test)]
mod tests {
    /// One lock for every test that sets PAKON_* variables: tests run in parallel and the environment is process-wide.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn base_mode_env_and_profile() {
        use crate::assets::Profile;
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let pb = std::env::var_os("PAKON_FDIA_BASE_MODE");
        std::env::remove_var("PAKON_FDIA_BASE_MODE");
        assert_eq!(base_mode_env(), None);
        for (v, b) in [("1", Some(true)), ("ON", Some(true)), ("0", Some(false)), ("off", Some(false)), ("", None), ("x", None)] {
            std::env::set_var("PAKON_FDIA_BASE_MODE", v);
            assert_eq!(base_mode_env(), b, "PAKON_FDIA_BASE_MODE={v:?}");
        }
        assert_eq!([true, false].map(|on| Profile::PakonPcOni.fit_tag(on)), ["pconi_base", "pconi_base"]);
        assert!(Profile::PakonPcOni.default_base_mode());
        if assets::available() {
            let a = assets::shared().unwrap();
            std::env::remove_var("PAKON_FDIA_BASE_MODE");
            let b = crate::roll::BaseOpts::from_env(&a);
            if a.has_profile(Profile::PakonPcOni) {
                assert_eq!((b.profile, b.base_mode), (Profile::PakonPcOni, true));
                assert_ne!(a.profile_nega_k(Profile::PakonPcOni), a.nega_k, "pakon-pc-oni uses the older NegaInput");
                assert_eq!(a.fit("pconi_base").unwrap().tag, "pconi_base");
            }
            // a bundle without the fit: the profile stays and its fit is an error naming the file
            let n = assets::load_without("fit_pconi_base.json").unwrap();
            assert!(!n.has_profile(Profile::PakonPcOni));
            let b = crate::roll::BaseOpts::from_env(&n);
            assert_eq!(b.profile, Profile::PakonPcOni);
            assert!(n.fit(b.profile.fit_tag(b.base_mode)).unwrap_err().contains("fit_pconi_base.json"));
        }
        match pb { Some(v) => std::env::set_var("PAKON_FDIA_BASE_MODE", v), None => std::env::remove_var("PAKON_FDIA_BASE_MODE") }
    }

    use super::*;

    #[test]
    fn slider_mapping() {
        assert_eq!(controls(None), Controls { ht: HtMode::Auto, uo: 2, ..Controls::default() });
        assert_eq!(controls(Some(&with_x(Adjust::default(), &[(X_HT_MODE, 1)]))), Controls { uo: 2, ..Controls::default() });
        assert_eq!(controls(Some(&with_x(Adjust::default(), &[(X_HT_MODE, 2)]))).ht, HtMode::Off);
        let h = controls(Some(&with_x(Adjust::default(), &[(X_HT_HIGH, 20), (X_HT_SHADOW, -10)])));
        assert_eq!((h.ht, h.mht_h, h.mht_s), (HtMode::Auto, 20, -10));
        let c = controls(Some(&Adjust { red: 25, brightness: 25, contrast: 25, saturation: 2, sharpness: 133, ..Default::default() }));
        assert!(c.c < 0.0 && (c.c + 0.7033).abs() < 1e-3, "{c:?}");
        assert!(c.d < 0.0 && (c.d + 0.3754).abs() < 1e-3, "{c:?}");
        assert_eq!((c.m, c.y, c.ck, c.sat, c.sharp), (0.0, 0.0, 1.25, 2, 2));
        assert_eq!([0, 67, 133, 200].map(|s| controls(Some(&Adjust { sharpness: s, ..Default::default() })).sharp), [0, 1, 2, 3]);
    }

    #[test]
    fn faces_and_uo_controls() {
        let d = controls(None);
        assert!(d.faces_on);
        // Normal by default
        assert_eq!((d.uo, d.uo_under, d.uo_over), (2, None, None));
        assert_eq!(d.uo_levels(), (2, 2));
        let uo = |v: i32| controls(Some(&with_x(Adjust::default(), &[(X_UO, v)]))).uo;
        assert_eq!([UO_OFF, 1, 0, 2, 3, 9].map(uo), [0, 1, 2, 2, 3, 2]);

        // the old separate under / over slots (5, 6) are ignored
        let c = controls(Some(&with_x(Adjust::default(), &[(X_FACES, 1), (X_UO, 3), (5, 2), (6, 9)])));
        assert!(!c.faces_on);
        assert_eq!((c.uo, c.uo_under, c.uo_over), (3, None, None));
        assert_eq!(c.uo_levels(), (3, 3));
    }

    #[test]
    fn declared_controls_keep_their_slots() {
        let all = fdia_controls(true);
        let ids: Vec<_> = all.iter().map(|c| c.id).collect();
        assert_eq!(ids, ["ht_highlight", "ht_shadow", "ht_mode", "faces", "uo"]);
        assert_eq!([X_HT_HIGH, X_HT_SHADOW, X_HT_MODE, X_FACES, X_UO], [0, 1, 2, 3, 4]);
        // Hyper Tone is always auto from the page: hidden, its slot kept
        assert!(matches!(all[X_HT_MODE].kind, ControlKind::Hidden {}));
        assert!(all.len() <= engine::EXTRA);
        // without the class stage only the trailing controls go
        assert_eq!(fdia_controls(false).iter().map(|c| c.id).collect::<Vec<_>>(), ids[..3]);
    }

    #[test]
    fn matrix_for_falls_back_to_section_a_backup() {
        // A valid section A from a real unit (2233), and a reference Jacobian that is not its own
        let buf = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../test/fixtures/eeprom/F135-2233/eeprom_0x52_sectionA_primary.bin")).unwrap();
        let neg = unit::negmatrix_section_a(&buf).unwrap();
        let j_ref = [3.0, 0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 3.0];
        let base = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let want = unit::input_matrix(Some(&neg), &base, &j_ref);
        let dir = std::env::temp_dir().join(format!("pakon_fdia_sec_a_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Corrupt primary + valid backup -> must select backup, not the uncorrected matrix
        std::fs::write(dir.join("eeprom_0x52_sectionA_primary.bin"), b"corrupt").unwrap();
        std::fs::write(dir.join("eeprom_0x52_sectionA_backup.bin"), &buf).unwrap();
        let got = matrix_for(None, Some(&dir), &base, &j_ref);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, want);
        assert_ne!(got, base);
    }

    #[test]
    fn matrix_for_prefers_scan_neg_matrix() {
        let buf = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../test/fixtures/eeprom/F135-2233/eeprom_0x52_sectionA_primary.bin")).unwrap();
        let archive_neg = unit::negmatrix_section_a(&buf).unwrap();
        let mut scan_neg = archive_neg;
        scan_neg[0][0] *= 1.1; // distinct scanning unit matrix from sidecar
        let j_ref = [3.0, 0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 3.0];
        let base = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let want_scan = unit::input_matrix(Some(&scan_neg), &base, &j_ref);
        let want_archive = unit::input_matrix(Some(&archive_neg), &base, &j_ref);
        assert_ne!(want_scan, want_archive);

        let dir = std::env::temp_dir().join(format!("pakon_fdia_scan_mat_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("eeprom_0x52_sectionA_primary.bin"), &buf).unwrap();

        // Sidecar matrix works without any EEPROM archive and overrides a stand-in archive
        assert_eq!(matrix_for(Some(&scan_neg), None, &base, &j_ref), want_scan);
        assert_eq!(matrix_for(Some(&scan_neg), Some(&dir), &base, &j_ref), want_scan);
        // Non-finite sidecar matrix falls back to the archive
        let mut bad = scan_neg;
        bad[0][0] = f32::NAN;
        assert_eq!(matrix_for(Some(&bad), Some(&dir), &base, &j_ref), want_archive);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leader_env_and_open_behavior() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("PAKON_FDIA_LEADER");

        // Default (unset) -> true
        std::env::remove_var("PAKON_FDIA_LEADER");
        assert!(leader_on());
        for v in ["1", "true", "TRUE", "yes", "on"] {
            std::env::set_var("PAKON_FDIA_LEADER", v);
            assert!(leader_on(), "PAKON_FDIA_LEADER={v:?} should be true");
        }
        for v in ["0", "false", "FALSE", "off", " OFF ", " 0 "] {
            std::env::set_var("PAKON_FDIA_LEADER", v);
            assert!(!leader_on(), "PAKON_FDIA_LEADER={v:?} should be false");
        }

        // Raw-sample pre-check in leader_base_level
        assert!(leader_base_level(None, true).is_none());
        assert!(leader_base_level(Some([30000.0, 25000.0, 24000.0]), false).is_none());
        assert!(leader_base_level(Some([30000.0, 25000.0, 24000.0]), true).is_some());
        assert!(leader_base_level(Some([0.0, 25000.0, 24000.0]), true).is_none());
        assert!(leader_base_level(Some([300.0, 25000.0, 24000.0]), true).is_none());
        assert!(leader_base_level(Some([f64::NAN, 25000.0, 24000.0]), true).is_none());

        // End-to-end Fdia::open check (when FDIA assets are present)
        if assets::available() {
            let (h, w) = (64usize, 96usize);
            let mut raw = vec![0u16; h * w * 3];
            let mut x = 12345u64;
            for v in &mut raw {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                // ribbon samples ~5000..25000 (film range well below open gate 64300)
                *v = 5000 + ((x >> 48) as u16 % 20000);
            }
            let frame = Array3::from_shape_vec((h, w, 3), raw).unwrap();
            let views = [frame.view()];
            let fdia = Fdia { ref8: false };

            // TLX path: ctx.leader = None
            std::env::remove_var("PAKON_FDIA_LEADER");
            let ctx_none = EngineCtx { eeprom_dir: None, neg_matrix: None, leader: None, duty_ratio: None, progress: None };
            let r_none = fdia.open(&ctx_none, &views).unwrap();
            let out_none = r_none.render(0, frame.view(), None, 1).unwrap().0;

            // Default-on with valid clear leader brighter than the frame -> shifts render
            let valid_leader = Some([32000.0, 28000.0, 27000.0]);
            let ctx_ldr = EngineCtx { eeprom_dir: None, neg_matrix: None, leader: valid_leader, duty_ratio: None, progress: None };
            let r_ldr = fdia.open(&ctx_ldr, &views).unwrap();
            let out_ldr = r_ldr.render(0, frame.view(), None, 1).unwrap().0;
            assert_ne!(out_ldr, out_none, "default-on leader should be used when ctx.leader is valid");

            // Opt-out via PAKON_FDIA_LEADER=0 -> matches ctx.leader = None exactly
            std::env::set_var("PAKON_FDIA_LEADER", "0");
            let r_optout = fdia.open(&ctx_ldr, &views).unwrap();
            let out_optout = r_optout.render(0, frame.view(), None, 1).unwrap().0;
            assert_eq!(out_optout, out_none, "PAKON_FDIA_LEADER=0 must ignore ctx.leader");

            // Bad leaders (open gate, fogged/dark, zero) with default-on -> fall back to frame base
            std::env::remove_var("PAKON_FDIA_LEADER");
            for bad in [[64300.0, 25000.0, 24000.0], [4000.0, 4000.0, 4000.0], [0.0, 0.0, 0.0]] {
                let ctx_bad = EngineCtx { eeprom_dir: None, neg_matrix: None, leader: Some(bad), duty_ratio: None, progress: None };
                let r_bad = fdia.open(&ctx_bad, &views).unwrap();
                let out_bad = r_bad.render(0, frame.view(), None, 1).unwrap().0;
                assert_eq!(out_bad, out_none, "bad leader {bad:?} must fall back to frame base");
            }
        }

        match prev {
            Some(v) => std::env::set_var("PAKON_FDIA_LEADER", v),
            None => std::env::remove_var("PAKON_FDIA_LEADER"),
        }
    }

    #[test]
    fn open_gate_env_and_open_behavior() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("PAKON_FDIA_OPEN_GATE");

        // Default (unset) -> false (opt-in)
        std::env::remove_var("PAKON_FDIA_OPEN_GATE");
        assert!(!open_gate_on());
        for v in ["0", "false", "off", "no", ""] {
            std::env::set_var("PAKON_FDIA_OPEN_GATE", v);
            assert!(!open_gate_on(), "PAKON_FDIA_OPEN_GATE={v:?} should be false");
        }
        for v in ["1", "true", "TRUE", "yes", "on", " ON "] {
            std::env::set_var("PAKON_FDIA_OPEN_GATE", v);
            assert!(open_gate_on(), "PAKON_FDIA_OPEN_GATE={v:?} should be true");
        }

        if assets::available() {
            let (h, w) = (64usize, 96usize);
            let mut raw = vec![0u16; h * w * 3];
            let mut x = 24680u64;
            for v in &mut raw {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                *v = 5000 + ((x >> 48) as u16 % 22000);
            }
            let frame = Array3::from_shape_vec((h, w, 3), raw).unwrap();
            let views = [frame.view()];
            let fdia = Fdia { ref8: false };
            let duty_ratio = Some([527.0 / 378.0, 590.0 / 235.0, 420.0 / 81.0]);
            let leader = Some([28000.0, 26000.0, 26000.0]);

            // Default (off): duty_ratio is ignored -> bit-identical to duty_ratio = None
            std::env::remove_var("PAKON_FDIA_OPEN_GATE");
            let ctx_no_duty = EngineCtx { eeprom_dir: None, neg_matrix: None, leader, duty_ratio: None, progress: None };
            let ctx_duty = EngineCtx { eeprom_dir: None, neg_matrix: None, leader, duty_ratio, progress: None };
            let out_no_duty = fdia.open(&ctx_no_duty, &views).unwrap().render(0, frame.view(), None, 1).unwrap().0;
            let out_off = fdia.open(&ctx_duty, &views).unwrap().render(0, frame.view(), None, 1).unwrap().0;
            assert_eq!(out_off, out_no_duty, "PAKON_FDIA_OPEN_GATE unset must ignore duty_ratio");

            // Opt-in (on): uses open-gate base when duty_ratio is valid, and falls back when invalid
            std::env::set_var("PAKON_FDIA_OPEN_GATE", "1");
            let r_on = fdia.open(&ctx_duty, &views).unwrap();
            let _ = r_on.render(0, frame.view(), None, 1).unwrap().0;

            let ctx_bad = EngineCtx { eeprom_dir: None, neg_matrix: None, leader, duty_ratio: Some([0.0, 2.0, 5.0]), progress: None };
            let out_bad = fdia.open(&ctx_bad, &views).unwrap().render(0, frame.view(), None, 1).unwrap().0;
            assert_eq!(out_bad, out_no_duty, "invalid duty_ratio must fall back to C-41 default base");
        }

        match prev {
            Some(v) => std::env::set_var("PAKON_FDIA_OPEN_GATE", v),
            None => std::env::remove_var("PAKON_FDIA_OPEN_GATE"),
        }
    }

    #[test]
    fn cold_multiframe_export_does_not_deadlock() {
        if !assets::available() {
            return;
        }
        register(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."));
        let dir = std::env::temp_dir().join(format!("pakon_fdia_deadlock_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Build a synthetic 6-frame ribbon (6 * 64 rows, 96 cols, 3 ch)
        let (fw, h, n_frames) = (64usize, 96usize, 6usize);
        let mut raw = vec![0u16; fw * n_frames * h * 3];
        let mut x = 98765u64;
        for v in &mut raw {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            *v = 5000 + ((x >> 48) as u16 % 20000);
        }
        let ribbon_arr = Array3::from_shape_vec((fw * n_frames, h, 3), raw).unwrap();
        let ribbon_path = dir.join("ribbon.npy");
        ndarray_npy::write_npy(&ribbon_path, &ribbon_arr).unwrap();

        let centres: Vec<i64> = (0..n_frames).map(|i| (i * fw + fw / 2) as i64).collect();

        for threads in [1usize, 4usize] {
            let dir_c = dir.clone();
            let ribbon_c = ribbon_path.clone();
            let centres_c = centres.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut env = pakon_roll::Env::from_env(&dir_c, None);
                env.work_dir = dir_c.join(format!("work_{threads}"));
                env.export_threads = Some(threads);
                let req = pakon_roll::ExportRequest {
                    ribbon: ribbon_c,
                    base: [20000.0; 3],
                    centres: centres_c.clone(),
                    widths: None,
                    rotate: 90,
                    frame_w: fw,
                    rpd_balance: None,
                    roll_centres: Some(centres_c),
                    leader: None,
                    duty_ratio: None,
                    film: pakon_roll::FilmKind::C41,
                    flare: None,
                    dx_film: None,
                    ice: false,
                    sba_dpi: None,
                    scene_dmin: None,
                    adjustments: None,
                    orient: None,
                    color_engine: pakon_roll::ColorEngine::Psi3,
                    black_point: false,
                    measure_inset: 0.0,
                    colour_lock: None,
                    engine: Some("fdia".into()),
                };
                let res = pakon_roll::export_frames_with(&env, &req, None, |f| Ok(f.index));
                let _ = tx.send(res);
            });
            let res = rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .unwrap_or_else(|_| panic!("cold multi-frame export deadlocked with export_threads={threads}"))
                .unwrap();
            assert_eq!(res, (1..=n_frames).collect::<Vec<_>>());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subset_export_reuse_is_byte_identical_to_full_roll() {
        if !assets::available() {
            return;
        }
        register(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."));
        let dir = std::env::temp_dir().join(format!("pakon_fdia_subset_reuse_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let (fw, h, n_frames) = (64usize, 96usize, 4usize);
        let mut raw = vec![0u16; fw * n_frames * h * 3];
        let mut x = 54321u64;
        for v in &mut raw {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            *v = 5000 + ((x >> 48) as u16 % 20000);
        }
        let ribbon_arr = Array3::from_shape_vec((fw * n_frames, h, 3), raw).unwrap();
        let ribbon_path = dir.join("ribbon.npy");
        ndarray_npy::write_npy(&ribbon_path, &ribbon_arr).unwrap();

        let centres: Vec<i64> = (0..n_frames).map(|i| (i * fw + fw / 2) as i64).collect();
        let mut env = pakon_roll::Env::from_env(&dir, None);
        env.work_dir = dir.join("work");
        env.export_threads = Some(2);

        let full_req = pakon_roll::ExportRequest {
            ribbon: ribbon_path,
            base: [20000.0; 3],
            centres: centres.clone(),
            widths: None,
            rotate: 90,
            frame_w: fw,
            rpd_balance: None,
            roll_centres: Some(centres.clone()),
            leader: None,
            duty_ratio: None,
            film: pakon_roll::FilmKind::C41,
            flare: None,
            dx_film: None,
            ice: false,
            sba_dpi: None,
            scene_dmin: None,
            adjustments: None,
            orient: None,
            color_engine: pakon_roll::ColorEngine::Psi3,
            black_point: false,
            measure_inset: 0.0,
            colour_lock: None,
            engine: Some("fdia".into()),
        };

        let pv = pakon_roll::previewer(&env, &full_req, None).unwrap();
        let full_files = pakon_roll::export_frames_reusing(&env, &full_req, Some(&pv), None).unwrap();
        let want_tif_2 = std::fs::read(&full_files[1].tiff).unwrap();
        let want_jpg_2 = std::fs::read(&full_files[1].jpg).unwrap();
        let want_tif_4 = std::fs::read(&full_files[3].tiff).unwrap();
        let want_jpg_4 = std::fs::read(&full_files[3].jpg).unwrap();

        // Export subset [frame 2, frame 4] reusing pv
        let mut sub_req = full_req.clone();
        sub_req.centres = vec![centres[1], centres[3]];
        let sub_files = pakon_roll::export_frames_reusing(&env, &sub_req, Some(&pv), None).unwrap();
        assert_eq!(std::fs::read(&sub_files[0].tiff).unwrap(), want_tif_2, "subset frame 2 TIFF must be byte-identical");
        assert_eq!(std::fs::read(&sub_files[0].jpg).unwrap(), want_jpg_2, "subset frame 2 JPEG must be byte-identical");
        assert_eq!(std::fs::read(&sub_files[1].tiff).unwrap(), want_tif_4, "subset frame 4 TIFF must be byte-identical");
        assert_eq!(std::fs::read(&sub_files[1].jpg).unwrap(), want_jpg_4, "subset frame 4 JPEG must be byte-identical");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_post_cache_is_byte_identical_across_all_sliders_and_invalidates_on_crop_edit() {
        if !assets::available() {
            return;
        }
        let (h, w) = (64usize, 96usize);
        let mut raw = vec![0u16; h * w * 3];
        let mut x = 77777u64;
        for v in &mut raw {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            *v = 5000 + ((x >> 48) as u16 % 20000);
        }
        let frame = Array3::from_shape_vec((h, w, 3), raw.clone()).unwrap();
        let views = [frame.view()];
        let ctx = EngineCtx { eeprom_dir: None, neg_matrix: None, leader: None, duty_ratio: None, progress: None };

        let sliders: [(&str, Adjust); 9] = [
            ("rest", Adjust::default()),
            ("brightness", Adjust { brightness: 100, ..Default::default() }),
            ("colour", Adjust { red: 100, green: -50, blue: 50, ..Default::default() }),
            ("contrast", Adjust { contrast: 100, ..Default::default() }),
            ("saturation", Adjust { saturation: 3, ..Default::default() }),
            ("sharpness", Adjust { sharpness: 200, ..Default::default() }),
            ("ht_hs", with_x(Adjust::default(), &[(X_HT_HIGH, 25), (X_HT_SHADOW, -20)])),
            ("uo_off", with_x(Adjust::default(), &[(X_UO, UO_OFF)])),
            ("faces_off", with_x(Adjust::default(), &[(X_FACES, 1)])),
        ];

        let has_int = assets::shared().unwrap().has_int_cubes();
        assert_eq!(Fdia { ref8: false }.available(), true);
        assert_eq!(Fdia { ref8: true }.available(), has_int);

        for ref8 in [false, true] {
            if ref8 && !has_int {
                continue;
            }
            let fdia = Fdia { ref8 };
            let r = fdia.open(&ctx, &views).unwrap();
            for (name, adj) in &sliders {
                let uncached = r.render(0, frame.view(), Some(adj), 1).unwrap();
                let cached = r.render(0, frame.view(), Some(adj), 3).unwrap();
                assert_eq!(cached.0, uncached.0, "ref8={ref8} slider={name} u16 mismatch");
                assert_eq!(cached.1, uncached.1, "ref8={ref8} slider={name} u8 mismatch");
            }
            // Edited crop box (shifted / modified pixels) must miss cache and render fresh
            let mut edited = raw.clone();
            for v in edited.iter_mut().take(h * w) {
                *v = (*v).saturating_add(3000).min(55000);
            }
            let edited_frame = Array3::from_shape_vec((h, w, 3), edited).unwrap();
            let got_edited = r.render(0, edited_frame.view(), None, 3).unwrap();
            let want_edited = r.render(0, edited_frame.view(), None, 1).unwrap();
            let orig = r.render(0, frame.view(), None, 3).unwrap();
            assert_eq!(got_edited.1, want_edited.1, "ref8={ref8} edited crop must match uncached");
            assert_ne!(got_edited.1, orig.1, "ref8={ref8} edited crop must not return stale cached preview");
        }
    }

    #[test]
    fn preview_workers_4_is_byte_identical_to_workers_1() {
        if !assets::available() {
            return;
        }
        // Use a realistic preview size (> CHAIN_F_CHUNK=131072 px and > 256 rows) so banding actually splits into multiple bands
        let (h, w) = (667usize, 1000usize);
        let mut raw = vec![0u16; h * w * 3];
        let mut x = 314159u64;
        for v in &mut raw {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            *v = 5000 + ((x >> 48) as u16 % 20000);
        }
        let frame = Array3::from_shape_vec((h, w, 3), raw).unwrap();
        let a = assets::shared().unwrap();
        let m = matrix_for(None, None, &a.profile_matrix(crate::roll::BaseOpts::from_env(&a).profile), &a.unit_ref_jacobian);
        let roll = FdiaRoll::new_with(a, 1, m, None, |_| Ok(scan_of(frame.view()))).unwrap();

        for (label, sharp) in [("sharp0", 0i64), ("sharp3", 3i64)] {
            // Force HT on via mht_h=20 with HtMode::Auto
            let c = Controls { ht: HtMode::Auto, mht_h: 20, sharp, ..Controls::default() };
            let h1 = hash_part(frame.view());
            // Use distinct hashes so post_codes itself is also tested with workers=1 vs workers=4
            let f1 = roll.render_float_preview(0, h, w, h1, || scan_of(frame.view()), &c, 1).unwrap();
            let f4 = roll.render_float_preview(0, h, w, h1 ^ 1, || scan_of(frame.view()), &c, 4).unwrap();
            let u16_1 = fdia_core::render16::to_uint16(&f1);
            let u16_4 = fdia_core::render16::to_uint16(&f4);
            let diff16 = u16_1.iter().zip(&u16_4).filter(|(a, b)| a != b).count();
            assert_eq!(diff16, 0, "fdia {label}: workers=4 differed from workers=1 in {diff16} u16 values");

            if roll.assets.has_int_cubes() {
                let b1 = roll.render_ref8_preview(0, h, w, h1, || scan_of(frame.view()), &c, 1).unwrap();
                let b4 = roll.render_ref8_preview(0, h, w, h1 ^ 1, || scan_of(frame.view()), &c, 4).unwrap();
                let diff8 = b1.iter().zip(&b4).filter(|(a, b)| a != b).count();
                assert_eq!(diff8, 0, "fdia8 {label}: workers=4 differed from workers=1 in {diff8} bytes");
            }
        }
    }

    #[test]
    fn fused_u16_open_is_bit_identical_to_scan_of_open() {
        if !assets::available() {
            return;
        }
        // Use dimensions where fb=2 (long=2400 -> round(2400/1500)=2) and fd=6 (round(2400/375)=6),
        // plus a rotated (non-contiguous) view via permuted_axes.
        let (h, w) = (400usize, 600usize);
        let mut raw = vec![0u16; h * w * 3];
        let mut x = 987654321u64;
        for v in &mut raw {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            *v = 300 + ((x >> 48) as u16 % 40000);
        }
        let frame = Array3::from_shape_vec((h, w, 3), raw).unwrap();
        let rotated = frame.view().permuted_axes([1, 0, 2]);
        assert!(rotated.as_slice().is_none(), "rotated view must be non-contiguous");

        let a = assets::shared().unwrap();
        let m = matrix_for(None, None, &a.profile_matrix(crate::roll::BaseOpts::from_env(&a).profile), &a.unit_ref_jacobian);
        let views = [frame.view(), rotated];
        let c = Controls::default();

        for recipe in [crate::roll::Recipe::Lib, crate::roll::Recipe::Old] {
            let r_scan = FdiaRoll::new_with_opts(a.clone(), views.len(), m, None, recipe, true, |i| Ok(scan_of(views[i]))).unwrap();
            let r_fused = FdiaRoll::new_with_views_opts(a.clone(), &views, m, None, recipe, true).unwrap();
            assert_eq!(r_fused.light.white, r_scan.light.white, "{recipe:?} white mismatch");
            assert_eq!(r_fused.light.base_d, r_scan.light.base_d, "{recipe:?} base_d mismatch");
            for i in 0..views.len() {
                let s = scan_of(views[i]);
                let f1 = fdia_core::render16::to_uint16(&r_scan.render_float(i, &s, &c).unwrap());
                let f2 = fdia_core::render16::to_uint16(&r_fused.render_float(i, &s, &c).unwrap());
                assert_eq!(f1, f2, "{recipe:?} frame {i} render16 mismatch");
                if r_scan.assets.has_int_cubes() {
                    let b1 = r_scan.render_ref8(i, &s, &c).unwrap();
                    let b2 = r_fused.render_ref8(i, &s, &c).unwrap();
                    assert_eq!(b1, b2, "{recipe:?} frame {i} render8 mismatch");
                }
            }
        }
    }

    #[test]
    fn u16_density_lut_render_is_bit_identical_to_scan_of() {
        if !assets::available() {
            return;
        }
        let (h, w) = (200usize, 300usize);
        let mut raw = vec![0u16; h * w * 3];
        let mut x = 135792468u64;
        for v in &mut raw {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            *v = 300 + ((x >> 48) as u16 % 45000);
        }
        let frame = Array3::from_shape_vec((h, w, 3), raw).unwrap();
        let rotated = frame.view().permuted_axes([1, 0, 2]);
        let views = [frame.view(), rotated];
        let a = assets::shared().unwrap();
        let m = matrix_for(None, None, &a.profile_matrix(crate::roll::BaseOpts::from_env(&a).profile), &a.unit_ref_jacobian);
        let roll = FdiaRoll::new_with_views(a, &views, m, None).unwrap();
        let c = Controls { ht: HtMode::Auto, sharp: 2, uo: 2, ..Controls::default() };

        for (i, &v) in views.iter().enumerate() {
            let (vh, vw, _) = v.dim();
            let s = scan_of(v);
            let raw_c = contiguous_u16(v);
            let f_ref = fdia_core::render16::to_uint16(&roll.render_float(i, &s, &c).unwrap());
            let f_u16 = fdia_core::render16::to_uint16(&roll.render_float_u16(i, &raw_c, vh, vw, &c).unwrap());
            assert_eq!(f_u16, f_ref, "frame {i} render_float_u16 mismatch");

            if roll.assets.has_int_cubes() {
                let b_ref = roll.render_ref8(i, &s, &c).unwrap();
                let b_u16 = roll.render_ref8_u16(i, &raw_c, vh, vw, &c).unwrap();
                assert_eq!(b_u16, b_ref, "frame {i} render_ref8_u16 mismatch");
            } else {
                assert!(roll.render_ref8(i, &s, &c).is_err(), "render_ref8 must error cleanly when optional *_i cubes are absent");
            }
        }
    }

    #[test]
    fn release_kept_drops_preview_caches_and_renders_identically() {
        if !assets::available() {
            return;
        }
        let (h, w) = (64usize, 96usize);
        let mut raw = vec![0u16; h * w * 3];
        let mut x = 424242u64;
        for v in &mut raw {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            *v = 5000 + ((x >> 48) as u16 % 20000);
        }
        let frame = Array3::from_shape_vec((h, w, 3), raw).unwrap();
        let views = [frame.view()];
        let ctx = EngineCtx { eeprom_dir: None, neg_matrix: None, leader: None, duty_ratio: None, progress: None };
        let r = Fdia { ref8: false }.open(&ctx, &views).unwrap();
        let before = r.render_preview_u8(0, frame.view(), None, 2).unwrap();
        r.release_kept();
        let after = r.render_preview_u8(0, frame.view(), None, 2).unwrap();
        assert_eq!(before, after);
    }
}
