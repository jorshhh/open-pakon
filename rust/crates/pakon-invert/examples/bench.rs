//! Memory and disk of the C API through the steps: `cargo run --release --example bench -- REPO FOLDER OUT`
//! (its work folder: OUT/work). Opens, cuts with the boxes found, previews every frame, exports them all
//! (TIFF and JPEG) into OUT, and prints per step its time, the process's peak memory footprint (what Activity
//! Monitor shows: mapped files not counted) and resident size, and the work folder's and OUT's peak size.
use std::ffi::{c_char, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

extern "C" fn progress(step: *const c_char, pct: f64) {
    let s = take(step as *mut c_char);
    if std::env::var_os("BENCH_TRACE").is_some() {
        eprintln!("    {:5.1}% {s:40} footprint {}", pct * 100.0, gb(usage().0));
    }
}

fn take(p: *mut c_char) -> String {
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    unsafe { pakon_invert::pf_free_string(p) };
    s
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Default)]
struct RusageInfoV2 {
    uuid: [u8; 16],
    user_time: u64,
    system_time: u64,
    pkg_idle_wkups: u64,
    interrupt_wkups: u64,
    pageins: u64,
    wired_size: u64,
    resident_size: u64,
    phys_footprint: u64,
    proc_start_abstime: u64,
    proc_exit_abstime: u64,
    child_user_time: u64,
    child_system_time: u64,
    child_pkg_idle_wkups: u64,
    child_interrupt_wkups: u64,
    child_pageins: u64,
    child_elapsed_abstime: u64,
    diskio_bytesread: u64,
    diskio_byteswritten: u64,
}

#[cfg(target_os = "macos")]
extern "C" {
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut RusageInfoV2) -> i32;
}

/// (footprint, resident, bytes written) of this process.
#[cfg(target_os = "macos")]
fn usage() -> (u64, u64, u64) {
    let mut r = RusageInfoV2::default();
    unsafe { proc_pid_rusage(std::process::id() as i32, 2, &mut r) };
    (r.phys_footprint, r.resident_size, r.diskio_byteswritten)
}

/// Measured on macOS only: elsewhere the memory columns read 0.
#[cfg(not(target_os = "macos"))]
fn usage() -> (u64, u64, u64) {
    (0, 0, 0)
}

fn dir_size(p: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else { return 0 };
    rd.flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            _ => 0,
        })
        .sum()
}

struct Peaks {
    foot: AtomicU64,
    res: AtomicU64,
    work: AtomicU64,
}

fn gb(b: u64) -> String {
    format!("{:.2} GB", b as f64 / 1e9)
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let c = |s: &str| CString::new(s).unwrap();
    let out = PathBuf::from(&a[2]);
    let work = out.join("work");
    std::fs::create_dir_all(&out).unwrap();

    let peaks = Arc::new(Peaks { foot: 0.into(), res: 0.into(), work: 0.into() });
    let stop = Arc::new(AtomicBool::new(false));
    {
        let (peaks, stop, out) = (peaks.clone(), stop.clone(), out.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let (f, r, _) = usage();
                peaks.foot.fetch_max(f, Ordering::Relaxed);
                peaks.res.fetch_max(r, Ordering::Relaxed);
                peaks.work.fetch_max(dir_size(&out), Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(50));
            }
        });
    }
    let step = |name: &str, f: &mut dyn FnMut() -> String| {
        let (_, _, w0) = usage();
        peaks.foot.store(0, Ordering::Relaxed);
        peaks.res.store(0, Ordering::Relaxed);
        peaks.work.store(0, Ordering::Relaxed);
        let t = Instant::now();
        let r = f();
        std::thread::sleep(Duration::from_millis(120));
        let (now, _, w1) = usage();
        println!(
            "{name:8} {:6.1}s  footprint {} (after {})  resident {}  out+work {}  written {}",
            t.elapsed().as_secs_f64(),
            gb(peaks.foot.load(Ordering::Relaxed)),
            gb(now),
            gb(peaks.res.load(Ordering::Relaxed)),
            gb(peaks.work.load(Ordering::Relaxed)),
            gb(w1 - w0),
        );
        if r.contains("\"ok\":false") {
            panic!("{name}: {r}");
        }
        r
    };

    let r = step("open", &mut || take(pakon_invert::pf_open(c(&a[0]).as_ptr(), c(&work.to_string_lossy()).as_ptr(), c(&a[1]).as_ptr(), Some(progress))));
    let v: serde_json::Value = serde_json::from_str(&r).unwrap();
    let scans = v["scans"].as_array().unwrap();
    let n = scans.len();
    let boxes: Vec<serde_json::Value> = scans.iter().map(|s| s["box"].clone()).collect();

    step("scans", &mut || {
        for i in 0..n {
            let mut len = 0usize;
            let p = pakon_invert::pf_scan_preview(i, 1600, &mut len);
            assert!(!p.is_null(), "{}", take(pakon_invert::pf_last_error()));
            unsafe { pakon_invert::pf_free_bytes(p, len) };
        }
        String::new()
    });

    step("frame", &mut || take(pakon_invert::pf_frame(c(&serde_json::to_string(&boxes).unwrap()).as_ptr(), c("psi3").as_ptr(), Some(progress))));

    step("previews", &mut || {
        for px in [400, 1000, 2000] {
            for i in 0..n {
                let mut len = 0usize;
                let p = pakon_invert::pf_preview(i, c("{}").as_ptr(), px, &mut len);
                assert!(!p.is_null(), "{}", take(pakon_invert::pf_last_error()));
                if i == 0 && px == 1000 {
                    std::fs::write(out.join("preview_0.jpg"), unsafe { std::slice::from_raw_parts(p, len) }).unwrap();
                }
                unsafe { pakon_invert::pf_free_bytes(p, len) };
            }
        }
        String::new()
    });

    let q = serde_json::json!({"out": out.join("export"), "formats": ["tiff", "jpeg"]}).to_string();
    step("export", &mut || take(pakon_invert::pf_export(c(&q).as_ptr(), Some(progress))));

    stop.store(true, Ordering::Relaxed);
    // BENCH_HOLD: wait here (for `heap` / `vmmap` on this process) until the file it names exists
    if let Some(f) = std::env::var_os("BENCH_HOLD") {
        eprintln!("holding, pid {}", std::process::id());
        while !Path::new(&f).exists() {
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    pakon_invert::pf_close();
}
