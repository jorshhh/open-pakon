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
mod scanner;
mod sse;
pub mod telemetry;
pub mod update;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::handler::HandlerWithoutStateExt;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Map, Value};

use crate::paths::Paths;

/// The scanner is one device: the EEPROM read, the model check, a scan, an
/// eject and the firmware load take turns.
static DEVICE: Mutex<()> = Mutex::new(());

pub(crate) fn device_lock() -> MutexGuard<'static, ()> {
    DEVICE.lock().unwrap_or_else(|e| e.into_inner())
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

/// The roll being worked on.
#[derive(Default)]
pub struct Roll {
    /// The last scan's raw, or the one opened.
    pub scan_path: Option<PathBuf>,
    /// The exported frames' files.
    pub frames: Vec<pakon_roll::FrameFiles>,
    /// `prescan`'s metadata (ribbon path, film base, pitch, centres...).
    pub prescan: Option<pakon_roll::Meta>,
    /// Adjust's small renders of the boxes (none until Adjust opens them).
    pub previews: Option<Arc<pakon_roll::Previewer>>,
    /// The last few preview sets made, newest first, by boxes and colour engine
    /// ([`PREVIEWS_KEPT`]): switching back to one shows it at once.
    pub previews_kept: Vec<(String, Arc<pakon_roll::Previewer>)>,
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
    /// Set by the window app: a second launch brings the running window to
    /// the front instead of starting another service.
    focus: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// Set by the window app: the system's own folder / file dialog.
    picker: Mutex<Option<Arc<Picker>>>,
    /// Set by the Mac app when it carries Sparkle: installs the update in
    /// place (POST /api/update/open).
    updater: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    update_seen: Mutex<HashSet<String>>,
    /// The raw and EEPROM archive `env_for` last logged.
    eeprom_logged: Mutex<Option<(Option<PathBuf>, pakon_roll::EepromChoice, bool)>>,
}

impl App {
    pub fn new(root: PathBuf) -> Arc<App> {
        let paths = Paths::new(root);
        let settings = Arc::new(orders::Settings::new(paths.settings.clone()));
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
            focus: Mutex::new(None),
            picker: Mutex::new(None),
            updater: Mutex::new(None),
            update_seen: Mutex::new(HashSet::new()),
            eeprom_logged: Mutex::new(None),
        })
    }

    pub(crate) fn roll(&self) -> MutexGuard<'_, Roll> {
        self.roll.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The image pipeline's configuration, with the connected scanner's
    /// EEPROM archive.
    pub(crate) fn env(&self) -> pakon_roll::Env {
        pakon_roll::Env::from_env(&self.paths.root, self.eeprom.connected_serial())
    }

    /// The connected scanner's EEPROM archive, for scanning and eject.
    pub(crate) fn eeprom_dir(&self) -> Option<PathBuf> {
        pakon_roll::find_eeprom_dir(&self.paths.root, self.eeprom.connected_serial())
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
                eprintln!("[eeprom] WARNING {name}: {}; rendered with another unit's colour matrix, or none", choice.describe());
            } else {
                eprintln!("[eeprom] {name}: {}", choice.describe());
            }
            *last = Some(key);
        }
        let mut env = pakon_roll::Env::with_eeprom(&self.paths.root, choice.dir.clone());
        env.stand_in = choice.stands_in();
        env.unit_matrices = own;
        env
    }

    /// What a second launch of the window app calls (POST /api/app/focus).
    pub fn set_focus(&self, focus: impl Fn() + Send + Sync + 'static) {
        *self.focus.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(focus));
    }

    /// The window app's native dialog for POST /api/pick.
    pub fn set_picker(&self, picker: impl Fn(Pick, Option<PathBuf>) -> Option<PathBuf> + Send + Sync + 'static) {
        *self.picker.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(picker));
    }

    /// A scan, firmware load or eject has the scanner (installing an
    /// update must wait for it).
    pub fn device_busy(&self) -> bool {
        self.device_busy.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The window app's in-place update (Sparkle on macOS, WinSparkle on
    /// Windows), for a release with this platform's appcast.
    pub fn set_updater(&self, updater: impl Fn() + Send + Sync + 'static) {
        *self.updater.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(updater));
    }

    pub(crate) fn updater(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
        self.updater.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The update status for the page: `install` when it installs in place.
    pub(crate) fn update_status(self: &Arc<Self>) -> Option<Value> {
        let mut u = self.update.status()?;
        let install = u["appcast"].as_bool() == Some(true) && self.updater().is_some();
        u["install"] = json!(install);
        Some(u)
    }

    pub(crate) fn picker(&self) -> Option<Arc<Picker>> {
        self.picker.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Once, before serving: clear the temp files of an earlier run (the
    /// ribbon cache is ~1 GB a roll), start the reports, and read a warm
    /// scanner's EEPROM in the background.
    pub fn startup(self: &Arc<Self>) {
        self.env().clear_work(true);
        self.telemetry.start();
        let me = self.clone();
        std::thread::spawn(move || me.eeprom.sync());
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
        .route("/api/scan/stop", post(scanner::api_scan_stop))
        .route("/api/eject", post(scanner::api_eject))
        .route("/api/workdir", post(files::api_workdir))
        .route("/api/browse", get(files::api_browse))
        .route("/api/mkdir", post(files::api_mkdir))
        .route("/api/open", post(jobs::api_open))
        .route("/api/process", post(jobs::api_process))
        .route("/api/autoframe", post(jobs::api_autoframe))
        .route("/api/preview", get(jobs::api_preview))
        .route("/api/engines", get(jobs::api_engines))
        .route("/api/adjust/open", post(jobs::api_adjust_open))
        .route("/api/adjust/{n}", get(jobs::api_adjust_preview))
        .route("/api/export_frames", post(jobs::api_export_frames))
        .route("/api/frames", get(jobs::api_frames))
        .route("/api/frames/{n}/thumb", get(jobs::api_thumb))
        .route("/api/save", post(jobs::api_save))
        .route("/api/reveal", post(files::api_reveal))
        .route("/api/app/focus", post(files::api_app_focus))
        .route("/api/pick", post(files::api_pick))
        .route("/api/update/open", post(files::api_update_open))
        .route("/api/logs/open", post(files::api_logs_open))
        .route("/api/report", post(files::api_report))
        .route("/api/telemetry/consent", post(files::api_telemetry_consent))
        .route("/api/telemetry/page", post(files::api_telemetry_page))
        .route("/api/telemetry/error", post(files::api_telemetry_error))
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
