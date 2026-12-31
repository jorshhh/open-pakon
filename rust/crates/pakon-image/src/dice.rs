//! Digital ICE, the OEM dust removal: Applied Science Fiction's "Digital ICE Library (DML version)"
//! (`oem/DMLDICELib.dll`) in Rust, pixel for pixel. `pakon-oem`'s `tests/dice_native.rs` compares it with
//! the DLL, run in an emulator. `FUN_xxxxxxxx` names are addresses in the DLL.
//!
//! It works on 14-bit R, G, B and infrared, as logarithms. Dust blocks infrared; the film's dyes hardly do,
//! so the picture is almost absent from it. The steps:
//!
//! 1. How much of the red picture leaks into the infrared, from the contrast of 4 x 4 cells against their
//!    neighbours in both, and the infrared level of clean film ([`Leak`], `FUN_10001720`).
//! 2. A pixel is dust where the infrared, freed of that leak, is lower than clean film by more than a
//!    threshold. The leak chooses between two ([`Model::new`]).
//! 3. Dust is rebuilt from its surroundings, each neighbour counting by how clean its infrared is, plus what
//!    the infrared says the dust took ([`Rebuild`]). It is written back at once, infrared included, so later
//!    pixels build on it: the order (rows from the top, each from the left) is part of the result.
//!
//! Floating point: the DLL is x87 code. Intermediate values are `f64` here (Windows' x87 precision) and
//! rounded to `f32` where the DLL stores a `float`.

use std::sync::OnceLock;

use ndarray::{Array2, Array3, ArrayView2, ArrayView3, Axis};

/// The largest 14-bit value; also the scale of the logarithms, so 0 to `MAX` stays 0 to `MAX`.
const MAX: f32 = 16383.0;
/// Up to this width the DLL uses other code, with a softer rebuild.
const NARROW: usize = 1999;
/// The smallest side the statistics can be taken on.
const SMALLEST: usize = 8;
/// The bounds of a neighbour's weight; the upper one is 1 for narrow pictures.
const LEAST_WEIGHT: f32 = 0.02;
const MOST_WEIGHT: f32 = 0.99;

const R: usize = 0;
const IR: usize = 3;

/// The DLL's tables, the same for every picture (`FUN_10001380`, `FUN_10001220`).
struct Tables {
    /// log(v + 1) of a pixel, scaled to 0..=[`MAX`]; 0 past 14 bits, where the DLL's table is blank.
    log: Vec<f32>,
    /// Its inverse as the product of two fixed-point tables, by the value's high and low byte.
    exp_high: [u64; 256],
    exp_low: [u64; 256],
    /// A neighbour's weight is `slope * (clean film - its infrared) + offset`.
    slope: f32,
    offset: f32,
}

impl Tables {
    fn get() -> &'static Tables {
        static TABLES: OnceLock<Tables> = OnceLock::new();
        TABLES.get_or_init(|| {
            let scale = (MAX as f64 / 16384f64.log10()) as f32 as f64;
            let mut log = vec![0f32; 1 << 16];
            for (v, l) in log[..1 << 14].iter_mut().enumerate() {
                *l = (((v + 1) as f64).log10() * scale) as f32;
            }
            let exp = |v: usize, one: f64| (10f64.powf(v as f64 / scale) * one + 0.5) as u64;
            // The weight falls from 1 at 99 % of clean film to 0 at 60.6 %.
            let below = |share: f32| log[(MAX as f64 * share as f64) as usize] as f64 - log[MAX as usize] as f64;
            let slope = 1.0 / (below(0.606) - below(0.99));
            Tables {
                exp_high: std::array::from_fn(|v| if v < 64 { exp(v << 8, 16.0) } else { 0 }),
                exp_low: std::array::from_fn(|v| exp(v, 65536.0)),
                slope: slope as f32,
                offset: (slope * below(0.606)) as f32,
                log,
            }
        })
    }

    /// The pixel of a logarithm (`FUN_100014c0`). Below 0 it wraps around, as in the DLL.
    #[inline]
    fn exp(&self, v: f64) -> u16 {
        let v = (v as f32 as f64 + 0.5).min(MAX as f64) as i64;
        let (high, low) = ((v >> 8 & 0xFF) as usize, (v & 0xFF) as usize);
        ((self.exp_high[high] * self.exp_low[low]) >> 20).wrapping_sub(1) as u16
    }
}

/// The four 14-bit planes of a picture, back to back.
struct Planes<'a> {
    px: &'a mut [u16],
    w: usize,
    h: usize,
}

impl Planes<'_> {
    #[inline]
    fn log(&self, t: &Tables, plane: usize, i: usize) -> f32 {
        t.log[self.px[plane * self.w * self.h + i] as usize]
    }
}

/// What the statistics say about a picture.
struct Leak {
    /// How much of red's logarithm shows in the infrared's.
    share: f32,
    /// Clean film's infrared, freed of it.
    clean: f32,
}

impl Leak {
    /// `FUN_10001550`: from every 8 x 8 block; for pictures of a million pixels and more, from every fourth
    /// pixel each way.
    fn measure(p: &Planes, t: &Tables) -> Leak {
        let step = if p.w * p.h < 1_000_000 { 1 } else { 4 };
        let size = p.w * p.h;
        let (mut covariance, mut variance) = (0f64, 0f64);
        let (mut red, mut infrared, mut weight) = (0f64, 0f64, 0f64);
        for by in 0..p.h / 8 / step {
            // The DLL never resets this within a row of blocks, so blocks to the right count for more.
            let mut brightness = 0u32;
            for bx in 0..p.w / 8 / step {
                let (mut r, mut ir) = ([[0f32; 8]; 8], [[0f32; 8]; 8]);
                let mut whole = true;
                for y in 0..8 {
                    for x in 0..8 {
                        let i = (by * 8 + y) * step * p.w + (bx * 8 + x) * step;
                        let v = p.px[IR * size + i] as u32;
                        if v == 0 {
                            whole = false;
                            continue;
                        }
                        brightness = brightness.wrapping_add(v);
                        ir[y][x] = p.log(t, IR, i);
                        r[y][x] = p.log(t, R, i);
                        let n = (v * v) as f64;
                        red += n * r[y][x] as f64;
                        infrared += n * ir[y][x] as f64;
                        weight += n;
                    }
                }
                if !whole {
                    continue;
                }
                // Of red's first quarter the mean, of infrared's the difference stays in a register, unrounded.
                let (r, ir) = (quarters(&r, false), quarters(&ir, true));
                for k in 0..4 {
                    let dr = r[k] as f32;
                    if dr == 0.0 {
                        continue;
                    }
                    let dir = if k == 0 { ir[k] } else { ir[k] as f32 as f64 };
                    let share = (dir / dr as f64) as f32;
                    if (-0.125..=0.425).contains(&share) {
                        let d = dr as f64 * std::f32::consts::FRAC_1_SQRT_2 as f64;
                        let b = brightness as f64;
                        let n = b * b * d * d;
                        variance += n;
                        covariance += share as f64 * n;
                    }
                }
            }
        }
        let share = if variance == 0.0 { 0.0 } else { (covariance / variance) as f32 };
        let clean = (infrared / weight - red / weight * share as f64) * (1.0 / (1.0 - share as f64));
        Leak { share, clean: clean as f32 }
    }
}

/// The means of a block's four quarters, less the block's. `stored`: the first one's is rounded as well.
fn quarters(v: &[[f32; 8]; 8], stored: bool) -> [f64; 4] {
    let mean = |y0: usize, x0: usize| (0..16).map(|k| v[y0 + k / 4][x0 + k % 4] as f64).sum::<f64>() * 0.0625;
    let mut q = [mean(0, 0), mean(0, 4), mean(4, 0), mean(4, 4)];
    for q in &mut q[if stored { 0 } else { 1 }..] {
        *q = *q as f32 as f64;
    }
    let all = ((q[3] + q[2] + q[1] + q[0]) * 0.25) as f32 as f64;
    q.map(|q| q - all)
}

/// What decides whether a pixel is dust, and how it is rebuilt.
struct Model {
    share: f32,
    /// 1 / (1 - share)
    gain: f32,
    clean: f32,
    /// How far below clean film the infrared of dust is, at least.
    threshold: f32,
    /// Film whose dyes hardly show in the infrared: the lower threshold, and more is added back.
    sensitive: bool,
    /// The DLL's other code, for pictures up to [`NARROW`] wide.
    narrow: bool,
}

impl Model {
    /// Colour film's dyes leak more than 3.5 % into the infrared, and there the DLL only takes what blocks
    /// 14 % of the infrared as dust. Below that it is far more sensitive: 2 %, and it adds more back.
    fn new(leak: &Leak, w: usize) -> Model {
        let blocks = if leak.share > 0.035 { 0.1646f32 } else { 0.02 };
        Model {
            share: leak.share,
            gain: (1.0 / (1.0 - leak.share as f64)) as f32,
            clean: leak.clean,
            threshold: ((blocks as f64 + 1.0).log10() / 16384f64.log10() * MAX as f64) as f32,
            sensitive: leak.share < 0.035,
            narrow: w <= NARROW,
        }
    }

    /// The infrared freed of the red picture.
    #[inline]
    fn infrared(&self, p: &Planes, t: &Tables, i: usize) -> f64 {
        (p.log(t, IR, i) as f64 - self.share as f64 * p.log(t, R, i) as f64) * self.gain as f64
    }

    #[inline]
    fn is_dust(&self, p: &Planes, t: &Tables, i: usize) -> bool {
        self.clean as f64 - self.infrared(p, t, i) > self.threshold as f64
    }

    /// What to add back to the picture for dust that takes `depth` from the infrared.
    /// Outside the 14-bit range the DLL reads blank memory.
    fn lift(&self, depth: f64) -> f32 {
        let gain = match depth as i64 {
            0..=35 if self.sensitive => 2.3f32,
            0..=16382 if self.sensitive => 1.3,
            0..=16382 => 0.8,
            _ => 0.0,
        };
        (depth * gain as f64) as f32
    }
}

/// A pixel's neighbours: the 3 x 3 around it, then the ring outside that without its corners.
const NEAR: [(isize, isize); 21] = [
    (-1, -1), (-1, 0), (-1, 1), (0, -1), (0, 0), (0, 1), (1, -1), (1, 0), (1, 1),
    (-2, -1), (-2, 0), (-2, 1), (-1, -2), (-1, 2), (0, -2), (0, 2), (1, -2), (1, 2), (2, -1), (2, 0), (2, 1),
];

/// The rebuilding of one pixel: its neighbours, their weights and their infrared.
struct Rebuild {
    /// The pixel, and its place among the neighbours.
    i: usize,
    own: usize,
    at: [usize; 21],
    weight: [f32; 21],
    infrared: [f64; 21],
    n: usize,
}

impl Rebuild {
    fn new(p: &Planes, t: &Tables, m: &Model, x: usize, y: usize) -> Rebuild {
        let i = y * p.w + x;
        let mut n = Rebuild { i, own: 4, at: [0; 21], weight: [0.0; 21], infrared: [0.0; 21], n: 0 };
        if (2..p.w - 2).contains(&x) && (2..p.h - 2).contains(&y) {
            n.n = 21;
            for (at, (dy, dx)) in n.at.iter_mut().zip(NEAR) {
                *at = (i as isize + dy * p.w as isize + dx) as usize;
            }
        } else {
            // Within two pixels of the edge only the 3 x 3 is used, as much of it as there is.
            for (dy, dx) in &NEAR[..9] {
                if let (Some(y), Some(x)) = (y.checked_add_signed(*dy), x.checked_add_signed(*dx)) {
                    if y < p.h && x < p.w {
                        n.at[n.n] = y * p.w + x;
                        n.n += 1;
                    }
                }
            }
        }
        // There the DLL keeps the first five's infrared in registers, unrounded.
        let unrounded = if n.n == 21 { 0 } else { 5 };
        let most = if m.narrow { 1.0 } else { MOST_WEIGHT };
        for k in 0..n.n {
            let infrared = m.infrared(p, t, n.at[k]);
            n.infrared[k] = if k < unrounded { infrared } else { infrared as f32 as f64 };
            let weight = ((m.clean as f64 - n.infrared[k]) * t.slope as f64 + t.offset as f64) as f32;
            n.weight[k] = if weight > most { most } else if weight < LEAST_WEIGHT { LEAST_WEIGHT } else { weight };
        }
        n
    }

    /// The weighted sum of neighbours' `v`.
    #[inline]
    fn sum(&self, k: std::ops::Range<usize>, v: impl Fn(usize) -> f64) -> f64 {
        k.map(|j| self.weight[j] as f64 * v(j)).sum()
    }

    /// Writes the pixel, colour by colour.
    fn write(&self, p: &mut Planes, t: &Tables, m: &Model) {
        let size = p.w * p.h;
        let infrared = |j: usize| self.infrared[j];
        if self.n < 21 {
            // At the edge: the weighted mean.
            let all = self.sum(0..self.n, |_| 1.0) as f32 as f64;
            let lift = m.lift(m.clean as f64 - self.sum(0..self.n, infrared) / all) as f64;
            for c in 0..3 {
                let v = self.sum(0..self.n, |j| p.log(t, c, self.at[j]) as f64) / all + lift;
                p.px[c * size + self.i] = t.exp(v);
            }
        } else {
            // Inside: three means, of the pixel, the 3 x 3 and all, whose differences are detail. What of a
            // difference the infrared has too is the dust's, not the picture's.
            let near = self.sum(0..9, |_| 1.0) as f32 as f64;
            let all = (self.sum(9..21, |_| 1.0) + near) as f32 as f64;
            let means = |v: &dyn Fn(usize) -> f64| {
                let sum = self.sum(0..9, v) as f32 as f64;
                (sum / near, (self.sum(9..21, v) + sum) / all)
            };
            let (near_ir, mut all_ir) = means(&infrared);
            if !m.narrow {
                all_ir = all_ir as f32 as f64;
            }
            let (fine, coarse) = (self.infrared[self.own] - near_ir, near_ir - all_ir);
            let depth = m.clean as f64 - all_ir;
            let lift = m.lift(if m.narrow { depth } else { depth.max(0.0) }) as f64;
            for c in 0..3 {
                let own_v = p.log(t, c, self.i) as f64;
                let (mut near_v, mut all_v) = means(&|j| p.log(t, c, self.at[j]) as f64);
                let v = if m.narrow {
                    let own = self.weight[self.own] as f64;
                    let sure = (near * 0.111111f32 as f64) as f32 as f64;
                    let (fine, coarse) = (fine as f32 as f64, coarse as f32 as f64);
                    let mut own_v = own_v;
                    if c == R {
                        (near_v, all_v) = (near_v as f32 as f64, all_v as f32 as f64);
                    } else {
                        own_v = (own * own_v) as f32 as f64 / own;
                    }
                    ((near_v - all_v) - coarse) * sure + ((own_v - near_v) - fine) * own + all_v + lift
                } else {
                    near_v = near_v as f32 as f64;
                    core(own_v - near_v, fine, 2.0, 0.8) + core(near_v - all_v, coarse, 1.6, 0.5) + all_v + lift
                };
                p.px[c * size + self.i] = t.exp(v);
            }
        }
        let red = p.log(t, R, self.i) as f64;
        p.px[IR * size + self.i] = t.exp(m.share as f64 * red + m.clean as f64 / m.gain as f64);
    }
}

/// `detail` less what the dust explains of it: nothing is left between `less` and `more` times the
/// infrared's `dust` detail, and past that only the excess.
fn core(detail: f64, dust: f64, more: f32, less: f32) -> f64 {
    let (a, b) = ((dust * more as f64) as f32 as f64, (dust * less as f64) as f32 as f64);
    let (low, high) = if dust > 0.0 { (b, a) } else { (a, b) };
    if detail > high {
        detail - high
    } else if detail < low {
        detail - low
    } else {
        0.0
    }
}

/// Removes the dust from a picture's 14-bit R, G, B and infrared planes, back to back; the infrared comes
/// out cleaned too. A picture less than 8 pixels wide or high stays as it is.
pub fn process(planes: &mut [u16], h: usize, w: usize) {
    assert_eq!(planes.len(), 4 * h * w);
    if h < SMALLEST || w < SMALLEST {
        return;
    }
    let t = Tables::get();
    let mut p = Planes { px: planes, w, h };
    let m = Model::new(&Leak::measure(&p, t), w);
    for y in 0..h {
        for x in 0..w {
            if m.is_dust(&p, t, y * w + x) {
                Rebuild::new(&p, t, &m, x, y).write(&mut p, t, &m);
            }
        }
    }
}

/// 16-bit samples (black at 300) -> the 14-bit values TLB hands DICE.
#[inline]
pub fn to14(v: u16) -> u16 {
    v.saturating_sub(300) >> 2
}

#[inline]
pub fn from14(v: u16) -> u16 {
    (v as u32 * 4 + 300).min(65535) as u16
}

/// [`crate::ice::clean_frame`]'s interface: raw (H, W, 3) registered, flat-fielded samples (black at 300),
/// ir (H, W) the 16-bit infrared plane -> (cleaned frame, mask of rebuilt pixels). Only the pixels DICE
/// changes are taken back, so the others keep all their 16 bits.
pub fn clean_frame(raw: ArrayView3<u16>, ir: ArrayView2<u16>) -> (Array3<u16>, Array2<bool>) {
    clean_frame_with(raw, ir, |planes, h, w| {
        process(planes, h, w);
        Ok(())
    })
    .expect("process cannot fail")
}

/// [`clean_frame`] with another `process` (`pakon-oem` runs the DLL's).
pub fn clean_frame_with(
    raw: ArrayView3<u16>,
    ir: ArrayView2<u16>,
    process: impl FnOnce(&mut [u16], usize, usize) -> Result<(), String>,
) -> Result<(Array3<u16>, Array2<bool>), String> {
    let (h, w) = ir.dim();
    let size = h * w;
    let mut planes = vec![0u16; 4 * size];
    let (rgb, p3) = planes.split_at_mut(3 * size);
    for (i, px) in raw.lanes(Axis(2)).into_iter().enumerate() {
        for c in 0..3 {
            rgb[c * size + i] = to14(px[c]);
        }
    }
    for (o, &v) in p3.iter_mut().zip(ir.iter()) {
        *o = v >> 2;
    }
    process(&mut planes, h, w)?;
    let mut out = raw.as_standard_layout().into_owned();
    let mut mask = Array2::from_elem((h, w), false);
    for (i, (mut px, m)) in out.lanes_mut(Axis(2)).into_iter().zip(mask.iter_mut()).enumerate() {
        if (0..3).any(|c| planes[c * size + i] != to14(px[c])) {
            for c in 0..3 {
                px[c] = from14(planes[c * size + i]);
            }
            *m = true;
        }
    }
    Ok((out, mask))
}
