//! `pakon_image::dice` against the OEM's `DMLDICELib.dll` (in the emulator): the same planes, bit for bit.

mod common;

use common::Rng;
use pakon_image::dice::process;
use pakon_oem::dice::{default_dll, Dice};

/// A made-up scan with dust: 14-bit R, G, B, infrared planes. The infrared holds a share of red's picture,
/// grain of its own, and dust: specks, hairs, scratches and patches, which darken all four planes.
fn scan(seed: u64, h: usize, w: usize) -> Vec<u16> {
    let mut r = Rng(seed.wrapping_mul(0x9E6D_62D0_6F6A_9A9B) + 1);
    let kind = r.next() % 12;
    let share = if kind == 0 { r.range(-0.1, 0.4) } else { [0.0, 0.014, 0.03, 0.04, 0.06][r.next() as usize % 5] };
    let level: [f64; 3] = std::array::from_fn(|_| r.range(500.0, 15000.0));
    let clean = if kind == 1 { r.range(100.0, 4000.0) } else { r.range(9000.0, 15500.0) };
    let (fx, fy) = (r.range(0.002, 0.2), r.range(0.002, 0.2));
    let contrast = r.range(0.0, 1.2);
    let (grain, ir_grain) = (r.range(0.0, 0.08), r.range(0.0, if kind == 2 { 0.1 } else { 0.012 }));
    let mut dust = vec![0f64; h * w]; // how much is blocked
    let spots = r.next() as usize % (2 + h * w / if kind == 3 { 60 } else { 900 });
    for _ in 0..spots {
        let (mut y, mut x) = (r.range(0.0, h as f64), r.range(0.0, w as f64));
        let (deep, size) = (r.range(0.01, 1.0), r.range(0.4, 3.5));
        let (dy, dx) = (r.range(-1.0, 1.0), r.range(-1.0, 1.0));
        for _ in 0..1 + r.next() % 3 * (r.next() % 40) {
            for py in (y - size).max(0.0) as usize..((y + size) as usize + 1).min(h) {
                for px in (x - size).max(0.0) as usize..((x + size) as usize + 1).min(w) {
                    let d = ((py as f64 - y).powi(2) + (px as f64 - x).powi(2)).sqrt() / size;
                    let at = &mut dust[py * w + px];
                    *at = at.max(deep * (1.3 - d).clamp(0.0, 1.0));
                }
            }
            (y, x) = (y + dy, x + dx);
            if y < 0.0 || x < 0.0 {
                break;
            }
        }
    }
    let mut out = vec![0u16; 4 * h * w];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let detail = contrast * ((x as f64 * fx).sin() * (y as f64 * fy).cos() + ((x / 23 + y / 17) % 3) as f64 * 0.3);
            let mut red = 0.0;
            for c in 0..3 {
                let v = level[c] * (detail + r.range(-grain, grain)).exp();
                if c == 0 {
                    red = (v / level[0]).ln();
                }
                out[c * h * w + i] = (v * (1.0 - dust[i])).clamp(0.0, 16383.0) as u16;
            }
            let v = clean * (share * red + r.range(-ir_grain, ir_grain)).exp() * (1.0 - dust[i]);
            out[3 * h * w + i] = v.clamp(0.0, 16383.0) as u16;
        }
    }
    // some dead samples
    if kind == 4 {
        for _ in 0..h {
            let i = r.next() as usize % out.len();
            out[i] = [0, 16383][r.next() as usize % 2];
        }
    }
    out
}

/// (height, width): both of the DLL's codes (up to 1999 wide and over), both ways of sampling (from a
/// million pixels), odd sizes.
const SIZES: [(usize, usize); 8] = [(96, 128), (131, 201), (64, 1999), (61, 2000), (90, 2011), (520, 2000), (700, 1500), (48, 3000)];

fn compare(fpu53: bool, seeds: std::ops::Range<u64>) {
    let mut dll = Dice::new(&default_dll(&common::repo())).unwrap();
    if fpu53 {
        dll.fpu53().unwrap();
    }
    let (mut rebuilt, mut bad) = (0usize, vec![]);
    for seed in seeds.clone() {
        let (h, w) = SIZES[seed as usize % SIZES.len()];
        let scan = scan(seed, h, w);
        let (mut want, mut got) = (scan.clone(), scan.clone());
        dll.process_planes(&mut want, h, w, seed % 3 != 0).unwrap();
        process(&mut got, h, w);
        rebuilt += (0..h * w).filter(|&i| (0..4).any(|c| got[c * h * w + i] != scan[c * h * w + i])).count();
        let wrong: Vec<usize> = (0..want.len()).filter(|&i| want[i] != got[i]).collect();
        if let Some(&i) = wrong.iter().min_by_key(|&&i| i % (h * w)) {
            let (c, y, x) = (i / (h * w), i % (h * w) / w, i % w);
            bad.push(format!("seed {seed} ({h} x {w}): {} differ, first plane {c} at {y}, {x}: {} -> dll {}, ours {}", wrong.len(), scan[i], want[i], got[i]));
        }
    }
    eprintln!("fpu53 {fpu53}: {} pictures, {rebuilt} pixels rebuilt", seeds.count());
    assert!(rebuilt > 50_000);
    assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn dice_matches_the_dll() {
    compare(true, 0..32);
}

#[test]
fn dice_matches_the_dll_2() {
    compare(true, 32..64);
}

#[test]
fn dice_matches_the_dll_extended() {
    compare(false, 64..96);
}

#[test]
fn dice_matches_the_dll_extended_2() {
    compare(false, 96..128);
}

/// Pictures the statistics get little or nothing from: tiny (on less than 8 pixels the DLL never returns), no
/// infrared, infrared all the same or clipped.
#[test]
fn dice_matches_the_dll_on_odd_pictures() {
    let mut dll = Dice::new(&default_dll(&common::repo())).unwrap();
    dll.fpu53().unwrap();
    for (h, w) in [(8, 8), (9, 13), (16, 16), (33, 2003)] {
        for ir in [None, Some(0), Some(1), Some(9000), Some(16383)] {
            let mut scan = scan((h * w) as u64, h, w);
            if let Some(ir) = ir {
                scan[3 * h * w..].fill(ir);
                scan[3 * h * w + h * w / 2] = 700;
            }
            let (mut want, mut got) = (scan.clone(), scan);
            dll.process_planes(&mut want, h, w, true).unwrap();
            process(&mut got, h, w);
            let wrong = want.iter().zip(&got).filter(|(a, b)| a != b).count();
            assert_eq!(wrong, 0, "{h} x {w}, infrared {ir:?}");
        }
    }
}
