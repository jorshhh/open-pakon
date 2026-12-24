//! Gated: renders the PakonX PSI 2.4 reference strip (real `PakonIMAu.dll`
//! output) and checks the mean absolute error. Set `PAKON_PSI24_REF` to the
//! reference's `1.look` folder (needs `psiNN.raw`, `scp_lut.u16`,
//! `lookNN.rgb`); skipped otherwise.
//!
//! `PAKON_PSI24_FILM` does the same for a captured roll with stage dumps (`psi24-film2`, `psi24-film2b`: 3000 x 2000,
//! `kcdfs/scp_lut.u16`, `kcdfs/shifts.csv`, `frames/psiNN/psiNN{.raw,_s0.u8,_look.rgb}`), and also checks that the
//! image entering EBP equals the DLL's `s0` dump byte for byte.
use pakon_image::{ebp::Gamma, psi24};

const SH: [[f32; 3]; 4] = [[714.0, 312.0, -101.0], [562.0, 162.0, -236.0], [796.0, 405.0, 3.0], [810.0, 434.0, 45.0]];
// Measured with the DLL's own CMM grid + EBP: 0.11 0.29 0.17 0.17 (mean over R, G, B, 8-bit levels), plus a
// modest margin.
const MAX_MAE: [f64; 4] = [0.2, 0.4, 0.25, 0.25];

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
        let mut sum = 0f64;
        for y in 0..h {
            for x in 0..w {
                for c in 0..3 {
                    sum += (((out[(y, x, c)] as u32 + 128) / 257) as f64 - real[c * w * h + y * w + x] as f64).abs();
                }
            }
        }
        let mae = sum / (3 * w * h) as f64;
        assert!(mae < MAX_MAE[f - 1], "frame {f}: MAE {mae}");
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
        let sum: f64 = out.indexed_iter().map(|((y, x, c), &v)| (((v as u32 + 128) / 257) as f64 - real[c * w * h + y * w + x] as f64).abs()).sum();
        let mae = sum / (3 * w * h) as f64;
        println!("frame {f}: MAE {mae:.3}");
        assert!(mae < 0.2, "frame {f}: MAE {mae}");
        frames += 1;
    }
    assert!(frames > 0, "no frames with stage dumps in {dir}");
}
