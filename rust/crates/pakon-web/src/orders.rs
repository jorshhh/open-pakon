//! The work folder and the lab-style order counter (port of `web/orders.py`).
//!
//! Every scan is an order: it gets the next order ID and its own folder
//! under the work folder, and the raw is named for the time the scan
//! started: `~/pakon/000042/2026-10-11-14-30-scan.raw`.
//!
//! The work folder (default `~/pakon`) and the next order ID are kept in
//! `settings.json`. An ID is used up when a scan starts, whether or not the
//! scan succeeds. The counter also skips past any order folder already in
//! the work folder, so two installs sharing one work folder never write
//! into the same order.
//!
//! The operator can instead give the scan an order of their own, e.g. the
//! number on a lab's order sticker (#95). It names the folder as typed and
//! leaves the counter alone; a name already taken gets `-2`, `-3`, ...

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Map, Value};

use crate::paths::{expand_user, home, resolve};

const ID_DIGITS: usize = 6;
/// Longest custom order name.
const ORDER_MAX: usize = 64;

/// A custom order name as typed, trimmed; `None` when blank. Letters,
/// digits, space, `-`, `_` and `.`, not starting with `.` or ending in `.`
/// or space, so it is one plain folder name on every platform.
pub fn custom_order(s: &str) -> Result<Option<String>, String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    if s.chars().count() > ORDER_MAX {
        return Err(format!("order number is longer than {ORDER_MAX} characters"));
    }
    if let Some(c) = s.chars().find(|c| !(c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))) {
        return Err(format!("order number can't contain \"{c}\" (use letters, digits, spaces, - _ .)"));
    }
    if s.starts_with('.') || s.ends_with('.') {
        return Err("order number can't start or end with \".\"".into());
    }
    // Windows refuses these as folder names, with or without an extension
    let stem = s.split('.').next().unwrap_or(s).trim_end().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        return Err(format!("\"{s}\" can't be a folder name on Windows"));
    }
    Ok(Some(s.to_string()))
}

#[derive(Default)]
struct SettingsCache {
    loaded: bool,
    stamp: Option<(Option<SystemTime>, u64)>,
    data: Arc<Map<String, Value>>,
    /// Cached scan of `work_dir` for the highest 6-digit order folder (display-only `next_order`).
    dir_scan: Option<(PathBuf, Option<SystemTime>, Instant, Option<u64>)>,
}

pub struct Settings {
    path: PathBuf,
    lock: Mutex<()>,
    cache: Mutex<SettingsCache>,
}

fn file_stamp(path: &Path) -> Option<(Option<SystemTime>, u64)> {
    std::fs::metadata(path).ok().map(|m| (m.modified().ok(), m.len()))
}

fn io<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

impl Settings {
    pub fn new(path: PathBuf) -> Settings {
        Settings { path, lock: Mutex::new(()), cache: Mutex::new(SettingsCache::default()) }
    }

    fn load(&self) -> Arc<Map<String, Value>> {
        let stamp = file_stamp(&self.path);
        {
            let c = crate::lock(&self.cache);
            if c.loaded && c.stamp == stamp {
                return c.data.clone();
            }
        }
        let data = Arc::new(
            std::fs::read_to_string(&self.path).ok().and_then(|t| serde_json::from_str::<Map<String, Value>>(&t).ok()).unwrap_or_default(),
        );
        let mut c = crate::lock(&self.cache);
        c.loaded = true;
        c.stamp = stamp;
        c.data = data.clone();
        data
    }

    fn save(&self, data: &Map<String, Value>) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(data).map_err(io)?).map_err(io)?;
        std::fs::rename(&tmp, &self.path).map_err(io)?;
        let mut c = crate::lock(&self.cache);
        c.loaded = true;
        c.stamp = file_stamp(&self.path);
        c.data = Arc::new(data.clone());
        c.dir_scan = None;
        Ok(())
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        crate::lock(&self.lock)
    }

    fn work_dir_of(data: &Map<String, Value>) -> PathBuf {
        match data.get("work_dir").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            Some(d) => expand_user(d),
            None => home().join("pakon"),
        }
    }

    pub fn work_dir(&self) -> PathBuf {
        Self::work_dir_of(&self.load())
    }

    pub fn set_work_dir(&self, path: &Path) -> Result<(), String> {
        let _g = self.guard();
        let mut data = (*self.load()).clone();
        data.insert("work_dir".into(), Value::String(path.to_string_lossy().into_owned()));
        self.save(&data)
    }

    pub fn low_memory(&self) -> bool {
        self.load().get("low_memory").and_then(Value::as_bool).unwrap_or(false)
    }

    pub fn set_low_memory(&self, on: bool) -> Result<(), String> {
        self.set_setting("low_memory", Value::Bool(on))
    }

    /// Where a roll's saved exports go: the raw's own folder when that is a
    /// folder inside the work folder (a scan's order folder), else a folder
    /// named after the raw in the work folder. Each format gets a subfolder
    /// there (jpeg/, tiff/, raw/).
    pub fn export_dir(&self, raw: &Path) -> PathBuf {
        let base = resolve(&self.work_dir());
        let raw = resolve(raw);
        let folder = raw.parent().unwrap_or(Path::new("")).to_path_buf();
        if folder != base && folder.starts_with(&base) {
            return folder;
        }
        base.join(raw.file_stem().unwrap_or_default())
    }

    /// Highest 6-digit numeric subfolder in `base`, checking the filename before stat'ing.
    fn scan_max_taken(base: &Path) -> Option<u64> {
        std::fs::read_dir(base)
            .ok()?
            .flatten()
            .filter_map(|e| {
                let name = e.file_name();
                let s = name.to_str()?;
                // Check 6 ASCII digits before hitting the filesystem for file_type/is_dir.
                if s.len() != ID_DIGITS || !s.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let is_dir = match e.file_type() {
                    Ok(ft) if ft.is_dir() => true,
                    Ok(ft) if ft.is_symlink() => e.path().is_dir(),
                    _ => false,
                };
                is_dir.then(|| s.parse::<u64>().ok()).flatten()
            })
            .max()
    }

    /// Cached version of [`Self::scan_max_taken`] keyed by `(base, dir mtime)` with a 15s TTL
    /// fallback (handles coarse mtime granularity on some filesystems).
    fn cached_max_taken(&self, base: &Path) -> Option<u64> {
        let mtime = std::fs::metadata(base).ok().and_then(|m| m.modified().ok());
        {
            let c = crate::lock(&self.cache);
            if let Some((ref p, mt, at, taken)) = c.dir_scan {
                if p == base && mt == mtime && at.elapsed() < Duration::from_secs(15) {
                    return taken;
                }
            }
        }
        let taken = Self::scan_max_taken(base);
        crate::lock(&self.cache).dir_scan = Some((base.to_path_buf(), mtime, Instant::now(), taken));
        taken
    }

    /// The stored counter, moved past the highest order folder in `base`.
    fn next_id(data: &Map<String, Value>, base: &Path) -> u64 {
        let n = data.get("next_order").and_then(Value::as_u64).unwrap_or(1);
        n.max(Self::scan_max_taken(base).map_or(0, |t| t + 1))
    }

    /// Both `work_dir` and the display `next_order` from a single cached settings read.
    pub fn work_dir_and_next_order(&self) -> (PathBuf, String) {
        let data = self.load();
        let base = Self::work_dir_of(&data);
        let n = data.get("next_order").and_then(Value::as_u64).unwrap_or(1);
        let taken = self.cached_max_taken(&base);
        let id = n.max(taken.map_or(0, |t| t + 1));
        (base, format!("{id:0ID_DIGITS$}"))
    }

    /// The ID the next scan will get (for display; does not use it up).
    pub fn next_order(&self) -> String {
        self.work_dir_and_next_order().1
    }

    /// Create the order folder in the work folder and return (id, raw
    /// path, `<order>/<order>.raw`): `custom` (from [`custom_order`]) as given, with `-2`, `-3`, ...
    /// when taken; else, or when `custom` is the next ID itself (the page
    /// prefills it), the next ID, used up.
    pub fn new_order(&self, custom: Option<&str>) -> Result<(String, PathBuf), String> {
        let _g = self.guard();
        let mut data = (*self.load()).clone();
        let base = Self::work_dir_of(&data);
        std::fs::create_dir_all(&base).map_err(io)?;
        let next = Self::next_id(&data, &base);
        if let Some(name) = custom.filter(|&c| c != format!("{next:0ID_DIGITS$}")) {
            for k in 1u32.. {
                let order = if k == 1 { name.to_string() } else { format!("{name}-{k}") };
                let folder = base.join(&order);
                match std::fs::create_dir(&folder) {
                    Ok(()) => {
                        crate::lock(&self.cache).dir_scan = None;
                        let raw = folder.join(format!("{order}.raw"));
                        return Ok((order, raw));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(io(e)),
                }
            }
        }
        let n = next;
        let order = format!("{n:0ID_DIGITS$}");
        let folder = base.join(&order);
        std::fs::create_dir(&folder).map_err(io)?;
        data.insert("next_order".into(), Value::from(n + 1));
        self.save(&data)?;
        let raw = folder.join(format!("{order}.raw"));
        Ok((order, raw))
    }

    /// Another module's value in settings.json (the telemetry choice).
    pub fn setting(&self, key: &str) -> Option<Value> {
        self.load().get(key).cloned()
    }

    pub fn set_setting(&self, key: &str, value: Value) -> Result<(), String> {
        let _g = self.guard();
        let mut data = (*self.load()).clone();
        data.insert(key.into(), value);
        self.save(&data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pakon-web-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        resolve(&d)
    }

    #[test]
    fn orders_count_up_and_skip_taken_folders() {
        let d = temp("orders");
        let s = Settings::new(d.join("data").join("settings.json"));
        let work = d.join("work");
        std::fs::create_dir_all(work.join("000007")).unwrap();
        std::fs::create_dir_all(work.join("notes")).unwrap();
        s.set_work_dir(&work).unwrap();
        assert_eq!(s.work_dir(), work);
        assert_eq!(s.next_order(), "000008");
        let (id, raw) = s.new_order(None).unwrap();
        assert_eq!(id, "000008");
        assert_eq!(raw.parent().unwrap(), work.join("000008"));
        assert_eq!(raw, work.join("000008").join("000008.raw"));
        assert!(work.join("000008").is_dir());
        assert_eq!(s.next_order(), "000009");
        // the stored counter wins when it is ahead of the folders
        s.set_setting("next_order", Value::from(40)).unwrap();
        assert_eq!(s.next_order(), "000040");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn custom_orders_name_the_folder_and_leave_the_counter() {
        let d = temp("custom");
        let s = Settings::new(d.join("settings.json"));
        let work = d.join("work");
        s.set_work_dir(&work).unwrap();
        assert_eq!(s.next_order(), "000001");
        // the prefilled next number, sent back unedited, uses the counter
        assert_eq!(s.new_order(Some("000001")).unwrap().0, "000001");
        assert_eq!(s.next_order(), "000002");
        let (id, raw) = s.new_order(Some("LAB 4471-A")).unwrap();
        assert_eq!(id, "LAB 4471-A");
        assert_eq!(raw.parent().unwrap(), work.join("LAB 4471-A"));
        // the same sticker again (a second strip): its own folder
        assert_eq!(s.new_order(Some("LAB 4471-A")).unwrap().0, "LAB 4471-A-2");
        assert_eq!(s.new_order(Some("LAB 4471-A")).unwrap().0, "LAB 4471-A-3");
        // a long numeric sticker does not move the counter; a 6-digit one does
        s.new_order(Some("123456789")).unwrap();
        assert_eq!(s.next_order(), "000002");
        assert_eq!(s.new_order(None).unwrap().0, "000002");
        s.new_order(Some("000050")).unwrap();
        assert_eq!(s.next_order(), "000051");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn custom_order_names() {
        assert_eq!(custom_order("  "), Ok(None));
        assert_eq!(custom_order(" A-12_3.4 "), Ok(Some("A-12_3.4".into())));
        assert_eq!(custom_order("Pedido 7"), Ok(Some("Pedido 7".into())));
        assert_eq!(custom_order("CONTACT"), Ok(Some("CONTACT".into())));
        assert_eq!(custom_order("COM"), Ok(Some("COM".into())));
        for bad in ["../x", "a/b", "a\\b", "c:d", ".hidden", "trail.", "a*b", "a?b", "<a>", "a|b", "a\"b", "con", "NUL.txt", "com1", "Lpt9"] {
            assert!(custom_order(bad).is_err(), "{bad}");
        }
        assert!(custom_order(&"9".repeat(65)).is_err());
        assert!(custom_order(&"9".repeat(64)).is_ok());
    }

    #[test]
    fn export_dir_like_python() {
        let d = temp("export");
        let s = Settings::new(d.join("settings.json"));
        let work = d.join("work");
        std::fs::create_dir_all(work.join("000001")).unwrap();
        std::fs::create_dir_all(d.join("elsewhere")).unwrap();
        s.set_work_dir(&work).unwrap();
        // a scan's order folder
        assert_eq!(s.export_dir(&work.join("000001").join("a-scan.raw")), work.join("000001"));
        // a raw from somewhere else, or loose in the work folder
        assert_eq!(s.export_dir(&d.join("elsewhere").join("roll.raw")), work.join("roll"));
        assert_eq!(s.export_dir(&work.join("loose.raw")), work.join("loose"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn settings_keep_other_keys() {
        let d = temp("settings");
        let s = Settings::new(d.join("settings.json"));
        s.set_setting("telemetry", serde_json::json!({"usage": true})).unwrap();
        s.set_work_dir(&d).unwrap();
        assert_eq!(s.setting("telemetry"), Some(serde_json::json!({"usage": true})));
        assert_eq!(s.setting("missing"), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
