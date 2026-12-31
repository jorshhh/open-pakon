//! An open-pakon scan through pakon-roll with an FDIA engine: prescan, export the first frames, Adjust previews.
//!     [PAKON_FDIA_FITTED=1] cargo run --release --example export -- RAW OUT [fdia|fdia8] [N]
use std::path::{Path, PathBuf};
use pakon_fdia::engine::{with_x, X_HT_HIGH, X_HT_MODE, X_HT_SHADOW};

use pakon_image::colour::Adjust;
use pakon_image::framing::Format;
use pakon_roll::*;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (raw, out) = (PathBuf::from(&a[0]), PathBuf::from(&a[1]));
    let id = a.get(2).cloned().unwrap_or("fdia".into());
    let n: usize = a.get(3).and_then(|v| v.parse().ok()).unwrap_or(3);
    pakon_fdia::engine::register(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."));
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut env = Env::from_env(&repo, None);
    env.work_dir = out.join("work");
    env.engine = (id != "oem").then(|| id.clone());
    let t = std::time::Instant::now();
    let meta = prescan(&env, &raw, FilmKind::C41, Format::Full, None).unwrap();
    eprintln!("prescan {:.1}s, {} frames, eeprom {:?}", t.elapsed().as_secs_f64(), meta.centres.len(), env.eeprom_dir);
    let f = |v: [f64; 3]| v.map(|x| x as f32);
    // PAKON_FDIA_FITTED=1: every frame's Hyper Tone as fitted (the FDIA app's default), not the auto rule
    let fitted = std::env::var("PAKON_FDIA_FITTED").is_ok_and(|v| v == "1")
        .then(|| vec![with_x(Adjust::default(), &[(X_HT_MODE, 1)]).clean(); n.min(meta.centres.len())]);
    let req = ExportRequest {
        ribbon: PathBuf::from(&meta.ribbon), base: f(meta.base), centres: meta.centres[..n.min(meta.centres.len())].to_vec(), widths: None,
        rotate: 90, frame_w: meta.frame_w, rpd_balance: meta.rpd_balance.map(|b| b.map(f)),
        roll_centres: Some(meta.centres.clone()), film: FilmKind::C41, flare: meta.flare.map(f), dx_film: None, ice: false,
        sba_dpi: meta.sba_dpi.clone(), scene_dmin: meta.scene_dmin, adjustments: fitted, orient: None, engine: None, leader: meta.leader.map(f), duty_ratio: meta.duty_ratio.map(f),
        ..Default::default()
    };
    let t = std::time::Instant::now();
    for fr in export_frames(&env, &req, None).unwrap() { println!("{}", fr.jpg.display()); }
    eprintln!("export {:.1}s", t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    let pv = previewer(&env, &req, None).unwrap();
    eprintln!("previewer {:.1}s", t.elapsed().as_secs_f64());
    let adj = |a: Adjust| a.clean();
    let cases = [
        ("rest", None),
        ("bright+4", adj(Adjust { brightness: 100, ..Default::default() })),
        ("red+4", adj(Adjust { red: 100, ..Default::default() })),
        ("green+4", adj(Adjust { green: 100, ..Default::default() })),
        ("blue+4", adj(Adjust { blue: 100, ..Default::default() })),
        ("contrast+4", adj(Adjust { contrast: 100, ..Default::default() })),
        ("sat+5", adj(Adjust { saturation: 5, ..Default::default() })),
        ("sharp3", adj(Adjust { sharpness: 200, ..Default::default() })),
        ("ht_fitted", adj(with_x(Adjust::default(), &[(X_HT_MODE, 1)]))),
        ("ht_high+30", adj(with_x(Adjust::default(), &[(X_HT_HIGH, 30)]))),
        ("ht_high-30", adj(with_x(Adjust::default(), &[(X_HT_HIGH, -30)]))),
        ("ht_shadow+30", adj(with_x(Adjust::default(), &[(X_HT_SHADOW, 30)]))),
        ("ht_shadow-30", adj(with_x(Adjust::default(), &[(X_HT_SHADOW, -30)]))),
    ];
    for (name, a) in cases {
        let t = std::time::Instant::now();
        let j = pv.jpeg(0, a.as_ref(), Orient::default(), PREVIEW_PX).unwrap();
        eprintln!("preview {name}: {} bytes, {:.0} ms", j.len(), t.elapsed().as_secs_f64() * 1e3);
        std::fs::write(out.join(format!("pv_{name}.jpg")), j).unwrap();
    }
}
