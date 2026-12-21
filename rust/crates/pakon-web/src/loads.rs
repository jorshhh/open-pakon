//! Which warm scanners Pakon started itself. The firmware is RAM-only and
//! the same Kodak image whoever loads it, so a warm scanner looks the same
//! whether Pakon, TLX or PakonScan loaded it. What differs is the state the
//! other software leaves in the controllers until the scanner is switched
//! off, which can make our light calibration fail (#82). A firmware load
//! re-enumerates the scanner at a new USB address, so a warm scanner at an
//! address Pakon did not load to was started by something else (or on
//! another computer).

use std::path::PathBuf;
use std::sync::Mutex;

use pakon_usb::device::{self, DevInfo};
use serde_json::{json, Value};

/// Loads kept: enough for a day of power cycles.
const KEEP: usize = 16;

#[derive(Default)]
struct LoadsCache {
    loaded: bool,
    stamp: Option<(Option<std::time::SystemTime>, u64)>,
    entries: Vec<Value>,
}

pub struct Loads {
    path: PathBuf,
    lock: Mutex<LoadsCache>,
}

/// The one warm scanner, if there is exactly one; Err when USB can't be listed.
pub fn warm_device() -> Result<Option<DevInfo>, device::UsbError> {
    let warm: Vec<DevInfo> = device::list()?.into_iter().filter(|d| device::is_warm_id(d.vid, d.pid)).collect();
    Ok(<[DevInfo; 1]>::try_from(warm).ok().map(|[d]| d))
}

fn file_stamp(path: &std::path::Path) -> Option<(Option<std::time::SystemTime>, u64)> {
    std::fs::metadata(path).ok().map(|m| (m.modified().ok(), m.len()))
}

impl Loads {
    pub fn new(path: PathBuf) -> Loads {
        Loads { path, lock: Mutex::new(LoadsCache::default()) }
    }

    fn refresh_cache(&self, cache: &mut LoadsCache) {
        let stamp = file_stamp(&self.path);
        if cache.loaded && cache.stamp == stamp {
            return;
        }
        let entries = std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["loads"].as_array().cloned())
            .unwrap_or_default();
        cache.loaded = true;
        cache.stamp = stamp;
        cache.entries = entries;
    }

    fn matches(entry: &Value, dev: &DevInfo) -> bool {
        entry.get("bus").and_then(Value::as_str) == Some(dev.bus.as_str())
            && entry.get("address").and_then(Value::as_u64) == Some(dev.address as u64)
    }

    /// Note a scanner Pakon just loaded (best effort).
    pub fn record(&self, dev: &DevInfo) {
        let mut cache = crate::lock(&self.lock);
        self.refresh_cache(&mut cache);
        let mut loads = cache.entries.clone();
        loads.retain(|l| !Self::matches(l, dev));
        loads.push(json!({"bus": dev.bus, "address": dev.address, "at": chrono::Local::now().to_rfc3339()}));
        let skip = loads.len().saturating_sub(KEEP);
        let loads: Vec<Value> = loads.into_iter().skip(skip).collect();
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = self.path.with_extension("tmp");
        let text = serde_json::to_string_pretty(&json!({"loads": loads})).unwrap_or_default();
        if std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &self.path)).is_ok() {
            cache.loaded = true;
            cache.stamp = file_stamp(&self.path);
            cache.entries = loads;
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    /// Whether Pakon loaded this warm scanner's firmware.
    pub fn ours(&self, dev: &DevInfo) -> bool {
        let mut cache = crate::lock(&self.lock);
        self.refresh_cache(&mut cache);
        cache.entries.iter().any(|l| Self::matches(l, dev))
    }

    /// Whether an already-discovered warm scanner was started by other software.
    pub fn foreign_for(&self, warm: Option<&DevInfo>) -> Option<bool> {
        warm.map(|d| !self.ours(d))
    }

    /// Some(true) when the one warm scanner was started by other software;
    /// None without exactly one warm scanner.
    pub fn foreign(&self) -> Option<bool> {
        warm_device().ok().flatten().map(|d| !self.ours(&d))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(bus: &str, address: u8) -> DevInfo {
        DevInfo { vid: 0x0f05, pid: 0xf135, bus: bus.into(), address, class: 0, version: 0 }
    }

    #[test]
    fn records_and_matches() {
        let dir = std::env::temp_dir().join(format!("pakon-loads-{}", std::process::id()));
        let l = Loads::new(dir.join("firmware-loads.json"));
        assert!(!l.ours(&dev("8", 31)));
        l.record(&dev("8", 31));
        assert!(l.ours(&dev("8", 31)));
        assert!(!l.ours(&dev("8", 32)), "TLX re-enumerates it at another address");
        assert!(!l.ours(&dev("1", 31)));
        for a in 40..40 + KEEP as u8 + 3 {
            l.record(&dev("8", a));
        }
        assert!(!l.ours(&dev("8", 31)), "old loads age out");
        assert!(l.ours(&dev("8", 40 + KEEP as u8 + 2)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
