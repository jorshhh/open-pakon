//! A folder through the steps with the boxes found, everything written out for looking at:
//! `cargo run --release --example inspect -- REPO FOLDER OUT` (work folder: OUT/work).
//! Then frames_locked/: the frames with one balance for the roll.
//! OUT/scans/NN.jpg: each scan whole (quick inversion); OUT/frames/NN.jpg: each frame rendered; scans.json.
use std::ffi::{c_char, CStr, CString};

fn take(p: *mut c_char) -> String {
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    pakon_film::pf_free_string(p);
    s
}

fn bytes(p: *mut u8, len: usize) -> Vec<u8> {
    assert!(!p.is_null(), "{}", take(pakon_film::pf_last_error()));
    let v = unsafe { std::slice::from_raw_parts(p, len) }.to_vec();
    pakon_film::pf_free_bytes(p, len);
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
    let r = take(pakon_film::pf_open(c(&a[0]).as_ptr(), c(&out.join("work").to_string_lossy()).as_ptr(), c(&a[1]).as_ptr(), None));
    let v: serde_json::Value = serde_json::from_str(&r).unwrap();
    assert_eq!(v["ok"], true, "{r}");
    println!("open {:.1}s", t.elapsed().as_secs_f64());
    std::fs::write(out.join("scans.json"), serde_json::to_string_pretty(&v["scans"]).unwrap()).unwrap();
    let scans = v["scans"].as_array().unwrap();
    for (i, s) in scans.iter().enumerate() {
        println!("{:2} {} {}x{} box {} base {}", i + 1, s["name"], s["w"], s["h"], s["box"], s["base"]);
        let mut len = 0;
        let jpg = bytes(pakon_film::pf_scan_preview(i, 900, &mut len), len);
        std::fs::write(out.join(format!("scans/{:02}.jpg", i + 1)), jpg).unwrap();
    }
    let boxes: Vec<serde_json::Value> = scans.iter().map(|s| s["box"].clone()).collect();
    let r = take(pakon_film::pf_frame(c(&serde_json::to_string(&boxes).unwrap()).as_ptr(), c("psi3").as_ptr(), None));
    let f: serde_json::Value = serde_json::from_str(&r).unwrap();
    assert_eq!(f["ok"], true, "{r}");
    for (i, fr) in f["frames"].as_array().unwrap().iter().enumerate() {
        let edit = format!(r#"{{"rotate": {}}}"#, fr["rotate"]);
        let mut len = 0;
        let jpg = bytes(pakon_film::pf_preview(i, c(&edit).as_ptr(), 900, &mut len), len);
        std::fs::write(out.join(format!("frames/{:02}.jpg", i + 1)), jpg).unwrap();
    }
    // one balance for the roll
    let r = take(pakon_film::pf_set_colour_lock(true));
    println!("colour lock {r}");
    std::fs::create_dir_all(out.join("frames_locked")).unwrap();
    for (i, fr) in f["frames"].as_array().unwrap().iter().enumerate() {
        let edit = format!(r#"{{"rotate": {}}}"#, fr["rotate"]);
        let mut len = 0;
        let jpg = bytes(pakon_film::pf_preview(i, c(&edit).as_ptr(), 900, &mut len), len);
        std::fs::write(out.join(format!("frames_locked/{:02}.jpg", i + 1)), jpg).unwrap();
    }
    println!("done {:.1}s", t.elapsed().as_secs_f64());
}
