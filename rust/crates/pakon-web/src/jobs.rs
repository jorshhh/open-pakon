//! The image routes: open a raw, prescan (Process), auto-frame, export the
//! frames, save them to the work folder. The pipeline is `pakon-roll`; this
//! is the state around it and the raw's sidecar (`pakon-sidecar`).

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use pakon_image::colour::Adjust;
use pakon_image::film::Film;
use pakon_image::framing::Format;
use pakon_roll::{ColorEngine, ExportRequest, FilmKind, FrameFiles, Orient, Progress};
use serde::Deserialize;
use pakon_sidecar::{self as sidecar, Section};
use serde_json::{json, Value};

use crate::files::reveal_label;
use crate::paths::{expand_user, resolve};
use crate::sse::{self, refuse};
use crate::{error, fields, missing, App};

pub(crate) const FILMS: [&str; 4] = ["c41", "bw", "bwc41", "slide"];
const FRAME_FORMATS: [&str; 3] = ["full", "half", "pano"];

fn film_kind(name: &str) -> FilmKind {
    serde_json::from_value(json!(name)).unwrap_or_default()
}

fn frame_format(name: &str) -> Format {
    serde_json::from_value(json!(name)).unwrap_or_default()
}

/// The film a DX code names, as the page gets it.
pub(crate) fn film_json(film: Option<Film>) -> Value {
    match film {
        Some(f) => json!({"name": f.name, "iso": f.iso, "product": f.product, "generation": f.generation}),
        None => Value::Null,
    }
}

// ── Film type of a raw: the sidecar's `film` ─────────────────────────────────
// Written by the scan and whenever the operator picks another type in
// Process; a code-built scan also records it in the `flat` section. Colour
// negative when neither says.

/// The raw's `section` when it is one of `allowed`.
fn read_choice(raw: &Path, section: Section, allowed: &[&str]) -> Option<String> {
    sidecar::get_str(raw, section).filter(|c| allowed.contains(&c.as_str()))
}

pub(crate) fn raw_film(raw: &Path) -> String {
    if let Some(f) = read_choice(raw, Section::Film, &FILMS) {
        return f;
    }
    match sidecar::get(raw, Section::Flat).as_ref().and_then(|f| f["film"].as_str()) {
        Some(f) if FILMS.contains(&f) => f.to_string(),
        _ => "c41".to_string(),
    }
}

/// Record `value` as the raw's `section`; `what` names it when that fails.
fn save_section(raw: &Path, section: Section, value: Value, what: &str) {
    if let Err(e) = sidecar::set(raw, section, value) {
        println!("{what} not saved: {e}");
    }
}

pub(crate) fn save_film(raw: &Path, film: &str) {
    save_section(raw, Section::Film, json!(film), "film type");
}

// ── Picture format of a raw: the sidecar's `format` ──────────────────────────
// full | half | pano. Written when the operator auto-frames the raw in
// Frames. Full frame when absent.

fn raw_format(raw: &Path) -> String {
    read_choice(raw, Section::Format, &FRAME_FORMATS).unwrap_or_else(|| "full".to_string())
}

fn save_format(raw: &Path, fmt: &str) {
    save_section(raw, Section::Format, json!(fmt), "format");
}

// ── Saved crop positions: the sidecar's `crops` ──────────────────────────────
// Written at export, read back when the same raw is processed again, so the
// operator's boxes come back.

fn load_crops(raw: &Path, rows: usize, moved: Option<&pakon_roll::strips::RowMap>) -> Value {
    saved_crops(raw, rows, moved).unwrap_or(Value::Null)
}

/// The roll's choices for registered colour engines (`engine_roll`: engine id -> the values of its controls,
/// [`pakon_roll::engine::Control`]), kept for the saved boxes: lists of numbers with something set; None
/// when there are none.
fn engine_roll(f: &serde_json::Map<String, Value>) -> Option<Value> {
    let o = f.get("engine_roll")?.as_object()?;
    let kept: serde_json::Map<String, Value> = o
        .iter()
        .filter_map(|(k, v)| {
            let l: Vec<i64> = v.as_array()?.iter().take(pakon_roll::engine::EXTRA).map(|x| x.as_f64().map_or(0, |x| x.round() as i64)).collect();
            l.iter().any(|&x| x != 0).then(|| (k.clone(), json!(l)))
        })
        .collect();
    (!kept.is_empty()).then_some(Value::Object(kept))
}

fn saved_crops(raw: &Path, rows: usize, moved: Option<&pakon_roll::strips::RowMap>) -> Option<Value> {
    let mut s = sidecar::get(raw, Section::Crops)?;
    if s["centres"].as_array().is_none_or(|c| c.is_empty()) {
        return None;
    }
    if let Some(ce) = s.get("color_engine").cloned() {
        let engine: ColorEngine = serde_json::from_value(ce).unwrap_or_default();
        if engine == ColorEngine::Psi3 {
            if let Some(obj) = s.as_object_mut() {
                obj.remove("color_engine");
            }
        } else {
            s["color_engine"] = json!(engine);
        }
    }
    // another decode of the raw (layout override, new ribbon code) can
    // change the ribbon length; the positions would no longer line up,
    // unless the change is a strip leader dropped (moved)
    if s["rows"].as_u64() == Some(rows as u64) {
        return Some(s);
    }
    let m = moved.filter(|m| s["rows"].as_u64() == Some(m.old_rows as u64))?;
    for c in s["centres"].as_array_mut()? {
        *c = json!(m.map(c.as_i64().unwrap_or(0).max(0) as usize));
    }
    s["rows"] = json!(rows);
    Some(s)
}

struct CropSave<'a> {
    rows: usize,
    centres: &'a [i64],
    widths: &'a [usize],
    edits: &'a [Value],
    color_engine: ColorEngine,
    engine: Option<&'a str>,
    by_engine: Option<&'a Value>,
    engine_roll: Option<&'a Value>,
}

/// The boxes and, per box, Adjust's edits (`{}` for none) beside the raw,
/// plus the roll's colour engine and registered-engine choices when non-default.
fn save_crops(raw: &Path, c: &CropSave<'_>) {
    let mut v = json!({"rows": c.rows, "centres": c.centres, "widths": c.widths});
    if let Some(b) = c.by_engine.filter(|b| b.as_object().is_some_and(|o| !o.is_empty())) {
        v["edits_by_engine"] = b.clone();
    }
    if let Some(e) = c.engine {
        v["engine"] = json!(e);
    }
    if let Some(r) = c.engine_roll {
        v["engine_roll"] = r.clone();
    }
    if c.edits.iter().any(|e| e.as_object().is_some_and(|o| !o.is_empty())) {
        v["edits"] = json!(c.edits);
    }
    if c.color_engine != ColorEngine::Psi3 {
        v["color_engine"] = json!(c.color_engine);
    }
    save_section(raw, Section::Crops, v, "crop positions");
}

/// The other engines' colour edits of a request (`edits_by_engine`: engine key -> one edit per box), kept
/// for the saved boxes: lists of `n` objects with something in them; None when there are none.
fn edits_by_engine(f: &serde_json::Map<String, Value>, n: usize) -> Option<Value> {
    let o = f.get("edits_by_engine")?.as_object()?;
    let kept: serde_json::Map<String, Value> = o
        .iter()
        .filter_map(|(k, v)| {
            let l = v.as_array().filter(|l| l.len() == n && l.iter().all(Value::is_object))?;
            l.iter().any(|e| e.as_object().is_some_and(|o| !o.is_empty())).then(|| (k.clone(), Value::Array(l.clone())))
        })
        .collect();
    (!kept.is_empty()).then_some(Value::Object(kept))
}

// ── Jobs ─────────────────────────────────────────────────────────────────────

/// Run `work(progress)` on the blocking pool, one job at a time, streaming
/// its progress; `done(result)` builds the final 'done' event and the
/// usage statistics. Reports `<name>_done` or the failure. A job that set
/// the roll's `processing` flag (`owns_flag`) clears it when it ends.
fn run_job<T, W, D>(app: Arc<App>, name: &'static str, page: &'static str, owns_flag: bool, work: W, done: D) -> Response
where
    T: Send + 'static,
    W: FnOnce(Progress) -> Result<T, String> + Send + 'static,
    D: FnOnce(&App, T) -> (Value, Value) + Send + 'static,
{
    let (tx, resp) = sse::channel();
    tokio::task::spawn_blocking(move || {
        let _one = crate::lock(&app.jobs);
        let t0 = Instant::now();
        let ptx = tx.clone();
        let progress = move |step: &str, pct: f64| {
            let _ = ptx.send(json!({"type": "progress", "step": step, "pct": pct}));
        };
        let result = catch_unwind(AssertUnwindSafe(|| work(&progress))).unwrap_or_else(|_| Err("internal error, see the app's log".to_string()));
        match result {
            Ok(value) => {
                let (event, stats) = done(&app, value);
                if owns_flag {
                    app.roll().processing = false;
                }
                let _ = tx.send(event);
                let mut props = stats.as_object().cloned().unwrap_or_default();
                props.insert("seconds".into(), json!(t0.elapsed().as_secs_f64().round() as u64));
                app.telemetry.event(&format!("{name}_done"), page, Value::Object(props));
            }
            Err(e) => {
                if owns_flag {
                    app.roll().processing = false;
                }
                app.telemetry.error("Error", &format!("{name}: {e}"), "", page);
                let _ = tx.send(json!({"type": "error", "message": e}));
            }
        }
    });
    resp
}

/// A roll of a Pakon's planar raws (the Pakon software's saves of single frames): its folder, which stands
/// for the roll where a scan's .raw does (its sidecar `<folder>.json` beside it).
pub(crate) fn is_planar_roll(raw: &Path) -> bool {
    raw.is_dir()
}

/// Make a .raw on the host the file Process decodes (in place, no copy), or a folder of a Pakon's planar
/// raws the roll (every planar raw in it, one frame each; nothing else in it).
pub async fn api_open(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let f = fields(&body);
    let Some(path) = f.get("path").and_then(Value::as_str).map(str::to_string) else { return missing("path") };
    let root = app.paths.root.clone();
    let checked = tokio::task::spawn_blocking(move || {
        let raw = expand_user(&path);
        if raw.is_dir() {
            if pakon_folder::planar_files(&raw).is_empty() {
                return Err(format!("no planar RAWs in {}", raw.display()));
            }
        } else {
            let is_raw = raw.extension().is_some_and(|e| e.eq_ignore_ascii_case("raw"));
            if !is_raw || !raw.is_file() {
                return Err(format!("not a .raw file: {}", raw.display()));
            }
            if pakon_folder::is_planar(&raw) {
                return Err("That is a planar RAW: open its folder with Open planar RAWs".into());
            }
        }
        let raw = resolve(&raw);
        // an older build left one file per kind of metadata beside the raw
        match sidecar::consolidate(&raw) {
            Ok(0) => {}
            Ok(n) => println!("{n} metadata files folded into {}", sidecar::path(&raw).display()),
            Err(e) => println!("metadata files not folded: {e}"),
        }
        let film = raw_film(&raw);
        let format = raw_format(&raw);
        let planar = is_planar_roll(&raw);
        let dx = film_json(pakon_roll::dx_for_raw(&root, &raw));
        Ok((raw, film, format, planar, dx))
    })
    .await;
    let (raw, film, format, planar, dx) = match checked {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return error(StatusCode::BAD_REQUEST, e),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "open failed"),
    };
    app.preview_cache_clear();
    let mut roll = app.roll();
    roll.scan_path = Some(raw.clone());
    roll.forget_outputs();
    drop(roll);
    Json(json!({
        "path": raw.to_string_lossy(),
        "film": film,
        "format": format,
        // a folder of planar raws: the page asks for the film before processing
        "planar": planar,
        "dx": dx,
    }))
    .into_response()
}

/// Prescan: cache the ribbon and render the preview strip. `film`
/// (c41 | bw | bwc41 | slide) defaults to the one recorded for the raw. No
/// boxes are placed: Frames restores the saved ones, and /api/autoframe
/// places new ones when the operator asks.
pub async fn api_process(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let f = fields(&body);
    let raw = {
        let mut roll = app.roll();
        if roll.processing {
            return refuse("Already processing");
        }
        let Some(raw) = roll.scan_path.clone().filter(|p| p.exists()) else {
            return refuse("No raw file — run a scan or open a .raw file");
        };
        roll.forget_outputs();
        roll.processing = true;
        raw
    };
    app.preview_cache_clear();
    let film = match f.get("film").and_then(Value::as_str) {
        None => raw_film(&raw),
        Some(f) if !FILMS.contains(&f) => "c41".to_string(),
        Some(f) => {
            save_film(&raw, f);
            f.to_string()
        }
    };
    let env = app.env_for(Some(&raw));
    if is_planar_roll(&raw) {
        let (job_raw, job_film) = (raw.clone(), film.clone());
        return run_job(
            app,
            "process",
            "process",
            true,
            move |progress| pakon_folder::planar_roll(&env, &job_raw, film_kind(&job_film), Some(progress)),
            move |app, (meta, widths)| {
                let all = serde_json::to_value(&meta).unwrap_or_default();
                // each raw is a frame: its box, unless boxes were saved at an earlier export
                let saved = saved_crops(&raw, meta.rows, None).unwrap_or_else(|| json!({"centres": meta.centres, "widths": widths}));
                let mut event = json!({"type": "done", "saved": saved, "planar": true});
                for key in ["rows", "cols", "pitch", "frame_w", "box_w", "preview_w", "preview_h", "scale", "film", "format", "ice", "strips", "dx_order", "adjustable", "engines", "first_frame"] {
                    event[key] = all[key].clone();
                }
                app.roll().prescan = Some(meta);
                (event, json!({"film": film, "planar": true}))
            },
        );
    }
    let fmt = raw_format(&raw);
    let (job_raw, job_film) = (raw.clone(), film.clone());
    run_job(
        app,
        "process",
        "process",
        true,
        move |progress| pakon_roll::prescan(&env, &job_raw, film_kind(&job_film), frame_format(&fmt), Some(progress)),
        move |app, meta| {
            // hand the browser everything it needs to place crops (no ribbon path)
            let all = serde_json::to_value(&meta).unwrap_or_default();
            let mut event = json!({"type": "done", "saved": load_crops(&raw, meta.rows, meta.moved.as_ref())});
            for key in ["rows", "cols", "pitch", "frame_w", "box_w", "preview_w", "preview_h", "scale", "film", "format", "ice", "strips", "dx_order", "adjustable", "engines", "first_frame"] {
                event[key] = all[key].clone();
            }
            app.roll().prescan = Some(meta);
            (event, json!({"film": film}))
        },
    )
}

/// Place a box on every picture with the OEM framing in `format`
/// (full | half | pano), and remember the format for the raw. The boxes
/// replace nothing on disk: the sidecar's crops are written only at export.
pub async fn api_autoframe(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let f = fields(&body);
    let format = f.get("format").and_then(Value::as_str).unwrap_or("full").to_string();
    let (ribbon, film, raw, strips) = {
        let roll = app.roll();
        let Some(meta) = &roll.prescan else {
            return error(StatusCode::BAD_REQUEST, "Process a roll first");
        };
        if !FRAME_FORMATS.contains(&format.as_str()) {
            return error(StatusCode::BAD_REQUEST, format!("unknown format: {format}"));
        }
        if roll.processing {
            return error(StatusCode::CONFLICT, "Already processing");
        }
        // a planar roll's frames are its files, already in place: nothing to find between them
        if roll.scan_path.as_deref().is_some_and(is_planar_roll) {
            return Json(json!({"centres": meta.centres, "frame_w": meta.frame_w, "pitch": meta.pitch, "format": meta.format})).into_response();
        }
        (PathBuf::from(&meta.ribbon), meta.film, roll.scan_path.clone(), meta.strips.clone())
    };
    let (me, fmt) = (app.clone(), frame_format(&format));
    let found = tokio::task::spawn_blocking(move || {
        let _one = crate::lock(&me.jobs);
        pakon_roll::autoframe(&ribbon, film, fmt, &strips)
    })
    .await;
    let found = match found {
        Ok(Ok(found)) => found,
        Ok(Err(e)) => return error(StatusCode::INTERNAL_SERVER_ERROR, e),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "internal error, see the app's log"),
    };
    // the scene balance weighs exported frames against these (export_frames)
    if let Some(meta) = &mut app.roll().prescan {
        meta.centres = found.centres.clone();
        meta.frame_w = found.frame_w;
        meta.pitch = found.pitch;
        meta.format = found.format;
    }
    if let Some(raw) = raw {
        save_format(&raw, &format);
    }
    app.telemetry.event("autoframe", "frames", json!({"format": format, "frames": found.centres.len()}));
    Json(found).into_response()
}

async fn jpeg_response(path: PathBuf, immutable: bool) -> Option<Response> {
    let bytes = tokio::task::spawn_blocking(move || std::fs::read(&path).ok()).await.ok().flatten()?;
    if immutable {
        Some(([(CONTENT_TYPE, "image/jpeg"), (axum::http::header::CACHE_CONTROL, "private, max-age=86400, immutable")], bytes).into_response())
    } else {
        Some(([(CONTENT_TYPE, "image/jpeg")], bytes).into_response())
    }
}

pub async fn api_preview(State(app): State<Arc<App>>, Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    let path = app.env().preview_path();
    let immutable = q.get("t").is_some_and(|v| !v.is_empty());
    jpeg_response(path, immutable).await.unwrap_or_else(|| error(StatusCode::NOT_FOUND, "no preview"))
}

/// A small part of the open roll at full resolution, for the corner loupe:
/// `row`, `column`, `rows`, `columns` in scan pixels.
pub async fn api_loupe(State(app): State<Arc<App>>, Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    let number = |name: &str| q.get(name).and_then(|v| v.parse::<usize>().ok()).filter(|v| *v < 1 << 32);
    let (Some(row), Some(column), Some(rows), Some(columns)) = (number("row"), number("column"), number("rows"), number("columns")) else {
        return missing("row, column, rows, columns");
    };
    let (meta, raw) = {
        let roll = app.roll();
        match roll.processed() {
            Ok(meta) => (meta, roll.scan_path.clone()),
            Err(why) => return error(StatusCode::CONFLICT, why),
        }
    };
    let env = app.env_for(raw.as_deref());
    match tokio::task::spawn_blocking(move || pakon_roll::loupe(&env, &meta, row..row + rows, column..column + columns)).await {
        Ok(Ok(bytes)) => ([(CONTENT_TYPE, "image/jpeg"), (axum::http::header::CACHE_CONTROL, "private, max-age=3600")], bytes).into_response(),
        Ok(Err(why)) => error(StatusCode::BAD_REQUEST, why),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "internal error, see the app's log"),
    }
}

/// The colour engines, the default first, for `?film=` (default c41):
/// each one's id (what `color_engine` takes), name, one line about it, and
/// whether the adjustments render with it here (the scanner's archive or a
/// raw's). None for slide film, which has its own path.
pub async fn api_engines(State(app): State<Arc<App>>, Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    let film = q.get("film").map_or("c41", String::as_str).to_string();
    if !FILMS.contains(&film.as_str()) {
        return error(StatusCode::BAD_REQUEST, format!("unknown film: {film}"));
    }
    let me = app.clone();
    let raw = app.roll().scan_path.clone();
    match tokio::task::spawn_blocking(move || pakon_roll::engines(&me.env_for(raw.as_deref()), film_kind(&film))).await {
        Ok(list) => Json(list).into_response(),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "engines check failed"),
    }
}

/// One box's edits from the page: colour, brightness, contrast and
/// saturation in TLX units (`adjust_from_json`) and the turn and flips. Numbers may come as
/// strings (a preview's query).
pub(crate) fn frame_edit(v: &Value) -> (Option<Adjust>, Orient) {
    (pakon_roll::adjust_from_json(v), Orient::from_json(v))
}

use pakon_roll::{sharpen_amount, with_sharpen};

/// The boxes of a request body: centres and widths (full rows).
fn boxes(f: &serde_json::Map<String, Value>) -> Option<(Vec<i64>, Option<Vec<usize>>)> {
    let centres = f.get("centres").and_then(Value::as_array)?;
    let centres: Vec<i64> = centres.iter().filter_map(|c| c.as_i64().or_else(|| c.as_f64().map(|v| v as i64))).collect();
    let widths = f.get("widths").and_then(Value::as_array).map(|w| w.iter().filter_map(|v| v.as_u64().map(|v| v as usize)).collect());
    Some((centres, widths))
}

#[derive(Deserialize, Default)]
struct ColorEngineField {
    #[serde(default)]
    color_engine: ColorEngine,
}

fn color_engine_from(body: &Bytes, film: FilmKind) -> ColorEngine {
    if film == FilmKind::Slide {
        return ColorEngine::Psi3;
    }
    serde_json::from_slice::<ColorEngineField>(body).map(|b| b.color_engine).unwrap_or_default()
}

/// The export (or preview) of `centres` on the processed roll.
fn export_request(
    app: &App,
    meta: &pakon_roll::Meta,
    raw: Option<&Path>,
    centres: Vec<i64>,
    widths: Option<Vec<usize>>,
    ice: bool,
    color_engine: ColorEngine,
) -> ExportRequest {
    ExportRequest {
        // a planar roll's frames are laid as a scan's (pakon_folder::planar_roll)
        dx_film: raw.and_then(|r| pakon_roll::dx_for_raw(&app.paths.root, r)),
        ice,
        ..ExportRequest::from_meta(meta, centres, widths, color_engine)
    }
}

/// The request's registered colour engine (`engine`: an id; absent or empty
/// for the built-in engines), or why it cannot run.
fn engine_field(f: &serde_json::Map<String, Value>) -> Result<Option<String>, Box<Response>> {
    match f.get("engine").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(id) if pakon_roll::engine::get(id).is_some_and(|e| e.available()) => Ok(Some(id.to_string())),
        Some(id) => Err(Box::new(refuse(&format!("Colour engine {id:?} is not available here")))),
    }
}

/// Adjust: render the boxes small (and work out the roll's scene balance)
/// so each frame's preview comes back at once.
pub async fn api_adjust_open(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let f = fields(&body);
    let Some((centres, widths)) = boxes(&f) else { return missing("centres") };
    let color_engine_of = |film| color_engine_from(&body, film);
    let engine = match engine_field(&f) {
        Ok(e) => e,
        Err(r) => return *r,
    };
    let key = json!([centres, widths, f.get("color_engine"), engine]).to_string();
    let (meta, raw, kept) = {
        let mut roll = app.roll();
        let meta = match roll.processed() {
            Ok(m) => m,
            Err(why) => return refuse(why),
        };
        roll.previews = None;
        roll.previews_id = 0;
        let kept = roll.previews_kept.iter().find(|(k, _, _)| *k == key).map(|(_, id, p)| (*id, p.clone()));
        (meta, roll.scan_path.clone(), kept)
    };
    let color_engine = color_engine_of(meta.film);
    let cached = kept.is_some();
    let work_inputs = if kept.is_none() {
        let mut req = export_request(&app, &meta, raw.as_deref(), centres, widths, false, color_engine);
        req.engine = engine.clone();
        Some((req, app.env_for(raw.as_deref()), app.alloc_preview_id()))
    } else {
        None
    };
    // Not the roll's `processing` flag: previews must not refuse a scan's
    // processing or an auto-frame. The job lock still runs jobs one at a
    // time, so a roll processed meanwhile waits for these; processing
    // clears the prescan as it is asked for, and previews finished after
    // that are of the old roll and dropped.
    run_job(
        app,
        "adjust",
        "adjust",
        false,
        move |progress| match (kept, work_inputs) {
            (Some(pair), _) => Ok(pair),
            (None, Some((req, env, id))) => pakon_roll::previewer(&env, &req, Some(progress)).map(|p| (id, Arc::new(p))),
            _ => unreachable!(),
        },
        move |app, (id, p)| {
            let n = p.len();
            let mut roll = app.roll();
            if roll.prescan.is_some() {
                // newest first; the others give back what they keep beyond their crops
                roll.previews_kept.retain(|(k, _, _)| *k != key);
                for (_, _, old) in &roll.previews_kept {
                    old.release_kept();
                }
                roll.previews_kept.insert(0, (key, id, p.clone()));
                roll.previews_kept.truncate(if app.low_memory() { 1 } else { crate::PREVIEWS_KEPT });
                roll.previews = Some(p);
                roll.previews_id = id;
            }
            (json!({"type": "done", "frames": n, "cached": cached}), json!({"frames": n, "film": meta.film, "color_engine": color_engine, "engine": engine, "cached": cached}))
        },
    )
}

/// Frame `n` (1-based) of the open previews with the edits in the query
/// (`frame_edit`'s keys) and the roll's `sharpen`, its long side at `px`
/// or under, as a JPEG.
pub async fn api_adjust_preview(State(app): State<Arc<App>>, UrlPath(n): UrlPath<usize>, Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    let (p, pid) = {
        let roll = app.roll();
        let Some(p) = roll.previews.clone() else { return error(StatusCode::NOT_FOUND, "Open Adjust first") };
        (p, roll.previews_id)
    };
    if n == 0 || n > p.len() {
        return error(StatusCode::NOT_FOUND, "not found");
    }
    let (adj, orient) = frame_edit(&json!(q));
    let adj = with_sharpen(adj, sharpen_amount(q.get("sharpen").map(String::as_str)));
    // the long side wanted, within reason
    let px = q.get("px").and_then(|v| v.parse::<usize>().ok()).unwrap_or(pakon_roll::PREVIEW_PX).clamp(200, 4000);
    let key = (pid, n, adj, (orient.rotate, orient.flip_h, orient.flip_v), px);
    if let Some(bytes) = app.preview_cache_get(&key) {
        return ([(CONTENT_TYPE, "image/jpeg"), (axum::http::header::CACHE_CONTROL, "private, max-age=86400, immutable")], bytes).into_response();
    }
    let low_memory = app.low_memory();
    let sem = if low_memory { app.preview_sem_low.clone() } else { app.preview_sem.clone() };
    let Ok(_permit) = sem.acquire_owned().await else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "preview queue closed");
    };
    if let Some(bytes) = app.preview_cache_get(&key) {
        return ([(CONTENT_TYPE, "image/jpeg"), (axum::http::header::CACHE_CONTROL, "private, max-age=86400, immutable")], bytes).into_response();
    }
    match tokio::task::spawn_blocking(move || p.jpeg(n - 1, adj.as_ref(), orient, px)).await {
        // the query names the picture fully (the page's `t` names the preview set), so the browser may keep it
        Ok(Ok(bytes)) => {
            let bytes = Bytes::from(bytes);
            app.preview_cache_insert(key, bytes.clone(), low_memory);
            ([(CONTENT_TYPE, "image/jpeg"), (axum::http::header::CACHE_CONTROL, "private, max-age=86400, immutable")], bytes).into_response()
        }
        Ok(Err(e)) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "internal error, see the app's log"),
    }
}

/// Stage 2: export the operator-confirmed crops at full resolution, each
/// with its edits from Adjust (`edits`, one object per box) and the roll's
/// `sharpen`.
pub async fn api_export_frames(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let f = fields(&body);
    let Some((centres, widths)) = boxes(&f) else { return missing("centres") };
    let ice = f.get("ice").and_then(Value::as_bool).unwrap_or(false);
    let sharpen = sharpen_amount(f.get("sharpen").and_then(Value::as_str));
    let edits: Vec<Value> = f.get("edits").and_then(Value::as_array).cloned().unwrap_or_default();
    let edits: Vec<Value> = (0..centres.len()).map(|i| edits.get(i).cloned().unwrap_or_else(|| json!({}))).collect();
    let by_engine = edits_by_engine(&f, centres.len());
    let engine = match engine_field(&f) {
        Ok(e) => e,
        Err(r) => return *r,
    };

    let engine_roll = engine_roll(&f);
    let (meta, raw, reuse) = {
        let mut roll = app.roll();
        let meta = match roll.processed() {
            Ok(m) => m,
            Err(why) => return refuse(why),
        };
        roll.frames.clear();
        roll.processing = true;
        // the export sizes its workers by memory: give back what the Adjust previews keep beyond their crops
        if let Some(p) = &roll.previews {
            p.release_kept();
        }
        (meta, roll.scan_path.clone(), roll.previews.clone())
    };
    let color_engine = color_engine_from(&body, meta.film);
    let ice = ice && meta.ice;
    let mut req = export_request(&app, &meta, raw.as_deref(), centres.clone(), widths.clone(), ice, color_engine);
    req.engine = engine.clone();
    let (adjustments, orient): (Vec<Option<Adjust>>, Vec<Orient>) = edits.iter().map(frame_edit).unzip();
    let adjustments: Vec<Option<Adjust>> = adjustments
        .into_iter()
        .map(|a| if engine.is_some() { a } else { a.and_then(Adjust::built_in) })
        .collect();
    let edited = adjustments.iter().filter(|a| a.is_some()).count();
    let adjustments: Vec<Option<Adjust>> = adjustments.into_iter().map(|a| with_sharpen(a, sharpen)).collect();
    let turned = orient.iter().filter(|o| **o != Orient::default()).count();
    req.adjustments = adjustments.iter().any(Option::is_some).then_some(adjustments);
    req.orient = (turned > 0).then_some(orient);
    let env = app.env_for(raw.as_deref());
    run_job(
        app,
        "export",
        "frames",
        true,
        move |progress| pakon_roll::export_frames_reusing(&env, &req, reuse.as_deref(), Some(progress)),
        move |app, frames: Vec<FrameFiles>| {
            let n = frames.len();
            app.roll().frames = frames;
            if let Some(raw) = &raw {
                let widths = widths.unwrap_or_else(|| vec![meta.frame_w; centres.len()]);
                save_crops(
                    raw,
                    &CropSave {
                        rows: meta.rows,
                        centres: &centres,
                        widths: &widths,
                        edits: &edits,
                        color_engine,
                        engine: engine.as_deref(),
                        by_engine: by_engine.as_ref(),
                        engine_roll: engine_roll.as_ref(),
                    },
                );
            }
            (json!({"type": "done", "count": n}), json!({"frames": n, "film": meta.film, "color_engine": color_engine, "engine": engine, "ice": ice, "sharpen": sharpen, "adjusted": edited, "turned": turned}))
        },
    )
}

pub async fn api_frames(State(app): State<Arc<App>>) -> Response {
    let (scan_path, frames) = {
        let roll = app.roll();
        (roll.scan_path.clone(), roll.frames.iter().map(|f| json!({"index": f.index})).collect::<Vec<_>>())
    };
    let settings = app.settings.clone();
    let Ok((folder, details)) = tokio::task::spawn_blocking(move || {
        let folder = scan_path.as_ref().map(|raw| settings.export_dir(raw).to_string_lossy().into_owned());
        let details = scan_path.as_ref().and_then(|raw| details_for_page(raw));
        (folder, details)
    })
    .await
    else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "frames check failed");
    };
    Json(json!({
        "folder": folder,
        "reveal": reveal_label(), // /api/reveal works
        "frames": frames,
        "details": details,
    }))
    .into_response()
}

// Export's dates are kept by where each picture sits on the film (its box's
// centre row), not by frame number, so adding or removing boxes elsewhere
// leaves them on their pictures: `"dates": [{"at": <row>, "date": "YYYY-MM-DD"}]`.

/// The boxes of the last export (centre, width), frame n at n - 1.
fn export_boxes(raw: &Path) -> Vec<(i64, i64)> {
    let c = sidecar::get(raw, Section::Crops).unwrap_or(Value::Null);
    let num = |v: &Value| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64));
    let centres: Vec<i64> = c["centres"].as_array().map(|a| a.iter().filter_map(num).collect()).unwrap_or_default();
    let widths: Vec<i64> = c["widths"].as_array().map(|a| a.iter().filter_map(num).collect()).unwrap_or_default();
    centres.iter().enumerate().map(|(i, &ctr)| (ctr, widths.get(i).copied().unwrap_or(0))).collect()
}

/// The stored dates as (row, date).
fn placed_dates(details: &Value) -> Vec<(i64, String)> {
    details["dates"]
        .as_array()
        .map(|a| a.iter().filter_map(|d| Some((d["at"].as_i64()?, d["date"].as_str()?.to_string()))).collect())
        .unwrap_or_default()
}

/// The frame (1-based) whose box holds `at`, the nearest centre if several.
fn frame_at(boxes: &[(i64, i64)], at: i64) -> Option<usize> {
    boxes
        .iter()
        .enumerate()
        .filter(|(_, &(c, w))| (at - c).abs() <= (w / 2).max(1))
        .min_by_key(|(_, &(c, _))| (at - c).abs())
        .map(|(i, _)| i + 1)
}

/// The stored details as the page takes them: dates by frame number.
fn details_for_page(raw: &Path) -> Option<Value> {
    let mut d = sidecar::get(raw, Section::Details)?;
    let boxes = export_boxes(raw);
    let by_frame: serde_json::Map<String, Value> =
        placed_dates(&d).into_iter().filter_map(|(at, date)| Some((frame_at(&boxes, at)?.to_string(), Value::from(date)))).collect();
    d["dates"] = Value::Object(by_frame);
    Some(d)
}

/// Keep Export's film, notes and dates in the roll's sidecar.
pub async fn api_details(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let f = fields(&body);
    let Some(raw) = app.roll().scan_path.clone() else { return error(StatusCode::CONFLICT, "No roll open") };
    let saved = tokio::task::spawn_blocking(move || {
        let text = text_of;
        let boxes = export_boxes(&raw);
        // this export's frames, by where they sit
        let mut dates: Vec<(i64, String)> = f
            .get("dates")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| Some((boxes.get(k.parse::<usize>().ok()?.checked_sub(1)?)?.0, text(Some(v))?)))
                    .collect()
            })
            .unwrap_or_default();
        // and the dates of pictures no box covers now (a box taken away for a while)
        let old = sidecar::get(&raw, Section::Details).unwrap_or(Value::Null);
        dates.extend(placed_dates(&old).into_iter().filter(|(at, _)| frame_at(&boxes, *at).is_none()));
        dates.sort();
        let mut out = json!({"dates": dates.into_iter().map(|(at, date)| json!({"at": at, "date": date})).collect::<Vec<_>>()});
        for key in ["film", "notes"] {
            if let Some(v) = text(f.get(key)) {
                out[key] = Value::from(v);
            }
        }
        // the roll's one date, and whether dates are set per frame instead
        if let Some(date) = text(f.get("date")) {
            out["date"] = Value::from(date);
        }
        if f.get("per_frame").and_then(Value::as_bool) == Some(true) {
            out["per_frame"] = Value::from(true);
        }
        sidecar::set(&raw, Section::Details, out)
    })
    .await;
    match saved {
        Ok(Ok(())) => Json(json!({"ok": true})).into_response(),
        Ok(Err(e)) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "details save failed"),
    }
}

pub async fn api_thumb(State(app): State<Arc<App>>, UrlPath(n): UrlPath<usize>, Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    let thumb = app.roll().frames.iter().find(|f| f.index == n).map(|f| f.thumb.clone());
    let immutable = q.get("t").is_some_and(|v| !v.is_empty());
    match thumb {
        Some(p) => jpeg_response(p, immutable).await.unwrap_or_else(|| error(StatusCode::NOT_FOUND, "not found")),
        None => error(StatusCode::NOT_FOUND, "not found"),
    }
}

// ── Save ─────────────────────────────────────────────────────────────────────
// Saved exports: <export dir>/<subfolder>/frame_NN.<ext> (orders.rs
// export_dir), from the rendered files in the work folder.

/// fmt -> (subfolder, file extension, what the page calls them).
fn save_format_of(fmt: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match fmt {
        "jpeg" => Some(("jpeg", "jpg", "JPEGs")),        // rendered positive
        "tiff" => Some(("tiff", "tif", "TIFFs")),        // 16-bit positive
        "raw" => Some(("raw", "tif", "raw negatives")),  // 16-bit, uninverted
        "planar" => Some(("planar", "raw", "Pakon raws")), // the raw negatives as the Pakon software saves them
        _ => None,
    }
}

/// `v` as trimmed text, None when missing or blank.
fn text_of(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// The roll-level photo details (parsed once; per-frame `date` is overlaid for each frame).
fn base_photo_info(v: &Value) -> pakon_image::meta::PhotoInfo {
    let s = |x: &Value| text_of(Some(x));
    let camera = s(&v["camera"]);
    pakon_image::meta::PhotoInfo {
        date: None,
        make: camera.as_deref().and_then(|c| c.split_whitespace().next()).map(str::to_string),
        model: camera,
        film: s(&v["film"]),
        lens: s(&v["lens"]),
        notes: s(&v["notes"]),
    }
}

fn save_frames(env: &pakon_roll::Env, out: &Path, frames: &[FrameFiles], fmt: &str, info: &Value, progress: Progress) -> Result<Value, String> {
    let io = |e: std::io::Error| e.to_string();
    if fmt == "contact" {
        progress("Making the contact sheet", 0.1);
        let sheet = pakon_roll::contact_sheet(env, frames)?.ok_or("no rendered frames")?;
        std::fs::create_dir_all(out).map_err(io)?;
        let path = out.join("contact_sheet.jpg");
        let part = out.join("contact_sheet.jpg.part");
        if let Err(e) = std::fs::copy(&sheet, &part).and_then(|_| std::fs::rename(&part, &path)) {
            let _ = std::fs::remove_file(&part);
            return Err(e.to_string());
        }
        progress("Saved", 1.0);
        return Ok(json!({"folder": out.to_string_lossy(), "file": path.to_string_lossy(), "count": 1, "what": "contact sheet"}));
    }
    let (sub, ext, what) = save_format_of(fmt).ok_or_else(|| format!("unknown format: {fmt}"))?;
    let folder = out.join(sub);
    std::fs::create_dir_all(&folder).map_err(io)?;
    let n = frames.len();
    let base_info = base_photo_info(info);
    let dates_map = info.get("dates").and_then(Value::as_object);
    let workers = if env.low_memory {
        1
    } else {
        std::thread::available_parallelism().map_or(2, |c| c.get()).min(4).min(n.max(1))
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::atomic::AtomicUsize::new(0);
    let failed = std::sync::atomic::AtomicBool::new(false);
    let first_err: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    let written: std::sync::Mutex<std::collections::HashSet<String>> = std::sync::Mutex::new(std::collections::HashSet::with_capacity(n));

    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                if failed.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= n {
                    break;
                }
                let f = &frames[i];
                let name = format!("frame_{:02}.{ext}", f.index);
                let to = folder.join(&name);
                let part = folder.join(format!("{name}.part"));
                let res: Result<(), String> = if fmt == "planar" {
                    pakon_image::output::read_tiff16_rgb(&f.raw_tiff)
                        .and_then(|negative| pakon_image::output::write_planar_raw(&part, negative.view()))
                } else {
                    let from = match fmt {
                        "jpeg" => &f.jpg,
                        "tiff" => &f.tiff,
                        _ => &f.raw_tiff,
                    };
                    let date = dates_map.and_then(|m| text_of(m.get(&f.index.to_string())));
                    let pi = pakon_image::meta::PhotoInfo { date, ..base_info.clone() };
                    if pi.is_empty() || !matches!(fmt, "jpeg" | "tiff") {
                        std::fs::copy(from, &part).map(|_| ()).map_err(io)
                    } else {
                        pakon_image::meta::copy_with_info(from, &part, &pi)
                    }
                };
                if let Err(e) = res.and_then(|()| std::fs::rename(&part, &to).map_err(io)) {
                    let _ = std::fs::remove_file(&part);
                    failed.store(true, std::sync::atomic::Ordering::Relaxed);
                    let mut err_slot = crate::lock(&first_err);
                    if err_slot.is_none() {
                        *err_slot = Some(e);
                    }
                    break;
                }
                crate::lock(&written).insert(name);
                let d = done.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                progress(&format!("Saving frame {d}/{n}"), d as f64 / n.max(1) as f64);
            });
        }
    });
    if let Some(e) = first_err.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Err(e);
    }
    let written = written.into_inner().unwrap_or_else(|e| e.into_inner());
    // Remove leftover files from an earlier save that had more frames, only after all new frames succeed.
    let suffix = format!(".{ext}");
    for old in std::fs::read_dir(&folder).map_err(io)?.flatten() {
        let name = old.file_name().to_string_lossy().into_owned();
        if name.starts_with("frame_") && name.ends_with(&suffix) && !written.contains(&name) {
            let _ = std::fs::remove_file(old.path());
        }
    }
    progress("Saved", 1.0);
    Ok(json!({"folder": folder.to_string_lossy(), "count": n, "what": what}))
}

/// Save the exported frames of the current roll into the work folder.
pub async fn api_save(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let f = fields(&body);
    let Some(fmt) = f.get("fmt").and_then(Value::as_str).map(str::to_string) else { return missing("fmt") };
    let (frames, raw) = {
        let mut roll = app.roll();
        if fmt != "contact" && save_format_of(&fmt).is_none() {
            return refuse(&format!("unknown format: {fmt}"));
        }
        let Some(raw) = roll.scan_path.clone().filter(|_| !roll.frames.is_empty()) else {
            return refuse("Export the frames first");
        };
        if roll.processing {
            return refuse("Already processing");
        }
        roll.processing = true;
        (roll.frames.clone(), raw)
    };
    let (env, out) = (app.env_for(Some(&raw)), app.settings.export_dir(&raw));
    let job_fmt = fmt.clone();
    let info = f.get("info").cloned().unwrap_or(Value::Null);
    run_job(
        app,
        "save",
        "export",
        true,
        move |progress| save_frames(&env, &out, &frames, &job_fmt, &info, progress),
        move |_, result: Value| {
            let stats = json!({"format": fmt, "frames": result["count"]});
            let mut event = result;
            event["type"] = json!("done");
            (event, stats)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pakon-web-jobs-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_film_of_a_raw() {
        let d = temp("film");
        let raw = d.join("scan.raw");
        assert_eq!(raw_film(&raw), "c41");
        sidecar::set(&raw, Section::Flat, json!({"film": "slide"})).unwrap();
        assert_eq!(raw_film(&raw), "slide");
        save_film(&raw, "bw");
        assert_eq!(sidecar::get(&raw, Section::Film), Some(json!("bw")));
        assert_eq!(raw_film(&raw), "bw");
        sidecar::set(&raw, Section::Film, json!("kodachrome")).unwrap();
        assert_eq!(raw_film(&raw), "slide", "an unknown type falls back to the flat file");
        assert_eq!(film_kind("bwc41"), FilmKind::Bwc41);
        assert_eq!(film_kind("nope"), FilmKind::C41);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_format_and_crops_of_a_raw() {
        let d = temp("crops");
        let raw = d.join("scan.raw");
        assert_eq!(raw_format(&raw), "full");
        save_format(&raw, "pano");
        assert_eq!(raw_format(&raw), "pano");
        assert_eq!(frame_format("half"), Format::Half);
        assert_eq!(load_crops(&raw, 100, None), Value::Null);
        save_crops(&raw, &CropSave { rows: 100, centres: &[10, 60], widths: &[40, 40], edits: &[json!({}), json!({})], color_engine: ColorEngine::Psi3, engine: None, by_engine: None, engine_roll: None });
        assert_eq!(load_crops(&raw, 100, None), json!({"rows": 100, "centres": [10, 60], "widths": [40, 40]}));
        assert_eq!(load_crops(&raw, 101, None), Value::Null, "another ribbon length");
        save_crops(&raw, &CropSave { rows: 100, centres: &[], widths: &[], edits: &[], color_engine: ColorEngine::Psi3, engine: None, by_engine: None, engine_roll: None });
        assert_eq!(load_crops(&raw, 100, None), Value::Null, "no boxes");
        // saved before the strip leader was dropped: moved with the pictures
        use pakon_roll::strips::{plan, Fed};
        let moved = plan(&[Fed { rows: 0..300, film: Some(250), dx: vec![] }, Fed { rows: 300..400, film: None, dx: vec![] }], 400).unwrap().moved;
        save_crops(&raw, &CropSave { rows: 400, centres: &[260, 350], widths: &[40, 40], edits: &[json!({}), json!({})], color_engine: ColorEngine::Psi3, engine: None, by_engine: None, engine_roll: None });
        assert_eq!(load_crops(&raw, 350, moved.as_ref()), json!({"rows": 350, "centres": [210, 300], "widths": [40, 40]}));
        assert_eq!(load_crops(&raw, 350, None), Value::Null, "not moved: another ribbon");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn dates_follow_their_pictures() {
        let boxes = [(1000, 400), (2000, 400), (3000, 400)];
        assert_eq!(frame_at(&boxes, 2050), Some(2));
        assert_eq!(frame_at(&boxes, 1500), None);
        // a box added before them: the same pictures, new numbers
        let moved = [(500, 400), (1010, 400), (2000, 400), (3000, 400)];
        assert_eq!(frame_at(&moved, 1000), Some(2));
        assert_eq!(frame_at(&moved, 3000), Some(4));
    }

    #[test]
    fn edits_from_the_page() {
        let (adj, orient) = frame_edit(&json!({"red": 50, "brightness": "-25", "rotate": 270, "flip_h": true}));
        let adj = adj.unwrap();
        assert_eq!((adj.red, adj.brightness, adj.green), (50, -25, 0));
        assert_eq!(orient, Orient { rotate: 270, flip_h: true, flip_v: false });
        // a preview's query: everything a string
        let (adj, orient) = frame_edit(&json!({"rotate": "-90", "flip_v": "1", "saturation": "9"}));
        assert_eq!(adj.unwrap().saturation, 5);
        assert_eq!(orient, Orient { rotate: 270, flip_h: false, flip_v: true });
        assert_eq!(frame_edit(&json!({})), (None, Orient::default()));
    }

    #[test]
    fn the_roll_sharpening_goes_on_every_frame() {
        assert_eq!(sharpen_amount(Some("medium")), 133);
        assert_eq!(sharpen_amount(Some("loud")), 0);
        assert_eq!(with_sharpen(None, 0), None);
        assert_eq!(with_sharpen(None, 67).unwrap().sharpness, 67);
        let a = with_sharpen(frame_edit(&json!({"red": 25})).0, 200).unwrap();
        assert_eq!((a.red, a.sharpness), (25, 200));
        assert_eq!(frame_edit(&json!({"extra": "0,10"})).0.and_then(Adjust::built_in), None);
    }

    #[test]
    fn edits_saved_with_the_boxes() {
        let d = temp("edits");
        let raw = d.join("scan.raw");
        save_crops(&raw, &CropSave { rows: 100, centres: &[10, 60], widths: &[40, 40], edits: &[json!({}), json!({"red": 25})], color_engine: ColorEngine::Psi3, engine: None, by_engine: None, engine_roll: None });
        assert_eq!(load_crops(&raw, 100, None)["edits"], json!([{}, {"red": 25}]));
        assert!(load_crops(&raw, 100, None).get("color_engine").is_none(), "psi3 omitted like empty edits");
        assert!(load_crops(&raw, 100, None).get("engine").is_none(), "no registered engine, no key");
        save_crops(&raw, &CropSave { rows: 100, centres: &[10, 60], widths: &[40, 40], edits: &[json!({}), json!({})], color_engine: ColorEngine::Psi3, engine: Some("other"), by_engine: None, engine_roll: None });
        assert_eq!(load_crops(&raw, 100, None)["engine"], json!("other"));
        // the other engines' colour edits are kept with the boxes, checked against the box count
        let f = fields(&Bytes::from_static(br#"{"edits_by_engine": {"psi24": [{"brightness": -350}, {}], "bad": [{}], "none": [{}, {}]}}"#));
        let by = edits_by_engine(&f, 2).unwrap();
        assert_eq!(by, json!({"psi24": [{"brightness": -350}, {}]}));
        save_crops(&raw, &CropSave { rows: 100, centres: &[10, 60], widths: &[40, 40], edits: &[json!({}), json!({})], color_engine: ColorEngine::Psi3, engine: Some("other"), by_engine: Some(&by), engine_roll: None });
        assert_eq!(load_crops(&raw, 100, None)["edits_by_engine"]["psi24"][0]["brightness"], json!(-350));
        assert!(edits_by_engine(&fields(&Bytes::from_static(br#"{}"#)), 2).is_none());
        save_crops(&raw, &CropSave { rows: 100, centres: &[10], widths: &[40], edits: &[json!({})], color_engine: ColorEngine::Psi24, engine: None, by_engine: None, engine_roll: None });
        let loaded = load_crops(&raw, 100, None);
        assert!(loaded.get("edits").is_none(), "no edits, no key");
        assert_eq!(loaded["color_engine"], json!("psi24"));
        // explicit psi3 in an older/edited file normalizes cleanly
        sidecar::set(&raw, Section::Crops, json!({"rows": 100, "centres": [10], "widths": [40], "color_engine": "psi3"})).unwrap();
        assert!(load_crops(&raw, 100, None).get("color_engine").is_none());
        // the roll's choices for registered engines: kept per engine when something is set
        let f = fields(&Bytes::from_static(br#"{"engine_roll": {"one": [0, 2, 1.4], "zero": [0, 0], "bad": "x"}}"#));
        let er = engine_roll(&f).unwrap();
        assert_eq!(er, json!({"one": [0, 2, 1]}));
        assert!(engine_roll(&fields(&Bytes::from_static(br#"{"engine_roll": {"zero": [0]}}"#))).is_none());
        // kept when exporting with a built-in engine too
        save_crops(&raw, &CropSave { rows: 100, centres: &[10], widths: &[40], edits: &[json!({})], color_engine: ColorEngine::Psi3, engine: None, by_engine: None, engine_roll: Some(&er) });
        assert_eq!(load_crops(&raw, 100, None)["engine_roll"], json!({"one": [0, 2, 1]}));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn color_engine_payload_defaults_and_wires() {
        assert_eq!(color_engine_from(&Bytes::from_static(br#"{"centres":[10]}"#), FilmKind::C41), ColorEngine::Psi3);
        assert_eq!(color_engine_from(&Bytes::from_static(br#"{"centres":[10],"color_engine":"psi3"}"#), FilmKind::C41), ColorEngine::Psi3);
        assert_eq!(color_engine_from(&Bytes::from_static(br#"{"centres":[10],"color_engine":"psi24"}"#), FilmKind::C41), ColorEngine::Psi24);
        assert_eq!(color_engine_from(&Bytes::from_static(br#"{"centres":[10],"color_engine":"psi24"}"#), FilmKind::Slide), ColorEngine::Psi3);
        assert_eq!(color_engine_from(&Bytes::from_static(br#"{"centres":[10],"color_engine":"unknown"}"#), FilmKind::C41), ColorEngine::Psi3);
    }

    #[test]
    fn saving_copies_the_frames_and_clears_older_ones() {
        let d = temp("save");
        let work = d.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let frames: Vec<FrameFiles> = [1usize, 2]
            .iter()
            .map(|&i| {
                let file = |ext: &str| {
                    let p = work.join(format!("frame_{i:02}{ext}"));
                    std::fs::write(&p, format!("{i}{ext}")).unwrap();
                    p
                };
                FrameFiles { index: i, raw_tiff: file("_raw.tif"), tiff: file(".tif"), jpg: file(".jpg"), thumb: file("_t.jpg"), sheet_turn: 0 }
            })
            .collect();
        let out = d.join("order");
        std::fs::create_dir_all(out.join("tiff")).unwrap();
        std::fs::write(out.join("tiff").join("frame_09.tif"), "old").unwrap();
        std::fs::write(out.join("tiff").join("notes.txt"), "keep").unwrap();
        let env = pakon_roll::Env::from_env(&d, None);
        let steps = std::sync::Mutex::new(vec![]);
        let progress = |s: &str, p: f64| steps.lock().unwrap().push((s.to_string(), p));
        let r = save_frames(&env, &out, &frames, "tiff", &Value::Null, &progress).unwrap();
        assert_eq!(r, json!({"folder": out.join("tiff").to_string_lossy(), "count": 2, "what": "TIFFs"}));
        assert_eq!(std::fs::read_to_string(out.join("tiff").join("frame_02.tif")).unwrap(), "2.tif");
        assert!(!out.join("tiff").join("frame_09.tif").exists());
        assert!(out.join("tiff").join("notes.txt").exists());
        let r = save_frames(&env, &out, &frames, "raw", &Value::Null, &progress).unwrap();
        assert_eq!(r["what"], "raw negatives");
        assert_eq!(std::fs::read_to_string(out.join("raw").join("frame_01.tif")).unwrap(), "1_raw.tif");
        assert_eq!(steps.lock().unwrap().last().unwrap(), &("Saved".to_string(), 1.0));
        assert!(save_frames(&env, &out, &frames, "bmp", &Value::Null, &progress).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
