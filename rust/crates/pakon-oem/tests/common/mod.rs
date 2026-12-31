//! Test pictures for comparing the Rust ports with the DLL.

use std::path::PathBuf;

use ndarray::Array3;

pub fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// SplitMix64.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [lo, hi).
    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// A 12-bit RPD picture (128 x 192) something like a scan: a density gradient, coloured patches with
/// hard edges (some of them skin), and grain. Exposure, contrast, cast, patches and lighting vary by
/// seed, some seeds to extremes: flat, a bright subject on black, saturated, mostly clipped.
pub fn picture(seed: u64) -> Array3<i16> {
    let mut r = Rng(seed.wrapping_mul(0x1234_5678_9ABC_DEF1));
    let kind = r.next() % 10;
    let (ev, cast) = match kind {
        0 => (r.range(-900.0, 2200.0), 600.0), // badly exposed
        1 => (r.range(-200.0, 200.0), 900.0),  // a strong cast
        _ => (r.range(-300.0, 500.0), 150.0),
    };
    let base: [f64; 3] = std::array::from_fn(|c| [900.0, 1250.0, 1400.0][c] + ev + r.range(-cast, cast));
    let steep = if kind == 2 { 2500.0 } else { 700.0 };
    let grad = [r.range(-steep, steep), r.range(-steep, steep)];
    let grain = r.range(0.0, if kind == 3 { 300.0 } else { 40.0 });
    let count = if kind == 4 { 0 } else { r.next() % if kind == 5 { 40 } else { 14 } };
    let colour_spread = if kind == 6 { 1300.0 } else { 350.0 };
    let patches: Vec<([f64; 4], [f64; 3])> = (0..count)
        .map(|k| {
            let (y, x) = (r.range(-10.0, 110.0), r.range(-10.0, 170.0));
            let size = [y, y + r.range(6.0, 90.0), x, x + r.range(6.0, 110.0)];
            let d = ev + r.range(-500.0, 1500.0);
            let colour = if k % 4 == 0 {
                [1500.0 + d * 0.5, 1290.0 + d * 0.5, 1260.0 + d * 0.5] // about skin
            } else {
                std::array::from_fn(|c| base[c] - ev + d + r.range(-colour_spread, colour_spread))
            };
            (size, colour)
        })
        .collect();
    // A flash: a bright middle over a dark surround.
    let flash = if kind == 7 { r.range(400.0, 1800.0) } else { 0.0 };
    let mut img = Array3::<i16>::zeros((128, 192, 3));
    for y in 0..128 {
        for x in 0..192 {
            let (v, u) = (y as f64 / 128.0 - 0.5, x as f64 / 192.0 - 0.5);
            let slope = grad[0] * v + grad[1] * u + flash * (0.7 - 4.0 * (u * u + v * v)).clamp(-0.5, 1.0);
            let patch = patches.iter().rev().find(|(s, _)| (s[0]..s[1]).contains(&(y as f64)) && (s[2]..s[3]).contains(&(x as f64)));
            for c in 0..3 {
                let d = patch.map_or(base[c] + slope, |(_, p)| p[c] + slope * 0.3);
                img[(y, x, c)] = (d + r.range(-grain, grain)).clamp(0.0, 4095.0) as i16;
            }
        }
    }
    img
}

/// A picture of coloured blobs dark and saturated enough for CNA's ELMO test, over a wide range.
#[allow(dead_code)]
pub fn dark_saturated(seed: u64) -> Array3<i16> {
    let mut r = Rng(seed.wrapping_mul(0xDEAD_BEEF_1234_5677));
    let split = r.range(0.1, 0.9);
    let red = [r.range(1500.0, 2300.0), r.range(300.0, 1000.0), r.range(300.0, 1000.0)];
    let grain = r.range(20.0, 200.0);
    let mut img = Array3::<i16>::zeros((128, 192, 3));
    for y in 0..128 {
        for x in 0..192 {
            let cell = (y / 8 + x / 8) % 7;
            for c in 0..3 {
                let d = if (x as f64) < split * 192.0 && cell < 5 { red[c] } else { 300.0 + 550.0 * cell as f64 };
                img[(y, x, c)] = (d + r.range(-grain, grain)).clamp(0.0, 4095.0) as i16;
            }
        }
    }
    img
}

/// A portrait: soft ovals of skin over a plain or busy ground, once balanced near the flesh analysis'
/// lightest and most likely colours.
#[allow(dead_code)]
pub fn skin(seed: u64) -> Array3<i16> {
    let mut r = Rng(seed.wrapping_mul(0x0BAD_CAFE_5EED_0011));
    let mut img = picture(seed + 1000);
    let grain = r.range(5.0, 90.0);
    for _ in 0..1 + r.next() % 4 {
        let (cy, cx) = (r.range(20.0, 108.0), r.range(20.0, 172.0));
        let (ry, rx) = (r.range(8.0, 50.0), r.range(8.0, 50.0));
        let light = r.range(-350.0, 700.0);
        let colour: [f64; 3] = [1825.0, 1616.0, 1587.0].map(|v| v + light + r.range(-60.0, 60.0));
        for y in 0..128 {
            for x in 0..192 {
                let d = ((y as f64 - cy) / ry).powi(2) + ((x as f64 - cx) / rx).powi(2);
                if d < 1.0 {
                    for c in 0..3 {
                        img[(y, x, c)] = (colour[c] - 250.0 * d + r.range(-grain, grain)).clamp(0.0, 4095.0) as i16;
                    }
                }
            }
        }
    }
    img
}

/// Analysis pictures of real rolls, from the folder in $PAKON_NATIVE_IMAGES (`*.npy`, int16, rows x
/// cols x 3; one roll's frames sort together). Empty when unset.
#[allow(dead_code)]
pub fn real_pictures() -> Vec<Array3<i16>> {
    let Some(dir) = std::env::var_os("PAKON_NATIVE_IMAGES") else { return Vec::new() };
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "npy")).collect();
    files.sort();
    files.iter().map(|p| ndarray_npy::read_npy(p).unwrap()).collect()
}
