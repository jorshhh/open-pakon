//! Status, the work folder, the host folder browser, reveal-in-Finder, the
//! window and update routes, and the telemetry routes.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::paths::{self, expand_user, file_size, home, resolve};
use crate::scanner::{scanner_probe, scanner_state};
use crate::{error, fields, missing, update, App};

/// On Windows, the level above the drive roots: the drives, to browse to
/// another one (D:, a mapped network drive) from C:\.
const DRIVES: &str = "This PC";

pub async fn api_status(State(app): State<Arc<App>>) -> Response {
    let me = app.clone();
    // Run the single USB probe and status filesystem checks together off the async runtime.
    let polled = tokio::task::spawn_blocking(move || {
        let (state, state_error, warm) = scanner_probe();
        let foreign_firmware = if state == "warm" { me.loads.foreign_for(warm.as_ref()) } else { None };
        let (work_dir_path, next_order) = me.settings.work_dir_and_next_order();
        let work_dir = work_dir_path.to_string_lossy().into_owned();
        let eeprom = me.eeprom_dir().and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()));
        let firmware_hex = me.paths.fw_hex_available();
        let telemetry = me.telemetry.consent();
        let low_memory = me.low_memory();
        let logs = log_dir().is_some() && reveal_label().is_some();
        // may wait on a registered engine's first load (Frontier's bundle), so here and not on the async thread
        let engines = pakon_roll::engine::offered();
        let roll = {
            let roll = me.roll();
            let scan_path = roll.scan_path.clone();
            let frame_count = roll.frames.len();
            let processing = roll.processing;
            drop(roll);
            (
                scan_path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()),
                scan_path.as_deref().map_or(0, file_size),
                frame_count,
                processing,
                scan_path.as_deref().map(|r| me.roll_eeprom(r)),
            )
        };
        let (scan_file, scan_bytes, frame_count, processing, roll_eeprom) = roll;
        (state, state_error, foreign_firmware, work_dir, next_order, eeprom, firmware_hex, telemetry, low_memory, logs, engines, scan_file, scan_bytes, frame_count, processing, roll_eeprom)
    })
    .await;
    let Ok((state, state_error, foreign_firmware, work_dir, next_order, eeprom, firmware_hex, telemetry, low_memory, logs, engines, scan_file, scan_bytes, frame_count, processing, roll_eeprom)) = polled else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "status check failed");
    };
    let update = app.update_status();
    if let Some(latest) = update.as_ref().and_then(|u| u["latest"].as_str()) {
        // once per run and version
        if crate::lock(&app.update_seen).insert(latest.to_string()) {
            app.telemetry.event("update_shown", "", json!({"latest": latest}));
        }
    }
    Json(json!({
        "state": state,
        "state_error": state_error,
        "scan_file": scan_file,
        "scan_bytes": scan_bytes,
        "work_dir": work_dir,
        "next_order": next_order,
        "frame_count": frame_count,
        "processing": processing,
        "eeprom": eeprom,
        "eeprom_unit": app.eeprom.status(),
        // the open roll's colour matrices: from the scan, else its unit's archive and why; `eeprom` is the scanner's.
        // `missing`: its unit's archive is not here, so another unit's stands in (or none).
        "roll_eeprom": roll_eeprom,
        "firmware_hex": firmware_hex,
        "update": update,                       // a newer release, or null
        "telemetry": telemetry,
        "low_memory": low_memory,
        "version": update::current(),           // the app's, null from a checkout
        // colour engines this program registered (pakon_roll::engine), besides the built-in path
        "engines": engines,
        "native_picker": app.picker().is_some(), // /api/pick shows the system's dialog
        "logs": logs,                           // Settings › Show log
        // a warm scanner Pakon did not start (TLX, PakonScan, another computer)
        "foreign_firmware": foreign_firmware,
    }))
    .into_response()
}

// ── Troubleshooting: the log folder and a bug report by email ───────────────

/// Where Settings › Report a problem sends its email.
pub const REPORT_TO: &str = "jorsh@jor.sh";

/// The app's log folder (PAKON_LOGS: set by the Mac and Windows app and the
/// Linux launcher); none when the service runs from a checkout.
fn log_dir() -> Option<PathBuf> {
    crate::paths::env("PAKON_LOGS").map(PathBuf::from).filter(|d| d.is_dir())
}

/// Open the log folder in the file manager.
pub async fn api_logs_open() -> Response {
    let Some(dir) = log_dir().filter(|_| reveal_label().is_some()) else {
        return error(StatusCode::NOT_FOUND, "no log folder");
    };
    let log = dir.join("pakon.log");
    paths::reveal(if log.is_file() { &log } else { &dir });
    Json(json!({"ok": true})).into_response()
}

/// RFC 3986 percent-encoding for a mailto: query value.
fn mail_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The report email: a short template plus the facts we always ask for.
fn report_mailto(version: &str, os: &str, scanner: &str) -> String {
    let subject = format!("Pakon {version}: problem report");
    let body = format!(
        "What happened:\n\n\nWhat you were doing (scan, process, export), film type and resolution:\n\n\n\
         Please attach pakon.log (Settings > Troubleshooting > Show log).\n\n---\n\
         Pakon {version}\n{os}\nScanner: {scanner}\n"
    );
    format!("mailto:{REPORT_TO}?subject={}&body={}", mail_encode(&subject), mail_encode(&body))
}

/// Open a pre-filled report email in the user's mail app. Returns the
/// mailto: URL too, for the page to open itself where the service cannot.
pub async fn api_report(State(app): State<Arc<App>>) -> Response {
    let (state, _) = tokio::task::spawn_blocking(scanner_state).await.unwrap_or(("unknown", None));
    let unit = app.eeprom.status();
    let scanner = match (unit["model"].as_str(), unit["serial"].as_u64()) {
        (Some(m), Some(s)) => format!("{m} #{s} ({state})"),
        _ => format!("not identified ({state})"),
    };
    let version = update::current().unwrap_or_else(|| "from source".into());
    let os = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
    let url = report_mailto(&version, &os, &scanner);
    // on Linux only with a desktop to open it on
    let opened = cfg!(target_os = "macos") || cfg!(windows) || reveal_label().is_some();
    if opened {
        paths::open(url.as_ref());
    }
    Json(json!({"opened": opened, "url": url})).into_response()
}

fn writable(dir: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
        // SAFETY: a valid NUL-terminated path.
        unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
    }
    #[cfg(not(unix))]
    {
        std::fs::metadata(dir).is_ok_and(|m| !m.permissions().readonly())
    }
}

pub async fn api_workdir(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let f = fields(&body);
    let Some(path) = f.get("path").and_then(Value::as_str) else { return missing("path") };
    let target = expand_user(path);
    if !target.is_dir() {
        return error(StatusCode::BAD_REQUEST, format!("not a directory: {}", target.display()));
    }
    if !writable(&target) {
        return error(StatusCode::BAD_REQUEST, format!("not writable: {}", target.display()));
    }
    if let Err(e) = app.settings.set_work_dir(&resolve(&target)) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({"work_dir": app.settings.work_dir().to_string_lossy(), "next_order": app.settings.next_order()})).into_response()
}

#[derive(Deserialize)]
pub struct BrowseQuery {
    path: Option<String>,
    #[serde(default)]
    raws: Option<String>,
}

/// List the subfolders of a host folder, for picking the work folder (and
/// its .raw files with raws=true, for opening one). With full paths
/// (dir_paths, file_paths) to browse to; "virtual" for a list that is not a
/// folder (Windows' drives).
pub async fn api_browse(Query(q): Query<BrowseQuery>) -> Response {
    let raws = matches!(q.raws.as_deref(), Some("true" | "1" | "True" | "yes" | "on"));
    let path_param = q.path;
    let Ok(val) = tokio::task::spawn_blocking(move || {
        if cfg!(windows) && path_param.as_deref() == Some(DRIVES) {
            let drives: Vec<String> = ('A'..='Z').map(|d| format!("{d}:\\")).filter(|d| Path::new(d).is_dir()).collect();
            return json!({"path": DRIVES, "parent": null, "virtual": true, "dirs": drives, "dir_paths": drives, "files": [], "file_paths": []});
        }
        let start = path_param.as_deref().filter(|p| !p.is_empty()).map(expand_user).unwrap_or_else(home);
        let base = Some(resolve(&start)).filter(|b| b.is_dir()).unwrap_or_else(|| resolve(&home()));
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&base) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let (is_dir, is_file) = match e.file_type() {
                    Ok(ft) if ft.is_dir() => (true, false),
                    Ok(ft) if ft.is_file() => (false, true),
                    Ok(ft) if ft.is_symlink() => {
                        let p = e.path();
                        (p.is_dir(), p.is_file())
                    }
                    _ => (false, false),
                };
                if is_dir && !name.starts_with('.') {
                    dirs.push(name);
                } else if raws && is_file && Path::new(&name).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("raw")) {
                    files.push(name);
                }
            }
        }
        dirs.sort_by_key(|n| n.to_lowercase());
        files.sort_by_key(|n| n.to_lowercase());
        let parent: Value = match base.parent() {
            Some(p) if p != base => json!(p.to_string_lossy()),
            _ if cfg!(windows) => json!(DRIVES),
            _ => Value::Null,
        };
        let full = |names: &[String]| names.iter().map(|n| base.join(n).to_string_lossy().into_owned()).collect::<Vec<_>>();
        json!({
            "path": base.to_string_lossy(), "parent": parent, "virtual": false,
            "dirs": dirs, "dir_paths": full(&dirs), "files": files, "file_paths": full(&files),
        })
    })
    .await
    else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "browse failed");
    };
    Json(val).into_response()
}

/// Create a new subfolder under `path` on the host.
pub async fn api_mkdir(body: Bytes) -> Response {
    let f = fields(&body);
    let (Some(path), Some(name)) = (f.get("path").and_then(Value::as_str), f.get("name").and_then(Value::as_str)) else {
        return missing("path, name");
    };
    let base = expand_user(path);
    if !base.is_dir() {
        return error(StatusCode::BAD_REQUEST, format!("not a directory: {}", base.display()));
    }
    let name = name.trim();
    if name.is_empty() || name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return error(StatusCode::BAD_REQUEST, "invalid folder name");
    }
    let new = base.join(name);
    match std::fs::create_dir(&new) {
        Ok(()) => Json(json!({"path": new.to_string_lossy()})).into_response(),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => error(StatusCode::BAD_REQUEST, "folder already exists"),
        Err(e) => error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

/// The Save page's button for /api/reveal, or None where it can't work:
/// Finder on macOS, Explorer on Windows; on Linux xdg-open, only with a
/// desktop session here (a headless service would open the folder on the
/// wrong machine).
pub(crate) fn reveal_label() -> Option<&'static str> {
    static LABEL: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *LABEL.get_or_init(|| {
        if cfg!(target_os = "macos") {
            return Some("Show in Finder");
        }
        if cfg!(windows) {
            return Some("Show in Explorer");
        }
        let desktop = std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some();
        let xdg = std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("xdg-open").is_file()));
        (cfg!(target_os = "linux") && desktop && xdg).then_some("Open folder")
    })
}

/// Show a saved export in the file manager. Only inside the work folder.
pub async fn api_reveal(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let f = fields(&body);
    let Some(path) = f.get("path").and_then(Value::as_str) else { return missing("path") };
    let target = resolve(Path::new(path));
    let base = resolve(&app.settings.work_dir());
    if reveal_label().is_none() || !target.starts_with(&base) {
        return error(StatusCode::BAD_REQUEST, "not available");
    }
    paths::reveal(&target);
    Json(json!({"ok": true})).into_response()
}

pub async fn api_app_focus(State(app): State<Arc<App>>) -> Response {
    match &*crate::lock(&app.focus) {
        Some(focus) => {
            focus();
            Json(json!({"ok": true})).into_response()
        }
        None => error(StatusCode::NOT_FOUND, "no app window"),
    }
}

/// The system's own dialog for the work folder ("kind": "folder"), a
/// .raw to open ("kind": "raw") or a folder of planar raws ("kind": "planar"), starting in "start": {"path"}, null when
/// cancelled. Only the window app has one; a browser uses /api/browse.
pub async fn api_pick(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let Some(picker) = app.picker() else { return error(StatusCode::NOT_FOUND, "no app window") };
    let f = fields(&body);
    let kind = match f.get("kind").and_then(Value::as_str) {
        Some("folder") => crate::Pick::Folder,
        Some("raw") => crate::Pick::Raw,
        Some("planar") => crate::Pick::Planar,
        _ => return missing("kind"),
    };
    let start = f.get("start").and_then(Value::as_str).map(expand_user).filter(|p| p.is_dir());
    let path = tokio::task::spawn_blocking(move || picker(kind, start)).await.ok().flatten();
    Json(json!({"path": path.map(|p| p.to_string_lossy().into_owned())})).into_response()
}

/// Open the newer release's page in the default browser (the app window
/// cannot); elsewhere the page opens the returned URL itself.
pub async fn api_update_open(State(app): State<Arc<App>>) -> Response {
    let st = app.update_status();
    if let Some(install) = app.updater().filter(|_| st.as_ref().is_some_and(|s| s["install"] == true)) {
        // installing quits the app: not in the middle of a scan
        if app.device_busy() {
            return Json(json!({"busy": true})).into_response();
        }
        app.telemetry.event("update_install", "", json!({"latest": st.as_ref().map(|s| s["latest"].clone())}));
        install();
        return Json(json!({"installing": true})).into_response();
    }
    let url = st.as_ref().and_then(|s| s["url"].as_str()).map(str::to_string).unwrap_or_else(|| format!("{}/latest", update::RELEASES));
    app.telemetry.event("update_download", "", json!({"latest": st.as_ref().map(|s| s["latest"].clone())}));
    // Linux: the page shows the link instead
    let opened = cfg!(target_os = "macos") || cfg!(windows);
    if opened {
        paths::open(url.as_ref());
    }
    Json(json!({"opened": opened, "url": url})).into_response()
}

pub async fn api_performance(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let f = fields(&body);
    let Some(low_memory) = f.get("low_memory").and_then(Value::as_bool) else {
        return missing("low_memory");
    };
    match app.set_low_memory(low_memory) {
        Ok(on) => Json(json!({"low_memory": on})).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub async fn api_telemetry_consent(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let f = fields(&body);
    let (Some(usage), Some(crashes)) = (f.get("usage").and_then(Value::as_bool), f.get("crashes").and_then(Value::as_bool)) else {
        return missing("usage, crashes");
    };
    let state = app.telemetry.set_consent(usage, crashes);
    app.telemetry.event("consent", "", json!({"usage": usage, "crashes": crashes}));
    Json(state).into_response()
}

pub async fn api_telemetry_page(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let f = fields(&body);
    let Some(page) = f.get("page").and_then(Value::as_str) else { return missing("page") };
    app.telemetry.page(page);
    Json(json!({"ok": true})).into_response()
}

/// A JavaScript error in the page.
pub async fn api_telemetry_error(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let f = fields(&body);
    let s = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    app.telemetry.error("PageError", &s("message"), &s("stack"), &s("page"));
    Json(json!({"ok": true})).into_response()
}

#[cfg(test)]
mod report_tests {
    use super::*;

    #[test]
    fn report_mail() {
        assert_eq!(mail_encode("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
        let url = report_mailto("1.0.0", "windows x86_64", "F-135 #2233 (warm)");
        assert!(url.starts_with("mailto:jorsh@jor.sh?subject=Pakon%201.0.0%3A%20problem%20report&body="));
        assert!(url.contains("F-135%20%232233%20%28warm%29"));
        assert!(!url.contains(' ') && !url.contains('\n'));
    }
}
