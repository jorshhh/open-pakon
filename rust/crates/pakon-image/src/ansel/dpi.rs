//! Ansel's parameter files (`.dpi`): `key = value ...` lines, `#` comments, keys in any case.

use std::collections::HashMap;
use std::path::Path;

/// {lower-case key: values}.
pub type Dpi = HashMap<String, Vec<String>>;

/// An Ansel .dpi file as {lower-case key: values}.
pub fn read_dpi(path: &Path) -> Result<Dpi, String> {
    let d = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text: String = d.iter().map(|&b| b as char).collect(); // latin-1
    let mut vals = HashMap::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = line.split_once('=') {
            vals.insert(k.trim().to_lowercase(), v.split_whitespace().map(String::from).collect());
        }
    }
    Ok(vals)
}

/// The first value of `key` (any case).
pub fn first<'a>(dpi: &'a Dpi, key: &str) -> Result<&'a str, String> {
    dpi.get(&key.to_ascii_lowercase()).and_then(|v| v.first()).map(String::as_str).ok_or_else(|| format!("{key} missing from the .dpi"))
}

/// The first value of `key` as a number (`4095.` allowed).
pub fn num(dpi: &Dpi, key: &str) -> Result<f64, String> {
    let v = first(dpi, key)?;
    v.trim_end_matches('.').parse::<f64>().or_else(|_| v.parse::<f64>()).map_err(|e| format!("{key} = {v}: {e}"))
}

/// The first value of `key` as a switch.
pub fn flag(dpi: &Dpi, key: &str) -> Result<bool, String> {
    Ok(matches!(first(dpi, key)?.to_ascii_lowercase().as_str(), "true" | "1" | "yes"))
}
