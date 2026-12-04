//! A C API over `pakon-roll`'s folder mode, for the Flutter app.
//!
//! One roll is open at a time (process-wide), in the app's steps:
//! - Open: [`pf_open`] decodes a folder of raws (DNG, NEF, ARW, ...) and finds each scan's picture;
//!   [`pf_scan_preview`] shows a scan whole, quickly inverted, for placing its box.
//! - Frames: [`pf_frame`] cuts every scan to its box into a ribbon and prepares the previews (the roll's
//!   scene balance runs once).
//! - Adjust: [`pf_preview`] renders a frame with its edits, [`pf_pick_neutral`] is the white balance picker.
//! - Export: [`pf_export`] writes the chosen frames at full resolution into a folder.
//!
//! Strings in and out are UTF-8 JSON. Every call that returns a string returns
//! `{"ok": true, ...}` or `{"ok": false, "error": "..."}`; free it with [`pf_free_string`]. JPEG bytes are
//! freed with [`pf_free_bytes`]. Calls block: the app makes them off its UI thread.

use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pakon_image::framing::Format;
use pakon_folder::{Crop, Scan};
use pakon_roll::{ColorEngine, Env, ExportRequest, FilmKind, Meta, Orient, Previewer};
use serde_json::{json, Value};

/// Progress: a step's name and how far along (0..1). Called from worker threads; the receiver owns the
/// string and frees it with [`pf_free_string`] (Dart's listeners run after the call returns).
pub type ProgressCb = extern "C" fn(*const c_char, f64);

/// The open roll.
struct Roll {
    env: Env,
    scans: Vec<Scan>,
    /// After [`pf_frame`].
    framed: Option<Framed>,
    /// One colour balance for the whole roll ([`pf_set_colour_lock`]).
    colour_lock: bool,
}

/// The roll cut to its boxes.
struct Framed {
    meta: Meta,
    /// Each frame's rows on the ribbon ([`pakon_folder::Built::widths`]).
    widths: Vec<usize>,
    engine: ColorEngine,
    previews: Arc<Previewer>,
}

/// The framed roll's parts (cloned out of the lock), or why there are none.
fn framed() -> Result<(Env, Vec<Scan>, Meta, Vec<usize>, ColorEngine, Arc<Previewer>), String> {
    let r = roll();
    let r = r.as_ref().ok_or("no roll open")?;
    let f = r.framed.as_ref().ok_or("the frames are not placed yet")?;
    Ok((r.env.clone(), r.scans.clone(), f.meta.clone(), f.widths.clone(), f.engine, f.previews.clone()))
}

static ROLL: Mutex<Option<Roll>> = Mutex::new(None);

fn roll() -> std::sync::MutexGuard<'static, Option<Roll>> {
    ROLL.lock().unwrap_or_else(|e| e.into_inner())
}

fn cstr(p: *const c_char) -> Result<String, String> {
    if p.is_null() {
        return Err("null string".into());
    }
    // SAFETY: the caller passes a NUL-terminated string that lives for the call.
    unsafe { CStr::from_ptr(p) }.to_str().map(str::to_owned).map_err(|e| e.to_string())
}

fn out(v: Value) -> *mut c_char {
    CString::new(v.to_string()).unwrap_or_default().into_raw()
}

/// `f` with panics turned into errors (a panic must not unwind into Dart).
fn guarded(f: impl FnOnce() -> Result<Value, String>) -> *mut c_char {
    let r = catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|p| {
        let why = p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()));
        Err(format!("internal error: {}", why.unwrap_or_else(|| "panic".into())))
    });
    match r {
        Ok(mut v) => {
            v["ok"] = json!(true);
            out(v)
        }
        Err(e) => out(json!({"ok": false, "error": e})),
    }
}

fn engine_of(name: &str) -> ColorEngine {
    serde_json::from_value(json!(name)).unwrap_or_default()
}

/// The library's environment for a folder roll: resources under `repo` (`oem/`, `profiles/`), no scanner
/// archive (the generic negative matrix), no Pakon lens falloff, no flesh correction (it takes warm surfaces
/// for skin on these).
fn folder_env(repo: &Path, work: &Path) -> Env {
    let mut env = Env::from_env(repo, None);
    env.work_dir = work.to_path_buf();
    env.eeprom_dir = None;
    env.generic_matrix = true;
    env.flesh = false;
    env.falloff = false;
    env
}

/// The export (or preview) request of `frames` (indices into the roll).
fn request(meta: &Meta, widths: &[usize], engine: ColorEngine, frames: &[usize]) -> ExportRequest {
    let f32s = |v: [f64; 3]| v.map(|x| x as f32);
    ExportRequest {
        ribbon: PathBuf::from(&meta.ribbon),
        base: f32s(meta.base),
        centres: frames.iter().map(|&i| meta.centres[i]).collect(),
        widths: Some(frames.iter().map(|&i| widths[i]).collect()),
        rotate: 0,
        frame_w: meta.frame_w,
        rpd_balance: meta.rpd_balance.map(|b| b.map(f32s)),
        roll_centres: Some(meta.centres.clone()),
        film: meta.film,
        flare: meta.flare.map(f32s),
        dx_film: None,
        ice: false,
        sba_dpi: meta.sba_dpi.clone(),
        scene_dmin: meta.scene_dmin,
        adjustments: None,
        orient: None,
        color_engine: engine,
        black_point: true,
        colour_lock: None,
    }
}

/// A frame's edits from the app's JSON: the colour adjustments (`red`, `green`, `blue`, `brightness`,
/// `contrast`, `saturation`, `tone`), the turn (`rotate`, degrees clockwise) and mirrors, and the roll's
/// `sharpen` (`off`, `low`, `medium`, `high`).
fn edit(v: &Value, sharpen: &str) -> (Option<pakon_image::colour::Adjust>, Orient) {
    let rotate = v.get("rotate").and_then(Value::as_i64).unwrap_or(0);
    let flag = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    let orient = Orient { rotate: (rotate.div_euclid(90).rem_euclid(4) * 90) as i32, flip_h: flag("flip_h"), flip_v: flag("flip_v") };
    let mut adj = pakon_roll::adjust_from_json(v);
    let amount = pakon_roll::SHARPEN_LEVELS.iter().find(|l| l.0 == sharpen).map_or(0, |l| l.1);
    if amount != 0 {
        adj = pakon_image::colour::Adjust { sharpness: amount, ..adj.unwrap_or_default() }.clean();
    }
    (adj, orient)
}

fn progress_fn(cb: Option<ProgressCb>) -> impl Fn(&str, f64) + Sync {
    move |step: &str, pct: f64| {
        if let Some(cb) = cb {
            cb(CString::new(step).unwrap_or_default().into_raw(), pct);
        }
    }
}

fn engines_json(env: &Env) -> Value {
    json!(pakon_roll::engines(env, FilmKind::C41))
}

/// Open the folder of raws `folder`: decode every scan into the work folder `work` and find its picture.
/// `repo` holds `oem/` and `profiles/`. Gives `scans`: each `name`, `w`, `h` (pixels) and `box`, the picture
/// found as `[x0, y0, x1, y1, angle]` (0..1 across the scan before the turn; degrees clockwise about its
/// centre, following the film's own lean), `base` (its film base, raw counts) and `camera`.
#[no_mangle]
pub extern "C" fn pf_open(repo: *const c_char, work: *const c_char, folder: *const c_char, cb: Option<ProgressCb>) -> *mut c_char {
    guarded(|| {
        let (repo, work, folder) = (PathBuf::from(cstr(repo)?), PathBuf::from(cstr(work)?), PathBuf::from(cstr(folder)?));
        let files = pakon_folder::raw_files(&folder);
        if files.is_empty() {
            return Err(format!("no raw files (DNG, NEF, ARW, CR2, ...) in {}", folder.display()));
        }
        let env = folder_env(&repo, &work);
        std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
        *roll() = None; // the old roll's previews hold memory and its files are about to be replaced
        // the old roll's decoded scans and ribbon go first (several GB), not as they are overwritten
        env.clear_work(true);
        let progress = progress_fn(cb);
        let scans = pakon_folder::stage(&files, &work, Some(&progress))?;
        let v = json!({"scans": scans.iter().map(|s| json!({
            "name": s.source.file_name().map(|n| n.to_string_lossy().into_owned()),
            "w": s.w,
            "h": s.h,
            "box": [s.found.x0 as f64 / s.w as f64, s.found.y0 as f64 / s.h as f64, s.found.x1 as f64 / s.w as f64, s.found.y1 as f64 / s.h as f64, s.found.angle],
            "base": s.base,
            "camera": s.camera,
        })).collect::<Vec<_>>()});
        *roll() = Some(Roll { env, scans, framed: None, colour_lock: false });
        Ok(v)
    })
}

/// Scan `i` whole, its long side at `px` or under, as a JPEG (`*len` set): a quick inversion (each channel's
/// density from its film base, stretched between its 0.5th and 99.5th percentiles), for placing the box.
/// Null on error: [`pf_last_error`] says why.
#[no_mangle]
pub extern "C" fn pf_scan_preview(i: usize, px: usize, len: *mut usize) -> *mut u8 {
    bytes_out(len, || {
        let scan = roll().as_ref().ok_or("no roll open")?.scans.get(i).cloned().ok_or_else(|| format!("no scan {}", i + 1))?;
        let npy = pakon_roll::Npy::open(&scan.path)?;
        let a = npy.view3()?;
        let f = scan.h.max(scan.w).div_ceil(px.clamp(100, 4000)).max(1);
        let (h, w) = (scan.h.div_ceil(f), scan.w.div_ceil(f));
        let mut d = vec![0f32; h * w * 3];
        for y in 0..h {
            for x in 0..w {
                for c in 0..3 {
                    let v = a[(y * f, x * f, c)] as f32;
                    d[(y * w + x) * 3 + c] = (scan.base[c].max(1.0) / v.max(1.0)).log10();
                }
            }
        }
        let mut out = vec![0u8; h * w * 3];
        // stretched by the picture found, not the holder or clear film around it
        let fb = scan.found;
        let inside = |k: usize| {
            let (y, x) = (k / w * f, k % w * f);
            y >= fb.y0 && y < fb.y1 && x >= fb.x0 && x < fb.x1
        };
        for c in 0..3 {
            let mut ch: Vec<f32> = d.iter().skip(c).step_by(3).enumerate().filter(|(k, _)| inside(*k)).map(|(_, v)| *v).collect();
            if ch.is_empty() {
                ch = d.iter().skip(c).step_by(3).copied().collect();
            }
            let last = (ch.len() - 1) as f64;
            let k = |q: f64| (last * q) as usize;
            let lo = *ch.select_nth_unstable_by(k(0.005), f32::total_cmp).1;
            let hi = *ch.select_nth_unstable_by(k(0.995), f32::total_cmp).1;
            let span = (hi - lo).max(1e-3);
            for (o, v) in out.iter_mut().skip(c).step_by(3).zip(d.iter().skip(c).step_by(3)) {
                *o = (((v - lo) / span).clamp(0.0, 1.0).powf(0.8) * 255.0).round() as u8;
            }
        }
        let mut jpg = vec![];
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 85)
            .encode(&out, w as u32, h as u32, image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())?;
        Ok(jpg)
    })
}

/// Cut every scan to its box (`boxes_json`: one `[x0, y0, x1, y1, angle]` per scan: the box in 0..1 across
/// the scan before its turn, and its turn in degrees clockwise about its centre, optional) into the ribbon and
/// prepare the previews with colour engine `engine` (`psi3`, `psi3premium`, `psi24`). Gives `frames` (each
/// `rotate`, the turn that puts it upright), `engines`, `adjustable`, `engine`.
#[no_mangle]
pub extern "C" fn pf_frame(boxes_json: *const c_char, engine: *const c_char, cb: Option<ProgressCb>) -> *mut c_char {
    guarded(|| {
        let boxes: Vec<Vec<f64>> = serde_json::from_str(&cstr(boxes_json)?).map_err(|e| e.to_string())?;
        let engine = engine_of(&cstr(engine)?);
        let (env, scans, lock) = {
            let mut r = roll();
            let r = r.as_mut().ok_or("no roll open")?;
            r.framed = None; // its previews read the ribbon about to be rewritten
            (r.env.clone(), r.scans.clone(), r.colour_lock)
        };
        if boxes.len() != scans.len() {
            return Err(format!("{} boxes for {} scans", boxes.len(), scans.len()));
        }
        let crops: Vec<Crop> = scans
            .iter()
            .zip(&boxes)
            .map(|(s, b)| {
                let fx = |v: f64| (v.clamp(0.0, 1.0) * s.w as f64).round() as usize;
                let fy = |v: f64| (v.clamp(0.0, 1.0) * s.h as f64).round() as usize;
                let at = |k: usize| b.get(k).copied().unwrap_or(0.0);
                let angle = at(4) as f32;
                Crop { x0: fx(at(0).min(at(2))), x1: fx(at(0).max(at(2))), y0: fy(at(1).min(at(3))), y1: fy(at(1).max(at(3))), angle }.clamp(s.h, s.w)
            })
            .collect();
        let progress = progress_fn(cb);
        let framing = |s: &str, p: f64| progress(s, p * 0.8);
        let (meta, built) = pakon_folder::prescan(&env, &scans, &crops, FilmKind::C41, Format::Full, Some(&framing))?;
        let widths = built.widths();
        let balancing = |s: &str, p: f64| progress(s, 0.8 + p * 0.2);
        let all: Vec<usize> = (0..scans.len()).collect();
        let previews = Arc::new(pakon_roll::previewer(&env, &request(&meta, &widths, engine, &all), Some(&balancing))?);
        previews.set_colour_lock(lock);
        let v = json!({
            "frames": built.turns.iter().map(|&t| json!({"rotate": t})).collect::<Vec<_>>(),
            "engines": engines_json(&env),
            "adjustable": env.adjustable(engine),
            "engine": engine,
        });
        let mut r = roll();
        r.as_mut().ok_or("no roll open")?.framed = Some(Framed { meta, widths, engine, previews });
        Ok(v)
    })
}

/// Prepare the previews again with another colour engine.
#[no_mangle]
pub extern "C" fn pf_set_engine(engine: *const c_char, cb: Option<ProgressCb>) -> *mut c_char {
    guarded(|| {
        let engine = engine_of(&cstr(engine)?);
        let (env, scans, meta, widths, _, _) = framed()?;
        let progress = progress_fn(cb);
        let all: Vec<usize> = (0..scans.len()).collect();
        let previews = Arc::new(pakon_roll::previewer(&env, &request(&meta, &widths, engine, &all), Some(&progress))?);
        let mut r = roll();
        let lock = r.as_ref().is_some_and(|r| r.colour_lock);
        previews.set_colour_lock(lock);
        let f = r.as_mut().and_then(|r| r.framed.as_mut()).ok_or("the frames are not placed yet")?;
        f.engine = engine;
        f.previews = previews;
        Ok(json!({"engine": engine, "adjustable": env.adjustable(engine)}))
    })
}

/// `f`'s bytes handed out (`*len` set), or null with the error kept for [`pf_last_error`].
fn bytes_out(len: *mut usize, f: impl FnOnce() -> Result<Vec<u8>, String>) -> *mut u8 {
    let r = catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("internal error while rendering".into()));
    match r {
        Ok(bytes) => {
            let mut b = bytes.into_boxed_slice();
            // SAFETY: `len` is a valid pointer from the caller.
            unsafe { *len = b.len() };
            let p = b.as_mut_ptr();
            std::mem::forget(b);
            p
        }
        Err(e) => {
            LAST_ERROR.with(|l| *l.borrow_mut() = e);
            // SAFETY: as above.
            unsafe { *len = 0 };
            std::ptr::null_mut()
        }
    }
}

thread_local! {
    static LAST_ERROR: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Frame `i` (0-based) rendered with `edit_json` (see [`edit`]; `sharpen` in it too), its long side at `px`
/// or under, as JPEG bytes (`*len` set). Null on error: [`pf_last_error`] says why.
#[no_mangle]
pub extern "C" fn pf_preview(i: usize, edit_json: *const c_char, px: usize, len: *mut usize) -> *mut u8 {
    bytes_out(len, || {
        let v: Value = serde_json::from_str(&cstr(edit_json)?).map_err(|e| e.to_string())?;
        let sharpen = v.get("sharpen").and_then(Value::as_str).unwrap_or("off").to_owned();
        let (adj, orient) = edit(&v, &sharpen);
        let (.., previews) = framed()?;
        previews.jpeg(i, adj.as_ref(), orient, px.clamp(100, 6000))
    })
}

/// Why the last [`pf_preview`] or [`pf_scan_preview`] on this thread failed.
#[no_mangle]
pub extern "C" fn pf_last_error() -> *mut c_char {
    CString::new(LAST_ERROR.with(|l| l.borrow().clone())).unwrap_or_default().into_raw()
}

/// TLX units of one colour slider click (the app's sliders step by it).
const CLICK: f64 = 25.0;
/// The colour sliders' reach, in TLX units (20 clicks).
const REACH: f64 = 500.0;

/// The white balance picker: the colour offsets (`red`, `green`, `blue`, in slider clicks) that render the
/// patch around (`x`, `y`) of frame `i` grey. `x`, `y` are 0..1 across the picture as `edit_json` turns it;
/// the edit's other settings (density, contrast, saturation) stay. The offsets' sum stays as it was, so the
/// density does not move with the colour.
///
/// The offsets go through the scene balance, the tone table and the black point, so this measures instead
/// of predicting: it renders the frame small, reads the patch, and moves each offset by its measured effect
/// (Newton steps, about ten small renders).
#[no_mangle]
pub extern "C" fn pf_pick_neutral(i: usize, edit_json: *const c_char, x: f64, y: f64) -> *mut c_char {
    guarded(|| {
        let v: Value = serde_json::from_str(&cstr(edit_json)?).map_err(|e| e.to_string())?;
        let (.., previews) = framed()?;
        let (x, y) = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
        const PX: usize = 600;

        // the patch's mean of each channel in linear light, log10, with the offsets `u`
        let sample = |u: [f64; 3]| -> Result<[f64; 3], String> {
            let mut e = v.clone();
            for (k, val) in ["red", "green", "blue"].iter().zip(u) {
                e[*k] = json!(val.round());
            }
            let (adj, orient) = edit(&e, "off");
            let jpg = previews.jpeg(i, adj.as_ref(), orient, PX)?;
            let img = image::load_from_memory_with_format(&jpg, image::ImageFormat::Jpeg).map_err(|e| e.to_string())?.to_rgb8();
            let (w, h) = (img.width() as i64, img.height() as i64);
            let r = ((w.max(h) as f64 * 0.012).round() as i64).max(2);
            let (cx, cy) = ((x * (w - 1) as f64).round() as i64, (y * (h - 1) as f64).round() as i64);
            let (mut sum, mut n, mut top, mut low) = ([0.0f64; 3], 0.0, 0u8, 255u8);
            for py in (cy - r).max(0)..=(cy + r).min(h - 1) {
                for px in (cx - r).max(0)..=(cx + r).min(w - 1) {
                    let p = img.get_pixel(px as u32, py as u32).0;
                    for c in 0..3 {
                        let s = p[c] as f64 / 255.0;
                        sum[c] += if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) };
                    }
                    top = top.max(p[0].max(p[1]).max(p[2]));
                    low = low.min(p[0].min(p[1]).min(p[2]));
                    n += 1.0;
                }
            }
            if top >= 252 || low <= 3 {
                return Err("That spot is clipped: pick a mid or light grey, not a highlight or a shadow.".into());
            }
            Ok(sum.map(|s| (s / n).max(1e-5).log10()))
        };
        let spread = |s: [f64; 3]| {
            let m = (s[0] + s[1] + s[2]) / 3.0;
            s.map(|c| c - m)
        };

        let num = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let start = [num("red"), num("green"), num("blue")];
        let total: f64 = start.iter().sum();
        let mut u = start;
        let s0 = sample(u)?;
        // each offset's effect on its own channel (log10 per TLX unit), measured 100 units off
        let mut k = [0.0; 3];
        for c in 0..3 {
            let mut t = u;
            t[c] += if t[c] > 0.0 { -100.0 } else { 100.0 };
            k[c] = (sample(t)?[c] - s0[c]) / (t[c] - u[c]);
        }
        if k.iter().any(|g| g.abs() <= 1e-6) {
            return Err("The colour sliders do not move this frame's colour with this engine.".into());
        }
        let mut s = s0;
        for _ in 0..4 {
            let err = spread(s);
            if err.iter().all(|e| e.abs() < 0.004) {
                break;
            }
            let mut step = [0, 1, 2].map(|c| -err[c] / k[c]);
            // keep the sum of the offsets where it was (the density)
            let off = (u.iter().sum::<f64>() + step.iter().sum::<f64>() - total) / 3.0;
            step = step.map(|d| d - off);
            u = [0, 1, 2].map(|c| (u[c] + step[c]).clamp(-REACH, REACH));
            s = sample(u)?;
        }
        let clicks = u.map(|val| (val / CLICK).round() as i64);
        Ok(json!({"red": clicks[0], "green": clicks[1], "blue": clicks[2], "at_limit": u.iter().any(|val| val.abs() >= REACH), "residual": spread(s)}))
    })
}

/// Export frames at full resolution. `request_json`: `out` (folder), `frames` (indices; none: all),
/// `edits` (one per frame of the roll), `sharpen`, `formats` (`tiff` 16-bit, `jpeg`, or both). Files are named after the raws. Gives `folder`, `count`, `files`.
#[no_mangle]
pub extern "C" fn pf_export(request_json: *const c_char, cb: Option<ProgressCb>) -> *mut c_char {
    guarded(|| {
        let q: Value = serde_json::from_str(&cstr(request_json)?).map_err(|e| e.to_string())?;
        let out_dir = PathBuf::from(q.get("out").and_then(Value::as_str).ok_or("no output folder")?);
        let (env, scans, meta, widths, engine, previews) = framed()?;
        let files: Vec<PathBuf> = scans.iter().map(|s| s.source.clone()).collect();
        let n = files.len();
        let frames: Vec<usize> = match q.get("frames").and_then(Value::as_array) {
            Some(a) if !a.is_empty() => a.iter().filter_map(|v| v.as_u64().map(|v| v as usize)).filter(|&i| i < n).collect(),
            _ => (0..n).collect(),
        };
        if frames.is_empty() {
            return Err("no frames to export".into());
        }
        let sharpen = q.get("sharpen").and_then(Value::as_str).unwrap_or("off");
        let edits = q.get("edits").and_then(Value::as_array).cloned().unwrap_or_default();
        let formats: Vec<String> = q
            .get("formats")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .filter(|v: &Vec<String>| !v.is_empty())
            .unwrap_or_else(|| vec!["tiff".into()]);

        let mut req = request(&meta, &widths, engine, &frames);
        // the roll's colour from all its frames, not only those exported
        if roll().as_ref().is_some_and(|r| r.colour_lock) {
            req.colour_lock = previews.roll_colour();
        }
        let (adjustments, orient): (Vec<_>, Vec<_>) = frames.iter().map(|&i| edit(edits.get(i).unwrap_or(&json!({})), sharpen)).unzip();
        req.adjustments = adjustments.iter().any(Option::is_some).then_some(adjustments);
        req.orient = orient.iter().any(|o| *o != Orient::default()).then_some(orient);

        // the export sizes its workers by memory: give back what the previews keep beyond their crops
        previews.release_kept();
        let progress = progress_fn(cb);
        let rendering = |s: &str, p: f64| progress(s, p * 0.9);
        let done = pakon_roll::export_frames(&env, &req, Some(&rendering))?;

        std::fs::create_dir_all(&out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
        let mut written = vec![];
        for (k, f) in done.iter().enumerate() {
            progress(&format!("Saving {}/{}", k + 1, done.len()), 0.9 + 0.1 * k as f64 / done.len() as f64);
            let src = &files[frames[f.index - 1]];
            let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| format!("frame_{:02}", f.index));
            for fmt in &formats {
                let (from, name) = match fmt.as_str() {
                    "tiff" => (&f.tiff, format!("{stem}.tif")),
                    "jpeg" => (&f.jpg, format!("{stem}.jpg")),
                    other => return Err(format!("unknown format: {other}")),
                };
                // one folder per format: TIFF/, JPEG/
                let dir = out_dir.join(if fmt == "tiff" { "TIFF" } else { "JPEG" });
                std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                let to = dir.join(name);
                std::fs::copy(from, &to).map_err(|e| format!("{}: {e}", to.display()))?;
                written.push(to.to_string_lossy().into_owned());
            }
        }
        env.clear_work(false);
        progress("Done", 1.0);
        Ok(json!({"folder": out_dir.to_string_lossy(), "count": done.len(), "files": written}))
    })
}

/// One colour balance for the whole roll (`on`), or each frame its own (the scene balance's colour; each
/// frame keeps its own brightness either way). Gives `on` and `colour`, the roll's (null: none).
#[no_mangle]
pub extern "C" fn pf_set_colour_lock(on: bool) -> *mut c_char {
    guarded(|| {
        let mut r = roll();
        let r = r.as_mut().ok_or("no roll open")?;
        r.colour_lock = on;
        let colour = r.framed.as_ref().and_then(|f| {
            f.previews.set_colour_lock(on);
            f.previews.roll_colour()
        });
        Ok(json!({"on": on, "colour": colour}))
    })
}

/// Close the roll and free what it holds: its memory, and its files in the work folder (the decoded scans
/// and the ribbon, several GB; the session beside the raws stays).
#[no_mangle]
pub extern "C" fn pf_close() {
    let closed = roll().take();
    if let Some(r) = closed {
        let env = r.env.clone();
        drop(r); // its previews map the ribbon
        env.clear_work(true);
    }
}

#[no_mangle]
pub extern "C" fn pf_free_string(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: `s` came from `CString::into_raw` here.
        drop(unsafe { CString::from_raw(s) });
    }
}

#[no_mangle]
pub extern "C" fn pf_free_bytes(p: *mut u8, len: usize) {
    if !p.is_null() {
        // SAFETY: `p` and `len` came from a boxed slice leaked by `pf_preview`.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, len)) });
    }
}
