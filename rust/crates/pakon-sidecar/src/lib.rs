//! The sidecar: one JSON file beside each raw, `<raw>.json` (`scan.raw` →
//! `scan.raw.json`; a folder of planar raws → `<folder>.json`), that holds
//! everything recorded about the raw, one section per kind:
//!
//! ```json
//! {
//!   "version": 1,
//!   "film": "c41",
//!   "format": "full",
//!   "flat": { ...calibration tables, row layout, scan duties },
//!   "dx": { ...film product code },
//!   "strips": { ...strip mode: each strip's rows and DX codes },
//!   "crops": { ...confirmed boxes and their Adjust edits }
//! }
//! ```
//!
//! New metadata about a raw goes in a section here, never in a file of its
//! own. `version` is the layout of the file; a change that older builds
//! cannot read raises [`VERSION`]. A file of a newer version is read as far
//! as it goes and never written.
//!
//! Older builds wrote each section to its own file (`<raw>.flat.json`,
//! `<raw>.film`, ...). [`get`] still reads those, and [`consolidate`] folds
//! them into the sidecar and removes them.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value};

/// The layout of the sidecar this build writes.
pub const VERSION: u64 = 1;

/// One kind of metadata about a raw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// Film type: c41 | bw | bwc41 | slide.
    Film,
    /// Picture format: full | half | pano.
    Format,
    /// The light calibration the raw was scanned with.
    Flat,
    /// The film's DX code read during the scan.
    Dx,
    /// Strip mode: each strip's raw rows and the DX frame numbers on it.
    Strips,
    /// The confirmed boxes and their Adjust edits, written at export.
    Crops,
    /// Photo details set in Export: `{"film", "dates": [{"at": <box centre row>, "date": "YYYY-MM-DD"}]}`.
    Details,
}

impl Section {
    pub const ALL: [Section; 7] = [Section::Film, Section::Format, Section::Flat, Section::Dx, Section::Strips, Section::Crops, Section::Details];

    /// The section's key in the sidecar.
    pub fn key(self) -> &'static str {
        match self {
            Section::Film => "film",
            Section::Format => "format",
            Section::Flat => "flat",
            Section::Dx => "dx",
            Section::Strips => "strips",
            Section::Crops => "crops",
            Section::Details => "details",
        }
    }

    /// The suffix of the file older builds wrote this section to.
    fn legacy_suffix(self) -> &'static str {
        match self {
            Section::Film => ".film",
            Section::Format => ".format",
            Section::Flat => ".flat.json",
            Section::Dx => ".dx.json",
            Section::Strips => ".strips.json",
            Section::Crops => ".crops.json",
            Section::Details => ".details.json", // never written: new with the sidecar
        }
    }

    /// `.film` and `.format` held one word and a newline.
    fn legacy_is_word(self) -> bool {
        matches!(self, Section::Film | Section::Format)
    }
}

/// One writer at a time: each write reads the file, changes a section and
/// replaces it.
static LOCK: Mutex<()> = Mutex::new(());

/// `raw.with_name(raw.name + suffix)`: a file beside `raw`.
pub fn beside(raw: &Path, suffix: &str) -> PathBuf {
    let mut s = raw.as_os_str().to_owned();
    s.push(suffix);
    s.into()
}

/// The sidecar of `raw`.
pub fn path(raw: &Path) -> PathBuf {
    beside(raw, ".json")
}

/// The file an older build wrote `section` to.
pub fn legacy_path(raw: &Path, section: Section) -> PathBuf {
    beside(raw, section.legacy_suffix())
}

/// The sidecar's sections; None when there is none, Err when it cannot be
/// read.
fn load(raw: &Path) -> Result<Option<Map<String, Value>>, String> {
    let p = path(raw);
    let text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", p.display())),
    };
    match serde_json::from_str(&text) {
        Ok(Value::Object(m)) => Ok(Some(m)),
        Ok(_) => Err(format!("{}: not a JSON object", p.display())),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

fn read_legacy(raw: &Path, section: Section) -> Option<Value> {
    let text = std::fs::read_to_string(legacy_path(raw, section)).ok()?;
    if section.legacy_is_word() {
        let word = text.trim();
        return (!word.is_empty()).then(|| Value::String(word.to_string()));
    }
    serde_json::from_str(&text).ok()
}

/// The sidecar's version (0 for a file without one).
fn version_of(m: &Map<String, Value>) -> u64 {
    m.get("version").and_then(Value::as_u64).unwrap_or(0)
}

/// The raw's `section`: from the sidecar, else from the file an older build
/// wrote it to. None when neither has it.
pub fn get(raw: &Path, section: Section) -> Option<Value> {
    let from_sidecar = match load(raw) {
        Ok(m) => m.and_then(|mut m| m.remove(section.key())),
        Err(e) => {
            eprintln!("sidecar not read: {e}");
            None
        }
    };
    from_sidecar.or_else(|| read_legacy(raw, section))
}

/// The raw's `section` as a string (the film type, the format).
pub fn get_str(raw: &Path, section: Section) -> Option<String> {
    get(raw, section)?.as_str().map(str::to_string)
}

/// The sidecar text: `version` first, then the sections in [`Section::ALL`]
/// order, then any other key, each on one line.
fn render(m: &Map<String, Value>) -> String {
    let mut keys: Vec<&str> = vec!["version"];
    keys.extend(Section::ALL.iter().map(|s| s.key()));
    let mut lines = Vec::new();
    let mut put = |k: &str, v: &Value| lines.push(format!("  {}: {}", Value::String(k.to_string()), v));
    for k in &keys {
        if let Some(v) = m.get(*k) {
            put(k, v);
        }
    }
    for (k, v) in m {
        if !keys.contains(&k.as_str()) {
            put(k, v);
        }
    }
    format!("{{\n{}\n}}\n", lines.join(",\n"))
}

/// Replace the sidecar with `m` (written beside it, then renamed over it).
fn store(raw: &Path, m: &Map<String, Value>) -> Result<(), String> {
    let p = path(raw);
    let tmp = beside(raw, ".json.tmp");
    std::fs::write(&tmp, render(m)).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &p).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", p.display())
    })
}

/// The sidecar to change: the current one, or an empty one; refused when a
/// newer build wrote it or it cannot be read.
fn load_for_write(raw: &Path) -> Result<Map<String, Value>, String> {
    let m = load(raw)?.unwrap_or_default();
    let v = version_of(&m);
    if v > VERSION {
        return Err(format!("{}: written by a newer version of the app (sidecar version {v}, this build writes {VERSION})", path(raw).display()));
    }
    Ok(m)
}

/// Record `value` as the raw's `section`. The file an older build wrote the
/// section to goes: the sidecar now has it.
pub fn set(raw: &Path, section: Section, value: Value) -> Result<(), String> {
    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = load_for_write(raw)?;
    m.insert("version".into(), VERSION.into());
    m.insert(section.key().into(), value);
    store(raw, &m)?;
    let _ = std::fs::remove_file(legacy_path(raw, section));
    Ok(())
}

/// Fold the files an older build wrote beside the raw into its sidecar and
/// remove them. A section the sidecar already has wins; a file that cannot
/// be read stays where it is. Returns how many files were folded in.
pub fn consolidate(raw: &Path) -> Result<usize, String> {
    let found: Vec<Section> = Section::ALL.into_iter().filter(|s| legacy_path(raw, *s).is_file()).collect();
    if found.is_empty() {
        return Ok(0);
    }
    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = load_for_write(raw)?;
    let mut folded = Vec::new();
    for s in found {
        if m.contains_key(s.key()) {
            folded.push(s);
        } else if let Some(v) = read_legacy(raw, s) {
            m.insert(s.key().into(), v);
            folded.push(s);
        }
    }
    if folded.is_empty() {
        return Ok(0);
    }
    m.insert("version".into(), VERSION.into());
    store(raw, &m)?;
    for s in &folded {
        let _ = std::fs::remove_file(legacy_path(raw, *s));
    }
    Ok(folded.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pakon-sidecar-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn files(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn sections_go_in_one_versioned_file() {
        let d = temp("set");
        let raw = d.join("scan.raw");
        assert_eq!(get(&raw, Section::Film), None);
        set(&raw, Section::Flat, json!({"line_px": 30, "dark": [[1.5, 2.0]]})).unwrap();
        set(&raw, Section::Film, json!("slide")).unwrap();
        set(&raw, Section::Film, json!("bw")).unwrap();
        assert_eq!(get_str(&raw, Section::Film).as_deref(), Some("bw"));
        assert_eq!(get(&raw, Section::Flat).unwrap()["dark"], json!([[1.5, 2.0]]));
        assert_eq!(files(&d), ["scan.raw.json"]);
        let text = std::fs::read_to_string(path(&raw)).unwrap();
        assert!(text.starts_with("{\n  \"version\": 1,\n  \"film\": \"bw\",\n  \"flat\": {"), "{text}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_old_folder_is_consolidated() {
        let d = temp("old");
        let raw = d.join("scan.raw");
        std::fs::write(&raw, b"").unwrap();
        std::fs::write(d.join("scan.raw.film"), "slide\n").unwrap();
        std::fs::write(d.join("scan.raw.format"), "pano\n").unwrap();
        std::fs::write(d.join("scan.raw.flat.json"), r#"{"version": 1, "line_px": 30}"#).unwrap();
        std::fs::write(d.join("scan.raw.dx.json"), r#"{"version": 1, "product": 105, "generation": 3}"#).unwrap();
        std::fs::write(d.join("scan.raw.strips.json"), r#"{"version": 1, "row_samples": 9, "strips": []}"#).unwrap();
        std::fs::write(d.join("scan.raw.crops.json"), r#"{"rows": 100, "centres": [10], "widths": [40]}"#).unwrap();
        // read before consolidating: the old files still answer
        assert_eq!(get_str(&raw, Section::Format).as_deref(), Some("pano"));
        assert_eq!(consolidate(&raw).unwrap(), 6);
        assert_eq!(files(&d), ["scan.raw", "scan.raw.json"]);
        assert_eq!(get_str(&raw, Section::Film).as_deref(), Some("slide"));
        assert_eq!(get(&raw, Section::Dx).unwrap()["product"], json!(105));
        assert_eq!(get(&raw, Section::Crops).unwrap()["centres"], json!([10]));
        assert_eq!(consolidate(&raw).unwrap(), 0, "nothing left to fold");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_sidecar_wins_and_a_broken_old_file_stays() {
        let d = temp("wins");
        let raw = d.join("scan.raw");
        set(&raw, Section::Film, json!("bw")).unwrap();
        std::fs::write(d.join("scan.raw.film"), "slide\n").unwrap();
        std::fs::write(d.join("scan.raw.crops.json"), "{not json").unwrap();
        assert_eq!(get_str(&raw, Section::Film).as_deref(), Some("bw"));
        assert_eq!(consolidate(&raw).unwrap(), 1);
        assert_eq!(files(&d), ["scan.raw.crops.json", "scan.raw.json"]);
        assert_eq!(get_str(&raw, Section::Film).as_deref(), Some("bw"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_newer_sidecar_is_read_but_never_written() {
        let d = temp("newer");
        let raw = d.join("scan.raw");
        let newer = format!("{{\"version\": {}, \"film\": \"bw\", \"lens\": 50}}", VERSION + 1);
        std::fs::write(path(&raw), &newer).unwrap();
        std::fs::write(d.join("scan.raw.format"), "half\n").unwrap();
        assert_eq!(get_str(&raw, Section::Film).as_deref(), Some("bw"));
        assert!(set(&raw, Section::Film, json!("c41")).is_err());
        assert!(consolidate(&raw).is_err());
        assert_eq!(std::fs::read_to_string(path(&raw)).unwrap(), newer);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn unknown_keys_are_kept() {
        let d = temp("keys");
        let raw = d.join("scan.raw");
        std::fs::write(path(&raw), r#"{"version": 1, "note": "keep"}"#).unwrap();
        set(&raw, Section::Format, json!("full")).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(path(&raw)).unwrap()).unwrap();
        assert_eq!(v, json!({"version": 1, "format": "full", "note": "keep"}));
        let _ = std::fs::remove_dir_all(&d);
    }
}
