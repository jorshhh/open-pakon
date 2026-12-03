//! Times the PSI 2.4 decision step (`psi24::hq_decisions` = `pre_ebp` + `ebp::hq_params_fast`) stage by
//! stage on real frames, and prints the decisions of `hq_params` / `hq_params_fast` (to compare builds).
//!   psi24_decisions_bench <OEM raw>...   (16-byte header, planar u16 3 x 2000 x 3000 RPD)
//! RAYON_NUM_THREADS sets the threads; REPS the repeats (best of, default 5). OFFSETS (comma-separated RPD
//! shifts, default 0) adds each to the whole field first, as the brightness slider does, to reach other
//! branches of the estimators; DECISIONS_ONLY=1 prints only the decisions.
use pakon_image::ebp::{self, Gamma};
use pakon_image::psi24;
use rayon::prelude::*;
use std::time::Instant;

const W: usize = 3000;
const H: usize = 2000;

fn field(path: &str) -> Vec<Vec<f32>> {
    let b = std::fs::read(path).unwrap();
    let v: Vec<u16> = b[16..].as_chunks::<2>().0.iter().map(|&v| u16::from_le_bytes(v)).collect();
    assert_eq!(v.len(), 3 * W * H, "{path}: not 3 x {H} x {W}");
    (0..H).map(|y| (0..W).flat_map(|x| (0..3).map(move |c| (c, x))).map(|(c, x)| v[c * W * H + y * W + x] as f32).collect()).collect()
}

/// Best wall time of `reps` runs of `f` on a fresh copy of `input`, in ms.
fn best<T: Clone, R>(reps: usize, input: &T, mut f: impl FnMut(&mut T) -> R) -> (f64, R) {
    let mut out = None;
    let mut t_best = f64::MAX;
    for _ in 0..reps {
        let mut x = input.clone();
        let t = Instant::now();
        let r = f(&mut x);
        t_best = t_best.min(t.elapsed().as_secs_f64() * 1000.0);
        out = Some(r);
    }
    (t_best, out.unwrap())
}

/// FNV-1a of a byte stream (to compare outputs between builds).
fn fnv(bytes: impl Iterator<Item = u8>) -> u64 {
    bytes.fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

fn main() {
    let reps: usize = std::env::var("REPS").ok().and_then(|v| v.parse().ok()).unwrap_or(5);
    let gamma = Gamma::Auto { cap: psi24::GAMMA_CAP };
    let offsets: Vec<f32> = std::env::var("OFFSETS").ok().map(|v| v.split(',').map(|o| o.trim().parse().unwrap()).collect()).unwrap_or(vec![0.0]);
    let only = std::env::var_os("DECISIONS_ONLY").is_some();
    for path in std::env::args().skip(1) {
        let base = field(&path);
        for &off in &offsets {
            let rpd: Vec<Vec<f32>> = base.par_iter().map(|r| r.iter().map(|v| (v + off).clamp(0.0, 4095.0)).collect()).collect();
            let name = std::path::Path::new(&path).file_name().unwrap().to_string_lossy().into_owned();
            if only {
                let mut q = psi24::pre_ebp(&rpd);
                let fast = ebp::hq_params_fast(&mut q.clone(), gamma);
                let exact = ebp::hq_params(&mut q, gamma);
                let planes = fnv(q.p.iter().flat_map(|p| p.iter().flat_map(|v| v.to_le_bytes())));
                let given = fnv(psi24::render_hq_given(&rpd, &fast).iter().flat_map(|v| v.to_le_bytes()));
                let (hq, g) = psi24::render_hq(&rpd, gamma);
                let hq = fnv(hq.iter().flat_map(|v| v.to_le_bytes()));
                println!("{name} {off:+}\n  fast:  {fast:?}\n  exact: {exact:?}\n  hashes: planes {planes:016x} render_hq_given {given:016x} render_hq {hq:016x} (gamma {g})");
                continue;
            }
            println!("{name} {off:+} ({} threads, best of {reps})", rayon::current_num_threads());
            let (t_pre, q) = best(reps, &(), |_| psi24::pre_ebp(&rpd));
            let (t_go, gi) = best(reps, &q, ebp::gain_and_offset);
            let mut q_go = q.clone();
            ebp::gain_and_offset(&mut q_go);
            let (t_est, est) = best(reps, &q_go, |q| ebp::estimate_gamma(q));
            let g = est.gamma.min(psi24::GAMMA_CAP);
            let (t_gapply, _) = best(reps, &q_go, |q| ebp::gamma_correction(q, gi.p, Gamma::Fixed(g)));
            let mut q_g = q_go.clone();
            ebp::gamma_correction(&mut q_g, gi.p, Gamma::Fixed(g));
            let (t_nv, nv) = best(reps, &q_g, |q| {
                let v8 = |v: u16| ((v >> 4) as i32).min(255);
                let r: Vec<i32> = q.p[0].par_iter().map(|&v| v8(v)).collect();
                let b: Vec<i32> = q.p[2].par_iter().map(|&v| v8(v)).collect();
                ebp::noise_level(&r, &b, q.w, q.h)
            });
            let (t_fast, fast) = best(reps, &q, |q| ebp::hq_params_fast(q, gamma));
            let (t_dec, dec) = best(reps, &(), |_| psi24::hq_decisions(&rpd, gamma));
            let (t_exact, exact) = best(reps.min(2), &q, |q| ebp::hq_params(q, gamma));
            println!("  pre_ebp (CMM to 8 bit)      {t_pre:7.1} ms");
            println!("  gain_and_offset             {t_go:7.1} ms");
            println!("  estimate_gamma              {t_est:7.1} ms");
            println!("  gamma apply                 {t_gapply:7.1} ms");
            println!("  noise level (R-B, Laplacian) {t_nv:6.1} ms  (nv {nv})");
            println!("  hq_params_fast (all)        {t_fast:7.1} ms");
            println!("  hq_decisions (pre_ebp+fast) {t_dec:7.1} ms");
            println!("  hq_params (exact, with NF)  {t_exact:7.1} ms");
            assert_eq!(format!("{fast:?}"), format!("{dec:?}"));
            println!("  fast:  {fast:?}");
            println!("  exact: {exact:?}");
        }
    }
}
