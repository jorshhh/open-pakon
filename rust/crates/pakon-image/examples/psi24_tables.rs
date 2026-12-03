//! Provenance for the two Kodak CMM tables the PSI 2.4 render uses (`assets/cmm65.u16`, `assets/cmm65_u8.u8`).
//!
//! Both are the real Kodak CMM (`SpCombineXforms(rpd.pf, srgb.pf)` + `SpEvaluate`) sampled on a 65^3 grid with
//! input levels `round(i * 4095 / 64)`, run by the Windows harness `psi24-cmm` (not in this repo; see
//! `docs/IMAGING.md`, "Capture harnesses"). The harness writes planar output (channel, b, g, r; R varies
//! fastest); this reorders it to R-major (r, g, b, channel):
//!
//!   `C65_u16_type5_16bit.bin` (`SpEvaluate` output type 5, u16 LE, 0..65535) -> `cmm65.u16`
//!   `C65_u8.bin`              (output type 1, u8, what the render uses)       -> `cmm65_u8.u8`
//!
//!   cargo run --release -p pakon-image --example psi24_tables -- <psi24-cmm out dir> [<output dir>]
//!
//! Without an output dir it only checks the result against the committed tables and exits 1 on a difference;
//! with one, it also writes the tables there.
use std::path::{Path, PathBuf};

const N: usize = 65;

/// `planar` (channel, b, g, r, each sample `size` bytes) reordered to (r, g, b, channel).
fn r_major(planar: &[u8], size: usize) -> Vec<u8> {
    let mut out = vec![0u8; planar.len()];
    for c in 0..3 {
        for b in 0..N {
            for g in 0..N {
                for r in 0..N {
                    let from = (((c * N + b) * N + g) * N + r) * size;
                    let to = (((r * N + g) * N + b) * 3 + c) * size;
                    out[to..to + size].copy_from_slice(&planar[from..from + size]);
                }
            }
        }
    }
    out
}

fn main() {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let Some(src) = args.first() else {
        eprintln!("usage: psi24_tables <psi24-cmm out dir> [<output dir>]");
        std::process::exit(2);
    };
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let mut bad = false;
    for (name, size, out) in [("C65_u16_type5_16bit.bin", 2, "cmm65.u16"), ("C65_u8.bin", 1, "cmm65_u8.u8")] {
        let planar = std::fs::read(src.join(name)).unwrap_or_else(|e| panic!("{}: {e}", src.join(name).display()));
        assert_eq!(planar.len(), 3 * N * N * N * size, "{name}: not a 3 x 65^3 grid of {size}-byte samples");
        let table = r_major(&planar, size);
        let same = std::fs::read(assets.join(out)).is_ok_and(|c| c == table);
        println!("{out} {}", if same { "identical to the committed table" } else { "DIFFERS from the committed table" });
        bad |= !same;
        if let Some(dst) = args.get(1) {
            std::fs::write(dst.join(out), &table).unwrap_or_else(|e| panic!("{}: {e}", dst.join(out).display()));
        }
    }
    std::process::exit(i32::from(bad));
}
