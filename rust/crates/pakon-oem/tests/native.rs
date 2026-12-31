//! The Rust ports of PSI 3's Ansel analyses (`pakon_image::ansel`) against the DLL's own code under the
//! emulator, on the same inputs: at Windows' x87 precision (`fpu53`) and at the emulator's default.

mod common;

use ndarray::Array3;

use common::{dark_saturated, picture, real_pictures, repo, skin, Rng};
use pakon_image::ansel;
use pakon_image::ansel::dpi::read_dpi;
use pakon_oem::{cna, contrast, dra, flesh, kcdfs, sba};

fn pictures(n: u64) -> Vec<ndarray::Array3<i16>> {
    let mut v = real_pictures();
    eprintln!("{} real pictures", v.len());
    v.extend((0..n).map(|i| if i % 6 == 5 { dark_saturated(i) } else { picture(i) }));
    v
}

#[test]
fn auto_tone_matches_the_dll() {
    auto_tone(true);
}

#[test]
fn auto_tone_matches_the_dll_extended() {
    auto_tone(false);
}

fn auto_tone(fpu53: bool) {
    let (repo, dll) = (repo(), sba::default_dll(&repo()));
    let ours = ansel::cna::Cna::from_dpi(&read_dpi(&cna::cna_dpi(&repo)).unwrap()).unwrap();
    let our_dra = ansel::dra::Dra::from_dpi(&read_dpi(&dra::dra_dpi(&repo)).unwrap()).unwrap();
    let our_ca = ansel::contrast::Settings::from_dpi(&read_dpi(&contrast::contrast_dpi(&repo)).unwrap()).unwrap();
    let mut c = cna::Cna::new(&dll, &cna::cna_dpi(&repo), 128 * 192).unwrap();
    let mut d = dra::Dra::new(&dll, &dra::dra_dpi(&repo)).unwrap();
    let mut k = contrast::Contrast::new(&dll, &contrast::contrast_dpi(&repo)).unwrap();
    if fpu53 {
        c.fpu53().unwrap();
        d.fpu53().unwrap();
        k.fpu53().unwrap();
    }
    let mut r = Rng(7);
    let (mut elmo, mut identity, mut held, mut squeezed) = (0, 0, 0, 0);
    for (i, img) in pictures(150).iter().enumerate() {
        let shifts: [i16; 3] = if i % 5 == 0 { [0; 3] } else { std::array::from_fn(|_| r.range(-500.0, 500.0) as i16) };
        let what = format!("picture {i}, fpu53 {fpu53}");
        let want = c.lut(img.view(), shifts).unwrap();
        let got = ours.analyze(img.view(), shifts).unwrap();
        let (lum, edge) = c.histograms();
        assert_eq!(got.lum, lum, "{what}: neutral histogram");
        assert_eq!(got.edge, edge, "{what}: edge histogram");
        let worst = got.lut.iter().zip(want.iter()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert_eq!(worst, 0, "{what}: CNA curve");
        if want.iter().enumerate().all(|(i, &v)| v as usize == i) {
            identity += 1;
        } else {
            assert_eq!(got.elmo, c.elmo(), "{what}: ELMO");
        }
        elmo += got.elmo as u32;

        let want_dra = d.lut(&lum, &edge, &want).unwrap();
        let (got_dra, range) = our_dra.lut(&got.lum, &got.edge, &got.lut);
        assert_eq!(range, d.range(), "{what}: DRA range");
        assert_eq!(got_dra, want_dra, "{what}: DRA curve");
        squeezed += (want_dra != want) as u32;
        for (ucp, aggr) in [(0, 1), (0, 2), (1, 2), (2, 1), (5, 1)] {
            let want = k.constrain(&want_dra, ucp, aggr).unwrap();
            let (got, hit) = our_ca.constrain(&got_dra, ucp, aggr);
            assert_eq!(hit, k.limits_hit(), "{what}: limits, ucp {ucp} aggr {aggr}");
            assert_eq!(got, want, "{what}: ContrastAdjust, ucp {ucp} aggr {aggr}");
            held += hit.iter().any(|&h| h) as u32;
        }
    }
    assert!(elmo > 0 && identity > 0 && squeezed > 0 && held > 0, "a branch no picture reached");
    eprintln!("fpu53 {fpu53}: {elmo} ELMO, {identity} identity CNA, {squeezed} squeezed by DRA, {held} held by ContrastAdjust");
}

/// A roll: frames sharing a film base and most of a cast, as a real one, or (some) unrelated pictures.
fn roll(seed: u64, frames: usize) -> Vec<Array3<i16>> {
    let mut r = Rng(seed ^ 0x5BA0);
    let kind = r.next() % 4;
    let lean: [f64; 3] = std::array::from_fn(|_| r.range(-250.0, 250.0));
    let slope: [f64; 3] = std::array::from_fn(|_| if kind == 1 { r.range(0.6, 1.4) } else { r.range(0.9, 1.1) });
    (0..frames as u64)
        .map(|i| {
            let mut img = if i % 7 == 6 { dark_saturated(seed + i) } else { picture(seed * 64 + i) };
            if kind != 0 {
                for (k, v) in img.iter_mut().enumerate() {
                    let c = k % 3;
                    *v = ((*v as f64 - 1000.0) * slope[c] + 1000.0 + lean[c]).clamp(0.0, 4095.0) as i16;
                }
            }
            img
        })
        .collect()
}

const FILMS: [&str; 5] =
    ["sba-CN-default.dpi", "sba-CN-default-43-1.dpi", "sba-CN-default-78-13.dpi", "sba-CN-default-79-15.dpi", "sba-CN-default-96-1.dpi"];

#[test]
fn balance_matches_the_dll() {
    balance(true);
}

#[test]
fn balance_matches_the_dll_extended() {
    balance(false);
}

fn balance(fpu53: bool) {
    let (repo, dll) = (repo(), sba::default_dll(&repo()));
    let dir = sba::sba_dir(&repo);
    let oem_scp = sba::ScpParams::read(&sba::scp_dpi(&dir)).unwrap();
    let mut rolls: Vec<Vec<Array3<i16>>> = real_pictures().chunks(4).map(<[_]>::to_vec).collect();
    rolls.extend((0..60).map(|i| roll(i, [4, 5, 6, 3, 12, 4][i as usize % 6])));
    let (mut frames, mut bad) = (0, Vec::new());
    let (mut failed, mut axes) = (0, 0);
    for (i, roll) in rolls.iter().enumerate() {
        let mut r = Rng(i as u64 + 99);
        let film = FILMS[i % 5];
        let dmin = (i % 3 != 0).then(|| [r.range(100.0, 900.0) as i64, r.range(500.0, 1200.0) as i64, r.range(600.0, 1400.0) as i64]);
        let scp = (i % 2 == 0).then(|| {
            let mut p = oem_scp;
            p.use_scp = i % 12 != 2; // off: no LUTs, but the shift is put together all the same
            if i % 4 == 0 {
                p.offset_option = (r.next() % 3) as i16;
                p.visual_weighting = r.next() % 2 == 0;
                p.modify_dmin = r.next() % 2 == 0;
            }
            p
        });
        let what = format!("roll {i} ({} frames, {film}, dmin {dmin:?}, scp {}, fpu53 {fpu53})", roll.len(), scp.is_some());
        let want = (|| {
            let mut s = sba::Sba::new(&dll, &dir, film)?;
            if fpu53 {
                s.fpu53()?;
            }
            let mut rb = sba::RollBalance::new(s, roll, dmin, scp.as_ref())?;
            let shifts = roll.iter().map(|f| rb.shift(f.view())).collect::<Result<Vec<_>, _>>()?;
            Ok::<_, String>((shifts, rb.scp().cloned()))
        })();
        let got = (|| {
            let b = ansel::sba::Balance::new(&dir, film)?;
            let rb = ansel::sba::RollBalance::new(b, roll, dmin, scp.as_ref())?;
            let shifts = roll.iter().map(|f| rb.shift(f.view())).collect::<Result<Vec<_>, _>>()?;
            Ok::<_, String>((shifts, rb.scp().cloned()))
        })();
        match (&want, &got) {
            (Ok(w), Ok(g)) => {
                frames += w.0.len();
                axes += w.1.is_some() as u32;
                if w.1 != g.1 {
                    bad.push(format!("{what}: SCP LUTs"));
                }
                if w.0 != g.0 {
                    bad.push(format!("{what}:\n  dll  {:?}\n  ours {:?}", w.0, g.0));
                }
            }
            (Err(_), Err(_)) => failed += 1,
            _ => bad.push(format!("{what}: dll {:?}, ours {:?}", want.as_ref().map(|_| ()), got.as_ref().map(|_| ()))),
        }
    }
    eprintln!("{frames} frames in {} rolls, {axes} with SCP LUTs, {failed} both refuse", rolls.len());
    assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad[..bad.len().min(12)].join("\n"));
    assert!(axes > 0);
    assert!(failed <= rolls.len() / 20, "too many rolls refused: {failed}/{}", rolls.len());
}

/// The final shift from both rounds, over all 16-bit shifts and any LUTs. Where the DLL would read before or
/// past the LUTs' block the port does not follow it, so the first round's shifts stay clear of that.
#[test]
fn combined_shifts_match_the_dll() {
    let (repo, dll) = (repo(), sba::default_dll(&repo()));
    let mut s = sba::Sba::new(&dll, &sba::sba_dir(&repo), FILMS[0]).unwrap();
    let mut r = Rng(0xC0B1);
    let mut any = |lo: i32, hi: i32| (lo + (r.next() % (hi - lo + 1) as u64) as i32) as i16;
    let mut spilled = 0;
    for seed in 0..8 {
        let mut luts = ansel::scp::identity();
        if seed > 0 {
            luts.iter_mut().flatten().for_each(|v| *v = any(0, 4095) as u16);
        }
        let shifts: Vec<[[i16; 3]; 2]> = (0..2500)
            .map(|i| {
                let far = i % 4 == 0;
                let (lo, hi) = if far { (-32768, 32767) } else { (-1600, 1600) };
                // The grey 1550 - shift: channel c's LUT starts 4096 c into the block of 3 * 4096.
                let first = std::array::from_fn(|c| {
                    let c = c as i32;
                    let (from, to) = if far { (-4096 * c, 4096 * (3 - c) - 1) } else { (0, 4095) };
                    1550 - any(from, to)
                });
                spilled += first.iter().any(|&v| !(0..=4095).contains(&(1550 - v as i32))) as u32;
                [first, std::array::from_fn(|_| any(lo, hi))]
            })
            .collect();
        let want = s.combine(&luts, &shifts).unwrap();
        for (&[first, second], want) in shifts.iter().zip(want) {
            assert_eq!(ansel::scp::combine(first, second, &luts), want, "LUTs {seed}, {first:?}, {second:?}");
        }
    }
    assert!(spilled > 1000, "{spilled}");
}

/// FOS on rolls most of whose frames lie far from the film base's colour (4 moderate casts, 8 strong ones),
/// which it weights by distance (`orderFpo*` in the .dpi).
#[test]
fn far_frames_match_the_dll() {
    far_frames(true);
}

#[test]
fn far_frames_match_the_dll_extended() {
    far_frames(false);
}

fn far_frames(fpu53: bool) {
    let (repo, dll) = (repo(), sba::default_dll(&repo()));
    let dir = sba::sba_dir(&repo);
    let scp = sba::ScpParams::read(&sba::scp_dpi(&dir)).unwrap();
    // The default film as shipped, without the option, and with other weights.
    let tmp = std::env::temp_dir().join(format!("pakon-far-frames-{}-{fpu53}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let text: String = std::fs::read(dir.join("SbaDPI").join(FILMS[0])).unwrap().iter().map(|&b| b as char).collect();
    let films: Vec<String> = ["", "orderFpoUseExpandedSatLimit = 0", "orderFpoMaxWeight = 200", "orderFpoMinWeight = 30"]
        .iter()
        .enumerate()
        .map(|(i, line)| {
            let p = tmp.join(format!("{i}.dpi"));
            std::fs::write(&p, format!("{text}\n{line}\n")).unwrap(); // the last of equal keys counts
            p.to_str().unwrap().to_string()
        })
        .collect();
    let mut reached = [0; 4];
    for seed in 0..8 {
        let mut r = Rng(seed ^ 0xFA2);
        let lean: [f64; 3] = std::array::from_fn(|_| r.range(-1.0, 1.0));
        let roll: Vec<Array3<i16>> = (0..12)
            .map(|i| {
                let cast = if i % 3 == 0 { r.range(100.0, 300.0) } else { r.range(400.0, 900.0) };
                let mut img = picture(seed * 64 + i);
                for (k, v) in img.iter_mut().enumerate() {
                    *v = (*v as f64 + lean[k % 3] * cast).clamp(0.0, 4095.0) as i16;
                }
                img
            })
            .collect();
        let scp = (seed % 2 == 0).then_some(&scp);
        let mut all = Vec::new();
        for film in &films {
            let mut s = sba::Sba::new(&dll, &dir, film).unwrap();
            if fpu53 {
                s.fpu53().unwrap();
            }
            let mut dll = sba::RollBalance::new(s, &roll, None, scp).unwrap();
            let ours = ansel::sba::RollBalance::new(ansel::sba::Balance::new(&dir, film).unwrap(), &roll, None, scp).unwrap();
            let want: Vec<_> = roll.iter().map(|f| dll.shift(f.view()).unwrap()).collect();
            let got: Vec<_> = roll.iter().map(|f| ours.shift(f.view()).unwrap()).collect();
            assert_eq!(want, got, "roll {seed}, {film}, fpu53 {fpu53}");
            assert!(dll.scp() == ours.scp(), "roll {seed}, {film}, fpu53 {fpu53}: SCP LUTs");
            all.push(want);
        }
        for (n, shifts) in reached.iter_mut().zip(&all) {
            *n += (shifts != &all[1]) as u32;
        }
    }
    std::fs::remove_dir_all(&tmp).unwrap();
    eprintln!("fpu53 {fpu53}: rolls that change with the option, by film {reached:?}");
    // With a least weight of 30 the DLL's weights come out negative, and the film base's colour stands.
    assert!(reached[0] > 0 && reached[2] > 0, "no roll takes the branch: {reached:?}");
}

/// Frames that run into fogged or light-struck film at one end, which the balance leaves out.
#[test]
fn fogged_ends_match_the_dll() {
    fogged_ends(true);
}

#[test]
fn fogged_ends_match_the_dll_extended() {
    fogged_ends(false);
}

fn fogged_ends(fpu53: bool) {
    let (repo, dll) = (repo(), sba::default_dll(&repo()));
    let dir = sba::sba_dir(&repo);
    let scp = sba::ScpParams::read(&sba::scp_dpi(&dir)).unwrap();
    let (mut bad, mut cropped, mut rolls) = (Vec::new(), 0, 0);
    for seed in 0..40u64 {
        let mut r = Rng(seed ^ 0xF066);
        // Too short for FOS, or not; now and then another size of picture. In one too wide for its height
        // the DLL's cells, their height taken from the width, reach below the last row, into other memory.
        let frames = [1, 4, 5, 7][seed as usize % 4];
        let roll: Vec<Array3<i16>> = (0..frames)
            .map(|i| {
                let mut img = picture(seed * 64 + i);
                if seed % 5 == 4 {
                    let h = r.range(24.0, 129.0) as usize;
                    let widest = (36 * (h / 24 + 1) - 1).min(192);
                    let w = r.range(40.0, widest as f64 + 1.0) as usize;
                    img = img.slice(ndarray::s![..h, ..w, ..]).as_standard_layout().into_owned();
                }
                let (h, w, _) = img.dim();
                // Up to 3 in 4 columns, from either end or (some) in the middle; not always the whole height.
                let wide = (r.range(0.0, 0.75) * w as f64) as usize;
                let from = match r.next() % 5 {
                    0 | 1 => 0,
                    2 | 3 => w - wide,
                    _ => (r.range(0.0, 1.0) * (w - wide) as f64) as usize,
                };
                let high = if r.next() % 4 == 0 { (r.range(0.85, 1.0) * h as f64) as usize } else { h };
                let level = if r.next() % 4 == 0 { r.range(1900.0, 2100.0) } else { r.range(2100.0, 3800.0) };
                let grain = r.range(0.0, 60.0);
                for y in 0..high {
                    for x in from..from + wide {
                        for c in 0..3 {
                            img[(y, x, c)] = (level + 200.0 * c as f64 + r.range(-grain, grain)).clamp(0.0, 4095.0) as i16;
                        }
                    }
                }
                img
            })
            .collect();
        let film = FILMS[seed as usize % 5];
        let scp = (seed % 3 == 0).then_some(&scp);
        let what = format!("roll {seed} ({:?}, {film}, scp {}, fpu53 {fpu53})", roll.iter().map(Array3::dim).collect::<Vec<_>>(), scp.is_some());
        let want = (|| {
            let mut s = sba::Sba::new(&dll, &dir, film)?;
            if fpu53 {
                s.fpu53()?;
            }
            let mut rb = sba::RollBalance::new(s, &roll, None, scp)?;
            let shifts = roll.iter().map(|f| rb.shift(f.view())).collect::<Result<Vec<_>, _>>()?;
            cropped += rb.cropped();
            Ok::<_, String>(shifts)
        })();
        let got = ansel::sba::Balance::new(&dir, film)
            .and_then(|b| ansel::sba::RollBalance::new(b, &roll, None, scp))
            .and_then(|rb| roll.iter().map(|f| rb.shift(f.view())).collect::<Result<Vec<_>, _>>());
        match (&want, &got) {
            (Ok(w), Ok(g)) if w == g => rolls += 1,
            (Err(_), Err(_)) => {}
            _ => bad.push(format!("{what}:\n  dll  {want:?}\n  ours {got:?}")),
        }
    }
    eprintln!("fpu53 {fpu53}: {rolls} rolls alike, {cropped} pictures cropped");
    assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad[..bad.len().min(12)].join("\n"));
    assert!(rolls >= 30 && cropped > 60, "too few fogged frames");
}

/// Each limit of the crop, met and just missed.
#[test]
fn fogged_limits_match_the_dll() {
    let dir = sba::sba_dir(&repo());
    // Rows and columns; the fogged columns, how many of their rows and how red; whether the DLL crops.
    type Case = ([usize; 2], &'static [std::ops::Range<usize>], usize, i16, bool);
    #[allow(clippy::single_range_in_vec_init)]
    let cases: &[Case] = &[
        ([100, 100], &[0..55], 100, 3000, true), // 55 %
        ([100, 100], &[0..56], 100, 3000, false),
        ([100, 180], &[81..180], 100, 3000, true),
        ([100, 180], &[80..180], 100, 3000, false),
        ([100, 60], &[0..24], 100, 3000, true), // 36 columns left
        ([100, 60], &[0..25], 100, 3000, false),
        ([100, 100], &[50..70], 100, 3000, true), // the first at the middle: the left end goes
        ([100, 100], &[51..71], 100, 3000, true), // past it: the right end
        ([100, 101], &[50..70], 100, 3000, true),
        ([100, 101], &[51..71], 100, 3000, true),
        ([100, 100], &[0..1], 100, 3000, true), // one column
        ([100, 100], &[99..100], 100, 3000, true),
        ([100, 100], &[0..9, 80..100], 100, 3000, true), // both ends
        ([100, 100], &[30..35, 60..75], 100, 3000, true),
        ([100, 100], &[0..20], 90, 3000, true), // 9 rows in 10, rounded
        ([100, 100], &[0..20], 89, 3000, false),
        ([95, 100], &[0..20], 86, 3000, true),
        ([95, 100], &[0..20], 85, 3000, false),
        ([128, 192], &[150..192], 115, 3000, true),
        ([128, 192], &[150..192], 114, 3000, false),
        ([100, 100], &[0..20], 100, 1980, true), // fpo + fog + 100
        ([100, 100], &[0..20], 100, 1979, false),
    ];
    for (i, &([h, w], columns, high, red, crops)) in cases.iter().enumerate() {
        for seed in 0..3 {
            let mut img = picture(seed * 7 + 11).slice(ndarray::s![..h, ..w, ..]).as_standard_layout().into_owned();
            img.slice_mut(ndarray::s![.., .., 0]).mapv_inplace(|v| v.min(1900)); // nothing else fogged
            for x in columns.iter().flat_map(|c| c.clone()) {
                for y in 0..high {
                    for c in 0..3 {
                        img[(y, x, c)] = red + 200 * c as i16;
                    }
                }
            }
            let what = format!("case {i} ({h} x {w}, columns {columns:?}, {high} rows, red {red}), picture {seed}");
            let roll = [img];
            let mut s = sba::Sba::new(&sba::default_dll(&repo()), &dir, FILMS[0]).unwrap();
            s.fpu53().unwrap();
            let mut dll = sba::RollBalance::new(s, &roll, None, None).unwrap();
            let want = dll.shift(roll[0].view()).unwrap();
            assert_eq!(dll.cropped() > 0, crops, "{what}: whether the DLL crops");
            let ours = ansel::sba::Balance::new(&dir, FILMS[0]).unwrap();
            let ours = ansel::sba::RollBalance::new(ours, &roll, None, None).unwrap();
            assert_eq!(want, ours.shift(roll[0].view()).unwrap(), "{what}");
        }
    }
}

/// Rolls whose colours lean more and more with density (layers of different contrast), until their grey
/// axis is steeper than the pcode allows (0.15) and the balance takes the roll's middle colour instead.
#[test]
fn steep_axes_match_the_dll() {
    steep_axes(true);
}

#[test]
fn steep_axes_match_the_dll_extended() {
    steep_axes(false);
}

fn steep_axes(fpu53: bool) {
    let (repo, dll) = (repo(), sba::default_dll(&repo()));
    let dir = sba::sba_dir(&repo);
    let (mut steep, mut gentle) = ([0; 2], 0);
    for seed in 0..24u64 {
        let mut r = Rng(seed ^ 0x57EE);
        let lean = [r.range(0.0, 0.5), r.range(-0.3, 0.3), r.range(-0.5, 0.0)].map(|v| if seed % 2 == 0 { v } else { -v });
        let roll: Vec<Array3<i16>> = (0..5)
            .map(|i| {
                let mut img = picture(seed * 64 + i);
                for mut px in img.lanes_mut(ndarray::Axis(2)) {
                    // Little colour of its own, so that the roll has an axis to find.
                    let grey = px.iter().map(|&v| v as f64).sum::<f64>() / 3.0;
                    for (c, v) in px.iter_mut().enumerate() {
                        let own = (*v as f64 - grey) * 0.2;
                        *v = (grey + own + (grey - 1200.0) * lean[c]).clamp(0.0, 4095.0) as i16;
                    }
                }
                img
            })
            .collect();
        let film = FILMS[seed as usize % 5];
        let ours = ansel::sba::Balance::new(&dir, film).unwrap();
        let frames: Vec<_> = roll.iter().map(|f| ours.pass1(f.view(), None).unwrap()).collect();
        let [gm, _, ill, _] = ours.fos(&frames).unwrap().axis_words();
        steep[0] += (gm.abs() > 1500) as u32;
        steep[1] += (ill.abs() > 1500) as u32;
        gentle += (gm.abs() <= 1500 && ill.abs() <= 1500) as u32;

        let mut s = sba::Sba::new(&dll, &dir, film).unwrap();
        if fpu53 {
            s.fpu53().unwrap();
        }
        let mut dll = sba::RollBalance::new(s, &roll, None, None).unwrap();
        let ours = ansel::sba::RollBalance::new(ours, &roll, None, None).unwrap();
        let want: Vec<_> = roll.iter().map(|f| dll.shift(f.view()).unwrap()).collect();
        let got: Vec<_> = roll.iter().map(|f| ours.shift(f.view()).unwrap()).collect();
        assert_eq!(want, got, "roll {seed}, {film}, axis GM {gm} ILL {ill}, fpu53 {fpu53}");
    }
    eprintln!("fpu53 {fpu53}: too steep in GM {}, in ILL {}, neither {gentle}", steep[0], steep[1]);
    assert!(steep[0] > 2 && steep[1] > 2 && gentle > 2, "a case no roll reached");
}

#[test]
fn flesh_matches_the_dll() {
    flesh(true);
}

#[test]
fn flesh_matches_the_dll_extended() {
    flesh(false);
}

fn flesh(fpu53: bool) {
    let (repo, dll) = (repo(), sba::default_dll(&repo()));
    let dir = flesh::flesh_dir(&repo);
    let ours = ansel::flesh::Flesh::read(&dir).unwrap();
    let mut pictures = pictures(120);
    pictures.extend((0..60).map(skin));
    let mut f = flesh::Flesh::new(&dll, &dir, 256 * 192).unwrap();
    if fpu53 {
        f.fpu53().unwrap();
    }
    let mut r = Rng(21);
    let (mut shifted, mut none, mut few, mut at_limit, mut under) = (0, 0, 0, 0, 0);
    for (i, img) in pictures.iter().enumerate() {
        let shifts: [i16; 3] = if i % 4 == 0 { [0; 3] } else { std::array::from_fn(|_| r.range(-400.0, 400.0) as i16) };
        // Other sizes too.
        let img = match i % 8 {
            6 => img.slice(ndarray::s![..97, ..141, ..]),
            7 => img.slice(ndarray::s![3..11, 60..79, ..]),
            _ => img.view(),
        };
        let img = img.as_standard_layout();
        // The limit is -4: some frames under it, some at it.
        let exposure = [0.0, -4.0, -4.5, 1.5, -3.5][i % 5];
        let want = f.analyze(img.view(), shifts, exposure).unwrap();
        let got = ours.analyze(img.view(), shifts, exposure).unwrap();
        let what = format!("picture {i} {:?}, exposure level {exposure}, fpu53 {fpu53}", img.dim());
        assert_eq!((got.shift, got.weight, got.fraction), (want.shift, want.weight, want.fraction), "{what}: {got:?} against {want:?}");
        assert!((got.mean - want.mean).abs() < 1e-9, "{what}: mean {} against {}", got.mean, want.mean);
        shifted += (want.shift != [0; 3]) as u32;
        none += (want.weight == 0.0) as u32;
        few += (want.weight != 0.0 && want.shift == [0; 3] && exposure != -4.5) as u32;
        at_limit += (exposure == -4.0 && want.shift != [0; 3]) as u32;
        under += (exposure == -4.5 && want.fraction > 0.1) as u32;
    }
    eprintln!("fpu53 {fpu53}: {shifted} shifted, {none} without skin, {few} with too little");
    assert!(shifted > 20 && none > 0 && few > 0 && at_limit > 0 && under > 0, "a branch no picture reached");
}

#[test]
fn kcdfs_matches_the_dll() {
    kcdfs_balance(true);
}

#[test]
fn kcdfs_matches_the_dll_extended() {
    kcdfs_balance(false);
}

fn kcdfs_balance(fpu53: bool) {
    let (dll, dir) = (kcdfs::default_dll(&repo()), kcdfs::kcdfs_dir(&repo()));
    let ours = ansel::kcdfs::Kcdfs::new(&dir).unwrap();
    let mut rolls: Vec<Vec<Array3<i16>>> = real_pictures().chunks(4).map(<[_]>::to_vec).collect();
    // One roll of more frames than a batch.
    rolls.extend((0..60).map(|i| roll(i, if i == 7 { 43 } else { [4, 5, 6, 1, 12, 2][i as usize % 6] })));
    let (mut frames, mut bad, mut failed, mut axes) = (0, Vec::new(), 0, 0);
    for (i, roll) in rolls.iter().enumerate() {
        let mut r = Rng(i as u64 + 299);
        // Other sizes, and pictures lying on their side.
        let roll: Vec<Array3<i16>> = roll
            .iter()
            .map(|f| match i % 6 {
                4 => f.slice(ndarray::s![..101, ..155, ..]).as_standard_layout().into_owned(),
                5 => f.view().permuted_axes([1, 0, 2]).as_standard_layout().into_owned(),
                _ => f.clone(),
            })
            .collect();
        let dmin = match i % 3 {
            0 => ansel::kcdfs::estimate_roll_dmin(&roll),
            _ => [r.range(100.0, 900.0) as i16, r.range(500.0, 1200.0) as i16, r.range(600.0, 1400.0) as i16],
        };
        let scp = i % 4 != 3;
        // The roll by itself, or some of its frames against it.
        let (some, whole) = if i % 2 == 0 { (&roll[..], None) } else { (&roll[roll.len() / 2..], Some(&roll[..])) };
        let what = format!("roll {i} ({} of {} frames, dmin {dmin:?}, scp {scp}, fpu53 {fpu53})", some.len(), roll.len());
        let want = (|| {
            let mut k = kcdfs::Kcdfs::new(&dll, &dir, [0; 3])?;
            if fpu53 {
                k.fpu53()?;
            }
            k.balance_frames(some, whole, dmin, scp, false)
        })();
        match (&want, &ours.balance(some, whole, dmin, scp)) {
            (Ok(w), Ok(g)) => {
                frames += w.shifts.len();
                axes += w.scp_luts.is_some() as u32;
                if w.scp_luts != g.scp_luts {
                    bad.push(format!("{what}: SCP LUTs"));
                }
                if w.shifts != g.shifts {
                    for (k, (w, g)) in w.shifts.iter().zip(&g.shifts).enumerate().filter(|(_, (w, g))| w != g) {
                        bad.push(format!("{what}, frame {k}: dll {w:?}, ours {g:?}"));
                    }
                }
            }
            (Err(_), Err(_)) => failed += 1,
            (w, g) => bad.push(format!("{what}: dll {:?}, ours {:?}", w.as_ref().map(|_| ()), g.as_ref().map(|_| ()))),
        }
    }
    eprintln!("{frames} frames in {} rolls, {axes} with SCP LUTs, {failed} both refuse", rolls.len());
    assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad[..bad.len().min(12)].join("\n"));
    assert!(axes > 0);
    assert!(failed <= rolls.len() / 20, "too many rolls refused: {failed}/{}", rolls.len());
}
