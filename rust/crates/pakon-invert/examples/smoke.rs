//! Smoke test of the C API through the steps: `cargo run --release --example smoke -- REPO FOLDER OUT`
//! (its work folder: OUT/work). Opens, cuts with the boxes found, previews frame 1, exports frames 1-2.
use std::ffi::{c_char, CStr, CString};

extern "C" fn progress(step: *const c_char, pct: f64) {
    eprintln!("{:5.1}% {}", pct * 100.0, take(step as *mut c_char));
}

fn take(p: *mut c_char) -> String {
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    unsafe { pakon_invert::pf_free_string(p) };
    s
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let c = |s: &str| CString::new(s).unwrap();
    let work = std::path::Path::new(&a[2]).join("work");
    std::fs::create_dir_all(&a[2]).unwrap();

    let t = std::time::Instant::now();
    let r = take(pakon_invert::pf_open(c(&a[0]).as_ptr(), c(&work.to_string_lossy()).as_ptr(), c(&a[1]).as_ptr(), Some(progress)));
    println!("open ({:.1}s): {r}", t.elapsed().as_secs_f64());
    let v: serde_json::Value = serde_json::from_str(&r).unwrap();
    let boxes: Vec<serde_json::Value> = v["scans"].as_array().unwrap().iter().map(|s| s["box"].clone()).collect();

    let t = std::time::Instant::now();
    let r = take(pakon_invert::pf_frame(c(&serde_json::to_string(&boxes).unwrap()).as_ptr(), c("psi3").as_ptr(), Some(progress)));
    println!("frame ({:.1}s): {}", t.elapsed().as_secs_f64(), &r[..r.len().min(160)]);

    let t = std::time::Instant::now();
    let mut len = 0usize;
    let p = pakon_invert::pf_preview(0, c("{}").as_ptr(), 1000, &mut len);
    assert!(!p.is_null(), "{}", take(pakon_invert::pf_last_error()));
    std::fs::write(format!("{}/preview_0.jpg", a[2]), unsafe { std::slice::from_raw_parts(p, len) }).unwrap();
    unsafe { pakon_invert::pf_free_bytes(p, len) };
    println!("preview ({:.2}s): {len} bytes", t.elapsed().as_secs_f64());

    let t = std::time::Instant::now();
    let q = format!(r#"{{"out": "{}", "frames": [0, 1], "formats": ["tiff", "jpeg"]}}"#, a[2]);
    let r = take(pakon_invert::pf_export(c(&q).as_ptr(), Some(progress)));
    println!("export ({:.1}s): {r}", t.elapsed().as_secs_f64());
}
