//! PSI 3's scene balance (`ansel::sba`, `ansel::scp`, `ansel::flesh`), Premium Color Path's tone curves
//! (`ansel::cna`, `ansel::dra`, `ansel::contrast`) and the balanced pictures (`colour::Stages`), against the real `PakonIMAu.dll` run through its own Ansel
//! workflow (`PIAnselStartNewRoll` ... `PIAnselAnalyzeRoll`). Set `PAKON_PSI3_REAL` to the captures' folder, one
//! folder in it per roll; without it the test does nothing. A roll's folder holds what the DLL was given
//! (`roll.txt`, `frame_NN.u16`) and `log.txt`, what it worked out, with its tables in the files that names.
//! `full.txt` and `full_NN.u16`, if there, are frames in full size, balanced with the roll's shifts (`full_out_NN.u16`).
//! `SCPLut.dpi`, if there, is the SCP settings the DLL was given instead of Kodak's. Each stage gets the DLL's own input where the log has it, so that a mismatch in one hides none
//! in the next.

use std::path::Path;

use ndarray::Array3;
use pakon_image::ansel::{cna, contrast, dpi::read_dpi, dra, flesh, fugc, sba, scp};
use pakon_image::colour::{Balance, Falloff, Stages, Table, ToneScale};
use pakon_image::film::ProdTable;
use pakon_image::nra::Nra;

/// FNV-1a over a picture's samples, as `log.txt` names pictures.
fn hash(img: &Array3<i16>) -> u32 {
    img.iter().flat_map(|v| v.to_le_bytes()).fold(2166136261, |h, b| (h ^ b as u32).wrapping_mul(16777619))
}

/// A log line's `key=value`.
fn field<'a>(line: &'a str, key: &str) -> &'a str {
    line.split_whitespace().find_map(|w| w.strip_prefix(key)?.strip_prefix('=')).unwrap_or_else(|| panic!("no {key} in: {line}"))
}

fn shorts(s: &str) -> [i16; 3] {
    let v: Vec<i16> = s.split(',').map(|v| v.parse().unwrap()).collect();
    v.try_into().unwrap()
}

fn u16s(path: &Path) -> Vec<u16> {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    b.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect()
}

fn curve(path: &Path) -> Box<[u16; 4096]> {
    u16s(path).into_boxed_slice().try_into().unwrap()
}

/// The lens falloff as `pakon-roll` reads it.
fn lens_falloff(repo: &Path) -> Falloff {
    let d = read_dpi(&repo.join("oem/ansel/falloff/falloff-srcType-SUC-NEGATIVE_35-NO.dpi")).unwrap();
    let get = |k: &str| d[k][0].parse::<f32>().unwrap();
    Falloff { scale: get("scale"), max: get("max"), stops: get("stops"), levels: [get("exposure_min"), get("exposure_max")] }
}

/// Ours against the DLL's for one roll: what differs, and how many (frames, skin shifts, tone curves, full-size pictures) were compared.
fn compare(repo: &Path, dir: &Path) -> (Vec<String>, [usize; 4]) {
    let log = std::fs::read_to_string(dir.join("log.txt")).unwrap();
    assert_eq!(log.lines().last(), Some("done"), "{}: the capture did not finish", dir.display());
    let lines = |start: &'static str| log.lines().filter(move |l| l.split_whitespace().next() == Some(start));

    let given = std::fs::read_to_string(dir.join("roll.txt")).unwrap();
    let given: Vec<i64> = given.split_whitespace().map(|v| v.parse().unwrap()).collect();
    let [w, h, frames, mode, r, g, b, product, generation] = given[..] else { panic!("{}: roll.txt", dir.display()) };
    let (w, h, frames) = (w as usize, h as usize, frames as usize);
    let pictures: Vec<Array3<i16>> = (1..=frames)
        .map(|k| {
            let v = u16s(&dir.join(format!("frame_{k:02}.u16")));
            assert_eq!(v.len(), 3 * w * h);
            Array3::from_shape_fn((h, w, 3), |(y, x, c)| v[(c * h + y) * w + x] as i16)
        })
        .collect();

    let folder = sba::sba_dir(repo);
    let dpi = sba::dpi_for(&folder, Some(product as i32), Some(generation as i32), sba::SOURCE_NEGATIVE_35).unwrap();
    let own = dir.join("SCPLut.dpi");
    let params = scp::ScpParams::read(&if own.is_file() { own } else { scp::scp_dpi(&folder) }).unwrap();
    let (balance, luts) = sba::roll_balance(&folder, &pictures, &dpi, None, Some([r, g, b]), Some(&params)).unwrap();
    let shifts: Vec<[i16; 3]> = balance.iter().map(|b| b.shift).collect();
    let (first, _) = sba::roll_balance(&folder, &pictures, &dpi, None, Some([r, g, b]), None).unwrap();

    let mut wrong = Vec::new();
    let mut compared = [frames, 0, 0, 0];
    let mut seen = vec![false; frames];

    // The DLL builds the roll's LUTs again for each picture; without a FOS they change nothing.
    let ours: Vec<u16> = match &luts {
        Some(l) => l.iter().flatten().copied().collect(),
        None => (0..3).flat_map(|_| 0..4096).collect(),
    };
    assert_eq!(lines("scp").count(), if params.use_scp { frames } else { 0 });
    for l in lines("scp") {
        let real = u16s(&dir.join(field(l, "file")));
        assert_eq!(real.len(), ours.len());
        let n = real.iter().zip(&ours).filter(|(a, b)| a != b).count();
        if n > 0 {
            wrong.push(format!("SCP LUTs {}: {n} entries", field(l, "file")));
        }
    }

    // The balance runs on the pictures as given, and again after the SCP LUTs. This is the first round.
    let real: Vec<[i16; 3]> = lines("pref").map(|l| shorts(field(l, "shift"))).collect();
    assert_eq!(real.len(), 2 * frames);
    for (k, (real, ours)) in real.iter().zip(first.iter().map(|b| &b.shift)).enumerate() {
        if real != ours {
            wrong.push(format!("first round's shift of frame {}: ours {ours:?}, the DLL's {real:?}", k + 1));
        }
    }

    // The frame's shift, as the DLL hands it to the skin detection, and what that adds. The picture (after the
    // LUTs) says which frame it is.
    let mapped: Vec<Array3<i16>> = pictures.iter().map(|p| luts.as_ref().map_or_else(|| p.clone(), |l| scp::apply(p.view(), l))).collect();
    let hashes: Vec<u32> = mapped.iter().map(hash).collect();
    let curve_of_film = fugc::Fugc::read(&fugc::fugc_dir(repo)).unwrap();
    let (mut curves, mut total) = (vec![None; frames], vec![[0i16; 3]; frames]);
    let skin = flesh::Flesh::read(&flesh::flesh_dir(repo)).unwrap();
    let files: Vec<&str> = log.lines().filter_map(|l| l.strip_prefix("  -> file=")).collect();
    assert_eq!((lines("flesh").count(), files.len()), (frames, frames));
    for (l, file) in lines("flesh").zip(files) {
        let picture = u32::from_str_radix(field(l, "hash"), 16).unwrap();
        let Some(k) = hashes.iter().position(|&h| h == picture) else {
            wrong.push(format!("the DLL's picture after the LUTs is none of ours: {l}"));
            continue;
        };
        assert!(!std::mem::replace(&mut seen[k], true), "{}: frame {} twice", dir.display(), k + 1);
        let shift = shorts(field(l, "sba"));
        if shift != shifts[k] {
            wrong.push(format!("shift of frame {}: ours {:?}, the DLL's {shift:?}", k + 1, shifts[k]));
        }
        let exposure = f32::from_bits(u32::from_str_radix(field(l, "f"), 16).unwrap());
        if exposure != balance[k].exposure {
            wrong.push(format!("exposure level of frame {}: ours {}, the DLL's {exposure}", k + 1, balance[k].exposure));
        }
        let bytes = std::fs::read(dir.join(file)).unwrap();
        let f = |i: usize| f64::from_le_bytes(bytes[8 * i..8 * i + 8].try_into().unwrap());
        let s = |i: usize| i16::from_le_bytes([bytes[0x30 + 2 * i], bytes[0x31 + 2 * i]]);
        let real = flesh::FleshResult { shift: [s(0), s(1), s(2)], mean: f(0), weight: f(1), fraction: f(2) };
        let ours = skin.analyze(mapped[k].view(), shift, exposure).unwrap();
        if ours != real {
            wrong.push(format!("skin of frame {}: ours {ours:?}, the DLL's {real:?}", k + 1));
        }
        let moved: [i16; 3] = std::array::from_fn(|c| shift[c] + real.shift[c]);
        curves[k] = Some(curve_of_film.curves(balance[k].dmin, moved));
        total[k] = moved;
        compared[1] += 1;
    }
    // The film base each frame's last round took.
    let bases: Vec<[i16; 3]> = lines("sba").map(|l| shorts(field(l, "dmin"))).collect();
    for (k, (real, ours)) in bases[bases.len() - frames..].iter().zip(&balance).enumerate() {
        if *real != ours.dmin {
            wrong.push(format!("film base of frame {}: ours {:?}, the DLL's {real:?}", k + 1, ours.dmin));
        }
    }
    let falloff = lens_falloff(repo);

    // Premium Color Path (mode 2): CNA, DRA and ContrastAdjust. CNA's picture has the shifts in it already,
    // and FUGC and the lens falloff.
    let n = if mode == 2 { frames } else { 0 };
    assert_eq!([lines("cna").count(), lines("dra").count(), lines("contrast").count()], [n; 3]);
    let tone = cna::Cna::from_dpi(&read_dpi(&cna::cna_dpi(repo)).unwrap()).unwrap();
    let range = dra::Dra::from_dpi(&read_dpi(&dra::dra_dpi(repo)).unwrap()).unwrap();
    let limits = contrast::Settings::from_dpi(&read_dpi(&contrast::contrast_dpi(repo)).unwrap()).unwrap();
    // tree.txt: a line per frame, the bits of the six measures.
    let measures: Vec<[f32; 6]> = std::fs::read_to_string(dir.join("tree.txt")).map_or_else(|_| Vec::new(), |t| {
        t.lines().map(|l| l.split(' ').map(|v| f32::from_bits(u32::from_str_radix(v, 16).unwrap())).collect::<Vec<_>>().try_into().unwrap()).collect()
    });
    assert!(measures.is_empty() || measures.len() == frames, "{}: tree.txt", dir.display());
    let mut tones = Vec::new();
    for (k, ((c, d), s)) in lines("cna").zip(lines("dra")).zip(lines("contrast")).enumerate() {
        let picture = u16s(&dir.join(field(c, "infile"))).into_iter().map(|v| v as i16).collect();
        let picture = Array3::from_shape_vec((h, w, 3), picture).unwrap();
        let field_of = falloff.runs_at(balance[k].exposure).then(|| falloff.field(w, h));
        let fall = |x: usize, y: usize| field_of.as_ref().map_or(0, |f| f.analysis_at(x, y) as i32);
        let ours = fugc::analysis_picture(mapped[k].view(), total[k], curves[k].as_deref(), fall);
        let n = ours.iter().zip(&picture).filter(|(a, b)| a != b).count();
        if n > 0 {
            wrong.push(format!("CNA's picture of frame {}: {n} values", k + 1));
        }
        let ours = tone.analyze(picture.view(), shorts(field(c, "shifts"))).unwrap();
        if ours.lut != curve(&dir.join(field(c, "file"))) || ours.elmo != (field(c, "elmo") == "1") {
            wrong.push(format!("CNA of frame {}", k + 1));
        }
        let (after, clip) = range.lut(&ours.lum, &ours.edge, &ours.lut);
        if after != curve(&dir.join(field(s, "infile"))) || format!("{},{}", clip.0, clip.1) != field(d, "range") {
            wrong.push(format!("DRA of frame {}", k + 1));
        }
        let aggr = contrast::aggressiveness(&ours.lum[..4096], &ours.edge[..4096], &after, ours.elmo);
        if aggr.to_string() != field(s, "aggr") {
            wrong.push(format!("aggressiveness of frame {}: ours {aggr}, the DLL's {}", k + 1, field(s, "aggr")));
        }
        // ToneHelper's own measures, in the captures that have them.
        if let Some(real) = measures.get(k) {
            let m = contrast::Measures::new(&ours.lum[..4096], &ours.edge[..4096], &after);
            let ours = [m.sigma, m.skew, m.lum_high, m.lum_total, m.edge_low, m.edge_total];
            // any NaN is as good as another
            if ours.iter().zip(real).any(|(a, b)| a.to_bits() != b.to_bits() && !(a.is_nan() && b.is_nan())) {
                wrong.push(format!("ToneHelper's measures of frame {}: ours {ours:?}, the DLL's {real:?}", k + 1));
            }
        }
        let (held, _) = limits.constrain(&after, field(s, "ucp").parse().unwrap(), field(s, "aggr").parse().unwrap());
        if held != curve(&dir.join(field(s, "file"))) {
            wrong.push(format!("ContrastAdjust of frame {}", k + 1));
        }
        tones.push((Box::new(held.map(f32::from)), aggr));
        compared[2] += 1;
    }

    // The balanced pictures, which `rpd.pf` takes.
    let iso = ProdTable::read(&ProdTable::path(repo)).lookup(product as i32, generation as i32).map_or(0, |f| f.iso);
    let nra = Nra::load(&repo.join("oem/ansel"), iso).unwrap();
    let table = Table::from_u8(52, pakon_image::RPD_TABLE_U8).unwrap();
    let mut srgb = [0f64; 2];
    for (k, picture) in pictures.iter().enumerate() {
        let bal = Balance { gain: [1.0; 3], offset: total[k].map(f32::from) };
        let stages = Stages {
            nra: Some(&nra),
            scp_luts: luts.as_deref(),
            bal: Some(&bal),
            fugc: curves[k].as_deref(),
            falloff: falloff.runs_at(balance[k].exposure).then_some(&falloff),
            tone: tones.get(k).map(|(t, aggr)| if *aggr < 2 { ToneScale::Ast(t) } else { ToneScale::Pfd(t) }),
        };
        let mut check = |what: &str, given: Vec<u16>, real: &str, w: usize, h: usize| {
            let ours = stages.apply(given, w, h);
            let real = u16s(&dir.join(real));
            assert_eq!(real.len(), 3 * w * h);
            let off: Vec<f32> = (0..3 * w * h).map(|i| (ours[i / (3 * w)][i % (3 * w)] - real[(i % 3 * h + i / (3 * w)) * w + i / 3 % w] as f32).abs()).filter(|&d| d != 0.0).collect();
            if !off.is_empty() {
                let mean = off.iter().sum::<f32>() / real.len() as f32;
                wrong.push(format!("{what} of frame {}: {} values, {mean:.3} on average, {} at most", k + 1, off.len(), off.iter().fold(0.0f32, |a, &b| a.max(b))));
            }
        };
        check("picture", picture.iter().map(|&v| v as u16).collect(), &format!("out_{:02}.u16", k + 1), w, h);
        // Kodak's own sRGB (8-bit) of its picture, all sliders at 0. Our table is LittleCMS's of the same `rpd.pf`,
        // so it is near and not the same: measured, not judged.
        for name in [format!("{:02}.u16", k + 1)].iter().flat_map(|n| [n.clone(), format!("full_{n}")]) {
            let (from, to) = match name.strip_prefix("full_") {
                Some(n) => (format!("full_out_{n}"), format!("full_srgb_{n}")),
                None => (format!("out_{name}"), format!("srgb_{name}")),
            };
            let Ok(real) = std::fs::read(dir.join(&to)) else { continue };
            let rpd = u16s(&dir.join(from));
            let n = rpd.len() / 3;
            // Apart: the colours sRGB holds, and those it does not (Kodak's value is 0 or 255 in a channel), where
            // the two colour engines cut differently.
            let mut off = [(0u64, 0u64); 2];
            for i in 0..n {
                let ours = table.lookup([0, 1, 2].map(|c| rpd[c * n + i] as f32 / 4095.0));
                let real = [0, 1, 2].map(|c| real[c * n + i]);
                let o = &mut off[real.iter().any(|&v| v == 0 || v == 255) as usize];
                (0..3).for_each(|c| *o = (o.0 + ((ours[c] * 255.0).round() as i64 - real[c] as i64).unsigned_abs(), o.1 + 1));
            }
            let [inside, outside] = off.map(|(sum, n)| sum as f64 / n.max(1) as f64);
            srgb = [srgb[0].max(inside), srgb[1].max(outside)];
        }
        let full = dir.join(format!("full_{:02}.u16", k + 1));
        if full.is_file() {
            let (size, planes) = (std::fs::read_to_string(dir.join("full.txt")).unwrap(), u16s(&full));
            let (w, h) = size.trim().split_once(' ').map(|(w, h)| (w.parse::<usize>().unwrap(), h.parse::<usize>().unwrap())).unwrap();
            assert_eq!(planes.len(), 3 * w * h);
            let given = (0..3 * w * h).map(|i| planes[i % 3 * w * h + i / 3]).collect();
            check("full-size picture", given, &format!("full_out_{:02}.u16", k + 1), w, h);
            compared[3] += 1;
        }
    }
    if srgb[0] > 0.0 {
        eprintln!("sRGB: the worst picture is {:.2} levels of 255 off on average, {:.2} in colours outside sRGB", srgb[0], srgb[1]);
    }
    (wrong, compared)
}

#[test]
fn psi3_matches_the_real_dll() {
    let Some(dir) = std::env::var_os("PAKON_PSI3_REAL") else { return };
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    // Any of a capture's files makes a folder a roll, so that half a capture fails and is not passed over.
    let is_roll = |p: &std::path::PathBuf| ["roll.txt", "log.txt", "frame_01.u16"].iter().any(|f| p.join(f).is_file());
    let mut rolls: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(is_roll).collect();
    rolls.sort();
    let mut all = Vec::new();
    let mut total = [0; 4];
    for roll in rolls {
        let name = roll.file_name().unwrap().to_string_lossy().into_owned();
        let (wrong, [frames, skin, tones, full]) = compare(&repo, &roll);
        eprintln!("{name}: {frames} frames, {skin} skin results, {tones} tone curves, {full} full-size pictures, {} differences", wrong.len());
        total.iter_mut().zip([frames, skin, tones, full]).for_each(|(t, n)| *t += n);
        all.extend(wrong.into_iter().map(|w| format!("{name}: {w}")));
    }
    assert!(all.is_empty(), "{} differences from the real DLL:\n{}", all.len(), all.join("\n"));
    assert!(total[0] >= 36 && total[1] == total[0] && total[2] > 0, "too little in {}: {total:?}", Path::new(&dir).display());
}
