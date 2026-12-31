//! Measurements on a live open-pakon scan: open-gate pixels in the roll's crops, what they do to FDIA's roll
//! light, and the leader's film base (picture::film_base) beside the frame-derived level.
//!     cargo run --release --example measure -- RAW WORK
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ndarray::{s, ArrayView3, Axis};
use ndarray_npy::ViewNpyExt;
use pakon_fdia::roll::lin_from_ribbon;
use pakon_fdia::{engine::scan_of, FdiaAssets, FdiaRoll};
use pakon_image::framing::{self, Format};
use pakon_roll::*;

/// Open gate on the flat-fielded ribbon (pakon_image: RAW_BLACK 300, gate ~64300).
const GATE: f64 = 64300.0;

fn inset(c: ArrayView3<u16>, p: f64) -> ArrayView3<u16> {
    let (h, w, _) = c.dim();
    let (dy, dx) = ((h as f64 * p) as usize, (w as f64 * p) as usize);
    c.slice_move(s![dy..h - dy, dx..w - dx, ..])
}

fn upright(a: ArrayView3<u16>) -> ArrayView3<u16> { let mut v = a; v.swap_axes(0, 1); v.invert_axis(Axis(0)); v }

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (raw, work) = (PathBuf::from(&a[0]), PathBuf::from(&a[1]));
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut env = Env::from_env(&repo, None);
    env.work_dir = work;
    let meta = prescan(&env, &raw, FilmKind::C41, Format::Full, None).unwrap();
    let f = std::fs::File::open(&meta.ribbon).unwrap();
    let mm = unsafe { memmap2::Mmap::map(&f).unwrap() };
    let rgb = ArrayView3::<u16>::view_npy(&mm).unwrap();
    let rows = rgb.len_of(Axis(0));
    let fw = meta.frame_w as i64;
    let crops: Vec<ArrayView3<u16>> = meta.centres.iter().map(|&c| {
        let r1 = ((c - fw / 2).max(0) + fw).min(rows as i64);
        let r0 = (r1 - fw).max(0);
        upright(rgb.slice(s![r0 as usize..r1 as usize, .., ..]))
    }).collect();
    let (h, w, _) = crops[0].dim();
    println!("{} frames, crop {}x{}, ribbon {}x{}", crops.len(), h, w, rows, rgb.len_of(Axis(1)));

    // open-gate pixels: any channel at >= 90 % of the gate
    let near = |v: u16| v as f64 >= 0.9 * GATE;
    println!("\nframe  gate px %   in 2% border %   G p99.9 full   G p99.9 inset2%");
    let p999 = |c: ArrayView3<u16>| { let mut v: Vec<f64> = c.index_axis(Axis(2), 1).iter().map(|&x| lin_from_ribbon(x)).collect(); v.sort_by(f64::total_cmp); v[((v.len() - 1) as f64 * 0.999) as usize] };
    for (i, c) in crops.iter().enumerate() {
        let gate: usize = c.outer_iter().flat_map(|r| r.outer_iter().map(|p| p.iter().any(|&v| near(v)) as usize).collect::<Vec<_>>()).sum();
        let core = inset(c.view(), 0.02);
        let gate_core: usize = core.outer_iter().flat_map(|r| r.outer_iter().map(|p| p.iter().any(|&v| near(v)) as usize).collect::<Vec<_>>()).sum();
        let n = (h * w) as f64;
        println!("{:>5}  {:>9.4}   {:>14.4}   {:>12.5}   {:>15.5}", i + 1, 100.0 * gate as f64 / n, 100.0 * (gate - gate_core) as f64 / n, p999(c.view()), p999(core));
    }

    // FDIA roll: crops as they are vs inset 2 % on every side
    let assets = Arc::new(FdiaAssets::load(pakon_fdia::assets::default_dir()).unwrap());
    let m = assets.profile_matrix(pakon_fdia::roll::BaseOpts::from_env(&assets).profile);  // the reference unit: the matrix as fitted
    let pool = rayon::ThreadPoolBuilder::new().num_threads(3).build().unwrap();
    let roll_of = |p: f64| pool.install(|| FdiaRoll::new(assets.clone(), crops.len(), m, |i| Ok(scan_of(inset(crops[i].view(), p))))).unwrap();
    let (r0, r2) = (roll_of(0.0), roll_of(0.02));
    println!("\nroll light       level                      base_d");
    println!("as cropped   {:?}   {:?}", r0.light.level.map(|v| (v * 1e5).round() / 1e5), r0.light.base_d.map(|v| (v * 1e4).round() / 1e4));
    println!("inset 2%     {:?}   {:?}", r2.light.level.map(|v| (v * 1e5).round() / 1e5), r2.light.base_d.map(|v| (v * 1e4).round() / 1e4));
    let (ff0, ff2) = (r0.ff_for(true).unwrap(), r2.ff_for(true).unwrap());
    let offs: Vec<String> = ff0.iter().zip(&ff2).map(|(a, b)| format!("{:.1}/{:.1}", a.off, b.off)).collect();
    println!("off per frame, as cropped/inset: {}", offs.join(" "));
    let dmax = |k: fn(&fdia_core::analysis::FrameFinal) -> f64| ff0.iter().zip(&ff2).map(|(a, b)| (k(a) - k(b)).abs()).fold(0.0, f64::max);
    println!("analysis, largest change over frames: off {:.4}  coff {:.4}  g {:.4}", dmax(|f| f.off), dmax(|f| f.coff), dmax(|f| f.g));

    // HYPER_TONE: the fitted rule ('flags') against the auto rule, per frame (at rest)
    let (fl, au) = (pakon_fdia::Controls::default(), pakon_fdia::Controls { ht: pakon_fdia::HtMode::Auto, ..Default::default() });
    let mut line = Vec::new();
    for i in 0..r0.len() {
        let (f, a) = (r0.ht_table(i, &fl).unwrap(), r0.ht_table(i, &au).unwrap());
        line.push(format!("{}:{}{}{}", i + 1, if f.is_some() { 'F' } else { '-' }, if a.is_some() { 'A' } else { '-' }, if f.is_some() && a.is_some() && f != a { "*" } else { "" }));
    }
    println!("\nHYPER_TONE on (F fitted, A auto, * tables differ): {}", line.join(" "));

    // leader
    let rows_per_mm = framing::geometry(rgb.len_of(Axis(1)), Format::Full).1 as f64 / 36.0;
    match meta.first_frame.and_then(|ff| pakon_image::ansel::picture::film_base(rgb.view(), ff, rows_per_mm, 1.0, 2.0)) {
        Some(b) => {
            let l = b.map(|v| lin_from_ribbon(v.round() as u16));
            println!("\nleader base raw16 {:?} -> lin {:?}", b.map(|v| v.round()), l.map(|v| (v * 1e5).round() / 1e5));
            println!("frame level (as cropped)    lin {:?}   leader/level {:?}", r0.light.level.map(|v| (v * 1e5).round() / 1e5), std::array::from_fn::<f64, 3, _>(|c| ((l[c] / r0.light.level[c]) * 1e4).round() / 1e4));
            let lt = fdia_core::light::roll_light(&[r0.light.level], None, assets.c41_base, Some(l), None).unwrap();
            println!("white with the leader as base_level {:?} (frames {:?}); log10 ratio {:?}", lt.white.map(|v| (v * 1e5).round() / 1e5), r0.light.white.map(|v| (v * 1e5).round() / 1e5), std::array::from_fn::<f64, 3, _>(|c| ((lt.white[c] / r0.light.white[c]).log10() * 1e4).round() / 1e4));
        }
        None => println!("\nleader: no film base (first frame {:?})", meta.first_frame),
    }
}
