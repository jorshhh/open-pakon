//! OEM scene balance against tools/oem_sba.py (rust/tools/golden_sba.py at git tag python-final
//! writes the reference into $PAKON_GOLDEN from $PAKON_GOLDEN_FULL's roll).

use std::path::PathBuf;
use std::time::Instant;

use ndarray::{s, Array1, Array2, Array3, Array4, Axis};
use ndarray_npy::read_npy;
use pakon_oem::sba;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

#[test]
fn dpi_for_follows_sba_map() {
    let dir = sba::sba_dir(&repo());
    let f = |p, g| sba::dpi_for(&dir, p, g, sba::SOURCE_NEGATIVE_35).unwrap();
    assert_eq!(f(None, None), "sba-CN-default.dpi");
    assert_eq!(f(Some(78), Some(13)), "sba-CN-default-78-13.dpi");
    assert_eq!(f(Some(78), Some(12)), "sba-CN-default.dpi");
    assert_eq!(f(Some(96), Some(14)), "sba-CN-default-96-1.dpi");
    assert_eq!(f(Some(43), Some(2)), "sba-CN-default-43-1.dpi");
}

/// Runs the emulator once: on an x86_64 build this catches a Unicorn with
/// the wrong host code generator (it crashed every Intel Mac, 1.0.2).
#[test]
fn sba_loads() {
    let dll = sba::default_dll(&repo());
    if !dll.is_file() {
        eprintln!("skipped: no {}", dll.display());
        return;
    }
    sba::Sba::new(&dll, &sba::sba_dir(&repo()), "sba-CN-default.dpi").unwrap();
}

#[test]
fn sba_matches_python() {
    let (Some(gold), Some(full)) = (std::env::var_os("PAKON_GOLDEN"), std::env::var_os("PAKON_GOLDEN_FULL")) else { return };
    let gold = PathBuf::from(gold);
    if !gold.join("sba.json").is_file() {
        eprintln!("skipped: make the reference with rust/tools/golden_sba.py (git tag python-final)");
        return;
    }
    let j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(gold.join("sba.json")).unwrap()).unwrap();
    let rgb: Array3<u16> = read_npy(PathBuf::from(full)).unwrap();
    let negmat: Array2<f32> = read_npy(gold.join("negmat.npy")).unwrap();
    let lut: Array1<f32> = read_npy(gold.join("lut.npy")).unwrap();
    let m: [[f32; 10]; 3] = std::array::from_fn(|c| std::array::from_fn(|k| negmat[(c, k)]));
    let lut = lut.to_vec();
    let length = j["length"].as_u64().unwrap() as usize;
    let starts: Vec<usize> = j["starts"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as usize).collect();

    let t = Instant::now();
    let imgs: Vec<Array3<i16>> =
        starts.iter().map(|&s0| sba::analysis_image(rgb.slice(s![s0..s0 + length, .., ..]), &m, &lut)).collect();
    eprintln!("analysis: {} frames in {:?}", imgs.len(), t.elapsed());
    let want: Array4<i16> = read_npy(gold.join("sba_analysis.npy")).unwrap();
    for (i, img) in imgs.iter().enumerate() {
        assert_eq!(img, &want.index_axis(Axis(0), i), "analysis image {i}");
    }

    let base = sba::film_base(rgb.view(), starts[0], j["rows_per_mm"].as_f64().unwrap(), 1.0, 2.0).unwrap();
    assert_eq!(serde_json::json!(base), j["base"]);
    let dmin = sba::film_base_rpd(base, &m, &lut);
    assert_eq!(serde_json::json!(dmin), j["dmin"]);

    let dir = sba::sba_dir(&repo());
    let dll = sba::default_dll(&repo());
    let dpi = j["dpi"].as_str().unwrap();
    let t = Instant::now();
    let shifts = sba::roll_shifts(&dll, &dir, &imgs[..5], dpi, Some(&imgs), Some(dmin)).unwrap();
    eprintln!("roll balance in {:?}: {shifts:?}", t.elapsed());
    assert_eq!(serde_json::json!(shifts), j["shifts"]);
    let solo = sba::roll_shifts(&dll, &dir, &imgs[..3], dpi, None, None).unwrap();
    assert_eq!(serde_json::json!(solo), j["solo"]);
}

#[test]
fn scp_params_read_the_oem_file() {
    let p = sba::ScpParams::read(&sba::scp_dpi(&sba::sba_dir(&repo()))).unwrap();
    let want = sba::ScpParams {
        use_scp: true,
        offset_option: 2,
        visual_weighting: true,
        modify_dmin: true,
        proportional_correction: 0.7,
        slope_delta_threshold: 0.30,
    };
    assert_eq!(p, want);
}

/// The SCP stage on a synthetic roll: zero-pivot, rising LUTs within 12 bits. (This roll has too few
/// near-neutral samples for FOS's grey-axis solve, so FOS reports no axis and the LUTs stay near the
/// identity; `kcdfs::tests::psi3_scp_builder_matches_psi24` covers non-trivial LUTs.)
#[test]
fn scp_stage_on_a_synthetic_roll() {
    let dll = sba::default_dll(&repo());
    if !dll.is_file() {
        eprintln!("skipped: no {}", dll.display());
        return;
    }
    let dir = sba::sba_dir(&repo());
    let frames: Vec<Array3<i16>> = [-80i16, -30, 0, 40, 90, 20]
        .iter()
        .map(|&ev| {
            Array3::from_shape_fn((sba::ANALYSIS_H, sba::ANALYSIS_W, 3), |(y, x, c)| {
                let d = ((x as i16 - 96) * 6 + (y as i16 - 64) * 4 + ev) as f32;
                ([700.0f32, 1050.0, 1250.0][c] + d * [1.0, 1.0, 1.4][c]).clamp(200.0, 3800.0) as i16
            })
        })
        .collect();
    let dmin = Some([380, 760, 1020]);
    let p = sba::ScpParams::read(&sba::scp_dpi(&dir)).unwrap();
    let (plain, none) = sba::roll_balance(&dll, &dir, &frames, "sba-CN-default.dpi", None, dmin, None).unwrap();
    assert!(none.is_none());
    assert_eq!(plain, sba::roll_shifts(&dll, &dir, &frames, "sba-CN-default.dpi", None, dmin).unwrap());
    let (shifts, luts) = sba::roll_balance(&dll, &dir, &frames, "sba-CN-default.dpi", None, dmin, Some(&p)).unwrap();
    let luts = luts.expect("SCP LUTs with a FOS");
    for lut in luts.iter() {
        assert_eq!(lut[0], 0, "zero pivot");
        assert!(lut.windows(2).all(|w| w[0] <= w[1]), "rising");
    }
    assert!(luts.iter().all(|l| l.iter().all(|&v| v <= 4095)));
    eprintln!("slopes at 2048: {:?}; shifts without {plain:?} with {shifts:?}", luts.iter().map(|l| l[2048] as f64 / 2048.0).collect::<Vec<_>>());
    // A roll too short for FOS has no SCP stage.
    let (_, short) = sba::roll_balance(&dll, &dir, &frames[..2], "sba-CN-default.dpi", None, dmin, Some(&p)).unwrap();
    assert!(short.is_none());
}

/// A short roll whose frames mostly lie far from the film base's colour: FOS takes its middle colour from all
/// of them (`orderFpoUseExpandedSatLimit`, 1 in every shipped .dpi). It reads that from the block it is given,
/// so without the whole block the option does nothing.
#[test]
fn fos_reads_the_expanded_saturation_limit() {
    let repo = repo();
    let (dll, dir) = (sba::default_dll(&repo), sba::sba_dir(&repo));
    if !dll.is_file() {
        eprintln!("skipped: no {}", dll.display());
        return;
    }
    // Patches of varied density and slight colour, each frame with its own strength of one cast, beside a strip
    // of clear film.
    let frames: Vec<Array3<i16>> = [100.0f64, 300.0, 330.0, 360.0, 390.0, 420.0, 450.0, 480.0]
        .iter()
        .enumerate()
        .map(|(i, &cast)| {
            Array3::from_shape_fn((sba::ANALYSIS_H, sba::ANALYSIS_W, 3), |(y, x, c)| {
                if x < 16 {
                    return 600;
                }
                let noise = |k: usize| (((y / 8 * 31 + x / 8 * 17 + i * 101 + k * 57 + 7) * 2654435761) >> 7) % 1000;
                let v = 900.0 + noise(0) as f64 * 1.2 + (noise(c + 1) as f64 - 500.0) * 0.15 + cast * [0.9, -0.1, -0.8][c];
                v.clamp(0.0, 4095.0) as i16
            })
        })
        .collect();
    let off = std::env::temp_dir().join(format!("pakon-fos-option-{}.dpi", std::process::id()));
    let mut text = std::fs::read(dir.join("SbaDPI/sba-CN-default.dpi")).unwrap();
    text.extend_from_slice(b"\norderFpoUseExpandedSatLimit = 0\n"); // the last of equal keys counts
    std::fs::write(&off, text).unwrap();
    let shifts = |dpi: &str| sba::roll_shifts(&dll, &dir, &frames, dpi, None, None).unwrap();
    let (shipped, without) = (shifts("sba-CN-default.dpi"), shifts(off.to_str().unwrap()));
    std::fs::remove_file(&off).unwrap();
    eprintln!("shipped {shipped:?}, without the option {without:?}");
    assert_ne!(shipped, without, "FOS did not read the option");
}
