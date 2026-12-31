//! The Pakon web service in Rust (`docs/TECHNICAL.md`): the routes
//! and event streams of `web/app.py` behind the same page,
//! `web/static/index.html`. Scans call `pakon-scan` in this process instead
//! of starting `pakon_replay`; image jobs call `pakon-roll` on the blocking
//! pool.
//!
//! Endpoints
//! ---------
//! GET  /api/status                  scanner state + current job info
//! POST /api/firmware                SSE: load firmware (cold device)
//! POST /api/scan                    SSE: run a scan (a new order in the work folder; film c41|bw|bwc41|slide,
//!                                   base 16|8|4)
//! POST /api/workdir                 set the work folder scans go into
//! POST /api/scan/stop               end the running scan now (the operator's end of roll)
//! POST /api/eject                   SSE: run the film out of the transport
//! POST /api/open                    pick a .raw on the host (keeps its crops)
//! POST /api/process                 SSE: decode the opened .raw or the last scan
//! POST /api/autoframe               place the boxes with the OEM framing (format full|half|pano)
//! GET  /api/loupe                   a part of the roll at full resolution (row, column, rows, columns)
//! GET  /api/frames                  list decoded frames
//! GET  /api/frames/{n}/thumb        JPEG thumbnail
//! POST /api/save                    SSE: save the frames to the work folder (jpeg|tiff|raw|contact)
//! POST /api/reveal                  show a saved export folder (Finder, Explorer, xdg-open)
//! POST /api/app/focus               bring the app's window to the front (second launch)
//! POST /api/pick                    the system's folder / .raw dialog (window app only)
//! POST /api/update/open             install the newer release (Mac, Sparkle) or open its page
//! POST /api/telemetry/consent       the user's crash-report / usage-statistics choice
//! POST /api/telemetry/page|error    a page opened / a page error

mod calreport;
pub mod eeprom;
mod files;
mod jobs;
mod loads;
pub mod orders;
pub mod paths;
pub mod preview;
mod scanner;
mod sse;
pub mod telemetry;
pub mod update;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use axum::body::Bytes;
use axum::extract::Request;
use axum::http::header::{CONTENT_TYPE, HOST, ORIGIN};
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::handler::HandlerWithoutStateExt;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Map, Value};

use crate::paths::Paths;

/// The scanner is one device: the EEPROM read, the model check, a scan, an
/// eject and the firmware load take turns.
static DEVICE: Mutex<()> = Mutex::new(());

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn device_lock() -> MutexGuard<'static, ()> {
    lock(&DEVICE)
}

/// What the native dialog picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// The work folder.
    Folder,
    /// A `.raw` to open.
    Raw,
    /// A folder of a Pakon's planar raws to open.
    Planar,
}

/// Shows the dialog, starting in the folder given; the chosen path, or
/// None when cancelled. Blocks until the dialog closes.
pub type Picker = dyn Fn(Pick, Option<PathBuf>) -> Option<PathBuf> + Send + Sync;

/// Cache key for rendered Adjust preview JPEGs.
pub(crate) type PreviewKey = (u64, usize, Option<pakon_image::colour::Adjust>, (i32, bool, bool), usize);

const PREVIEW_CACHE_MAX_ENTRIES: usize = 48;
const PREVIEW_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;
const PREVIEW_CACHE_LOW_ENTRIES: usize = 16;
const PREVIEW_CACHE_LOW_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
struct PreviewJpegCache {
    map: HashMap<PreviewKey, Bytes>,
    order: VecDeque<PreviewKey>,
    bytes: usize,
}

impl PreviewJpegCache {
    fn get(&mut self, key: &PreviewKey) -> Option<Bytes> {
        let v = self.map.get(key)?.clone();
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(*key);
        }
        Some(v)
    }

    fn insert(&mut self, key: PreviewKey, val: Bytes, max_entries: usize, max_bytes: usize) {
        if val.len() > max_bytes / 2 {
            return;
        }
        if let Some(old) = self.map.insert(key, val.clone()) {
            self.bytes = self.bytes.saturating_sub(old.len());
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        }
        self.bytes += val.len();
        self.order.push_back(key);
        while self.order.len() > max_entries || self.bytes > max_bytes {
            let Some(old_k) = self.order.pop_front() else { break };
            if let Some(old_v) = self.map.remove(&old_k) {
                self.bytes = self.bytes.saturating_sub(old_v.len());
            }
        }
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
        self.bytes = 0;
    }
}

/// What [`App::roll_eeprom`]'s answer depends on.
struct RollEepromKey {
    raw: PathBuf,
    sidecar_mtime: Option<SystemTime>,
    override_env: Option<std::ffi::OsString>,
    root_mtime: Option<SystemTime>,
    serial: Option<u64>,
    at: Instant,
}

impl RollEepromKey {
    fn same(&self, o: &RollEepromKey) -> bool {
        (&self.raw, self.sidecar_mtime, &self.override_env, self.root_mtime, self.serial)
            == (&o.raw, o.sidecar_mtime, &o.override_env, o.root_mtime, o.serial)
    }
}

struct EepromDirCache {
    override_env: Option<std::ffi::OsString>,
    root_mtime: Option<SystemTime>,
    serial: Option<u64>,
    at: Instant,
    dir: Option<PathBuf>,
}

/// The roll being worked on.
#[derive(Default)]
pub struct Roll {
    /// The last scan's raw, or the one opened.
    pub scan_path: Option<PathBuf>,
    /// The exported frames' files.
    pub frames: Vec<pakon_roll::FrameFiles>,
    /// `prescan`'s metadata (ribbon path, film base, pitch, centres...).
    pub prescan: Option<pakon_roll::Meta>,
    /// Adjust's small renders of the boxes (none until Adjust opens them), with its monotonic cache ID.
    pub previews: Option<Arc<pakon_roll::Previewer>>,
    pub previews_id: u64,
    /// The last few preview sets made, newest first, by boxes and colour engine
    /// ([`PREVIEWS_KEPT`]): switching back to one shows it at once.
    pub previews_kept: Vec<(String, u64, Arc<pakon_roll::Previewer>)>,
    pub processing: bool,
}

/// Preview sets kept per roll: one per colour engine.
pub(crate) const PREVIEWS_KEPT: usize = 3;

impl Roll {
    /// Drop what was made from the raw (frames, prescan, previews): a new
    /// raw or a new processing run replaces it.
    pub(crate) fn forget_outputs(&mut self) {
        self.frames.clear();
        self.prescan = None;
        self.previews = None;
        self.previews_id = 0;
        self.previews_kept.clear();
    }

    /// The prescan, when the roll is processed and nothing is processing it
    /// now; else why not, for the stream's refusal.
    pub(crate) fn processed(&self) -> Result<pakon_roll::Meta, &'static str> {
        let Some(meta) = self.prescan.clone() else {
            return Err("Run a scan/process first");
        };
        if self.processing {
            return Err("Already processing");
        }
        Ok(meta)
    }
}

pub struct App {
    pub paths: Paths,
    pub settings: Arc<orders::Settings>,
    pub eeprom: eeprom::Eeprom,
    /// Which warm scanners Pakon started itself (beside settings.json).
    pub(crate) loads: loads::Loads,
    pub update: Arc<update::Update>,
    pub telemetry: Arc<telemetry::Telemetry>,
    roll: Mutex<Roll>,
    /// Ends the running scan, eject or advance as at the end of the roll.
    stop: Arc<AtomicBool>,
    /// A scan the Stop button can end is running.
    scan_active: AtomicBool,
    /// Stop was pressed for it.
    scan_stop: AtomicBool,
    /// A scan, eject or firmware load is running.
    device_busy: AtomicBool,
    /// Image jobs run one at a time.
    jobs: Mutex<()>,
    /// Bounds concurrent `/api/adjust/{n}` renders so 6 HTTP/1.1 connections do not
    /// oversubscribe the global Rayon pool or thrash PSI 2.4's `fields` LRU.
    pub(crate) preview_sem: Arc<tokio::sync::Semaphore>,
    /// Single-permit semaphore used when low-memory mode is enabled.
    pub(crate) preview_sem_low: Arc<tokio::sync::Semaphore>,
    preview_cache: Mutex<PreviewJpegCache>,
    next_preview_id: AtomicU64,
    eeprom_dir_cache: Mutex<Option<EepromDirCache>>,
    /// Set by the window app: a second launch brings the running window to
    /// the front instead of starting another service.
    focus: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// Set by the window app: the system's own folder / file dialog.
    picker: Mutex<Option<Arc<Picker>>>,
    /// Set by the Mac app when it carries Sparkle: installs the update in
    /// place (POST /api/update/open).
    updater: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    update_seen: Mutex<HashSet<String>>,
    live_preview: Mutex<Option<Arc<preview::LivePreviewHandle>>>,
    /// The raw and EEPROM archive `env_for` last logged.
    eeprom_logged: Mutex<Option<(Option<PathBuf>, pakon_roll::EepromChoice, bool)>>,
    /// The open roll's EEPROM status for `/api/status` ([`App::roll_eeprom`]), kept like `eeprom_dir_cache`.
    roll_eeprom_cache: Mutex<Option<(RollEepromKey, serde_json::Value)>>,
}

impl App {
    pub fn new(root: PathBuf) -> Arc<App> {
        pakon_fdia::engine::register(&root);
        let paths = Paths::new(root);
        let settings = Arc::new(orders::Settings::new(paths.settings.clone()));
        let cpus = std::thread::available_parallelism().map_or(2, |n| n.get());
        let preview_permits = if cpus > 4 { 2 } else { 1 };
        Arc::new(App {
            eeprom: eeprom::Eeprom::new(pakon_roll::eeprom_root(&paths.root)),
            loads: loads::Loads::new(paths.settings.with_file_name("firmware-loads.json")),
            telemetry: Arc::new(telemetry::Telemetry::new(settings.clone())),
            update: Arc::new(update::Update::default()),
            settings,
            paths,
            roll: Mutex::new(Roll::default()),
            stop: Arc::new(AtomicBool::new(false)),
            scan_active: AtomicBool::new(false),
            scan_stop: AtomicBool::new(false),
            device_busy: AtomicBool::new(false),
            jobs: Mutex::new(()),
            preview_sem: Arc::new(tokio::sync::Semaphore::new(preview_permits)),
            preview_sem_low: Arc::new(tokio::sync::Semaphore::new(1)),
            preview_cache: Mutex::new(PreviewJpegCache::default()),
            next_preview_id: AtomicU64::new(1),
            eeprom_dir_cache: Mutex::new(None),
            focus: Mutex::new(None),
            picker: Mutex::new(None),
            updater: Mutex::new(None),
            update_seen: Mutex::new(HashSet::new()),
            live_preview: Mutex::new(None),
            eeprom_logged: Mutex::new(None),
            roll_eeprom_cache: Mutex::new(None),
        })
    }

    pub(crate) fn alloc_preview_id(&self) -> u64 {
        self.next_preview_id.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn preview_cache_get(&self, key: &PreviewKey) -> Option<Bytes> {
        lock(&self.preview_cache).get(key)
    }

    pub(crate) fn preview_cache_insert(&self, key: PreviewKey, val: Bytes, low_memory: bool) {
        let (max_entries, max_bytes) = if low_memory {
            (PREVIEW_CACHE_LOW_ENTRIES, PREVIEW_CACHE_LOW_BYTES)
        } else {
            (PREVIEW_CACHE_MAX_ENTRIES, PREVIEW_CACHE_MAX_BYTES)
        };
        lock(&self.preview_cache).insert(key, val, max_entries, max_bytes);
    }

    pub(crate) fn preview_cache_clear(&self) {
        lock(&self.preview_cache).clear();
    }

    pub(crate) fn low_memory(&self) -> bool {
        self.settings.low_memory() || std::env::var("PAKON_LOW_MEMORY").as_deref() == Ok("1")
    }

    pub(crate) fn set_low_memory(&self, on: bool) -> Result<bool, String> {
        self.settings.set_low_memory(on)?;
        if on {
            self.preview_cache_clear();
            let mut roll = self.roll();
            if let Some(p) = &roll.previews {
                p.release_kept();
            }
            // Drop extra inactive colour-engine preview sets immediately, keeping only the active one.
            let active_id = roll.previews_id;
            roll.previews_kept.retain(|(_, id, _)| *id == active_id);
        }
        Ok(self.low_memory())
    }

    pub(crate) fn roll(&self) -> MutexGuard<'_, Roll> {
        lock(&self.roll)
    }

    /// The image pipeline's configuration, with the connected scanner's
    /// EEPROM archive.
    pub(crate) fn env(&self) -> pakon_roll::Env {
        let mut env = pakon_roll::Env::from_env_with_eeprom(&self.paths.root, self.eeprom_dir());
        env.low_memory = env.low_memory || self.settings.low_memory();
        env
    }

    pub(crate) fn invalidate_eeprom_dir_cache(&self) {
        *lock(&self.eeprom_dir_cache) = None;
        *lock(&self.roll_eeprom_cache) = None;
    }

    /// The connected scanner's EEPROM archive, for scanning and eject.
    pub(crate) fn eeprom_dir(&self) -> Option<PathBuf> {
        let override_env = std::env::var_os("PAKON_EEPROM_DIR").filter(|v| !v.is_empty());
        let serial = self.eeprom.connected_serial();
        let root = pakon_roll::eeprom_root(&self.paths.root);
        let root_mtime = std::fs::metadata(&root).ok().and_then(|m| m.modified().ok());
        {
            let guard = lock(&self.eeprom_dir_cache);
            if let Some(c) = guard.as_ref() {
                if c.override_env == override_env
                    && c.root_mtime == root_mtime
                    && c.serial == serial
                    && c.at.elapsed() < Duration::from_secs(30)
                {
                    return c.dir.clone();
                }
            }
        }
        let dir = pakon_roll::find_eeprom_dir(&self.paths.root, serial);
        *lock(&self.eeprom_dir_cache) = Some(EepromDirCache {
            override_env,
            root_mtime,
            serial,
            at: Instant::now(),
            dir: dir.clone(),
        });
        dir
    }

    /// The EEPROM archive for a roll ([`pakon_roll::choose_eeprom_dir`]):
    /// PAKON_EEPROM_DIR; else the archive for the serial the raw records (its
    /// sidecar's `flat` section), another unit's standing in when that unit
    /// has none here; a raw with no serial takes the connected scanner's, else
    /// the only unit's here.
    pub(crate) fn eeprom_for(&self, raw: Option<&Path>) -> pakon_roll::EepromChoice {
        let serial = raw.and_then(pakon_roll::raw_serial);
        pakon_roll::choose_eeprom_dir(&self.paths.root, serial, self.eeprom.connected_serial())
    }

    /// The colour matrices `raw`'s scan recorded, unless PAKON_EEPROM_DIR
    /// overrides them.
    pub(crate) fn own_matrices(&self, raw: &Path) -> Option<pakon_roll::UnitMatrices> {
        if std::env::var_os("PAKON_EEPROM_DIR").is_some_and(|v| !v.is_empty()) {
            return None;
        }
        pakon_roll::raw_matrices(raw)
    }

    /// [`App::env`] for the roll in `raw`: its own colour matrices when the
    /// scan recorded them ([`pakon_roll::raw_matrices`]), else its unit's
    /// archive ([`App::eeprom_for`]). Logs the source when it changes.
    pub(crate) fn env_for(&self, raw: Option<&Path>) -> pakon_roll::Env {
        let choice = self.eeprom_for(raw);
        let own = raw.and_then(|r| self.own_matrices(r));
        let key = (raw.map(Path::to_path_buf), choice.clone(), own.is_some());
        let mut last = self.eeprom_logged.lock().unwrap_or_else(|e| e.into_inner());
        if last.as_ref() != Some(&key) {
            let name = raw.and_then(|r| r.file_name()).map_or("roll".into(), |n| n.to_string_lossy().into_owned());
            if own.is_some() {
                eprintln!("[eeprom] {name}: colour matrices from the scan");
            } else if choice.is_missing() {
                eprintln!("[eeprom] WARNING {name}: {}", choice.describe());
            } else {
                eprintln!("[eeprom] {name}: {}", choice.describe());
            }
            *last = Some(key);
        }
        let mut env = pakon_roll::Env::from_env_with_eeprom(&self.paths.root, choice.dir.clone());
        env.low_memory = env.low_memory || self.settings.low_memory();
        env.stand_in = choice.stands_in();
        env.unit_matrices = own;
        env.scan_model = raw.and_then(pakon_roll::raw_model);
        env
    }

    /// The open roll's colour matrices for `/api/status`: from the scan, else its unit's archive and why. Kept
    /// like [`App::eeprom_dir`] (the same inputs plus the raw and its sidecar's time, at most 30 s), so the status
    /// poll does not read the archives and the sidecar every time.
    pub(crate) fn roll_eeprom(&self, raw: &Path) -> serde_json::Value {
        let key = RollEepromKey {
            raw: raw.to_path_buf(),
            sidecar_mtime: std::fs::metadata(pakon_sidecar::path(raw)).ok().and_then(|m| m.modified().ok()),
            override_env: std::env::var_os("PAKON_EEPROM_DIR").filter(|v| !v.is_empty()),
            root_mtime: std::fs::metadata(pakon_roll::eeprom_root(&self.paths.root)).ok().and_then(|m| m.modified().ok()),
            serial: self.eeprom.connected_serial(),
            at: Instant::now(),
        };
        if let Some((k, v)) = lock(&self.roll_eeprom_cache).as_ref() {
            if k.same(&key) && k.at.elapsed() < Duration::from_secs(30) {
                return v.clone();
            }
        }
        let c = self.eeprom_for(Some(raw));
        let own = self.own_matrices(raw).is_some();
        let v = serde_json::json!({
            "path": raw.to_string_lossy(),
            "archive": c.dir.as_ref().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()),
            "serial": c.missing_serial(),
            "why": if own { "Using colour calibration saved in this scan.".to_string() } else { c.describe() },
            "from_scan": own,
            "missing": !own && c.is_missing(),
        });
        *lock(&self.roll_eeprom_cache) = Some((key, v.clone()));
        v
    }

    /// What a second launch of the window app calls (POST /api/app/focus).
    pub fn set_focus(&self, focus: impl Fn() + Send + Sync + 'static) {
        *lock(&self.focus) = Some(Box::new(focus));
    }

    /// The window app's native dialog for POST /api/pick.
    pub fn set_picker(&self, picker: impl Fn(Pick, Option<PathBuf>) -> Option<PathBuf> + Send + Sync + 'static) {
        *lock(&self.picker) = Some(Arc::new(picker));
    }

    /// A scan, firmware load or eject has the scanner (installing an
    /// update must wait for it).
    pub fn device_busy(&self) -> bool {
        self.device_busy.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The window app's in-place update (Sparkle on macOS, WinSparkle on
    /// Windows), for a release with this platform's appcast.
    pub fn set_updater(&self, updater: impl Fn() + Send + Sync + 'static) {
        *lock(&self.updater) = Some(Arc::new(updater));
    }

    pub(crate) fn updater(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
        lock(&self.updater).clone()
    }

    /// The update status for the page: `install` when it installs in place.
    pub(crate) fn update_status(self: &Arc<Self>) -> Option<Value> {
        let mut u = self.update.status()?;
        let install = u["appcast"].as_bool() == Some(true) && self.updater().is_some();
        u["install"] = json!(install);
        Some(u)
    }

    pub(crate) fn picker(&self) -> Option<Arc<Picker>> {
        lock(&self.picker).clone()
    }

    pub fn set_live_preview(&self, handle: Arc<preview::LivePreviewHandle>) {
        *lock(&self.live_preview) = Some(handle);
    }

    pub fn clear_live_preview(&self) {
        *lock(&self.live_preview) = None;
    }

    pub fn live_preview(&self) -> Option<Arc<preview::LivePreviewHandle>> {
        lock(&self.live_preview).clone()
    }

    pub fn live_preview_seq(&self) -> u64 {
        self.live_preview().map_or(0, |h| h.seq())
    }

    /// Once, before serving: clear the temp files of an earlier run (the
    /// ribbon cache is ~1 GB a roll), start the reports, and read a warm
    /// scanner's EEPROM in the background.
    pub fn startup(self: &Arc<Self>) {
        self.env().clear_work(true);
        self.telemetry.start();
        let me = self.clone();
        std::thread::spawn(move || {
            me.eeprom.sync();
            me.invalidate_eeprom_dir_cache();
        });
    }

    /// Before the process exits: end a running scan or eject as at the end
    /// of the roll and wait until the scanner is torn down (the motor
    /// stopped, the lamp off). Leaving in the middle would leave the
    /// transport running.
    pub fn shutdown(&self) {
        self.shutdown_begin();
        drop(device_lock());
    }

    /// Ask a running scan, eject or advance to end now, as at the end of
    /// the roll; its stream then closes, so the server can stop.
    pub fn shutdown_begin(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.scan_stop.store(true, Ordering::SeqCst);
    }
}

pub(crate) fn error(status: StatusCode, message: impl AsRef<str>) -> Response {
    (status, Json(json!({"error": message.as_ref()}))).into_response()
}

/// A request's JSON object; empty when there is no body.
pub(crate) fn fields(body: &Bytes) -> Map<String, Value> {
    serde_json::from_slice(body).unwrap_or_default()
}

/// A required field is missing (FastAPI answers 422).
pub(crate) fn missing(field: &str) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": format!("field required: {field}")}))).into_response()
}

/// The page in a checkout where it is not built yet (web/, `npm run build`).
async fn page_not_built() -> Response {
    let body = "<!doctype html><meta charset=utf-8><title>Pakon</title><body style=\"font:16px/1.5 system-ui;padding:40px\">\
                <h1>The page is not built</h1><p>In a checkout, build it once: <code>cd web &amp;&amp; npm ci &amp;&amp; npm run build</code>, \
                then reload. <code>npm run dev</code> serves it with hot reload.</p>";
    (StatusCode::SERVICE_UNAVAILABLE, axum::response::Html(body)).into_response()
}

/// Extract `host[:port]` from an Origin header (`http://host:port`).
fn origin_authority(origin: &str) -> Option<&str> {
    let rest = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://"))?;
    let auth = rest.split('/').next().unwrap_or(rest);
    (!auth.is_empty()).then_some(auth)
}

fn is_loopback(authority: &str) -> bool {
    let host = if let Some(h) = authority.strip_prefix('[') {
        h.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(host.to_ascii_lowercase().as_str(), "localhost" | "127.0.0.1" | "::1")
}

/// Reject cross-site browser POSTs (CSRF via `no-cors` fetch, `<form>`, or
/// `sendBeacon`) against the local service. Same-origin requests, local dev
/// proxies (both Origin and Host loopback with JSON), and non-browser callers
/// pass through.
async fn csrf_guard(req: Request, next: Next) -> Response {
    if req.uri().path().starts_with("/api/") && !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        let headers = req.headers();
        if let Some(site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
            if site != "same-origin" && site != "none" {
                return error(StatusCode::FORBIDDEN, "cross-site request refused");
            }
        }
        let origin = headers.get(ORIGIN).and_then(|v| v.to_str().ok());
        if let Some(origin) = origin {
            let host = headers.get(HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
            let Some(auth) = origin_authority(origin) else {
                return error(StatusCode::FORBIDDEN, "invalid origin");
            };
            let same_host = !host.is_empty() && auth.eq_ignore_ascii_case(host);
            let dev_loopback = is_loopback(auth) && is_loopback(host);
            if !same_host && !dev_loopback {
                return error(StatusCode::FORBIDDEN, "cross-origin request refused");
            }
        }
        let ct = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok());
        // Reject non-JSON content types (text/plain, form-urlencoded, multipart)
        // which bypass browser CORS preflight, and require JSON whenever Origin is set.
        let bad_ct = match ct {
            Some(v) => !v.to_ascii_lowercase().starts_with("application/json"),
            None => origin.is_some(),
        };
        if bad_ct {
            return error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Content-Type must be application/json");
        }
    }
    next.run(req).await
}

pub fn router(app: Arc<App>) -> Router {
    let static_dir = app.paths.static_dir();
    // Checked per request, so building the page while the service runs is
    // picked up at the next reload.
    let dir = static_dir.clone();
    let missing = move || {
        let built = dir.join("index.html").is_file();
        async move { if built { StatusCode::NOT_FOUND.into_response() } else { page_not_built().await } }
    };
    let files = tower_http::services::ServeDir::new(static_dir).fallback(missing.into_service());
    Router::new()
        .route("/api/status", get(files::api_status))
        .route("/api/firmware", post(scanner::api_firmware))
        .route("/api/scan", post(scanner::api_scan))
        .route("/api/scan/live-preview", get(scanner::api_live_preview))
        .route("/api/scan/stop", post(scanner::api_scan_stop))
        .route("/api/eject", post(scanner::api_eject))
        .route("/api/workdir", post(files::api_workdir))
        .route("/api/browse", get(files::api_browse))
        .route("/api/mkdir", post(files::api_mkdir))
        .route("/api/open", post(jobs::api_open))
        .route("/api/process", post(jobs::api_process))
        .route("/api/autoframe", post(jobs::api_autoframe))
        .route("/api/preview", get(jobs::api_preview))
        .route("/api/loupe", get(jobs::api_loupe))
        .route("/api/engines", get(jobs::api_engines))
        .route("/api/adjust/open", post(jobs::api_adjust_open))
        .route("/api/adjust/{n}", get(jobs::api_adjust_preview))
        .route("/api/export_frames", post(jobs::api_export_frames))
        .route("/api/frames", get(jobs::api_frames))
        .route("/api/frames/{n}/thumb", get(jobs::api_thumb))
        .route("/api/save", post(jobs::api_save))
        .route("/api/details", post(jobs::api_details))
        .route("/api/reveal", post(files::api_reveal))
        .route("/api/app/focus", post(files::api_app_focus))
        .route("/api/pick", post(files::api_pick))
        .route("/api/update/open", post(files::api_update_open))
        .route("/api/logs/open", post(files::api_logs_open))
        .route("/api/report", post(files::api_report))
        .route("/api/telemetry/consent", post(files::api_telemetry_consent))
        .route("/api/telemetry/page", post(files::api_telemetry_page))
        .route("/api/telemetry/error", post(files::api_telemetry_error))
        .route("/api/settings/performance", post(files::api_performance))
        .layer(middleware::from_fn(csrf_guard))
        .fallback_service(files)
        .with_state(app)
}

/// Serve on `listener` until `stop` resolves, then tear the scanner down.
pub async fn serve(listener: tokio::net::TcpListener, app: Arc<App>, stop: impl std::future::Future<Output = ()> + Send + 'static) -> std::io::Result<()> {
    app.startup();
    let me = app.clone();
    let ending = app.clone();
    // a scan's stream stays open until its teardown: end the scan first,
    // or the graceful shutdown would wait for the whole roll
    let stop = async move {
        stop.await;
        ending.shutdown_begin();
    };
    let r = axum::serve(listener, router(app)).with_graceful_shutdown(stop).await;
    let _ = tokio::task::spawn_blocking(move || me.shutdown()).await;
    r
}
