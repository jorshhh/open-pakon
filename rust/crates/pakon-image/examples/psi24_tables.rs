//! Checks the PSI 2.4 render's Kodak CMM (`assets/cmm31.u16`, `assets/cmm31_curve.u16`, `psi24::cmm_u8` and
//! `psi24::cmm_float`) against colours the real `kodakcms.dll` evaluated (`SpCombineXforms(rpd.pf, srgb.pf)` +
//! `SpEvaluate`), captured by the harness `psi24-cmm` (not in this repo; see `docs/IMAGING.md`, "Capture harnesses"):
//!
//!   cargo run --release -p pakon-image --example psi24_tables -- <psi24-cmm dir>
//!
//! For each `inputs/<name>.u16` (planar u16 LE RPD) it reads `out/<name>_u8.bin` (output type 1, what the render
//! uses) and `out/<name>_u16_type5_16bit.bin` (type 5, 0..65535). Exits 1 if any 8-bit value differs, or the float
//! path is more than 0.1 levels from the 16-bit output.
use pakon_image::psi24;
use std::path::Path;

fn read(p: &Path) -> Vec<u8> {
    std::fs::read(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn u16s(p: &Path) -> Vec<u16> {
    read(p).as_chunks::<2>().0.iter().map(|&v| u16::from_le_bytes(v)).collect()
}

fn main() {
    let Some(dir) = std::env::args_os().nth(1) else {
        eprintln!("usage: psi24_tables <psi24-cmm dir>");
        std::process::exit(2);
    };
    let dir = Path::new(&dir);
    let mut bad = false;
    for name in ["C65", "C33", "C17off", "C1D"] {
        let x = u16s(&dir.join(format!("inputs/{name}.u16")));
        let real8 = read(&dir.join(format!("out/{name}_u8.bin")));
        let real16 = u16s(&dir.join(format!("out/{name}_u16_type5_16bit.bin")));
        assert!(x.len() == real8.len() && x.len() == real16.len(), "{name}: sizes differ");
        let n = x.len() / 3;
        let (mut wrong, mut worst) = (0usize, 0f32);
        for i in 0..n {
            let rpd = [x[i], x[n + i], x[2 * n + i]];
            let (a, f) = (psi24::cmm_u8(rpd), psi24::cmm_float(rpd.map(f32::from)));
            for c in 0..3 {
                wrong += usize::from(a[c] != real8[c * n + i]);
                worst = worst.max((f[c] - real16[c * n + i] as f32 / 257.0).abs());
            }
        }
        println!("{name}: {n} colours, {wrong} 8-bit values differ, float path within {worst:.4} levels of the 16-bit output");
        bad |= wrong > 0 || worst > 0.1;
    }
    std::process::exit(i32::from(bad));
}
