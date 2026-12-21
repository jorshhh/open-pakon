//! Export a folder as the app would from its saved session (pakon-invert.json, or an earlier build's inversion/roll.json: boxes, turns, mirrors, colour
//! edits, colour lock, sharpening, formats), with the colour engine given:
//! `cargo run --release --example export_session -- REPO FOLDER OUT ENGINE` (psi3, psi3premium, psi24).
//! Files go into OUT/TIFF and OUT/JPEG; the work folder is OUT/work, removed at the end.
use std::ffi::{c_char, CStr, CString};

fn take(p: *mut c_char) -> String {
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    unsafe { pakon_invert::pf_free_string(p) };
    s
}

extern "C" fn progress(step: *const c_char, pct: f64) {
    let s = take(step as *mut c_char);
    if s.starts_with("Exported frame") || s == "Done" {
        eprintln!("{:5.1}% {s}", pct * 100.0);
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (repo, folder, out, engine) = (&a[0], std::path::Path::new(&a[1]), std::path::Path::new(&a[2]), &a[3]);
    let c = |s: &str| CString::new(s).unwrap();
    let work = out.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let t = std::time::Instant::now();

    let r = take(pakon_invert::pf_open(c(repo).as_ptr(), c(&work.to_string_lossy()).as_ptr(), c(&folder.to_string_lossy()).as_ptr(), None));
    let v: serde_json::Value = serde_json::from_str(&r).unwrap();
    assert_eq!(v["ok"], true, "{r}");
    let scans = v["scans"].as_array().unwrap();

    let session: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(folder.join("pakon-invert.json")).or_else(|_| std::fs::read_to_string(folder.join("inversion/roll.json"))).expect("no session")).unwrap();
    let saved = |name: &serde_json::Value| session["frames"].as_array().and_then(|f| f.iter().find(|f| f["raw"] == *name).cloned());
    let boxes: Vec<serde_json::Value> = scans.iter().map(|s| saved(&s["name"]).map_or(s["box"].clone(), |f| f["box"].clone())).collect();
    let r = take(pakon_invert::pf_frame(c(&serde_json::to_string(&boxes).unwrap()).as_ptr(), c(engine).as_ptr(), Some(progress)));
    let f: serde_json::Value = serde_json::from_str(&r).unwrap();
    assert_eq!(f["ok"], true, "{r}");
    take(pakon_invert::pf_set_colour_lock(session["colour_lock"] == true));

    // the saved edits as the app sends them (lib/src/edit.dart: TLX units per click)
    let units = [("cr", "red", 25), ("mg", "green", 25), ("yb", "blue", 25), ("dn", "brightness", -25), ("ct", "contrast", 25), ("sat", "saturation", 1)];
    let edits: Vec<serde_json::Value> = f["frames"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, fr)| {
            let s = saved(&scans[i]["name"]);
            let mut e = serde_json::Map::new();
            if let Some(clicks) = s.as_ref().and_then(|f| f["edit"]["clicks"].as_object()) {
                for (k, json, unit) in units {
                    if let Some(n) = clicks.get(k).and_then(|v| v.as_i64()) {
                        e.insert(json.into(), (n * unit).into());
                    }
                }
            }
            let rotate = s.as_ref().and_then(|f| f["edit"]["rotate"].as_i64()).unwrap_or(fr["rotate"].as_i64().unwrap_or(0));
            e.insert("rotate".into(), rotate.into());
            for m in ["flip_h", "flip_v"] {
                if s.as_ref().is_some_and(|f| f["edit"][m] == true) {
                    e.insert(m.into(), true.into());
                }
            }
            serde_json::Value::Object(e)
        })
        .collect();
    let q = serde_json::json!({
        "out": out,
        "edits": edits,
        "sharpen": session["sharpen"].as_str().unwrap_or("off"),
        "formats": session["formats"].clone(),
    });
    let r = take(pakon_invert::pf_export(c(&q.to_string()).as_ptr(), Some(progress)));
    let e: serde_json::Value = serde_json::from_str(&r).unwrap();
    assert_eq!(e["ok"], true, "{r}");
    pakon_invert::pf_close();
    let _ = std::fs::remove_dir_all(&work);
    println!("{engine}: {} frames into {} ({:.1}s)", e["count"], out.display(), t.elapsed().as_secs_f64());
}
