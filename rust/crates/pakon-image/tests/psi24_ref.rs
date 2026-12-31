//! Gated: renders the PakonX PSI 2.4 reference strip (real `PakonIMAu.dll`
//! output) and checks that the pictures are identical, sample for sample. Set `PAKON_PSI24_REF` to the
//! reference's `1.look` folder (needs `psiNN.raw`, `scp_lut.u16`,
//! `lookNN.rgb`); skipped otherwise.
//!
//! `PAKON_PSI24_FILM` does the same for a captured roll with stage dumps (`psi24-film2`, `psi24-film2b`: 3000 x 2000,
//! `kcdfs/scp_lut.u16`, `kcdfs/shifts.csv`, `frames/psiNN/psiNN{.raw,_s0.u8,_look.rgb}`), and also checks that the
//! image entering EBP equals the DLL's `s0` dump byte for byte.
use ndarray::Array3;
use pakon_image::ansel::kcdfs::{kcdfs_dir, Kcdfs};
use pakon_image::{ebp::Gamma, psi24};

const SH: [[f32; 3]; 4] = [[714.0, 312.0, -101.0], [562.0, 162.0, -236.0], [796.0, 405.0, 3.0], [810.0, 434.0, 45.0]];

/// Samples of the finished 8-bit picture that differ from the DLL's planar one.
fn differing(out: &ndarray::Array3<u16>, real: &[u8], w: usize, h: usize) -> usize {
    assert_eq!(real.len(), 3 * w * h);
    out.indexed_iter().filter(|&((y, x, c), &v)| ((v as u32 + 128) / 257) as u8 != real[c * w * h + y * w + x]).count()
}

fn u16s(p: &str) -> Vec<u16> {
    std::fs::read(p).unwrap().chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect()
}

#[test]
fn reference_frames_match_the_real_dll() {
    let Ok(dir) = std::env::var("PAKON_PSI24_REF") else { return };
    let (w, h) = (2250usize, 1500usize);
    let lut = u16s(&format!("{dir}/scp_lut.u16"));
    for f in 1..=4 {
        let raw = u16s(&format!("{dir}/psi0{f}.raw"));
        let rpd: Vec<Vec<f32>> = (0..h)
            .map(|y| (0..w).flat_map(|x| (0..3).map(move |c| (c, x))).map(|(c, x)| (lut[c * 4096 + raw[c * w * h + y * w + x].min(4095) as usize] as f32 + SH[f - 1][c]).clamp(0.0, 4095.0)).collect::<Vec<_>>())
            .map(|v: Vec<f32>| v)
            .collect();
        let (out, _) = psi24::render(&rpd, Gamma::Auto { cap: psi24::GAMMA_CAP });
        let real = std::fs::read(format!("{dir}/look0{f}.rgb")).unwrap();
        assert_eq!(differing(&out, &real, w, h), 0, "frame {f}: samples that differ from the DLL's picture");
    }
}

#[test]
fn kcdfs_matches_the_real_dll_on_1_look() {
    let Ok(dir) = std::env::var("PAKON_PSI24_REF") else { return };
    let (w, h) = (250usize, 375usize);
    let thumbs: Vec<Array3<i16>> = (1..=4)
        .map(|f| {
            let v = u16s(&format!("{dir}/thumb0{f}.raw"));
            assert_eq!(v.len(), 3 * w * h);
            Array3::from_shape_fn((h, w, 3), |(y, x, c)| v[(c * h + y) * w + x] as i16)
        })
        .collect();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let ours = Kcdfs::new(&kcdfs_dir(&repo)).unwrap().balance(&thumbs, None, [467, 804, 1125], true).unwrap();
    let luts: Vec<u16> = ours.scp_luts.unwrap().iter().flatten().copied().collect();
    assert_eq!(luts, u16s(&format!("{dir}/scp_lut.u16")), "SCP LUTs");
    assert_eq!(ours.shifts.len(), SH.len(), "frame count");
    for (f, (got, want)) in ours.shifts.iter().zip(&SH).enumerate() {
        assert_eq!(got, want, "frame {}", f + 1);
    }
}

#[test]
fn film_frames_match_the_real_dll() {
    let Ok(dir) = std::env::var("PAKON_PSI24_FILM") else { return };
    let (w, h) = (3000usize, 2000usize);
    let lut = u16s(&format!("{dir}/kcdfs/scp_lut.u16"));
    let csv = std::fs::read_to_string(format!("{dir}/kcdfs/shifts.csv")).unwrap();
    let mut lines = csv.lines().map(|l| l.trim().split(',').collect::<Vec<_>>());
    let head = lines.next().unwrap();
    let col = |n: &str| head.iter().position(|v| *v == n).unwrap();
    let (cf, cs) = (col("frame"), [col("R"), col("G"), col("B")]);
    let mut frames = 0;
    for l in lines {
        let f: u32 = l[cf].parse().unwrap();
        let base = format!("{dir}/frames/psi{f:02}/psi{f:02}");
        let Ok(s0) = std::fs::read(format!("{base}_s0.u8")) else { continue };
        let sh = cs.map(|c| l[c].parse::<f32>().unwrap());
        let raw = u16s(&format!("{base}.raw"));
        let rpd: Vec<Vec<f32>> = (0..h)
            .map(|y| (0..w).flat_map(|x| (0..3).map(move |c| (c, x))).map(|(c, x)| (lut[c * 4096 + raw[c * w * h + y * w + x].min(4095) as usize] as f32 + sh[c]).clamp(0.0, 4095.0)).collect())
            .collect();
        let q = psi24::pre_ebp(&rpd);
        let wrong = q.p.iter().flatten().zip(&s0).filter(|(a, b)| (**a >> 4) as u8 != **b).count();
        assert_eq!(wrong, 0, "frame {f}: samples that differ from the DLL's CMM output");
        let (out, _) = psi24::render(&rpd, Gamma::Auto { cap: psi24::GAMMA_CAP });
        let real = std::fs::read(format!("{base}_look.rgb")).unwrap();
        assert_eq!(differing(&out, &real, w, h), 0, "frame {f}: samples that differ from the DLL's picture");
        println!("frame {f}: identical");
        frames += 1;
    }
    assert!(frames > 0, "no frames with stage dumps in {dir}");
}
