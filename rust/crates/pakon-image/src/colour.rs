//! The OEM F-135 colour path (TLB.dll FN_bLoadImageFromBuffer,
//! docs/IMAGING.md): raw → 14-bit → the ColNeg density LUT → the unit's 3x10
//! NegMatrix (density → 12-bit RPD) → per-picture adjustments → rpd.pf as a
//! 3-D table → 16-bit sRGB. Ports `src/pakon_render.c` (itself bit-identical
//! to numpy's `render_oem`) and the shared helpers of `tools/pakon_image.py`.
//!
//! Every step repeats numpy's arithmetic: f32, f64 where numpy promotes, the
//! same operation order. Rust never contracts to FMA, so no pragma is needed.

use ndarray::{s, Array2, Array3, ArrayView3, Axis, Zip};
use rayon::prelude::*;

use crate::ansel::fugc::Curves;
use crate::RAW_BLACK;

/// RPD the contrast slope turns about (0x60E).
pub const CONTRAST_PIVOT: f32 = 1550.0;

/// OEM ColNeg shared log-density LUT: `3500 * log10(16383 / i)`, 16383 at 0, in whole numbers, cut and
/// not rounded, as `TLB.dll` keeps it (u16). With the fractions left in, 14 % of TLX's own RPD samples
/// come out 1 too high.
pub fn c41_lut() -> Vec<f32> {
    (0..16384)
        .map(|i| {
            let v = if i < 1 { 16383.0 } else { 3500.0 * (16383.0 / (i as f64).max(1.0)).log10() };
            v.clamp(0.0, 16383.0).floor() as f32
        })
        .collect()
}

/// A 3x10 colour polynomial (NegMatrix / PosMatrix), rows R, G, B.
pub type Matrix = [[f32; 10]; 3];

/// The PosMatrix every unit seen so far carries: 0.25 on the diagonal.
pub fn pos_matrix_default() -> Matrix {
    let mut m = [[0.0; 10]; 3];
    for (c, row) in m.iter_mut().enumerate() {
        row[c] = 0.25;
    }
    m
}

/// PSI 2.4's generic 3x4 linear negative matrix (`_ClientColNegMat.txt`,
/// scaled by 1/4 from 14-bit to 12-bit RPD density space, with the standard
/// F-135 RPD baseline intercepts), used for non-Pakon scans (`pakon-invert`).
pub fn psi24_neg_matrix_default() -> Matrix {
    [
        [1.11882 / 4.0, -0.10130 / 4.0, -0.01161 / 4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 164.0],
        [-0.20096 / 4.0, 1.10082 / 4.0, 0.11698 / 4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 435.0],
        [-0.11657 / 4.0, 0.04834 / 4.0, 1.08274 / 4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 645.0],
    ]
}

/// Colour-only fallback NegMatrix for base F-135 scans when neither the scan's
/// sidecar nor any EEPROM archive provides one (from a real F-135 calibration;
/// never used for hardware scanning).
pub fn f135_neg_matrix_default() -> Matrix {
    [
        [0.2803681, 0.0022795878, 0.0016844571, 6.2e-9, -2.0422e-6, -1.7243e-6, 1.753e-7, -1.8427e-6, 4.0605e-6, 167.08084],
        [0.0004374732, 0.28019708, -0.008858074, 5.347e-7, 2.0895e-6, 3.225e-7, -3.1028e-6, 9.688e-7, 1.5023e-6, 452.45984],
        [-0.0001023436, 0.009467886, 0.26598567, -1.459e-7, 8.0159e-6, 7.0803e-6, -1.9757e-6, 2.2394e-6, -1.63929e-5, 671.26013],
    ]
}

/// Colour-only fallback NegMatrix for F-135+ (and unknown-model Pakon) scans
/// when neither the scan's sidecar nor any EEPROM archive provides one (from a
/// real F-135+ calibration; never used for hardware scanning).
pub fn f135plus_neg_matrix_default() -> Matrix {
    [
        [0.28399318, 0.0031218075, -5.89517e-5, -8.214e-7, -1.2905e-6, -8.129e-7, 3.529e-7, -1.5317e-6, 2.5787e-6, 157.58838],
        [-0.000271444, 0.28346062, -0.0068691266, 1.0536e-6, 2.8493e-6, 3.857e-7, -3.4288e-6, 8.35e-8, 1.1019e-6, 411.46222],
        [-0.0010650309, 0.009135676, 0.2803463, -1.697e-7, 8.5258e-6, 1.03759e-5, -8.027e-7, 6.216e-7, -2.11086e-5, 620.3005],
    ]
}

/// `m0 R + m1 G + m2 B + m3 R² + m4 G² + m5 B² + m6 RG + m7 BR + m8 GB + m9`
/// in numpy's order.
#[inline]
fn poly(k: &[f32; 10], r: f32, g: f32, b: f32) -> f32 {
    k[0] * r + k[1] * g + k[2] * b + k[3] * r * r + k[4] * g * g + k[5] * b * b + k[6] * r * g + k[7] * b * r + k[8] * g * b + k[9]
}

/// Density of one raw sample through the 14-bit LUT.
#[inline]
fn density_lut(v: f32, lut: &[f32]) -> f32 {
    let x = ((v - RAW_BLACK) / 4.0).clamp(1.0, 16383.0);
    lut[x as u16 as usize]
}

/// Density computed in floating point (slides: `oem_rpd(exact=True)`).
#[inline]
fn density_exact(v: f32) -> f32 {
    let x = ((v - RAW_BLACK) / 4.0).clamp(0.25, 16383.0);
    3500.0f32 * (16383.0f32 / x).log10()
}

/// `oem_rpd`: raw RGB (as f32) → 12-bit RPD (0..4095), per pixel.
#[inline]
pub fn rpd(px: [f32; 3], m: &Matrix, lut: &[f32], exact: bool) -> [f32; 3] {
    let d = px.map(|v| if exact { density_exact(v) } else { density_lut(v, lut) });
    std::array::from_fn(|c| poly(&m[c], d[0], d[1], d[2]).clamp(0.0, 4095.0))
}

/// `oem_rpd` over an image: (H, W, 3) f32 RPD.
pub fn rpd_image(rgb: ArrayView3<u16>, m: &Matrix, lut: &[f32]) -> Array3<f32> {
    let mut out = Array3::<f32>::zeros(rgb.dim());
    Zip::from(out.lanes_mut(Axis(2))).and(rgb.lanes(Axis(2))).par_for_each(|mut o, p| {
        let v = rpd([p[0] as f32, p[1] as f32, p[2] as f32], m, lut, false);
        o[0] = v[0];
        o[1] = v[1];
        o[2] = v[2];
    });
    out
}

/// A 3-D colour table on even nodes over [0, 1]: n³ entries of 3 values,
/// C order (the RpdLut / romm.pf table, a ColRevLink grid).
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub n: usize,
    pub data: Vec<f32>,
}

impl Table {
    /// From the 8-bit sRGB values the LittleCMS transform produced, /255 in
    /// f32 as `RpdLut` does (see `rust/tools/tables.py`, git tag python-final).
    pub fn from_u8(n: usize, bytes: &[u8]) -> Result<Table, String> {
        if bytes.len() != n * n * n * 3 {
            return Err(format!("table: {} bytes, want {}", bytes.len(), n * n * n * 3));
        }
        Ok(Table { n, data: bytes.iter().map(|&b| b as f32 / 255.0f32).collect() })
    }

    /// From a 16-bit little-endian grid (R-major, `n`^3 x 3 samples), /65535.
    pub fn from_u16_le(n: usize, bytes: &[u8]) -> Result<Table, String> {
        if bytes.len() != n * n * n * 3 * 2 {
            return Err(format!("table: {} bytes, want {}", bytes.len(), n * n * n * 6));
        }
        Ok(Table { n, data: bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]) as f32 / 65535.0f32).collect() })
    }

    /// Trilinear lookup of one value in [0, 1] (`_interp3`): weights in f64,
    /// as numpy promotes `f32 - int32`; the result rounds to f32.
    #[inline]
    pub fn lookup(&self, x01: [f32; 3]) -> [f32; 3] {
        let n = self.n;
        let mut i = [0usize; 3];
        let mut w = [[0f64; 3]; 2];
        for c in 0..3 {
            let f = x01[c].clamp(0.0, 1.0) * (n - 1) as f32;
            let k = (f as i32).min(n as i32 - 2);
            i[c] = k as usize;
            w[1][c] = f as f64 - k as f64;
            w[0][c] = 1.0 - w[1][c];
        }
        let base = 3 * ((i[0] * n + i[1]) * n + i[2]);
        let s0 = 3 * n * n;
        let s1 = 3 * n;
        let cell = &self.data[base..base + s0 + s1 + 6];
        let mut acc = [0f64; 3];
        for dr in 0..2 {
            let o0 = dr * s0;
            for dg in 0..2 {
                let wrg = w[dr][0] * w[dg][1];
                let o1 = o0 + dg * s1;
                for db in 0..2 {
                    let ww = wrg * w[db][2];
                    let e = o1 + db * 3;
                    acc[0] += ww * cell[e] as f64;
                    acc[1] += ww * cell[e + 1] as f64;
                    acc[2] += ww * cell[e + 2] as f64;
                }
            }
        }
        acc.map(|a| a as f32)
    }

    /// Tetrahedral lookup (the cube cell is split into 6 tetrahedra along the main diagonal): follows a
    /// clipped surface better than trilinear because only 4 corners contribute.
    #[inline]
    pub fn lookup_tetra(&self, x01: [f32; 3]) -> [f32; 3] {
        let n = self.n;
        let mut i = [0usize; 3];
        let mut fr = [0f64; 3];
        for c in 0..3 {
            let f = x01[c].clamp(0.0, 1.0) * (n - 1) as f32;
            let k = (f as i32).min(n as i32 - 2);
            i[c] = k as usize;
            fr[c] = f as f64 - k as f64;
        }
        let at = |d: [usize; 3]| 3 * (((i[0] + d[0]) * n + i[1] + d[1]) * n + i[2] + d[2]);
        let mut ord = [0usize, 1, 2];
        // sort the three fractions descending with compare-and-swaps (no NaN panic, no slice sort per pixel)
        if !(fr[ord[0]] >= fr[ord[1]]) {
            ord.swap(0, 1);
        }
        if !(fr[ord[1]] >= fr[ord[2]]) {
            ord.swap(1, 2);
        }
        if !(fr[ord[0]] >= fr[ord[1]]) {
            ord.swap(0, 1);
        }
        let mut d = [0usize; 3];
        let mut e = at(d);
        let mut acc = [0f64; 3];
        for c in 0..3 {
            acc[c] = self.data[e + c] as f64;
        }
        for &ax in &ord {
            d[ax] = 1;
            let e2 = at(d);
            let wgt = fr[ax];
            for c in 0..3 {
                acc[c] += wgt * (self.data[e2 + c] as f64 - self.data[e + c] as f64);
            }
            e = e2;
        }
        acc.map(|a| a as f32)
    }
}

/// How many controls of its own a registered colour engine can have ([`Adjust::extra`]).
pub const EXTRA: usize = 8;

fn no_extra(x: &[i32; EXTRA]) -> bool {
    x.iter().all(|&v| v == 0)
}

/// Per-picture adjustments in TLX units (`clean_adjust`): one slider click
/// is 25 for the colour offsets, brightness and contrast, ~67 for sharpness;
/// saturation −5..5; tone a B&W effect profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Adjust {
    pub red: i32,
    pub green: i32,
    pub blue: i32,
    pub brightness: i32,
    pub contrast: i32,
    pub sharpness: i32,
    pub saturation: i32,
    pub tone: Tone,
    /// Levels after the render, in clicks of 1 % (−20..20): black + clips
    /// the shadows to black, − lifts black to grey; white + clips the
    /// highlights to white, − dims white.
    pub black: i32,
    pub white: i32,
    /// The values of a registered colour engine's own controls (`pakon_roll::engine::Control`), in the
    /// order it declares them, 0 its default; the built-in engines ignore them.
    #[serde(skip_serializing_if = "no_extra")]
    pub extra: [i32; EXTRA],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    #[default]
    None,
    Warm,
    Cold,
    Sepia,
}

impl Tone {
    /// The B&W effect profile (`ADJUST_TONES`).
    pub fn profile(self) -> Option<&'static str> {
        match self {
            Tone::None => None,
            Tone::Warm => Some("warm_bw_ld0_1_4-5.pf"),
            Tone::Cold => Some("cold_bw.pf"),
            Tone::Sepia => Some("sepia_ld0_9_22.pf"),
        }
    }
}

/// The levels' range in clicks either way.
pub const LEVELS_MAX: i32 = 20;

impl Adjust {
    /// Clamp to the slider ranges; `None` when nothing changes
    /// (`clean_adjust`).
    pub fn clean(self) -> Option<Adjust> {
        let c = |v: i32| v.clamp(-1000, 1000);
        let a = Adjust {
            red: c(self.red),
            green: c(self.green),
            blue: c(self.blue),
            brightness: c(self.brightness),
            contrast: c(self.contrast),
            sharpness: c(self.sharpness),
            saturation: self.saturation.clamp(-5, 5),
            tone: self.tone,
            black: self.black.clamp(-LEVELS_MAX, LEVELS_MAX),
            white: self.white.clamp(-LEVELS_MAX, LEVELS_MAX),
            extra: self.extra.map(c),
        };
        (a != Adjust::default()).then_some(a)
    }

    /// The same without the levels (what the colour engines see).
    pub fn without_levels(self) -> Option<Adjust> {
        Adjust { black: 0, white: 0, ..self }.clean()
    }

    /// The levels as an sRGB-encoded mapping, `v -> out` on 0..1; None for none.
    pub fn levels(&self) -> Option<impl Fn(f32) -> f32> {
        if self.black == 0 && self.white == 0 {
            return None;
        }
        let pc = |k: i32| k.clamp(-LEVELS_MAX, LEVELS_MAX) as f32 * 0.01;
        let (ib, ob) = if self.black > 0 { (pc(self.black), 0.0) } else { (0.0, -pc(self.black)) };
        let (iw, ow) = if self.white > 0 { (1.0 - pc(self.white), 1.0) } else { (1.0, 1.0 + pc(self.white)) };
        Some(move |v: f32| ob + ((v - ib) / (iw - ib)).clamp(0.0, 1.0) * (ow - ob))
    }

    /// [`Adjust::clean`] without the fields only registered colour engines read.
    pub fn built_in(self) -> Option<Adjust> {
        Adjust { extra: [0; EXTRA], ..self }.clean()
    }

    /// Contrast slope, the C's `1000 + contrast / 2`, 0 for none.
    fn contrast_slope(&self) -> f32 {
        if self.contrast != 0 { (1000.0 + self.contrast as f64 / 2.0) as f32 } else { 0.0 }
    }

    /// The red / green / blue + brightness offsets: `x 4096 / 4000` in f32 (added to the RPD field last).
    pub fn offsets(&self) -> [f32; 3] {
        [self.red, self.green, self.blue].map(|v| (v + self.brightness) as f32 * 4096.0f32 / 4000.0f32)
    }

    fn sharp(&self) -> f32 {
        if self.sharpness != 0 { (self.sharpness as f64 * 0.01) as f32 } else { 0.0 }
    }
}

/// A scene balance applied as `rpd * gain + offset` (roll balance, or OEM
/// SBA shifts with gain 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Balance {
    pub gain: [f32; 3],
    pub offset: [f32; 3],
}

/// The SCP LUTs as floats with their integer rounding removed, for the high-bit-depth path. Each entry
/// is an integer-rounded sample of a smooth curve, so the unrounded value lies within half a code of it:
/// a centred moving average of `width` entries (odd), clamped to +-0.5 of the stored value (the same
/// recipe as Frontier's `smooth_tables`). Ends use the available neighbours.
pub fn smooth_scp(luts: &[[u16; 4096]; 3], width: usize) -> Box<[[f32; 4096]; 3]> {
    let r = width / 2;
    let mut out = Box::new([[0f32; 4096]; 3]);
    for c in 0..3 {
        for i in 0usize..4096 {
            let (lo, hi) = (i.saturating_sub(r), (i + r).min(4095));
            let avg = (lo..=hi).map(|j| luts[c][j] as f64).sum::<f64>() / (hi - lo + 1) as f64;
            let v = luts[c][i] as f64;
            out[c][i] = avg.clamp(v - 0.5, v + 0.5) as f32;
        }
    }
    out
}

/// An SCP LUT set: stored integers (the DLL's) or the smoothed floats of [`smooth_scp`].
pub trait ScpTable: Sync {
    fn at(&self, c: usize, i: usize) -> f32;
}
impl ScpTable for [[u16; 4096]; 3] {
    #[inline]
    fn at(&self, c: usize, i: usize) -> f32 {
        self[c][i] as f32
    }
}
impl ScpTable for [[f32; 4096]; 3] {
    #[inline]
    fn at(&self, c: usize, i: usize) -> f32 {
        self[c][i]
    }
}

/// Kodak Ansel's lens falloff (`ImaLensFalloffOp`, PSI 3's `falloff` stage): a cos⁴ vignetting
/// correction added to every RPD channel by distance from the picture's centre, after the scene
/// balance. Read from `falloff-srcType-SUC-<source>-<YES|NO>.dpi` (`scale`, `max`, `stops`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Falloff {
    /// RPD per decade of `1 + r²/f²`.
    pub scale: f32,
    /// The ceiling (12-bit).
    pub max: f32,
    /// The light lost in the corner, in stops: sets the focal length `f`.
    pub stops: f32,
    /// The exposure levels ([`crate::ansel::sba::FrameBalance::exposure`]) it is for, both ends in it
    /// (`exposure_min`, `exposure_max`): other frames get none.
    pub levels: [f32; 2],
}

/// A [`Falloff`] laid over one picture: the offset per whole-pixel radius.
pub struct FalloffField {
    by_radius: Vec<f32>,
    /// The ceiling after the offset is added (the file's `max`).
    pub max: f32,
    cx: i64,
    cy: i64,
}

impl Falloff {
    /// Whether a frame of this exposure level gets the correction.
    pub fn runs_at(&self, exposure: f32) -> bool {
        (self.levels[0]..=self.levels[1]).contains(&exposure)
    }

    /// The offsets for a `w` x `h` picture, as `ImaLensFalloffOp` builds them (`FUN_102de380`):
    /// `f = diag / (2 tan(acos(0.5^(stops/4))))` truncated, and the offset at radius `i`
    /// `trunc(scale * log10(1 + i²/f²))`, for `i` up to the half-diagonal.
    pub fn field(&self, w: usize, h: usize) -> FalloffField {
        let (w, h) = (w as i64, h as i64);
        let (cx, cy) = (w / 2, h / 2);
        let diag = ((w * w + h * h) as f64).sqrt();
        let theta = 0.5f64.powf(self.stops as f64 * 0.25).acos();
        let f = (diag / (2.0 * theta.tan())).trunc().max(1.0);
        let n = (((cx * cx + cy * cy) as f64).sqrt() + 1.0) as usize;
        // one more than the corner's, for `analysis_at`
        let by_radius = (0..=n)
            .map(|i| {
                let i2 = (i * i) as f64;
                (self.scale as f64 * ((f * f + i2) / (f * f)).log10()).trunc() as f32
            })
            .collect();
        FalloffField { by_radius, max: self.max, cx, cy }
    }
}

impl FalloffField {
    /// The offset at pixel (`x`, `y`).
    #[inline]
    pub fn at(&self, x: usize, y: usize) -> f32 {
        self.by_radius[self.radius(x, y)]
    }

    /// The offset there in the picture the tone analysis gets: `applyFalloff` (`FUN_10203470`) takes it one
    /// pixel further out than the render does.
    #[inline]
    pub fn analysis_at(&self, x: usize, y: usize) -> f32 {
        self.by_radius[self.radius(x, y) + 1]
    }

    #[inline]
    fn radius(&self, x: usize, y: usize) -> usize {
        let (dx, dy) = (x as i64 - self.cx, y as i64 - self.cy);
        (((dx * dx + dy * dy) as f64).sqrt() as usize).min(self.by_radius.len() - 2)
    }
}

/// RPD plus the 12-bit adjustments, all but the unsharp mask (C `rpd_pixel`).
#[inline]
#[allow(clippy::too_many_arguments)]
fn rpd_adjusted<S: ScpTable + ?Sized>(
    px: &[u16],
    m: &Matrix,
    lut: &[f32],
    contrast: f32,
    scp_luts: Option<&S>,
    bal: Option<&Balance>,
    fall: f32,
    tone: Option<&[f32; 4096]>,
    off: Option<&[f32; 3]>,
) -> [f32; 3] {
    rpd_after(rpd_base(px, m, lut), contrast, scp_luts, bal, None, (fall, 4095.0), tone, off)
}

/// The RPD picture of one negative pixel: density, then the NegMatrix, clamped to 12 bits.
#[inline]
fn rpd_base(px: &[u16], m: &Matrix, lut: &[f32]) -> [f32; 3] {
    let d: [f32; 3] = std::array::from_fn(|c| density_lut(px[c] as f32, lut));
    std::array::from_fn(|c| poly(&m[c], d[0], d[1], d[2]).clamp(0.0, 4095.0))
}

/// `v` through channel `c` of a LUT set, between its entries in a straight line.
#[inline]
fn through<S: ScpTable + ?Sized>(luts: &S, c: usize, v: f32) -> f32 {
    let i0 = (v as usize).min(4094);
    let frac = v - i0 as f32;
    (luts.at(c, i0) + frac * (luts.at(c, i0 + 1) - luts.at(c, i0))).clamp(0.0, 4095.0)
}

/// Everything in [`rpd_after`] before the user's contrast and colour offsets.
/// `fall` is the falloff offset at the pixel and the falloff file's ceiling (`max`).
#[inline]
fn rpd_before_user<S: ScpTable + ?Sized>(
    rpd: [f32; 3],
    scp_luts: Option<&S>,
    bal: Option<&Balance>,
    fugc: Option<&Curves>,
    (fall, fall_max): (f32, f32),
    tone: Option<&[f32; 4096]>,
) -> [f32; 3] {
    let mut o: [f32; 3] = std::array::from_fn(|c| {
        let mut o = rpd[c];
        if let Some(scp) = scp_luts {
            o = through(scp, c, o);
        }
        if let Some(b) = bal {
            o = (o * b.gain[c] + b.offset[c]).clamp(0.0, 4095.0);
        }
        if let Some(curves) = fugc {
            o = through(curves, c, o);
        }
        (o + fall).min(fall_max)
    });
    // A tone scale on the neutral (the mean of R, G, B), the colour differences kept: the OEM CNA
    // stage's cnaFwdMat -> cnaLut -> cnaInvMat.
    if let Some(t) = tone {
        let n = (o[0] + o[1] + o[2]) / 3.0;
        let i0 = (n as usize).min(4094);
        let frac = n - i0 as f32;
        let dn = t[i0] + frac * (t[i0 + 1] - t[i0]) - n;
        o = o.map(|v| (v + dn).clamp(0.0, 4095.0));
    }
    o
}

/// What follows the RPD picture in [`rpd_adjusted`]: SCP LUT, balance, FUGC, falloff, tone, contrast, offsets.
#[inline]
#[allow(clippy::too_many_arguments)]
fn rpd_after<S: ScpTable + ?Sized>(
    rpd: [f32; 3],
    contrast: f32,
    scp_luts: Option<&S>,
    bal: Option<&Balance>,
    fugc: Option<&Curves>,
    fall: (f32, f32),
    tone: Option<&[f32; 4096]>,
    off: Option<&[f32; 3]>,
) -> [f32; 3] {
    rpd_user(rpd_before_user(rpd, scp_luts, bal, fugc, fall, tone), contrast, off)
}

/// The user's contrast and colour offsets, the last step of [`rpd_after`].
#[inline]
fn rpd_user(o: [f32; 3], contrast: f32, off: Option<&[f32; 3]>) -> [f32; 3] {
    std::array::from_fn(|c| {
        let mut o = o[c];
        // after the balance: a neutral has equal RPD in the three channels only once the scene balance is
        // in, so a slope about one fixed pivot leaves greys grey. Before it, lowering contrast tinted warm
        // and raising it cool (the balance shifts differ per channel by up to ~170 RPD).
        if contrast != 0.0 {
            o = (o - CONTRAST_PIVOT) * contrast / 1000.0 + CONTRAST_PIVOT;
            // with offsets to come it is not cut off yet, as in the DLL ([`rpd_user_i32`])
            if off.is_none_or(|a| *a == [0.0; 3]) {
                o = o.clamp(0.0, 4095.0);
            }
        }
        if let Some(a) = off {
            o = (o + a[c]).clamp(0.0, 4095.0);
        }
        o
    })
}

/// `PIColorAdjustPlanar`'s integer contrast and colour/brightness offsets on 12-bit RPD codes: truncating
/// integer division toward zero, clamping after contrast only when all three offsets are 0, and clamping at
/// the end. Used for the bit-exact 8-bit CMM path; 16-bit output keeps float [`rpd_user`].
///
/// Exception: when contrast is non-zero and one or two channels have net offset 0 (brightness included),
/// the DLL's clipping loop (`0x10014910..0x10014937`) stops at the first in-range code and leaves values
/// above 4095 unclipped on those unmoved channels. We intentionally keep clean `0..=4095` clamping instead
/// of copying that bug (no real-picture colour reaches it).
#[inline]
pub fn rpd_user_i32(o: [i32; 3], adj: Option<&Adjust>) -> [u16; 3] {
    let Some(a) = adj else {
        return o.map(|v| v.clamp(0, 4095) as u16);
    };
    let off = [a.red + a.brightness, a.green + a.brightness, a.blue + a.brightness];
    let no_off = off == [0; 3];
    std::array::from_fn(|c| {
        let mut v = o[c];
        if a.contrast != 0 {
            v = (v - 1550) * (1000 + a.contrast / 2) / 1000 + 1550;
            if no_off {
                v = v.clamp(0, 4095);
            }
        }
        (v + off[c] * 4096 / 4000).clamp(0, 4095) as u16
    })
}

/// How a per-frame tone LUT on the neutral (12-bit RPD) is applied.
#[derive(Clone, Copy)]
pub enum ToneScale<'a> {
    /// To each pixel's mean of R, G, B (the CNA stage's own matrices -> LUT -> matrices).
    Point(&'a [f32; 4096]),
    /// Through PSI 3's Citras stage: to a blurred, edge-aware neutral ([`crate::citras`]).
    Citras(&'a [f32; 4096]),
    /// Through PSI 3's AST stage: to each pixel's neutral, the colour scaled by the LUT's slope
    /// ([`crate::ast`]; Premium's choice for low-aggressiveness frames).
    Ast(&'a [f32; 4096]),
    /// Through PSI 3's PFD stage: to an edge-preserving pedestal of the neutral, the texture kept
    /// ([`crate::pfd`]; Premium's choice for high-aggressiveness frames).
    Pfd(&'a [f32; 4096]),
}

/// PFD on the RPD field (interleaved rows): the OEM op works on 12-bit integers, so the channels and
/// the LUT are rounded.
fn pfd_tone(rpd: &mut [Vec<f32>], w: usize, t: &[f32; 4096]) {
    let h = rpd.len();
    if w == 0 || h == 0 {
        return;
    }
    let lut: [i16; 4096] = std::array::from_fn(|i| (t[i] + 0.5).floor().clamp(0.0, 4095.0) as i16);
    let mut px: Vec<i32> = rpd.par_iter().flat_map_iter(|row| row.iter().map(|&v| (v + 0.5).clamp(0.0, 4095.0) as i32)).collect();
    crate::pfd::Pfd::default().apply(&mut px, w, h, &lut);
    rpd.par_iter_mut().zip(px.par_chunks(3 * w)).for_each(|(row, p)| {
        for (v, &o) in row.iter_mut().zip(p) {
            *v = o as f32;
        }
    });
}

/// AST on the RPD field: the OEM op works on 12-bit integers, so the channels and the LUT are rounded.
fn ast_tone(rpd: &mut [Vec<f32>], t: &[f32; 4096]) {
    let lut: [i16; 4096] = std::array::from_fn(|i| (t[i] + 0.5).floor().clamp(0.0, 4095.0) as i16);
    let g = crate::ast::Ast::default().gains(&lut);
    rpd.par_iter_mut().for_each(|row| {
        for px in row.chunks_exact_mut(3) {
            let o = crate::ast::Ast::apply(std::array::from_fn(|c| (px[c] + 0.5) as i32), &lut, &g);
            for (v, o) in px.iter_mut().zip(o) {
                *v = (o as f32).clamp(0.0, 4095.0);
            }
        }
    });
}

/// Citras on the RPD field (interleaved rows): the OEM works on 12-bit integers, so the neutral and the
/// LUT are rounded; the change it returns is added to the unrounded channels.
fn citras_tone(rpd: &mut [Vec<f32>], w: usize, t: &[f32; 4096]) {
    let h = rpd.len();
    if w == 0 || h == 0 {
        return;
    }
    let n: Vec<i16> = rpd
        .par_iter()
        .flat_map_iter(|row| row.chunks_exact(3).map(|p| ((p.iter().map(|&v| (v + 0.5) as i32).sum::<i32>() + 1) / 3) as i16))
        .collect();
    let lut: [i16; 4096] = std::array::from_fn(|i| (t[i] + 0.5).floor().clamp(0.0, 4095.0) as i16);
    let d = crate::citras::Citras::default().delta(&n, w, h, &lut);
    rpd.par_iter_mut().enumerate().for_each(|(y, row)| {
        for (x, px) in row.chunks_exact_mut(3).enumerate() {
            let dv = d[y * w + x] as f32;
            px.iter_mut().for_each(|v| *v = (*v + dv).clamp(0.0, 4095.0));
        }
    });
}

/// 0..1 -> 0..65535, rounded half up and clamped.
#[inline]
pub(crate) fn to_u16(v: f32) -> u16 {
    (v * 65535.0 + 0.5).clamp(0.0, 65535.0) as u16
}

/// The OEM colour-negative render (`render_oem` / `pakon_render_oem`): raw
/// (H, W, 3) → 16-bit sRGB (H, W, 3). `grey` averages the three RPD channels
/// before the table; the caller converts to one channel (`to_grey`) unless a
/// B&W tone keeps it in colour.
pub fn render_oem(
    rgb: ArrayView3<u16>,
    m: &Matrix,
    lut: &[f32],
    table: &Table,
    bal: Option<&Balance>,
    adj: Option<&Adjust>,
    grey: bool,
) -> Array3<u16> {
    render_stages(rgb, m, lut, table, &Stages { bal, ..Default::default() }, adj, grey)
}

/// What Ansel does to the RPD picture before the profile's table, in the order it does it. None: left out.
#[derive(Clone, Copy, Default)]
pub struct Stages<'a> {
    /// Noise reduction, on the picture in whole numbers.
    pub nra: Option<&'a crate::nra::Nra>,
    /// The roll's per-channel 12-bit SCP LUTs.
    pub scp_luts: Option<&'a [[u16; 4096]; 3]>,
    pub bal: Option<&'a Balance>,
    /// The frame's FUGC curves ([`crate::ansel::fugc`]).
    pub fugc: Option<&'a Curves>,
    pub falloff: Option<&'a Falloff>,
    pub tone: Option<ToneScale<'a>>,
}

impl Stages<'_> {
    /// An RPD picture in whole numbers (interleaved, `w` x `h`) through the stages: rows of `[R G B ...]`.
    pub fn apply(&self, mut rpd: Vec<u16>, w: usize, h: usize) -> Vec<Vec<f32>> {
        assert_eq!(rpd.len(), 3 * w * h);
        if let Some(n) = self.nra {
            n.apply(&mut rpd, w, h);
        }
        self.rows(w, h, |x, y| std::array::from_fn(|c| rpd[(y * w + x) * 3 + c] as f32), 0.0, None)
    }

    /// The stages after the noise reduction, before the user's contrast and offsets, on the RPD picture `base`.
    fn rows_before_user(&self, w: usize, h: usize, base: impl Fn(usize, usize) -> [f32; 3] + Sync) -> Vec<Vec<f32>> {
        let Stages { scp_luts, bal, fugc, tone, .. } = *self;
        let fall = self.falloff.map(|f| f.field(w, h));
        let fall = fall.as_ref();
        let point = match tone {
            Some(ToneScale::Point(t)) => Some(t),
            _ => None,
        };
        let row = |y: usize| -> Vec<f32> {
            let mut v = Vec::with_capacity(3 * w);
            for x in 0..w {
                let fall = fall.map_or((0.0, 4095.0), |f| (f.at(x, y), f.max));
                v.extend(rpd_before_user(base(x, y), scp_luts, bal, fugc, fall, point));
            }
            v
        };
        let mut rpd: Vec<Vec<f32>> = (0..h).into_par_iter().map(row).collect();
        match tone {
            Some(ToneScale::Citras(t)) => citras_tone(&mut rpd, w, t),
            Some(ToneScale::Ast(t)) => ast_tone(&mut rpd, t),
            Some(ToneScale::Pfd(t)) => pfd_tone(&mut rpd, w, t),
            None | Some(ToneScale::Point(_)) => {}
        }
        rpd
    }

    /// The stages after the noise reduction, then the user's contrast and offsets, on the RPD picture `base`.
    fn rows(&self, w: usize, h: usize, base: impl Fn(usize, usize) -> [f32; 3] + Sync, contrast: f32, off: Option<&[f32; 3]>) -> Vec<Vec<f32>> {
        let mut rpd = self.rows_before_user(w, h, base);
        if contrast != 0.0 || off.is_some() {
            rpd.par_iter_mut().for_each(|row| {
                for px in row.chunks_exact_mut(3) {
                    px.copy_from_slice(&rpd_user([px[0], px[1], px[2]], contrast, off));
                }
            });
        }
        rpd
    }
}

/// Shared skeleton for [`render_stages_with`] and [`render_stages_cmm`]: runs the fast row-by-row path
/// when no spatial pass (`nra`, unsharp, Citras/AST/PFD) is active, and the full-frame path otherwise.
/// `write_row` receives each output row, the row's 12-bit RPD slice, and `user_applied` (true only when
/// `sharp != 0.0` forced [`rpd_user`] to run before the unsharp mask).
fn render_stages_inner<T, I>(
    rgb: ArrayView3<u16>,
    m: &Matrix,
    lut: &[f32],
    stages: &Stages<'_>,
    adj: Option<&Adjust>,
    out_rows: I,
    write_row: impl Fn(T, &[f32], bool) + Sync,
) where
    T: Send,
    I: IndexedParallelIterator<Item = T>,
{
    let Stages { nra, scp_luts, bal, fugc, falloff, tone } = *stages;
    let (h, w, _) = rgb.dim();
    if h == 0 || w == 0 {
        return;
    }
    let fall = falloff.map(|f| f.field(w, h));
    let fall = fall.as_ref();
    let contrast = adj.map_or(0.0, |a| a.contrast_slope());
    let off = adj.map(|a| a.offsets());
    let sharp = adj.map_or(0.0, |a| a.sharp());
    let rgb = rgb.as_standard_layout();

    // Fast path: when no spatial pass (NRA, Citras/AST/PFD, unsharp) runs, every row is
    // independent. A per-thread scratch row (24 KB, L1-resident) keeps the density-LUT and
    // colour-map loops separate for register allocation and cache locality without allocating
    // a full-frame RPD buffer.
    if nra.is_none() && sharp == 0.0 && matches!(tone, None | Some(ToneScale::Point(_))) {
        let point_tone = match tone {
            Some(ToneScale::Point(t)) => Some(t),
            _ => None,
        };
        let src = rgb.as_slice().expect("standard layout");
        out_rows
            .zip(src.par_chunks_exact(3 * w))
            .enumerate()
            .for_each_init(
                || vec![0f32; 3 * w],
                |row_rpd, (y, (orow, srow))| {
                    for (x, (rpx, spx)) in row_rpd.chunks_exact_mut(3).zip(srow.chunks_exact(3)).enumerate() {
                        let base = rpd_base(spx, m, lut);
                        let fv = fall.map_or((0.0, 4095.0), |f| (f.at(x, y), f.max));
                        let p = rpd_before_user(base, scp_luts, bal, fugc, fv, point_tone);
                        rpx[0] = p[0];
                        rpx[1] = p[1];
                        rpx[2] = p[2];
                    }
                    write_row(orow, row_rpd, false);
                },
            );
        return;
    }

    // PSI 3's NRA runs on the RPD picture (12-bit integers) before everything else.
    let filtered = nra.map(|n| {
        let mut base = vec![0u16; h * w * 3];
        base.par_chunks_exact_mut(3 * w).enumerate().for_each(|(y, out)| {
            let row = rgb.index_axis(Axis(0), y);
            for x in 0..w {
                let o = rpd_base(row.index_axis(Axis(0), x).as_slice().unwrap(), m, lut);
                for c in 0..3 {
                    out[3 * x + c] = (o[c] + 0.5) as u16;
                }
            }
        });
        n.apply(&mut base, w, h);
        base
    });

    // RPD of every pixel (the unsharp mask needs the neighbours).
    let base = |x: usize, y: usize| match &filtered {
        Some(f) => std::array::from_fn(|c| f[(y * w + x) * 3 + c] as f32),
        None => rpd_base(rgb.slice(s![y, x, ..]).as_slice().unwrap(), m, lut),
    };
    let user_applied = sharp != 0.0;
    let rpd = if user_applied {
        stages.rows(w, h, base, contrast, off.as_ref())
    } else {
        stages.rows_before_user(w, h, base)
    };

    out_rows.enumerate().for_each(|(y, orow)| {
        let v = &rpd[y];
        let sharpened;
        let v: &[f32] = if user_applied {
            sharpened = unsharp_row(&rpd, y, sharp);
            &sharpened
        } else {
            v
        };
        write_row(orow, v, user_applied);
    });
}

/// Like [`render_oem`], with Ansel's other stages in RPD.
pub fn render_stages(
    rgb: ArrayView3<u16>,
    m: &Matrix,
    lut: &[f32],
    table: &Table,
    stages: &Stages<'_>,
    adj: Option<&Adjust>,
    grey: bool,
) -> Array3<u16> {
    render_stages_with(rgb, m, lut, stages, adj, grey, |p| table.lookup(p.map(|c| c / 4095.0f32)))
}

/// Like [`render_stages`], mapping each 12-bit RPD triple (`0.0..=4095.0`) to sRGB (`0.0..=1.0`) with `map`.
pub fn render_stages_with(
    rgb: ArrayView3<u16>,
    m: &Matrix,
    lut: &[f32],
    stages: &Stages<'_>,
    adj: Option<&Adjust>,
    grey: bool,
    map: impl Fn([f32; 3]) -> [f32; 3] + Sync,
) -> Array3<u16> {
    let (h, w, _) = rgb.dim();
    let mut out = Array3::<u16>::zeros((h, w, 3));
    if h == 0 || w == 0 {
        return out;
    }
    let contrast = adj.map_or(0.0, |a| a.contrast_slope());
    let off = adj.map(|a| a.offsets());
    let rows = out.as_slice_mut().expect("contiguous").par_chunks_exact_mut(3 * w);
    render_stages_inner(rgb, m, lut, stages, adj, rows, |orow, row_rpd, user_applied| {
        for (opx, rpx) in orow.chunks_exact_mut(3).zip(row_rpd.chunks_exact(3)) {
            let mut p = [rpx[0], rpx[1], rpx[2]];
            if !user_applied {
                p = rpd_user(p, contrast, off.as_ref());
            }
            if grey {
                let mean = (p[0] + p[1] + p[2]) / 3.0f32;
                p = [mean; 3];
            }
            let s = map(p);
            opx[0] = to_u16(s[0]);
            opx[1] = to_u16(s[1]);
            opx[2] = to_u16(s[2]);
        }
    });
    out
}

/// Like [`render_stages`], converting RPD to sRGB through Kodak's 31³ CMM (`cmm`): returns both the smooth
/// 16-bit sRGB image (for 16-bit TIFFs, via [`Cmm31::eval_f32`] and float sliders) and the 8-bit sRGB image
/// (via [`Cmm31::eval_u8`] and [`rpd_user_i32`]).
///
/// The 8-bit image matches `PakonIMAu.dll`'s `PIColorAdjustPlanar` bit for bit for neutral renders and for
/// brightness, contrast, and colour offsets (with `sharpness == 0` and `delta.is_none()`), except that we
/// intentionally do not reproduce the DLL's unclipped-overflow bug on extreme contrast combined with a zero
/// net offset on one or two channels (see [`rpd_user_i32`]). When saturation or a B&W tone profile is active,
/// pass `delta = Some((adjusted_table, base_table))`: its `adjusted - base` correction is added to the CMM
/// output so moving off 0 stays on Kodak's CMM without an engine jump (approximate against the DLL's chained
/// profile).
#[allow(clippy::too_many_arguments)]
pub fn render_stages_cmm(
    rgb: ArrayView3<u16>,
    m: &Matrix,
    lut: &[f32],
    cmm: &crate::cmm::Cmm31,
    delta: Option<(&Table, &Table)>,
    stages: &Stages<'_>,
    adj: Option<&Adjust>,
    grey: bool,
) -> (Array3<u16>, Array3<u8>) {
    let (h, w, _) = rgb.dim();
    let mut out16 = Array3::<u16>::zeros((h, w, 3));
    let mut out8 = Array3::<u8>::zeros((h, w, 3));
    if h == 0 || w == 0 {
        return (out16, out8);
    }
    let contrast = adj.map_or(0.0, |a| a.contrast_slope());
    let off = adj.map(|a| a.offsets());
    let rows = out16
        .as_slice_mut()
        .expect("contiguous")
        .par_chunks_exact_mut(3 * w)
        .zip(out8.as_slice_mut().expect("contiguous").par_chunks_exact_mut(3 * w));
    render_stages_inner(rgb, m, lut, stages, adj, rows, |(orow16, orow8), row_rpd, user_applied| {
        for ((opx16, opx8), rpx) in orow16.chunks_exact_mut(3).zip(orow8.chunks_exact_mut(3)).zip(row_rpd.chunks_exact(3)) {
            let raw = [rpx[0], rpx[1], rpx[2]];
            let mut p16 = if user_applied { raw } else { rpd_user(raw, contrast, off.as_ref()) };
            let mut p8 = if user_applied {
                raw.map(|v| (v + 0.5).clamp(0.0, 4095.0) as u16)
            } else {
                rpd_user_i32(raw.map(|v| (v + 0.5).clamp(0.0, 4095.0) as i32), adj)
            };
            if grey {
                let mean = (p16[0] + p16[1] + p16[2]) / 3.0f32;
                p16 = [mean; 3];
                let mean8 = ((p8[0] as u32 + p8[1] as u32 + p8[2] as u32 + 1) / 3) as u16;
                p8 = [mean8; 3];
            }
            let s16 = cmm.eval_f32(p16);
            let s8 = cmm.eval_u8(p8);
            match delta {
                None => {
                    for c in 0..3 {
                        opx16[c] = to_u16(s16[c]);
                        opx8[c] = s8[c];
                    }
                }
                Some((adj_t, base_t)) => {
                    let p01 = p16.map(|v| v / 4095.0f32);
                    let (a, b) = (adj_t.lookup(p01), base_t.lookup(p01));
                    for c in 0..3 {
                        let d = a[c] - b[c];
                        opx16[c] = to_u16((s16[c] + d).clamp(0.0, 1.0));
                        opx8[c] = (s8[c] as f32 + d * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
    });
    (out16, out8)
}

/// Row `y` of the RPD field with the unsharp mask (`_unsharp`: x + amount *
/// (x - blur), blur the separable [1/4, 1/2, 1/4] kernel (rows first), edges
/// repeated), clamped to 12 bits.
fn unsharp_row(rpd: &[Vec<f32>], y: usize, sharp: f32) -> Vec<f32> {
    let h = rpd.len();
    let w = rpd[0].len() / 3;
    let v = &rpd[y];
    let up = &rpd[y.saturating_sub(1)];
    let dn = &rpd[(y + 1).min(h - 1)];
    let rows: Vec<f32> = (0..3 * w).map(|k| 0.25f32 * up[k] + 0.5f32 * v[k] + 0.25f32 * dn[k]).collect();
    (0..w)
        .flat_map(|x| {
            let (xl, xr) = (x.saturating_sub(1), (x + 1).min(w - 1));
            let rows = &rows;
            (0..3).map(move |c| {
                let blur = 0.25f32 * rows[3 * xl + c] + 0.5f32 * rows[3 * x + c] + 0.25f32 * rows[3 * xr + c];
                let s = v[3 * x + c];
                (s + sharp * (s - blur)).clamp(0.0, 4095.0)
            })
        })
        .collect()
}

/// The 12-bit RPD field of a negative (H, W, 3) -> interleaved f32 rows
/// `[R G B R G B ...]`: SCP LUT, contrast, scene-balance shifts, offsets and
/// the unsharp mask, everything [`render_stages`] does before the colour
/// table.
pub fn rpd_field<S: ScpTable + ?Sized>(
    rgb: ArrayView3<u16>,
    m: &Matrix,
    lut: &[f32],
    scp_luts: Option<&S>,
    bal: Option<&Balance>,
    adj: Option<&Adjust>,
) -> Vec<Vec<f32>> {
    let (h, w, _) = rgb.dim();
    let contrast = adj.map_or(0.0, |a| a.contrast_slope());
    let off = adj.map(|a| a.offsets());
    let sharp = adj.map_or(0.0, |a| a.sharp());
    let rgb = rgb.as_standard_layout();
    let rpd_of = |y: usize| -> Vec<f32> {
        let row = rgb.index_axis(Axis(0), y);
        let mut v = Vec::with_capacity(3 * w);
        for x in 0..w {
            let p = row.index_axis(Axis(0), x);
            v.extend(rpd_adjusted(p.as_slice().unwrap(), m, lut, contrast, scp_luts, bal, 0.0, None, off.as_ref()));
        }
        v
    };
    let rpd: Vec<Vec<f32>> = (0..h).into_par_iter().map(rpd_of).collect();
    if sharp == 0.0 {
        return rpd;
    }
    (0..h).into_par_iter().map(|y| unsharp_row(&rpd, y, sharp)).collect()
}

/// Rec. 709 luma of an RGB triple, in its own units.
pub fn luma(r: f32, g: f32, b: f32) -> f32 {
    r * 0.2126f32 + g * 0.7152f32 + b * 0.0722f32
}

/// (H, W, 3) 16-bit sRGB → (H, W) 16-bit grey, Rec. 709 luma.
pub fn to_grey(rgb: ArrayView3<u16>) -> Array2<u16> {
    let (h, w, _) = rgb.dim();
    let mut out = Array2::<u16>::zeros((h, w));
    Zip::from(&mut out).and(rgb.lanes(Axis(2))).par_for_each(|o, p| {
        let y = luma(p[0] as f32, p[1] as f32, p[2] as f32);
        *o = (y + 0.5).clamp(0.0, 65535.0) as u16;
    });
    out
}

#[cfg(test)]
mod tests {

    #[test]
    fn levels() {
        assert!(Adjust::default().levels().is_none());
        let f = Adjust { black: 10, white: 10, ..Default::default() }.levels().unwrap();
        for (v, want) in [(0.05, 0.0), (0.1, 0.0), (0.5, 0.5), (0.9, 1.0), (0.95, 1.0)] {
            assert!((f(v) - want).abs() < 1e-5, "{v} -> {}", f(v));
        }
        let f = Adjust { black: -10, white: -10, ..Default::default() }.levels().unwrap();
        assert!((f(0.0) - 0.1).abs() < 1e-6 && (f(1.0) - 0.9).abs() < 1e-6);
        assert_eq!(Adjust { black: 5, ..Default::default() }.without_levels(), None);
    }

    use super::*;

    #[test]
    fn lens_falloff_offsets() {
        // falloff-srcType-SUC-NEGATIVE_35-NO.dpi on a 3000 x 2000 picture: f = 3440, 1803 radii.
        let f = Falloff { scale: 1250.0, max: 4095.0, stops: 0.70, levels: [-0.5, 7.0] }.field(3000, 2000);
        assert_eq!(f.by_radius.len(), 1803 + 1);
        assert_eq!(f.at(1500, 1000), 0.0);
        assert_eq!(f.at(0, 0), 131.0);
        assert_eq!(f.at(0, 1000), 94.0);
        assert_eq!(f.at(1500, 0), 44.0);
        assert_eq!(f.at(2999, 1999), f.at(1, 1));
        // the tone analysis takes the next pixel's out
        assert_eq!(f.analysis_at(1500, 0), f.at(1500 + 1001, 1000));
        assert_eq!(f.analysis_at(0, 0), 131.0);
    }

    #[test]
    fn falloff_is_for_ordinary_exposures() {
        let f = Falloff { scale: 1250.0, max: 4095.0, stops: 0.70, levels: [-0.5, 7.0] };
        for (level, runs) in [(-1.0, false), (-0.5, true), (0.0, true), (7.0, true), (7.5, false)] {
            assert_eq!(f.runs_at(level), runs, "{level}");
        }
    }

    /// A matrix whose output is the constant `base + 100 * c` per channel, whatever the pixel.
    fn flat_matrix(base: f32) -> Matrix {
        let mut m: Matrix = [[0.0; 10]; 3];
        for c in 0..3 {
            m[c][9] = base + 100.0 * c as f32;
        }
        m
    }

    /// `TLB.dll` keeps the curve in u16: whole numbers, cut, not rounded.
    #[test]
    fn density_lut_is_cut_to_whole_numbers() {
        let lut = c41_lut();
        assert_eq!((lut.len(), lut[0], lut[16383]), (16384, 16383.0, 0.0));
        // Kodak's _ClientColNegLut.txt: 14750.3770, 13696.7720, 13080.4526, 12643.1670, 11589.5621
        assert_eq!([lut[1], lut[2], lut[3], lut[4], lut[8]], [14750.0, 13696.0, 13080.0, 12643.0, 11589.0]);
        assert!(lut.iter().all(|v| v.fract() == 0.0));
        assert!(lut[1..].windows(2).all(|w| w[0] >= w[1]));
    }

    /// A grey the scene balance has put at the pivot stays there under any contrast, whatever each
    /// channel's RPD was before the balance (contrast used to run first and tinted such a grey). A grey
    /// off the pivot stays grey and moves by the slope, so the test cannot pass with contrast a no-op.
    #[test]
    fn contrast_leaves_a_balanced_neutral_alone() {
        let lut = c41_lut();
        let bal = Balance { gain: [1.0; 3], offset: [550.0, 450.0, 350.0] };
        for slider in [-1000, -500, 500, 1000] {
            let slope = Adjust { contrast: slider, ..Default::default() }.contrast_slope();
            assert!((500.0..=1500.0).contains(&slope) && slope != 1000.0, "slider {slider}: slope {slope}");
            // balanced neutral exactly at the pivot
            let o = rpd_adjusted(&[8000; 3], &flat_matrix(1000.0), &lut, slope, None::<&[[f32; 4096]; 3]>, Some(&bal), 0.0, None, None);
            for c in 0..3 {
                assert!((o[c] - CONTRAST_PIVOT).abs() < 1e-3, "slider {slider} channel {c}: {}", o[c]);
            }
            // balanced neutral 200 above the pivot: equal in all channels, scaled about the pivot
            let o = rpd_adjusted(&[8000; 3], &flat_matrix(1200.0), &lut, slope, None::<&[[f32; 4096]; 3]>, Some(&bal), 0.0, None, None);
            let want = CONTRAST_PIVOT + 200.0 * slope / 1000.0;
            for c in 0..3 {
                assert!((o[c] - want).abs() < 1e-2, "slider {slider} channel {c}: {} want {want}", o[c]);
                assert!((o[c] - o[0]).abs() < 1e-3, "slider {slider}: channels differ {o:?}");
            }
        }
    }

    #[test]
    fn rpd_user_i32_matches_dll_integer_rules() {
        // Brightness +25/-25: 25 * 4096 / 4000 = 25 (truncates toward 0, not 26).
        let b25 = Adjust { brightness: 25, ..Default::default() };
        let bm25 = Adjust { brightness: -25, ..Default::default() };
        assert_eq!(rpd_user_i32([1000, 1550, 2000], Some(&b25)), [1025, 1575, 2025]);
        assert_eq!(rpd_user_i32([1000, 1550, 2000], Some(&bm25)), [975, 1525, 1975]);
        // Contrast +25: 1000 + 25 / 2 = 1012 (not 1012.5).
        let c25 = Adjust { contrast: 25, ..Default::default() };
        assert_eq!(rpd_user_i32([550, 1550, 2550], Some(&c25)), [538, 1550, 2562]);
        // Contrast with non-zero offset does NOT clamp before adding the offset.
        let c_and_b = Adjust { contrast: 1000, brightness: -200, ..Default::default() };
        // (3600 - 1550) * 1500 / 1000 + 1550 = 4625 (unclamped), then + (-200 * 4096 / 4000 = -204) = 4421 -> 4095;
        // (3300 - 1550) * 1500 / 1000 + 1550 = 4175 (unclamped), then - 204 = 3971 (if clamped first: 4095 - 204 = 3891).
        assert_eq!(rpd_user_i32([3300, 1550, 100], Some(&c_and_b))[0], 3971);
    }

    #[test]
    fn render_stages_cmm_fast_and_slow_paths_match_cmm_and_falloff() {
        // Identity RPD path: RAW_BLACK + 4*(v + 1) -> RPD v.
        let mut m: Matrix = [[0.0; 10]; 3];
        for c in 0..3 {
            m[c][c] = 1.0;
        }
        let lut: Vec<f32> = (0..16384).map(|i| i as f32 - 1.0).collect();
        let cmm = crate::cmm::psi3();
        let (h, w) = (8usize, 12usize);
        let rpd_vals = Array3::from_shape_fn((h, w, 3), |(y, x, c)| match c {
            0 => (400 + x * 120 + y * 50) as u16,
            1 => (800 + x * 100 + y * 60) as u16,
            _ => (1200 + x * 110 + y * 70) as u16,
        });
        let raw = rpd_vals.mapv(|v| RAW_BLACK as u16 + 4 * (v + 1));

        // 1. Fast path with brightness + contrast sliders: out8 matches eval_u8(rpd_user_i32) bit for bit,
        // and out16 matches eval_f32 and stays close to out8.
        let adj = Adjust { brightness: 25, contrast: 25, ..Default::default() };
        let (out16, out8) = render_stages_cmm(raw.view(), &m, &lut, cmm, None, &Stages::default(), Some(&adj), false);
        let slope = adj.contrast_slope();
        let off = adj.offsets();
        for y in 0..h {
            for x in 0..w {
                let p = [rpd_vals[(y, x, 0)], rpd_vals[(y, x, 1)], rpd_vals[(y, x, 2)]];
                let want8 = cmm.eval_u8(rpd_user_i32(p.map(i32::from), Some(&adj)));
                let want16 = cmm.eval_f32(rpd_user(p.map(f32::from), slope, Some(&off))).map(to_u16);
                for c in 0..3 {
                    assert_eq!(out8[(y, x, c)], want8[c], "fast out8 ({y},{x},{c})");
                    assert_eq!(out16[(y, x, c)], want16[c], "fast out16 ({y},{x},{c})");
                    let d = (out16[(y, x, c)] as f32 / 257.0 - out8[(y, x, c)] as f32).abs();
                    assert!(d <= 2.5, "fast 16 vs 8 drift ({y},{x},{c}): {d}");
                }
            }
        }

        // 2. Fast path applies lens falloff at corners.
        let fall = Falloff { scale: 1250.0, max: 4095.0, stops: 0.70, levels: [-0.5, 7.0] };
        let (f16, f8) = render_stages_cmm(raw.view(), &m, &lut, cmm, None, &Stages { falloff: Some(&fall), ..Default::default() }, None, false);
        let (n16, n8) = render_stages_cmm(raw.view(), &m, &lut, cmm, None, &Stages::default(), None, false);
        assert_ne!(f8[(0, 0, 1)], n8[(0, 0, 1)], "fast path dropped lens falloff on out8");
        assert_ne!(f16[(0, 0, 1)], n16[(0, 0, 1)], "fast path dropped lens falloff on out16");

        // 3. Slow path (via identity AST tone LUT): out8 and out16 match fast path bit for bit.
        let id_tone: [f32; 4096] = std::array::from_fn(|i| i as f32);
        let stages_slow = Stages { tone: Some(ToneScale::Ast(&id_tone)), ..Default::default() };
        let (s16, s8) = render_stages_cmm(raw.view(), &m, &lut, cmm, None, &stages_slow, Some(&adj), false);
        for y in 0..h {
            for x in 0..w {
                for c in 0..3 {
                    assert_eq!(s8[(y, x, c)], out8[(y, x, c)], "slow out8 ({y},{x},{c})");
                    assert_eq!(s16[(y, x, c)], out16[(y, x, c)], "slow out16 ({y},{x},{c})");
                }
            }
        }

        // A flat picture has nothing to sharpen, so the mask must not change it or add the sliders twice.
        let flat = Array3::from_shape_fn((6, 6, 3), |(_, _, c)| raw[(4, 6, c)]);
        let sharp = Adjust { sharpness: 67, ..adj };
        let (a16, _) = render_stages_cmm(flat.view(), &m, &lut, cmm, None, &Stages::default(), Some(&adj), false);
        let (b16, b8) = render_stages_cmm(flat.view(), &m, &lut, cmm, None, &Stages::default(), Some(&sharp), false);
        for c in 0..3 {
            assert!(a16[(3, 3, c)].abs_diff(b16[(3, 3, c)]) <= 2, "sharpened flat picture, 16-bit {c}");
            let p = rpd_user([0, 1, 2].map(|k| rpd_vals[(4, 6, k)] as f32), slope, Some(&off));
            assert_eq!(b8[(3, 3, c)], cmm.eval_u8(p.map(|v| (v + 0.5) as u16))[c], "sharpened flat picture, 8-bit {c}");
        }

        // Contrast that leaves the scale and an offset that brings it back: the 16-bit picture and the sharpened
        // one follow the 8-bit one.
        for (level, adj) in [
            (100u16, Adjust { contrast: 1000, brightness: 1000, ..Default::default() }),
            (150, Adjust { contrast: 1000, brightness: 1000, red: 500, green: 500, blue: 500, ..Default::default() }),
        ] {
            let dark = Array3::from_elem((4, 4, 3), RAW_BLACK as u16 + 4 * (level + 1));
            let render = |a: &Adjust| render_stages_cmm(dark.view(), &m, &lut, cmm, None, &Stages::default(), Some(a), false);
            let (a16, a8) = render(&adj);
            let (_, b8) = render(&Adjust { sharpness: 1, ..adj.clone() });
            for c in 0..3 {
                let v = a8[(1, 1, c)] as f32;
                assert!((a16[(1, 1, c)] as f32 / 257.0 - v).abs() <= 2.5, "{level}: 16-bit {} against {v}", a16[(1, 1, c)] as f32 / 257.0);
                assert!(a8[(1, 1, c)].abs_diff(b8[(1, 1, c)]) <= 1, "{level}: sharpened {} against {v}", b8[(1, 1, c)]);
            }
        }
    }
}
