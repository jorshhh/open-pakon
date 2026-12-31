//! Parity gate: FdiaRoll against fdia-port's renders of the same TLX raws.
//! PAKON_FDIA_PARITY=<dir with meta.json, r16_KK.npy, r8_KK.npy>. Skipped when unset.
//!
//! Handles both:
//! - Legacy baseline bundles (`parity_out/{max800,superia200}`): `frames` array of `{path, header}`,
//!   recipe=old, class_stage=false.
//! - Extended bundles (`parity_out/<roll>_<case>`): `roll_files` array, explicit `recipe`, `class_stage`,
//!   `faces`, `uo`, `uo_under`, `uo_over`, plus per-frame intermediates (`cls_off`, `cls_on`, `face_records`,
//!   `uo_words`, `uo_gb`, `uo_d_delta`, `uo_off`, `uo_coff`, `uo_g`).
//! - Mode A bundles (`<roll>_base_*`): `base_mode: true`, the fit `tag`, and an optional `base_density` (SetBaseDensity
//!   only, as Python's `set_base_mode(True, base_density=...)`); the roll opens with those. The UNDER_OVER intermediates
//!   (`per_frame.uo_*`, recorded with base words since fdia-port 49d4abd) are checked as for UNDER_OVER, and also
//!   against the rendered `per_frame.ht.r16.uo`.

use std::sync::Arc;

use pakon_fdia::{
    roll::{lin_from_tlx, BaseOpts, Recipe},
    Controls, FdiaAssets, FdiaRoll, Profile, Scan,
};
use serde_json::Value;

fn load_tlx(path: &str, w: usize, h: usize, off: usize) -> Scan {
    let b = std::fs::read(path).unwrap();
    let v: Vec<u16> = b[off..off + w * h * 6]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    let mut lin = vec![0f64; w * h * 3];
    for c in 0..3 {
        for i in 0..w * h {
            lin[i * 3 + c] = lin_from_tlx(v[c * w * h + i]);
        }
    }
    Scan { lin, h, w }
}

/// A plain little-endian .npy (u1 / <u2, C order): the raw values.
fn npy(path: &std::path::Path) -> (String, Vec<u8>) {
    let b = std::fs::read(path).unwrap();
    let hl = u16::from_le_bytes([b[8], b[9]]) as usize;
    let head = String::from_utf8_lossy(&b[10..10 + hl]).to_string();
    assert!(head.contains("'fortran_order': False"), "{}", head);
    let descr = head
        .split("'descr': '")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap()
        .to_string();
    (descr, b[10 + hl..].to_vec())
}

#[test]
fn parity_with_fdia_port() {
    let Some(dir) = std::env::var_os("PAKON_FDIA_PARITY") else {
        eprintln!("PAKON_FDIA_PARITY unset: skipped");
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let meta: Value = serde_json::from_slice(&std::fs::read(dir.join("meta.json")).unwrap()).unwrap();
    let assets = Arc::new(FdiaAssets::load(pakon_fdia::assets::default_dir()).unwrap());

    let is_extended = meta.get("roll_files").is_some();
    let file_arr = if is_extended {
        meta["roll_files"].as_array().unwrap()
    } else {
        meta["frames"].as_array().unwrap()
    };
    let frames: Vec<(String, usize, usize, usize)> = file_arr
        .iter()
        .map(|f| {
            let path = f["path"].as_str().unwrap().to_string();
            if let Some(h) = f["header"].as_array() {
                (
                    path,
                    h[0].as_u64().unwrap() as usize,
                    h[1].as_u64().unwrap() as usize,
                    h[2].as_u64().unwrap() as usize,
                )
            } else {
                // Standard Pakon TLX .raw: 16-byte header, 3000x2000 planar u16
                (path, 3000, 2000, 16)
            }
        })
        .collect();

    let recipe = match meta.get("recipe").and_then(|v| v.as_str()) {
        Some("lib") => Recipe::Lib,
        Some("old") => Recipe::Old,
        None => Recipe::Old,
        Some(other) => panic!("unknown recipe in meta.json: {other}"),
    };
    let class_stage = meta
        .get("class_stage")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let faces_on = meta
        .get("faces")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let uo = meta.get("uo").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
    let uo_under = meta.get("uo_under").and_then(|v| v.as_u64()).map(|v| v as u8);
    let uo_over = meta.get("uo_over").and_then(|v| v.as_u64()).map(|v| v as u8);
    let base_mode = meta.get("base_mode").and_then(|v| v.as_bool()).unwrap_or(false);
    let tag = meta.get("tag").and_then(|v| v.as_str()).expect("meta.json: no tag").to_string();
    // "scanner": the profile the bundle was recorded with.
    let profile = meta.get("scanner").and_then(|v| v.as_str()).map(|s| Profile::parse(s).unwrap_or_else(|| panic!("unknown scanner {s:?} in meta.json"))).expect("meta.json: no scanner");
    assert!(assets.has_profile(profile), "bundle lacks profile {}", profile.name());
    let base_density = meta.get("base_density").and_then(|v| v.as_array()).map(|a| {
        let v: Vec<f64> = a.iter().map(|x| x.as_f64().unwrap()).collect();
        [v[0], v[1], v[2]]
    });
    // pixel_base "supplied" (fdia-port b65cfa9): base_density is the roll's film base for the pixels and SetBaseDensity,
    // through roll_light as the open-gate base; otherwise it only replaces SetBaseDensity (set_base_mode(base_density=)).
    let supplied = meta.get("pixel_base").and_then(|v| v.as_str()) == Some("supplied");
    let base = if supplied {
        BaseOpts { profile, base_mode, fit: Some(tag.clone()), base_density: None, film_base_density: Some(base_density.expect("pixel_base supplied without base_density")) }
    } else {
        BaseOpts { profile, base_mode, fit: Some(tag.clone()), base_density, film_base_density: None }
    };

    let load = |i: usize| -> Result<Scan, String> {
        let (p, w, h, o) = &frames[i];
        Ok(load_tlx(p, *w, *h, *o))
    };
    let m = assets.profile_matrix(profile);  // the reference unit: the matrix as fitted
    let roll = FdiaRoll::new_with_opts_base(assets.clone(), frames.len(), m, None, recipe, class_stage, base.clone(), load).unwrap();
    assert_eq!(roll.base_mode, base_mode, "base_mode");
    assert_eq!(roll.fit.tag, tag, "fit tag");
    assert_eq!(roll.profile, profile, "profile");

    // 1. Roll light & matrix
    let f3 = |k: &str| -> Vec<f64> {
        meta[k].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect()
    };
    assert_eq!(roll.light.white.to_vec(), f3("white"), "white");
    assert_eq!(roll.light.base_d.to_vec(), f3("base_d"), "base_d");
    assert_eq!(roll.matrix.to_vec(), f3("matrix"), "matrix");
    // FilmAnl's window check runs on pre-NegaInput codes on both sides: meta light.fuji.pre_codes (Python uo_base) is
    // RollLight.film_base; meta light.uo_base_lat (fdia-port 9449deb; `light.film_base` before it) is uo_base's lat-space
    // codes. Bundles recorded before uo_base had `pre_codes` (fdia-port 118473f) store pre-NegaInput codes there, so
    // they are skipped.
    if let Some(fuji) = meta.get("light").and_then(|l| l.get("fuji")).filter(|f| f.get("pre_codes").is_some()) {
        let codes = |v: &Value| -> Option<Vec<i64>> { v.as_array().map(|a| a.iter().map(|x| x.as_i64().unwrap()).collect()) };
        if base.base_density.is_none() {
            assert_eq!(roll.light.film_base.map(|c| c.to_vec()), codes(&fuji["pre_codes"]), "film_base (pre-NegaInput)");
        }
        // fdia-port's recorder (`_roll_light_meta`) calls `S.uo_base()` with the state's first fit tag, which can
        // differ from the case's fit; the render itself uses the case's fit.
        let want = codes(meta["light"].get("uo_base_lat").unwrap_or(&meta["light"]["film_base"]));
        let got = roll.uo_base(&roll.fit.x).unwrap().map(|c| c.to_vec());
        let rec_fit = assets.fit(profile.fit_tag(true)).map(|f| f.x).unwrap_or_else(|_| roll.fit.x.clone());
        let got_rec = roll.uo_base(&rec_fit).unwrap().map(|c| c.to_vec());
        assert!(got == want || got_rec == want, "uo_base (lat): {got:?} (fit {}) / {got_rec:?} (recorder's fit) vs {want:?}", roll.fit.tag);
    }

    // 2. Class stage & face detection intermediates (when class_stage=true)
    if class_stage {
        if let Some(want_cls_off) = meta.get("cls_off").and_then(|v| v.as_array()) {
            let got_cls_off = roll.cls_off().unwrap().expect("cls_off");
            let want: Vec<f64> = want_cls_off.iter().map(|v| v.as_f64().unwrap()).collect();
            assert_eq!(got_cls_off, want, "cls_off");
        }
        if faces_on {
            let fr = roll.face_roll().unwrap().expect("face_roll");
            if let Some(want_cls_on) = meta.get("cls_on").and_then(|v| v.as_array()) {
                let want: Vec<f64> = want_cls_on.iter().map(|v| v.as_f64().unwrap()).collect();
                assert_eq!(fr.on, want, "cls_on");
            }
            if let Some(want_counts) = meta
                .get("face_records")
                .and_then(|v| v.get("counts"))
                .and_then(|v| v.as_array())
            {
                let got_counts: Vec<usize> = fr.records.iter().map(|r| r.len()).collect();
                let want: Vec<usize> = want_counts.iter().map(|v| v.as_u64().unwrap() as usize).collect();
                assert_eq!(got_counts, want, "face_records.counts");
            }
        }
    }

    // 3. Per-frame analysis (off, coff, g, ht)
    let c0 = Controls {
        faces_on,
        uo,
        uo_under,
        uo_over,
        ..Controls::default()
    };
    let ff = roll.ff_for(faces_on).unwrap();
    let (u, o) = c0.uo_levels();
    for (i, f) in ff.iter().enumerate() {
        assert_eq!(
            (f.off, f.coff, f.g),
            (f3("off")[i], f3("coff")[i], f3("g")[i]),
            "frame {} analysis",
            i
        );
        assert_eq!(
            roll.ht_on(i, &c0),
            meta["ht"][i].as_bool().unwrap(),
            "frame {} HYPER_TONE flag",
            i
        );
    }

    // 4. UNDER_OVER intermediates (when active)
    if base_mode {
        let uo_frames = roll.uo_comp_for(u, o, faces_on).unwrap().expect("uo_comp_for (base mode)");
        for (k, pf) in meta["per_frame"].as_object().unwrap() {
            let i: usize = k.parse::<usize>().unwrap() - 1;
            let want = &pf["ht"]["r16"]["uo"];
            let want_nop = want["nop"].as_bool().unwrap();
            match (&uo_frames[i], want_nop) {
                (None, true) => {}
                (Some(uf), false) => {
                    let iv = |key: &str| -> Vec<i64> { want[key].as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect() };
                    assert_eq!(uf.words.to_vec(), iv("words"), "frame {k} base words");
                    assert_eq!(uf.gb.to_vec(), iv("gb"), "frame {k} base gb");
                    assert_eq!((uf.comp.d_delta * 10.0).round() / 10.0, want["d_delta"].as_f64().unwrap(), "frame {k} base d_delta");
                    assert_eq!((uf.comp.g * 1000.0).round() / 1000.0, want["c_gain"].as_f64().unwrap(), "frame {k} base c_gain");
                    assert_eq!(uf.t.is_empty(), u == 0 && o == 0, "frame {k} base UNDER_OVER LUT");
                }
                (got, want) => panic!("frame {k} base nop mismatch: got is_none={} want={want}", got.is_none()),
            }
        }
    }
    if (u > 0 || o > 0 || base_mode) && is_extended {
        let uo_frames = roll.uo_comp_for(u, o, faces_on).unwrap().expect("uo_comp_for");
        if let Some(pf_map) = meta.get("per_frame").and_then(|v| v.as_object()) {
            for (k, pf) in pf_map {
                let i: usize = k.parse::<usize>().unwrap() - 1;
                let want_nop = pf.get("uo_nop").and_then(|v| v.as_bool()).unwrap_or(false);
                match (&uo_frames[i], want_nop) {
                    (None, true) => {}
                    (Some(uf), false) => {
                        let want_words: Vec<i64> = pf["uo_words"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect();
                        let want_gb: Vec<i64> = pf["uo_gb"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect();
                        assert_eq!(uf.words.to_vec(), want_words, "frame {k} uo_words");
                        assert_eq!(uf.gb.to_vec(), want_gb, "frame {k} uo_gb");
                        assert_eq!(uf.comp.d_delta, pf["uo_d_delta"].as_f64().unwrap(), "frame {k} uo_d_delta");
                        assert_eq!(uf.comp.off, pf["uo_off"].as_f64().unwrap(), "frame {k} uo_off");
                        assert_eq!(uf.comp.coff, pf["uo_coff"].as_f64().unwrap(), "frame {k} uo_coff");
                        assert_eq!(uf.comp.g, pf["uo_g"].as_f64().unwrap(), "frame {k} uo_g");
                    }
                    (got, want) => panic!("frame {k} uo_nop mismatch: got is_none={} want={want}", got.is_none()),
                }
            }
        }
    }

    // 5. Pixel-exact renders (render16 + render8)
    for k in meta["info"].as_object().unwrap().keys() {
        let i: usize = k.parse::<usize>().unwrap() - 1;
        let scan = load(i).unwrap();
        let (d16, b16) = npy(&dir.join(format!("r16_{k}.npy")));
        assert_eq!(d16, "<u2");
        let want16: Vec<u16> = b16
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        let got16 = fdia_core::render16::to_uint16(&roll.render_float(i, &scan, &c0).unwrap());
        let diff16 = got16.iter().zip(&want16).filter(|(a, b)| a != b).count();
        let (d8, want8) = npy(&dir.join(format!("r8_{k}.npy")));
        assert_eq!(d8, "|u1");
        let got8 = roll.render_ref8(i, &scan, &c0).unwrap();
        let diff8 = got8.iter().zip(&want8).filter(|(a, b)| a != b).count();
        eprintln!(
            "frame {k}: render16 {diff16} of {} u16 values differ, render8 {diff8} of {} bytes differ",
            want16.len(),
            want8.len()
        );
        assert_eq!((got16.len(), got8.len()), (want16.len(), want8.len()));
        assert_eq!((diff16, diff8), (0, 0), "frame {k}");

        // When UO is active on this frame, exercise both ht_table branches (HtMode::Flags + uf.is_some()
        // and HtMode::Auto + uf.is_some()) and render_float under HtMode::Auto.
        if (u > 0 || o > 0 || base_mode) && is_extended {
            let ta_flags = roll.ht_table(i, &c0).unwrap();
            let c_auto = Controls { ht: pakon_fdia::roll::HtMode::Auto, ..c0 };
            let ta_auto = roll.ht_table(i, &c_auto).unwrap();
            if let Some(ref ta) = ta_flags {
                assert_eq!(ta.len(), 1024, "frame {k} ht_table flags len");
            }
            if let Some(ref ta) = ta_auto {
                assert_eq!(ta.len(), 1024, "frame {k} ht_table auto len");
            }
            let got16_auto = fdia_core::render16::to_uint16(&roll.render_float(i, &scan, &c_auto).unwrap());
            assert_eq!(got16_auto.len(), want16.len(), "frame {k} render16 HtMode::Auto + UO len");
        }
    }
}

#[test]
#[ignore]
fn timing_report() {
    use std::time::Instant;
    let Some(dir) = std::env::var_os("PAKON_FDIA_PARITY") else {
        eprintln!("PAKON_FDIA_PARITY unset: timing_report skipped");
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let meta: Value = serde_json::from_slice(&std::fs::read(dir.join("meta.json")).unwrap()).unwrap();
    let assets = Arc::new(FdiaAssets::load(pakon_fdia::assets::default_dir()).unwrap());
    let frames: Vec<(String, usize, usize, usize)> = meta["roll_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["path"].as_str().unwrap().to_string(), 3000, 2000, 16))
        .collect();
    let load = |i: usize| -> Result<Scan, String> {
        let (p, w, h, o) = &frames[i];
        Ok(load_tlx(p, *w, *h, *o))
    };
    let m = assets.profile_matrix(BaseOpts::from_env(&assets).profile);  // the reference unit: the matrix as fitted
    let scan0 = load(0).unwrap();

    for &(faces_on, uo) in &[(false, 0u8), (true, 0u8), (false, 2u8), (true, 2u8)] {
        let t0 = Instant::now();
        let roll = FdiaRoll::new_with_opts(assets.clone(), frames.len(), m, None, Recipe::Lib, true, load).unwrap();
        let dt_open = t0.elapsed().as_secs_f64();

        let c1 = Controls { faces_on, uo, ..Controls::default() };
        let t1 = Instant::now();
        let _ = roll.render_float(0, &scan0, &c1).unwrap();
        let dt_first = t1.elapsed().as_secs_f64();

        let c2 = Controls { faces_on, uo, d: 2.0, ..Controls::default() };
        let t2 = Instant::now();
        let _ = roll.render_float(0, &scan0, &c2).unwrap();
        let dt_slider = t2.elapsed().as_secs_f64();

        eprintln!(
            "TIMING faces_on={faces_on:<5} uo={uo}: open_12f={dt_open:.3}s  first_analysis+render16={dt_first:.3}s  slider_change_render16={dt_slider:.3}s"
        );
    }
}
