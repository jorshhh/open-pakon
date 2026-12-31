//! A C API over `pakon-roll`'s folder mode, for the Flutter app.
//!
//! One roll is open at a time (process-wide), in the app's steps:
//! - Open: [`pf_open`] decodes a folder of raws (DNG, NEF, ARW, ..., 16-bit TIFFs, a Pakon's planar raws) and
//!   finds each scan's picture;
//!   [`pf_scan_preview`] shows a scan whole, quickly inverted, for placing its box.
//! - Frames: [`pf_frame`] cuts every scan to its box into a ribbon and prepares the previews (the roll's
//!   scene balance runs once).
//! - Adjust: [`pf_preview`] renders a frame with its edits, [`pf_pick_neutral`] is the white balance picker.
//! - Export: [`pf_export`] writes the chosen frames at full resolution into a folder.
//!
//! Strings in and out are UTF-8 JSON. Every call that returns a string returns
//! `{"ok": true, ...}` or `{"ok": false, "error": "..."}`; free it with [`pf_free_string`]. JPEG bytes are
//! freed with [`pf_free_bytes`]. Calls block: the app makes them off its UI thread.

// macOS only: its flags are macOS's, and only macOS's allocator keeps what is freed (alloc.rs)
#[cfg(target_os = "macos")]
mod alloc;

use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pakon_image::framing::Format;
use pakon_folder::{Crop, Scan};
use pakon_roll::{ColorEngine, Env, ExportRequest, FilmKind, Meta, Orient, Previewer};
use serde_json::{json, Value};

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOCATOR: alloc::Allocator = alloc::Allocator;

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
    /// A registered external colour engine id (e.g. `"fdia"`), when one is active.
    ext_engine: Option<String>,
    previews: Arc<Previewer>,
    /// [`pakon_folder::Layout::measure_inset`]: what each frame's measurements leave off its sides.
    measure_inset: f32,
}

/// The framed roll's measure inset (0 when it is not framed).
fn framed_inset() -> f32 {
    roll().as_ref().and_then(|r| r.framed.as_ref()).map_or(0.0, |f| f.measure_inset)
}

/// Cloned snapshot of the framed roll's state for work outside the lock.
type FramedSnapshot = (Env, Vec<Scan>, Meta, Vec<usize>, ColorEngine, Option<String>, Arc<Previewer>);

/// The framed roll's parts (cloned out of the lock), or why there are none.
fn framed() -> Result<FramedSnapshot, String> {
    let r = roll();
    let r = r.as_ref().ok_or("no roll open")?;
    let f = r.framed.as_ref().ok_or("the frames are not placed yet")?;
    Ok((r.env.clone(), r.scans.clone(), f.meta.clone(), f.widths.clone(), f.engine, f.ext_engine.clone(), f.previews.clone()))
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

/// Resolve an engine id from the UI: a registered external engine (e.g. `"fdia"`) when available,
/// else a built-in [`ColorEngine`].
fn engine_choice(name: &str) -> (ColorEngine, Option<String>) {
    if pakon_roll::engine::get(name).is_some_and(|e| e.available()) {
        return (ColorEngine::default(), Some(name.to_owned()));
    }
    (serde_json::from_value(json!(name)).unwrap_or_default(), None)
}

fn engine_id_json(engine: ColorEngine, ext: Option<&str>) -> Value {
    match ext {
        Some(id) => json!(id),
        None => json!(engine),
    }
}

/// The library's environment for a folder roll: resources under `repo` (`oem/`, `profiles/`), no scanner
/// archive (the generic negative matrix), no Pakon lens falloff, no flesh correction (it takes warm surfaces
/// for skin on these), no noise reduction: PSI 3's NRA (its window and noise table are the Pakon's, ~6 MP: on 24 MP
/// camera scans it clumped the grain into blotches and made skin waxy) or PSI 2.4's EBP Noise Filter (it
/// measures the grain as noise at full strength and smeared hair and water).
fn folder_env(repo: &Path, work: &Path) -> Env {
    let mut env = Env::from_env(repo, None);
    env.work_dir = work.to_path_buf();
    env.eeprom_dir = None;
    env.generic_matrix = true;
    env.flesh = false;
    env.falloff = false;
    env.nra = false;
    env.ebp_noise = false;
    env
}

/// The export (or preview) request of `frames` (indices into the roll).
fn request(meta: &Meta, widths: &[usize], engine: ColorEngine, ext_engine: Option<String>, frames: &[usize], measure_inset: f32) -> ExportRequest {
    let centres = frames.iter().map(|&i| meta.centres[i]).collect();
    let widths = Some(frames.iter().map(|&i| widths[i]).collect());
    ExportRequest {
        rotate: 0,
        black_point: true,
        measure_inset,
        engine: ext_engine,
        ..ExportRequest::from_meta(meta, centres, widths, engine)
    }
}

/// A frame's edits from the app's JSON: the colour adjustments (`red`, `green`, `blue`, `brightness`,
/// `contrast`, `saturation`, `tone`), the turn (`rotate`, degrees clockwise) and mirrors, and the roll's
/// `sharpen` (`off`, `low`, `medium`, `high`).
fn edit(v: &Value, sharpen: &str) -> (Option<pakon_image::colour::Adjust>, Orient) {
    let orient = Orient::from_json(v);
    let adj = pakon_roll::with_sharpen(pakon_roll::adjust_from_json(v), pakon_roll::sharpen_amount(Some(sharpen)));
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
    let mut list: Vec<Value> = pakon_roll::engines(env, FilmKind::C41)
        .into_iter()
        .map(|e| json!(e))
        .collect();
    for e in pakon_roll::engine::offered() {
        list.push(json!({
            "id": e.id,
            "name": e.name,
            "about": e.about,
            "adjustable": true,
            "external": true,
            "controls": e.controls,
        }));
    }
    Value::Array(list)
}

/// Open the folder of raws `folder`: decode every scan and find its picture (keeping a small copy and a preview
/// of each in the work folder `work`).
/// `repo` holds `oem/` and `profiles/`. Gives `scans`: each `name`, `w`, `h` (pixels) and `box`, the picture
/// found as `[x0, y0, x1, y1, angle]` (0..1 across the scan before the turn; degrees clockwise about its
/// centre, following the film's own lean), `base` (its film base, raw counts), `camera` and `pakon` (a Pakon's
/// planar raw).
#[no_mangle]
pub extern "C" fn pf_open(repo: *const c_char, work: *const c_char, folder: *const c_char, cb: Option<ProgressCb>) -> *mut c_char {
    guarded(|| {
        let (repo, work, folder) = (PathBuf::from(cstr(repo)?), PathBuf::from(cstr(work)?), PathBuf::from(cstr(folder)?));
        // Register Frontier off the bundled oem/fdia resources; its bundle loads in the background while raws stage.
        pakon_fdia::engine::register(&repo);
        let files = pakon_folder::raw_files(&folder);
        if files.is_empty() {
            return Err(format!("no raw files (DNG, NEF, ARW, CR2, ..., TIFF, Pakon RAW) in {}", folder.display()));
        }
        let env = folder_env(&repo, &work);
        std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
        *roll() = None; // the old roll's previews hold memory and its files are about to be replaced
        // the old roll's files and ribbon go first (several GB), not as they are overwritten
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
            "pakon": s.pakon,
        })).collect::<Vec<_>>()});
        *roll() = Some(Roll { env, scans, framed: None, colour_lock: false });
        Ok(v)
    })
}

/// Scan `i` whole, its long side at `px` or under, as a JPEG (`*len` set): a quick inversion
/// ([`pakon_folder::quick_invert`], made when the folder was opened), for placing the box.
/// Null on error: [`pf_last_error`] says why.
#[no_mangle]
pub extern "C" fn pf_scan_preview(i: usize, px: usize, len: *mut usize) -> *mut u8 {
    bytes_out(len, || {
        let scan = roll().as_ref().ok_or("no roll open")?.scans.get(i).cloned().ok_or_else(|| format!("no scan {}", i + 1))?;
        let jpg = std::fs::read(&scan.preview).map_err(|e| format!("{}: {e}", scan.preview.display()))?;
        let px = px.clamp(100, 4000);
        // Check JPEG dimensions from the header first so previews that already fit skip decoding.
        if let Ok((w, h)) = image::ImageReader::with_format(std::io::Cursor::new(&jpg), image::ImageFormat::Jpeg).into_dimensions() {
            if w.max(h) as usize <= px {
                return Ok(jpg);
            }
        }
        let img = image::load_from_memory_with_format(&jpg, image::ImageFormat::Jpeg).map_err(|e| e.to_string())?.to_rgb8();
        let long = img.width().max(img.height()) as usize;
        if long <= px {
            return Ok(jpg);
        }
        let f = long as f64 / px as f64;
        let (w, h) = (((img.width() as f64 / f).round() as u32).max(1), ((img.height() as f64 / f).round() as u32).max(1));
        let small = image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle);
        let mut out = vec![];
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode(small.as_raw(), w, h, image::ExtendedColorType::Rgb8).map_err(|e| e.to_string())?;
        Ok(out)
    })
}

/// Cut every scan to its box (`boxes_json`: one `[x0, y0, x1, y1, angle]` per scan: the box in 0..1 across
/// the scan before its turn, and its turn in degrees clockwise about its centre, optional; or
/// `{"boxes": [...], "measure_inset": 0.1}`, each box then measured only inside that share of each side taken
/// off, see [`pakon_folder::Layout::measure_inset`]) into the ribbon and
/// prepare the previews with colour engine `engine` (`psi3`, `psi3premium`, `psi24`). Gives `frames` (each
/// `rotate`, the turn that puts it upright), `engines`, `adjustable`, `engine`.
#[no_mangle]
pub extern "C" fn pf_frame(boxes_json: *const c_char, engine: *const c_char, cb: Option<ProgressCb>) -> *mut c_char {
    guarded(|| {
        let v: Value = serde_json::from_str(&cstr(boxes_json)?).map_err(|e| e.to_string())?;
        let measure_inset = v.get("measure_inset").and_then(Value::as_f64).unwrap_or(0.0).clamp(0.0, 0.45) as f32;
        let boxes: Vec<Vec<f64>> = serde_json::from_value(v.get("boxes").cloned().unwrap_or(v)).map_err(|e| e.to_string())?;
        let (engine, ext_engine) = engine_choice(&cstr(engine)?);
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
        let (meta, built) = pakon_folder::prescan(&env, &scans, &crops, FilmKind::C41, Format::Full, pakon_folder::Layout { measure_inset, ..Default::default() }, Some(&framing))?;
        let widths = built.widths();
        let balancing = |s: &str, p: f64| progress(s, 0.8 + p * 0.2);
        let all: Vec<usize> = (0..scans.len()).collect();
        let previews = Arc::new(pakon_roll::previewer(&env, &request(&meta, &widths, engine, ext_engine.clone(), &all, measure_inset), Some(&balancing))?);
        previews.set_colour_lock(lock);
        let adjustable = ext_engine.is_some() || env.adjustable(engine);
        let v = json!({
            "frames": built.turns.iter().map(|&t| json!({"rotate": t})).collect::<Vec<_>>(),
            "engines": engines_json(&env),
            "adjustable": adjustable,
            "engine": engine_id_json(engine, ext_engine.as_deref()),
        });
        let mut r = roll();
        r.as_mut().ok_or("no roll open")?.framed = Some(Framed { meta, widths, engine, ext_engine, previews, measure_inset });
        Ok(v)
    })
}

/// Prepare the previews again with another colour engine.
#[no_mangle]
pub extern "C" fn pf_set_engine(engine: *const c_char, cb: Option<ProgressCb>) -> *mut c_char {
    guarded(|| {
        let (engine, ext_engine) = engine_choice(&cstr(engine)?);
        let (env, scans, meta, widths, _, _, _) = framed()?;
        let progress = progress_fn(cb);
        let all: Vec<usize> = (0..scans.len()).collect();
        let previews = Arc::new(pakon_roll::previewer(&env, &request(&meta, &widths, engine, ext_engine.clone(), &all, framed_inset()), Some(&progress))?);
        let mut r = roll();
        let lock = r.as_ref().is_some_and(|r| r.colour_lock);
        previews.set_colour_lock(lock);
        let adjustable = ext_engine.is_some() || env.adjustable(engine);
        let id = engine_id_json(engine, ext_engine.as_deref());
        let f = r.as_mut().and_then(|r| r.framed.as_mut()).ok_or("the frames are not placed yet")?;
        f.engine = engine;
        f.ext_engine = ext_engine;
        f.previews = previews;
        Ok(json!({"engine": id, "adjustable": adjustable}))
    })
}

/// `f`'s bytes handed out (`*len` set), or null with the error kept for [`pf_last_error`].
fn bytes_out(len: *mut usize, f: impl FnOnce() -> Result<Vec<u8>, String>) -> *mut u8 {
    if len.is_null() {
        LAST_ERROR.with(|l| *l.borrow_mut() = "null length pointer".into());
        return std::ptr::null_mut();
    }
    let r = catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("internal error while rendering".into()));
    match r {
        Ok(bytes) => {
            let mut b = bytes.into_boxed_slice();
            // SAFETY: `len` is non-null and valid for the duration of the call.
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
            let img = previews.render_rgb(i, adj.as_ref(), orient, PX)?;
            let (h, w, ch) = img.dim();
            let (w, h) = (w as i64, h as i64);
            let r = ((w.max(h) as f64 * 0.012).round() as i64).max(2);
            let (cx, cy) = ((x * (w - 1) as f64).round() as i64, (y * (h - 1) as f64).round() as i64);
            let (mut sum, mut n, mut top, mut low) = ([0.0f64; 3], 0.0, 0u8, 255u8);
            for py in (cy - r).max(0)..=(cy + r).min(h - 1) {
                for px in (cx - r).max(0)..=(cx + r).min(w - 1) {
                    let p = if ch == 3 {
                        [img[(py as usize, px as usize, 0)], img[(py as usize, px as usize, 1)], img[(py as usize, px as usize, 2)]]
                    } else {
                        let g = img[(py as usize, px as usize, 0)];
                        [g, g, g]
                    };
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
        let (env, scans, meta, widths, engine, ext_engine, previews) = framed()?;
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

        let mut req = request(&meta, &widths, engine, ext_engine, &frames, framed_inset());
        // the roll's colour from all its frames, not only those exported
        if roll().as_ref().is_some_and(|r| r.colour_lock) {
            req.colour_lock = previews.roll_colour();
        }
        let (adjustments, orient): (Vec<_>, Vec<_>) = frames.iter().map(|&i| edit(edits.get(i).unwrap_or(&json!({})), sharpen)).unzip();
        req.adjustments = adjustments.iter().any(Option::is_some).then_some(adjustments);
        req.orient = orient.iter().any(|o| *o != Orient::default()).then_some(orient);

        // the export sizes its workers by memory: give back what the previews keep beyond their crops
        previews.release_kept();
        let mut env = env;
        let frame_px = frames.iter().map(|&i| widths[i] * meta.cols).max().unwrap_or(0);
        // PAKON_EXPORT_THREADS still overrides it
        env.export_threads = env.export_threads.or(Some(export_workers(frame_px)));
        let progress = progress_fn(cb);
        for fmt in &formats {
            if fmt != "tiff" && fmt != "jpeg" {
                return Err(format!("unknown format: {fmt}"));
            }
            // one folder per format: TIFF/, JPEG/
            let dir = out_dir.join(if fmt == "tiff" { "TIFF" } else { "JPEG" });
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        // each frame written straight into the export folder as it is rendered, under a temporary name until whole
        let save = |f: &pakon_roll::Exported| -> Result<Vec<String>, String> {
            let src = &files[frames[f.index - 1]];
            let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| format!("frame_{:02}", f.index));
            let mut written = vec![];
            for fmt in &formats {
                let tiff = fmt == "tiff";
                let to = out_dir.join(if tiff { "TIFF" } else { "JPEG" }).join(format!("{stem}.{}", if tiff { "tif" } else { "jpg" }));
                let part = to.with_extension("part");
                let r = if tiff { pakon_image::output::write_tiff16(&part, &f.positive, f.dx) } else { pakon_image::output::write_jpeg(&part, f.rendered, 92, f.dx) };
                if let Err(e) = r.and_then(|_| std::fs::rename(&part, &to).map_err(|e| format!("{}: {e}", to.display()))) {
                    let _ = std::fs::remove_file(&part);
                    return Err(e);
                }
                written.push(to.to_string_lossy().into_owned());
            }
            Ok(written)
        };
        let done = pakon_roll::export_frames_with_reusing(&env, &req, Some(&previews), Some(&progress), save);
        let written: Vec<String> = done?.into_iter().flatten().collect();
        let count = written.len() / formats.len();
        progress("Done", 1.0);
        Ok(json!({"folder": out_dir.to_string_lossy(), "count": count, "files": written}))
    })
}

/// Bytes of memory one export worker takes per pixel of its frame (its copy of the negative, the render's
/// float planes, the 16-bit positive, its 8-bit rendering and the JPEG's buffers): measured ~35 on 19 MP
/// frames from a Sony ARW roll, with room to spare.
const EXPORT_BYTES_PER_PX: f64 = 45.0;

/// Frames exported at once, at most, to keep the app within ~2.5 GB: on a 10-core M-series Mac, 40 frames of
/// 19 MP took 84 s two at a time, 48 s four (2.2 to 2.9 GB), 45 s six (5.5 GB) and 45 s ten (9 to 11 GB).
const EXPORT_WORKERS_MAX: usize = 3;

/// Frames exported at once for frames of `frame_px` pixels: as many as fit in a quarter of the physical memory
/// (several rolls of frames may be open in other apps too), at most [`EXPORT_WORKERS_MAX`] and the cores, at
/// least one. (pakon-roll's own count budgets a Pakon frame, ~6 MP; a camera's is 4 to 8 times that.)
fn export_workers(frame_px: usize) -> usize {
    let cpus = std::thread::available_parallelism().map_or(2, |n| n.get());
    let Some(ram) = pakon_roll::total_ram() else { return 2 };
    let fit = (ram as f64 / 4.0 / (frame_px.max(1) as f64 * EXPORT_BYTES_PER_PX)).floor() as usize;
    fit.min(EXPORT_WORKERS_MAX).min(cpus).max(1)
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

/// Close the roll and free what it holds: its memory, and its files in the work folder (the ribbon, several
/// GB, and the scans' small copies; the session beside the raws stays).
#[no_mangle]
pub extern "C" fn pf_close() {
    let closed = roll().take();
    if let Some(r) = closed {
        let env = r.env.clone();
        drop(r); // its previews map the ribbon
        env.clear_work(true);
    }
}

/// Free a string returned by this library.
///
/// # Safety
/// `s` must be null or a pointer returned by a `pf_*` function here and not yet freed.
#[no_mangle]
pub unsafe extern "C" fn pf_free_string(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: `s` came from `CString::into_raw` here.
        drop(unsafe { CString::from_raw(s) });
    }
}

/// Free a byte buffer returned by [`pf_preview`] or [`pf_scan_preview`].
///
/// # Safety
/// `p` and `len` must match a non-freed buffer returned by this library, or `p` must be null.
#[no_mangle]
pub unsafe extern "C" fn pf_free_bytes(p: *mut u8, len: usize) {
    if !p.is_null() {
        // SAFETY: `p` and `len` came from a boxed slice leaked by `bytes_out`.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, len)) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontier_is_offered_and_selectable() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        pakon_fdia::engine::register(&repo);
        let env = folder_env(&repo, &std::env::temp_dir().join("pakon-invert-test"));
        let list = engines_json(&env);
        let arr = list.as_array().expect("engines array");
        let fdia = arr.iter().find(|e| e["id"] == "fdia").expect("Frontier should be offered");
        assert_eq!(fdia["name"], "Frontier");
        assert_eq!(fdia["external"], true);
        assert_eq!(fdia["adjustable"], true);
        assert!(fdia["controls"].as_array().is_some_and(|c| !c.is_empty()));
        assert_eq!(engine_choice("fdia"), (ColorEngine::default(), Some("fdia".into())));
        assert_eq!(engine_choice("psi24"), (ColorEngine::Psi24, None));
        assert_eq!(engine_choice("unknown"), (ColorEngine::default(), None));
    }
}
