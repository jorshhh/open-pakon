//! A folder through the steps with the boxes found, everything written out for looking at:
//! `cargo run --release --example inspect -- REPO FOLDER OUT` (work folder: OUT/work).
//! Then frames_locked/: the frames with one balance for the roll.
//! OUT/scans/NN.jpg: each scan whole (quick inversion); OUT/frames/NN.jpg: each frame rendered; scans.json.
//! When FOLDER has a session (pakon-invert.json, or an earlier build's inversion/roll.json), its boxes and turns are used instead of the found ones,
//! and frames_saved/ has each frame with its saved colour edits (with the roll's colour lock as saved).
//! INSPECT_INSET: the measure inset (0..0.45; default the session's, else 0).
//! INSPECT_PX: frames_saved/'s long side (default 900; 6000 for full size). INSPECT_ENGINE: psi3 (default),
//! psi3premium or psi24.
use std::ffi::{c_char, CStr, CString};

fn take(p: *mut c_char) -> String {
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    unsafe { pakon_invert::pf_free_string(p) };
    s
}

fn bytes(p: *mut u8, len: usize) -> Vec<u8> {
    assert!(!p.is_null(), "{}", take(pakon_invert::pf_last_error()));
    let v = unsafe { std::slice::from_raw_parts(p, len) }.to_vec();
    unsafe { pakon_invert::pf_free_bytes(p, len) };
    v
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let c = |s: &str| CString::new(s).unwrap();
    let out = std::path::Path::new(&a[2]);
    for d in ["scans", "frames", "work"] {
        std::fs::create_dir_all(out.join(d)).unwrap();
    }
    let t = std::time::Instant::now();
    let r = take(pakon_invert::pf_open(c(&a[0]).as_ptr(), c(&out.join("work").to_string_lossy()).as_ptr(), c(&a[1]).as_ptr(), None));
    let v: serde_json::Value = serde_json::from_str(&r).unwrap();
    assert_eq!(v["ok"], true, "{r}");
    println!("open {:.1}s", t.elapsed().as_secs_f64());
    std::fs::write(out.join("scans.json"), serde_json::to_string_pretty(&v["scans"]).unwrap()).unwrap();
    let scans = v["scans"].as_array().unwrap();
    for (i, s) in scans.iter().enumerate() {
        println!("{:2} {} {}x{} box {} base {}", i + 1, s["name"], s["w"], s["h"], s["box"], s["base"]);
        let mut len = 0;
        let jpg = bytes(pakon_invert::pf_scan_preview(i, 900, &mut len), len);
        std::fs::write(out.join(format!("scans/{:02}.jpg", i + 1)), jpg).unwrap();
    }
    // the session's boxes and edits, matched to the scans by file name (a scan not in it: found box, no edit)
    let session: Option<serde_json::Value> = std::fs::read_to_string(std::path::Path::new(&a[1]).join("pakon-invert.json"))
        .or_else(|_| std::fs::read_to_string(std::path::Path::new(&a[1]).join("inversion/roll.json")))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let saved = |name: &serde_json::Value| -> Option<serde_json::Value> {
        session.as_ref()?["frames"].as_array()?.iter().find(|f| f["raw"] == *name).cloned()
    };
    println!("session: {}", if session.is_some() { "saved (its boxes)" } else { "none (found boxes)" });
    let boxes: Vec<serde_json::Value> = scans.iter().map(|s| saved(&s["name"]).map_or(s["box"].clone(), |f| f["box"].clone())).collect();
    // the turn: the session's, else what framing found
    let turn = |i: usize, found: &serde_json::Value| saved(&scans[i]["name"]).and_then(|f| f["edit"]["rotate"].as_i64()).unwrap_or(found.as_i64().unwrap_or(0));
    // the measure inset: INSPECT_INSET (0..0.45), else the session's
    let inset = std::env::var("INSPECT_INSET").ok().and_then(|v| v.parse::<f64>().ok()).or_else(|| session.as_ref()?["measure_inset"].as_f64()).unwrap_or(0.0);
    println!("measure inset {inset}");
    let boxes = serde_json::json!({"boxes": boxes, "measure_inset": inset});
    let r = take(pakon_invert::pf_frame(c(&serde_json::to_string(&boxes).unwrap()).as_ptr(), c(&std::env::var("INSPECT_ENGINE").unwrap_or_else(|_| "psi3".into())).as_ptr(), None));
    let f: serde_json::Value = serde_json::from_str(&r).unwrap();
    assert_eq!(f["ok"], true, "{r}");
    for (i, fr) in f["frames"].as_array().unwrap().iter().enumerate() {
        let edit = format!(r#"{{"rotate": {}}}"#, turn(i, &fr["rotate"]));
        let mut len = 0;
        let jpg = bytes(pakon_invert::pf_preview(i, c(&edit).as_ptr(), 900, &mut len), len);
        std::fs::write(out.join(format!("frames/{:02}.jpg", i + 1)), jpg).unwrap();
    }
    // one balance for the roll
    let r = take(pakon_invert::pf_set_colour_lock(true));
    println!("colour lock {r}");
    std::fs::create_dir_all(out.join("frames_locked")).unwrap();
    for (i, fr) in f["frames"].as_array().unwrap().iter().enumerate() {
        let edit = format!(r#"{{"rotate": {}}}"#, turn(i, &fr["rotate"]));
        let mut len = 0;
        let jpg = bytes(pakon_invert::pf_preview(i, c(&edit).as_ptr(), 900, &mut len), len);
        std::fs::write(out.join(format!("frames_locked/{:02}.jpg", i + 1)), jpg).unwrap();
    }
    if let Some(sess) = session.as_ref() {
        // the saved edits, as the app sends them (lib/src/edit.dart: TLX units per click), under the saved lock
        let lock = sess["colour_lock"] == true;
        take(pakon_invert::pf_set_colour_lock(lock));
        std::fs::create_dir_all(out.join("frames_saved")).unwrap();
        let units = [("cr", "red", 25), ("mg", "green", 25), ("yb", "blue", 25), ("dn", "brightness", -25), ("ct", "contrast", 25), ("sat", "saturation", 1)];
        for (i, fr) in f["frames"].as_array().unwrap().iter().enumerate() {
            let mut e = serde_json::Map::new();
            let s = saved(&scans[i]["name"]);
            if let Some(clicks) = s.as_ref().and_then(|f| f["edit"]["clicks"].as_object()) {
                for (k, json, unit) in units {
                    if let Some(n) = clicks.get(k).and_then(|v| v.as_i64()) {
                        e.insert(json.into(), (n * unit).into());
                    }
                }
            }
            e.insert("rotate".into(), turn(i, &fr["rotate"]).into());
            for m in ["flip_h", "flip_v"] {
                if s.as_ref().is_some_and(|f| f["edit"][m] == true) {
                    e.insert(m.into(), true.into());
                }
            }
            let mut len = 0;
            let px = std::env::var("INSPECT_PX").ok().and_then(|v| v.parse().ok()).unwrap_or(900);
            let jpg = bytes(pakon_invert::pf_preview(i, c(&serde_json::Value::Object(e).to_string()).as_ptr(), px, &mut len), len);
            std::fs::write(out.join(format!("frames_saved/{:02}.jpg", i + 1)), jpg).unwrap();
        }
    }
    println!("done {:.1}s", t.elapsed().as_secs_f64());
}
