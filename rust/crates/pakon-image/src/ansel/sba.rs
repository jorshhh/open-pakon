//! Kodak's scene and roll balance (Ansel SBA with FOS, the roll's "first order statistics"): the RPD
//! shift for each frame of a roll. It ports what `AnsSbaCapabilityImpl` runs in `PakonIMAu.dll`.
//!
//! 1. Fogged columns of the analysis picture are cut off ([`Fogged`], in the wrapper, `FUN_10218110`), and
//!    the rest is averaged onto a 24 x 36 grid of samples, in R, G, B and in the opponent space N
//!    (neutral), GM (green-magenta), ILL (illuminant) ([`Samples`], createAlgData, `FUN_1028ceb0`).
//! 2. Pass 1 marks its textured samples and takes its mean colour ([`Work`], `FUN_102aece0` mode 1).
//! 3. FOS finds the roll's grey axis from those samples of its first `maxFramesToFos` frames
//!    ([`fos`]); with the SCP stage on, the roll is then straightened along it ([`scp`]) and steps 1 to
//!    3 run again.
//! 4. Pass 2 (`Sba()`, `FUN_1028b8d0`) takes the frame's features (statistics by zone, percentiles),
//!    runs the pcode's density model on them ([`pcode`]), and estimates the frame's grey as a weighted
//!    mean of the samples about the axis at that density ([`Balance::grey`], `FUN_1028ae00`).
//! 5. Preference (`FUN_1028c780`) turns the grey into the shift that puts it at the print's aim.
//!
//! Left out: results nothing here reads (hue and flash classes, border colours), the camera metadata a
//! film scan has none of, and features the density model does not use.
//!
//! Colours in steps 2 to 4 are relative to the film's aim, `fpo`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ndarray::{s, Array3, ArrayView3};

use super::dpi::{first, num, read_dpi, Dpi};
use super::fos::{self, FarFrames, Fos};
use super::pcode::Pcode;
use super::scp::{self, ScpLuts, ScpParams};
use super::{div_round, ftol, hue, opponent, opponent_f64, opponent_to_rgb, sfs, RT2, RT6};

/// The sample grid.
pub const GRID_H: usize = 24;
pub const GRID_W: usize = 36;
pub const SAMPLES: usize = GRID_H * GRID_W;

/// Ansel sourceType for 35 mm colour neg and B&W (sba.map).
pub const SOURCE_NEGATIVE_35: i32 = 1;

// Channels of a sample.
const R: usize = 0;
const B: usize = 2;
const N: usize = 3;
const GM: usize = 4;
const ILL: usize = 5;

// -- parameter files ---------------------------------------------------------------

/// `oem/ansel/sba` under the repo.
pub fn sba_dir(repo: &Path) -> PathBuf {
    repo.join("oem").join("ansel").join("sba")
}

/// sba.map's selector rows: (path, scanner, sourceType, product, gen, key).
fn map_rows(dir: &Path) -> Result<Vec<[String; 6]>, String> {
    let p = dir.join("SbaDPI").join("sba.map");
    let d = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let text: String = d.iter().map(|&b| b as char).collect();
    let (mut rows, mut on) = (Vec::new(), false);
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with("mapping") {
            on = true;
            continue;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        if on && w.len() == 7 && !w[0].starts_with('_') {
            rows.push([w[0], w[1], w[2], w[3], w[4], w[6]].map(String::from));
        }
    }
    Ok(rows)
}

/// Each .dpi's own key -> its file name.
fn dpi_files(dir: &Path) -> Result<HashMap<String, String>, String> {
    let folder = dir.join("SbaDPI");
    let mut names: Vec<String> = std::fs::read_dir(&folder)
        .map_err(|e| format!("{}: {e}", folder.display()))?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".dpi"))
        .collect();
    names.sort();
    let mut out = HashMap::new();
    for n in names {
        if let Some(k) = read_dpi(&folder.join(&n))?.get("key").and_then(|k| k.first()) {
            out.insert(k.clone(), n);
        }
    }
    Ok(out)
}

/// The SBA parameter file sba.map picks for a film: the first row whose
/// sourceType, product code and generation match (`any` matches anything;
/// no DX code matches only `any`), on the default path and scanner.
pub fn dpi_for(dir: &Path, product: Option<i32>, generation: Option<i32>, source_type: i32) -> Result<String, String> {
    let ok = |sel: &str, val: Option<i32>| sel == "any" || val.is_some_and(|v| v >= 0 && sel == v.to_string());
    let files = dpi_files(dir)?;
    for [path, scanner, src, prod, gen, key] in map_rows(dir)? {
        if path == "any" && scanner == "any" && ok(&src, Some(source_type)) && ok(&prod, product) && ok(&gen, generation) {
            return Ok(files.get(&key).cloned().unwrap_or_else(|| "sba-CN-default.dpi".into()));
        }
    }
    Ok("sba-CN-default.dpi".into())
}

/// A film's balance parameters, from its .dpi (what the balance reads of it) or PSI 2.4's `kcdfs.su`
/// ([`super::kcdfs`]).
pub(super) struct Film {
    /// The film's aim, R, G, B.
    pub(super) fpo: [i32; 3],
    /// The print's aim on it, and how a denser or thinner grey than the aim moves with its density:
    /// per-thousand R, G, B shares under the aim and over it.
    pub(super) aim: [i16; 3],
    pub(super) under: [i16; 3],
    pub(super) over: [i16; 3],
    /// Print class, colour correction (per 1000), and the largest neutral corrections (none in PSI 2.4).
    pub(super) class: i16,
    pub(super) colour: i16,
    pub(super) limits: Option<[i16; 2]>,
    /// The neutral the balance aims for, on the N axis.
    pub(super) balance_point: i16,
    /// Film base values at or under this are not film base.
    pub(super) min_dmin: [i16; 3],
    /// Frames a FOS needs, and the most it takes.
    pub(super) min_frames: i16,
    pub(super) max_frames: i16,
    /// FOS: count the frames far from the film base's colour (`orderFpoUseExpandedSatLimit`).
    pub(super) far: Option<FarFrames>,
    /// Three weights the density model reads as features (per cent).
    pub(super) model: [i16; 3],
    /// What part of a frame to leave out as fogged (not in PSI 2.4).
    pub(super) fogged: Option<Fogged>,
}

impl Film {
    fn from_dpi(dpi: &Dpi) -> Result<Film, String> {
        // A key the file does not have is 0, as in the DLL's zeroed structure.
        let shorts = |key: &str| -> Result<[i16; 3], String> {
            let Some(v) = dpi.get(key) else { return Ok([0; 3]) };
            let mut out = [0; 3];
            for (o, x) in out.iter_mut().zip(v) {
                *o = x.parse::<f64>().map_err(|_| format!("{key}: not a number: {x:?}"))?.trunc() as i16;
            }
            Ok(out)
        };
        let short = |key: &str| shorts(key).map(|v| v[0]);
        let double = |key: &str| if dpi.contains_key(key) { num(dpi, key) } else { Ok(0.0) };
        first(dpi, "mindmin")?;
        let button = short("neutralbutton")? as f64;
        Ok(Film {
            fpo: shorts("fpo")?.map(i32::from),
            aim: shorts("fpa")?,
            under: shorts("neu")?,
            over: shorts("neo")?,
            class: short("pcls")?,
            colour: short("cmm")?,
            limits: Some([(button * double("neutralunderconstraint")?) as i16, (button * double("neutraloverconstraint")?) as i16]),
            balance_point: div_round(short("neutralbalancepoint")? as i32 * 173_205, 100_000) as i16,
            min_dmin: shorts("mindmin")?,
            min_frames: short("mff")?,
            max_frames: short("maxframestofos")?,
            far: if short("orderfpouseexpandedsatlimit")? != 0 {
                Some(FarFrames {
                    sat: [short("orderfpolowsatlimit")?, short("orderfpohighsatlimit")?],
                    weight: [short("orderfpominweight")?, short("orderfpomaxweight")?],
                })
            } else {
                None
            },
            model: [short("pcwf")?, short("ix_pcwf")?, short("nonflashadj")?],
            fogged: Some(Fogged {
                red: short("fpo")? as i32 + short("fog")? as i32 + 100,
                most: short("splicepct")? as f64 * 0.01,
            }),
        })
    }
}

/// Columns of the analysis picture that are fogged or light-struck, or a splice: red over a level in
/// more than 9 of 10 rows. The balance leaves out as many columns as there are. On the app's 250 x 375
/// portrait picture a fogged film end runs across rows, not columns, so this does not fire on film ends
/// (matching TLX's portrait buffer).
#[derive(Clone, Copy)]
pub(super) struct Fogged {
    /// The level (RPD).
    red: i32,
    /// With more than this share of the width fogged (`splicePct`), the frame is taken whole.
    most: f64,
}

impl Fogged {
    /// `img` without its fogged columns (`FUN_102136c0` counts them): they are taken to lie together at
    /// the end nearer to the first, so that end loses their number, wherever they are.
    fn cut<'a>(&self, img: ArrayView3<'a, i16>) -> ArrayView3<'a, i16> {
        let (rows, cols, _) = img.dim();
        let least = ftol(rows as f64 * 0.9 + 0.5);
        let fogged = |x: &usize| img.slice(s![.., *x, 0]).iter().filter(|&&v| v as i32 > self.red).count() as i32 >= least;
        let Some(first) = (0..cols).find(fogged) else { return img };
        let count = (first..cols).filter(fogged).count();
        if count as f64 / cols as f64 > self.most || cols - count < GRID_W {
            return img;
        }
        if cols as f64 * 0.5 < first as f64 {
            img.slice_move(s![.., ..cols - count, ..])
        } else {
            img.slice_move(s![.., count.., ..])
        }
    }
}

// -- samples ----------------------------------------------------------------------

/// A frame on the sample grid (createAlgData).
pub(super) struct Samples {
    /// R, G, B, N, GM, ILL, row by row.
    pub(super) planes: [[i16; SAMPLES]; 6],
    /// Per channel the lowest sample above the film's `minDmin`.
    pub(super) min: [i16; 3],
}

/// Where the sample grid's cells lie on a picture, in (rows, columns).
pub(super) struct Cells {
    pub(super) origin: [usize; 2],
    pub(super) pitch: [usize; 2],
    pub(super) size: [usize; 2],
}

impl Cells {
    /// PSI 3's: it takes each cell's height from the picture's width and its width from the height. In a
    /// picture too short for that (a cut-off frame, a wide camera photo) the last cells would lie past its
    /// end, where the DLL has nothing to read; ours are made lower until they fit.
    fn psi3(rows: usize, cols: usize) -> Cells {
        let pitch = [rows / GRID_H, cols / GRID_W];
        let origin = [(rows - pitch[0] * GRID_H) / 2, (cols - pitch[1] * GRID_W) / 2];
        let mut size = [pitch[1], pitch[0]];
        if rows >= GRID_H && cols >= GRID_W {
            // the rows the last cell runs on into, where it is wider than what is left of its own
            let on = (origin[1] + (GRID_W - 1) * pitch[1] + size[1] - 1) / cols;
            size[0] = size[0].min((rows - origin[0] - (GRID_H - 1) * pitch[0]).saturating_sub(on));
        }
        Cells { origin, pitch, size }
    }
}

impl Samples {
    /// `img`: (rows, cols, 3) 12-bit RPD.
    fn new(img: ArrayView3<i16>, cells: &Cells, min_dmin: [i16; 3]) -> Result<Samples, String> {
        let (rows, cols, bands) = img.dim();
        let ([y0, x0], [down, across]) = (cells.origin, cells.size);
        // The last pixel of the last cell. In a narrow picture PSI 3's cells are wider than their pitch;
        // the DLL then reads on into the next row.
        let last = |k: usize, n: usize| cells.origin[k] + (n - 1) * cells.pitch[k] + cells.size[k] - 1;
        if bands != 3 || down == 0 || across == 0 || last(0, GRID_H) * cols + last(1, GRID_W) >= rows * cols {
            return Err(format!("balance picture {cols}x{rows} out of range"));
        }
        let mut s = Samples { planes: [[0; SAMPLES]; 6], min: [32000; 3] };
        for i in 0..SAMPLES {
            let (y, x) = (y0 + i / GRID_W * cells.pitch[0], x0 + i % GRID_W * cells.pitch[1]);
            let mut sum = [0i32; 3];
            for yy in y..y + down {
                for xx in x..x + across {
                    for (c, s) in sum.iter_mut().enumerate() {
                        *s += img[(yy + xx / cols, xx % cols, c)] as u16 as i32;
                    }
                }
            }
            let rgb = sum.map(|v| v / (down * across) as i32);
            if rgb.iter().any(|&v| v > 32000) {
                return Err(format!("balance picture with a sample of {rgb:?}")); // as the DLL
            }
            let rgb = rgb.map(|v| v.min(4095));
            for c in 0..3 {
                s.planes[c][i] = rgb[c] as i16;
                if rgb[c] > min_dmin[c] as i32 {
                    s.min[c] = s.min[c].min(rgb[c] as i16);
                }
            }
            for (c, v) in opponent(rgb[0], rgb[1], rgb[2]).into_iter().enumerate() {
                s.planes[3 + c][i] = v as i16;
            }
        }
        Ok(s)
    }

    /// Sample `i` relative to `aim`.
    #[inline]
    fn at(&self, i: usize, aim: &[i32; 6]) -> [i32; 6] {
        std::array::from_fn(|c| self.planes[c][i] as i32 - aim[c])
    }
}

/// The picture's format as the software tells the balance, on which some of its statistics depend.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Format {
    /// PSI 3 says it does not know.
    Unknown,
    /// PSI 2.4 says 35 mm negative, format 4.
    Negative35,
}

impl Format {
    /// How much a sample counts by its place, 0 at the edge to 4 in the middle.
    fn place_weight(self, i: usize) -> i32 {
        let (y, x) = (i / GRID_W, i % GRID_W);
        let inside = |ys: std::ops::RangeInclusive<usize>, xs: std::ops::RangeInclusive<usize>| (ys.contains(&y) && xs.contains(&x)) as i32;
        inside(1..=22, 1..=34)
            + match self {
                // `DAT_105a9b90`
                Format::Unknown => inside(3..=20, 6..=29) + inside(5..=18, 10..=25) + inside(8..=15, 13..=22),
                // PSI 2.4's `DAT_102870d4`: more at the bottom
                Format::Negative35 => inside(5..=21, 6..=29) + inside(8..=14, 11..=24) + inside(15..=18, 8..=27) + inside(10..=15, 14..=21),
            }
    }

    /// The zones a sample is in ([`zones`]); PSI 2.4 numbers them from the opposite corner.
    fn zones(self, i: usize) -> u32 {
        zones(if self == Format::Unknown { i } else { SAMPLES - 1 - i })
    }
}

/// The zones a sample is in, bit k for zone k (`DAT_1069f320`): 0 the whole picture, 1-4 the quadrants
/// outside 5, the middle; 6-9 four bands from the bottom up, 10-13 four from right to left.
fn zones(i: usize) -> u32 {
    let (y, x) = (i / GRID_W, i % GRID_W);
    let inner = if (6..18).contains(&y) && (9..27).contains(&x) {
        5
    } else {
        1 + 2 * (y < 12) as u32 + (x < 18) as u32
    };
    1 | 1 << inner | 1 << (9 - y / 6) | 1 << (13 - x / 9)
}

/// Samples in each zone.
const ZONE_SIZE: [i32; 14] = [864, 162, 162, 162, 162, 216, 216, 216, 216, 216, 216, 216, 216, 216];

// -- statistics ---------------------------------------------------------------------

/// Statistics over one zone, per channel.
#[derive(Clone, Copy)]
struct Stats {
    min: [i32; 6],
    max: [i32; 6],
    sum: [i32; 6],
    /// The sum of squares over 32.
    squares: [i32; 6],
}

impl Stats {
    const EMPTY: Stats = Stats { min: [10000; 6], max: [-10000; 6], sum: [0; 6], squares: [0; 6] };

    /// Count `v` in the channels of `mask`.
    fn add(&mut self, v: &[i32; 6], mask: u16) {
        for c in (0..6).filter(|c| mask >> c & 1 != 0) {
            self.min[c] = self.min[c].min(v[c]);
            self.max[c] = self.max[c].max(v[c]);
            self.sum[c] += v[c];
        }
    }

    /// The statistics as features: mean, minimum, maximum, sum, squares.
    fn write(&self, count: i32, features: &mut [i32]) {
        for c in 0..6 {
            features[c] = self.sum[c] / count;
            features[6 + c] = self.min[c];
            features[12 + c] = self.max[c];
            features[18 + c] = self.sum[c];
            features[24 + c] = self.squares[c];
        }
    }
}

/// A histogram of one channel.
struct Histogram {
    bins: Vec<i32>,
    offset: i32,
    step: i32,
    count: i32,
}

impl Histogram {
    fn new(bins: usize, offset: i32, step: i32) -> Histogram {
        Histogram { bins: vec![0; bins], offset, step, count: 0 }
    }

    /// The density histograms' bins.
    fn neutral() -> Histogram {
        Histogram::new(400, 1300, 25)
    }

    fn add(&mut self, v: i32) {
        let i = ((v + self.offset) / self.step).clamp(0, self.bins.len() as i32 - 1);
        self.bins[i as usize] += 1;
        self.count += 1;
    }

    /// The bin in which the count reaches `pct` per cent.
    fn percentile(&self, pct: i32) -> i32 {
        let want = (self.count * pct + 50) / 100;
        let (mut bin, mut sum) = (0, 0);
        while sum < want && bin < self.bins.len() {
            sum += self.bins[bin];
            bin += 1;
        }
        (bin as i32 - 1) * self.step - self.offset
    }

    /// The mean of the bins with more than one sample.
    fn occupied(&self) -> Result<i32, String> {
        let used: Vec<i32> = (0..self.bins.len() as i32).filter(|&i| self.bins[i as usize] > 1).collect();
        if used.is_empty() {
            return Err("balance: no histogram bin with two samples".into());
        }
        let mean = div_round(used.iter().sum::<i32>() * 1000, used.len() as i32);
        Ok(div_round(mean * self.step, 1000) - self.offset)
    }

    /// The fullest bin, the first of equals.
    fn mode(&self) -> i32 {
        let most = self.bins.iter().copied().max().unwrap_or(0);
        self.bins.iter().position(|&b| b == most).unwrap_or(0) as i32 * self.step - self.offset
    }
}

// The features by number: 34 per zone 0..=13, then the same for the textured samples and three weighted
// variants, then the counts, percentiles and settings below.
const ZONE_FEATURES: usize = 34;
const TEXTURED: usize = 14 * ZONE_FEATURES;
const MIDDLE_WEIGHTED_SUM: usize = 17 * ZONE_FEATURES + 18 + N;
const COUNTS: usize = 612;
const PERCENTILES: usize = 616;
const OCCUPIED: usize = 691;
const MODES: usize = 710;
const DENSITY_MEAN: usize = 719;
const SETTINGS: usize = 720;
const FEATURES: usize = 733;

/// The features `Balance` fills in; the rest of the DLL's are results of settings it does not have (0) or
/// not ported.
fn has_feature(i: usize) -> bool {
    match i {
        MIDDLE_WEIGHTED_SUM | COUNTS..FEATURES => true,
        _ => i < TEXTURED + 30,
    }
}

/// What the statistics leave for later: per frame, kept from pass 1 to pass 2.
pub(super) struct Work {
    /// The frame's film base (R, G, B) as pass 1 had it.
    pub(super) dmin: [i16; 3],
    /// Samples in textured surroundings.
    pub(super) textured: Vec<bool>,
    features: Vec<i32>,
}

impl Work {
    /// The frame's mean GM and ILL.
    pub(super) fn mean(&self) -> [i32; 2] {
        [self.features[GM], self.features[ILL]]
    }

    /// The mean GM and ILL of its textured samples, if there are more than `least`.
    pub(super) fn textured_mean(&self, least: i32) -> Option<[i32; 2]> {
        (self.features[COUNTS] > least).then(|| [self.features[TEXTURED + GM], self.features[TEXTURED + ILL]])
    }
}

/// The statistics pass 1 takes where FOS follows (`DAT_1069d0f0`): N, GM and ILL of the whole picture,
/// and all of the textured samples.
const PASS1_STATS: [u16; 22] = [0x38, 0, 0, 0, 0, 0, 0, 0x3F, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

impl Frame {
    fn new(samples: Samples, dmin: [i16; 3]) -> Frame {
        Frame { samples, work: Work { dmin, textured: vec![false; SAMPLES], features: vec![0; FEATURES] }, dmin, exposure: 0.0 }
    }
}

/// One frame going through the balance.
pub struct Frame {
    pub(super) samples: Samples,
    pub(super) work: Work,
    /// The frame's film base, lowered to the roll's in pass 2.
    dmin: [i16; 3],
    /// How far the frame's density is over the film's aim, once balanced: see [`FrameBalance::exposure`].
    exposure: f32,
}

/// The pcode program with the features the port fills in.
pub(super) fn decode(file: &[u8]) -> Result<Pcode, String> {
    Pcode::decode(file, has_feature)
}

// -- the balance --------------------------------------------------------------------

/// One film's scene balance.
pub struct Balance {
    film: Film,
    /// The film's aim: R, G, B, N, GM, ILL.
    aim: [i32; 6],
    pcode: Pcode,
    weights: Vec<i8>,
    format: Format,
}

impl Balance {
    /// `dir`: `oem/ansel/sba`; `dpi`: a file name under its `SbaDPI`.
    pub fn new(dir: &Path, dpi: &str) -> Result<Balance, String> {
        let dpi = read_dpi(&dir.join("SbaDPI").join(dpi))?;
        let read = |folder: &str, key: &str| {
            let p = dir.join(folder).join(first(&dpi, key)?);
            std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))
        };
        let pcode = decode(&read("Pcode", "pcode")?)?;
        let weights = sfs::weights(&String::from_utf8_lossy(&read("Sfs", "sfsTable")?))?;
        Balance::of(Film::from_dpi(&dpi)?, pcode, weights, Format::Unknown)
    }

    pub(super) fn of(film: Film, pcode: Pcode, weights: Vec<i8>, format: Format) -> Result<Balance, String> {
        let range = pcode.param(0x22)?..=pcode.param(0x23)?;
        if !film.model[..2].iter().all(|&v| range.contains(&(v as i32))) {
            return Err(format!("pcwf / ix_pcwf {:?} outside {range:?}", film.model));
        }
        let [r, g, b] = film.fpo;
        let [n, gm, ill] = opponent(r, g, b);
        Ok(Balance { film, aim: [r, g, b, n, gm, ill], pcode, weights, format })
    }

    /// The frame's film base as the OEM wrapper sets it (`FUN_10218110`): the
    /// frame's own minimum, or with a scene dmin, per channel the lower of
    /// the two, a scene value at or below the .dpi's `minDmin` counting as
    /// none (0xfff).
    fn frame_dmin(&self, own: [i16; 3], scene: Option<[i64; 3]>) -> [i16; 3] {
        let Some(d) = scene else { return own };
        std::array::from_fn(|c| {
            let v = if d[c] <= self.film.min_dmin[c] as i64 { 0xFFF } else { d[c] };
            v.min(own[c] as i64) as i16
        })
    }

    /// A frame's samples, not yet analysed.
    fn frame(&self, img: ArrayView3<i16>, dmin: Option<[i64; 3]>) -> Result<Frame, String> {
        if img.dim().2 != 3 {
            return Err(format!("balance picture with {} channels", img.dim().2));
        }
        let img = self.film.fogged.map_or(img, |f| f.cut(img));
        let samples = Samples::new(img, &Cells::psi3(img.dim().0, img.dim().1), self.film.min_dmin)?;
        let dmin = self.frame_dmin(samples.min, dmin);
        Ok(Frame::new(samples, dmin))
    }

    /// Pass 1 for one frame. `img`: (rows, cols, 3) 12-bit RPD; `dmin` the film base (RPD).
    pub fn pass1(&self, img: ArrayView3<i16>, dmin: Option<[i64; 3]>) -> Result<Frame, String> {
        self.first(self.frame(img, dmin)?)
    }

    /// Pass 1 on cells and a film base the caller gives.
    pub(super) fn pass1_on(&self, img: ArrayView3<i16>, cells: &Cells, dmin: [i16; 3]) -> Result<Frame, String> {
        self.first(Frame::new(Samples::new(img, cells, self.film.min_dmin)?, dmin))
    }

    fn first(&self, mut f: Frame) -> Result<Frame, String> {
        self.find_texture(&mut f)?;
        self.statistics(&mut f, &PASS1_STATS, &vec![false; SAMPLES])?;
        Ok(f)
    }

    /// The roll's grey axis from its frames.
    pub fn fos(&self, frames: &[Frame]) -> Result<Fos, String> {
        let [r, g, b, n, gm, ill] = self.aim;
        fos::solve(frames, [r, g, b], [n, gm, ill], self.film.far.as_ref(), &self.pcode)
    }

    /// Pass 2 on the roll's FOS, then Preference: the frame's RPD shift (R, G, B). Once per frame.
    pub fn pass2(&self, f: &mut Frame, fos: &Fos) -> Result<[i16; 3], String> {
        f.dmin = std::array::from_fn(|c| f.dmin[c].min(fos.dmin[c]));
        self.balance(f, Some(fos))
    }

    /// The shift of a frame on its own, without a roll.
    fn alone(&self, f: &mut Frame) -> Result<[i16; 3], String> {
        self.find_texture(f)?;
        self.balance(f, None)
    }

    fn balance(&self, f: &mut Frame, fos: Option<&Fos>) -> Result<[i16; 3], String> {
        let warm = self.warm_light(f)?;
        let (known, format) = match self.format {
            Format::Unknown => (0, -1),
            Format::Negative35 => (1, 4),
        };
        self.statistics(f, &self.pcode.stats[known], &warm)?;
        let x = &mut f.work.features;
        let [pcwf, ix_pcwf, non_flash] = self.film.model.map(|v| v as i32 * 10);
        // The other -1 are what a scan cannot say: flash, subject distance, exposure.
        let settings =
            [pcwf, format, -1, -1, -1, 0, ix_pcwf, non_flash, self.pcode.param(0x27)?, self.pcode.param(0x28)?, 1 + known as i32, 0, 0];
        x[SETTINGS..].copy_from_slice(&settings);
        let density = self.pcode.density(x)?;
        // `FUN_102aece0`'s end (`0x102aebd0`): in half steps.
        f.exposure = 0.5 * div_round(density * 1190, 170_000) as f32;
        let [gm, ill] = self.grey(f, fos, density)?;
        let grey = [density, gm, ill];
        Ok(self.preference(std::array::from_fn(|c| (self.aim[N + c] + grey[c]) as i16)))
    }

    /// Mark the samples in textured surroundings: N varies by more than a limit over the 3 x 3 about them.
    fn find_texture(&self, f: &mut Frame) -> Result<(), String> {
        let least = self.pcode.param(0x13)? as i16 as i32;
        let n = &f.samples.planes[N];
        for i in (0..SAMPLES).filter(|&i| self.format.place_weight(i) != 0) {
            let around = [i - GRID_W, i, i + GRID_W].into_iter().flat_map(|c| &n[c - 1..=c + 1]);
            let (lo, hi) = around.fold((i16::MAX, i16::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
            f.work.textured[i] = hi as i32 - lo as i32 > least;
        }
        Ok(())
    }

    /// Untextured samples at least as dense as the frame's textured ones and of tungsten-lit hue and
    /// saturation; they count in the weighted density.
    fn warm_light(&self, f: &Frame) -> Result<Vec<bool>, String> {
        let p = |tag| self.pcode.param(tag);
        let chroma = p(0x36)?.pow(2) + 1..p(0x37)?.pow(2);
        let hues = p(0x38)? + 1..p(0x39)?;
        // Pass 1's mean N over the textured samples (0 for a frame on its own).
        let least = f.work.features[TEXTURED + N] + p(0x3A)?;
        Ok((0..SAMPLES)
            .map(|i| {
                let [r, g, b, n, gm, ill] = f.samples.at(i, &self.aim);
                self.format.place_weight(i) != 0 && !f.work.textured[i] && n >= least && hues.contains(&hue(r, g, b)) && chroma.contains(&(gm * gm + ill * ill))
            })
            .collect())
    }

    /// The frame's features (`FUN_102aece0`, written out by `FUN_102b7440`). `which` says what to take.
    fn statistics(&self, f: &mut Frame, which: &[u16; 22], warm: &[bool]) -> Result<(), String> {
        let mut zone = [Stats::EMPTY; 14];
        let zone_mask = |z: usize| if z % 2 == 0 { which[z / 2] & 0xFF } else { which[z / 2] >> 8 };
        let mut textured = Stats::EMPTY;
        let (mut count, mut count_middle) = (0, 0);
        // N by place weight: over the textured and warm samples, and over the textured (PSI 2.4: and warm)
        // in the middle.
        let (mut weight, mut weighted, mut weight_middle, mut weighted_middle) = (0, 0, 0, 0);
        let mut red = Histogram::new(500, 1000, 10);
        let mut red_in: [Histogram; 3] = std::array::from_fn(|_| Histogram::new(500, 1000, 10)); // zones 3, 4 and 5
        let mut blue = Histogram::new(500, 1320, 10);
        let (mut neutral, mut neutral_middle, mut neutral_textured) = (Histogram::neutral(), Histogram::neutral(), Histogram::neutral());

        let warm_extra = self.pcode.param(0x3B)?;
        for i in 0..SAMPLES {
            let v = f.samples.at(i, &self.aim);
            let n = v[N];
            let at = self.format.zones(i);
            for (z, s) in zone.iter_mut().enumerate() {
                if at >> z & 1 != 0 {
                    s.add(&v, zone_mask(z));
                    if z == 0 || z == 5 {
                        s.squares[N] += n * n >> 5;
                    }
                }
            }
            red.add(v[R]);
            blue.add(v[B]);
            for (_, h) in red_in.iter_mut().enumerate().filter(|&(z, _)| at >> (3 + z) & 1 != 0) {
                h.add(v[R]);
            }
            neutral.add(n);
            let middle = at >> 5 & 1 != 0;
            if middle {
                neutral_middle.add(n);
            }
            let w = self.format.place_weight(i);
            if f.work.textured[i] {
                count += 1;
                weight += w;
                weighted += n * w;
                neutral_textured.add(n);
                textured.add(&v, which[7]);
                textured.squares[N] += n * n >> 5;
                if middle {
                    count_middle += 1;
                    weight_middle += w;
                    weighted_middle += n * w;
                }
            } else if warm[i] {
                weight += w;
                weighted += (warm_extra + n) * w;
                if middle && self.format == Format::Negative35 {
                    count_middle += 1;
                    weight_middle += w;
                    weighted_middle += (warm_extra + n) * w;
                }
            }
        }

        let x = &mut f.work.features;
        for (z, s) in zone.iter().enumerate().filter(|&(z, _)| zone_mask(z) != 0) {
            s.write(ZONE_SIZE[z], &mut x[z * ZONE_FEATURES..]);
        }
        // Too few textured samples: the whole picture stands in for them.
        let few = count <= self.pcode.param(0x14)?;
        if few {
            zone[0].write(ZONE_SIZE[0], &mut x[TEXTURED..]);
        } else {
            textured.write(count, &mut x[TEXTURED..]);
        }
        x[COUNTS] = count;
        if which == &PASS1_STATS {
            return Ok(());
        }

        x[MIDDLE_WEIGHTED_SUM] = if few || count_middle == 0 { zone[5].sum[N] } else { weighted_middle };
        x[COUNTS + 1..COUNTS + 4].copy_from_slice(&[count_middle, weight, weight_middle]);
        x[DENSITY_MEAN] = if few { zone[0].sum[N] / ZONE_SIZE[0] } else { weighted / weight };

        let p = &mut x[PERCENTILES..OCCUPIED];
        const STEPS: [i32; 21] = [1, 10, 15, 20, 25, 30, 35, 40, 45, 5, 50, 55, 60, 65, 70, 75, 80, 85, 90, 95, 99];
        for (k, pct) in STEPS.into_iter().enumerate() {
            p[k] = neutral.percentile(pct);
        }
        for (k, pct) in [10, 50, 90, 95, 99].into_iter().enumerate() {
            p[21 + k] = neutral_textured.percentile(pct);
        }
        p[26] = neutral_middle.percentile(10);
        p[27] = neutral_middle.percentile(95);
        const RED_STEPS: [(usize, i32); 21] = [
            (28, 1), (29, 10), (35, 15), (36, 20), (37, 25), (38, 30), (39, 35), (40, 40), (41, 45), (42, 5), (43, 50),
            (44, 55), (45, 60), (46, 65), (47, 70), (48, 75), (49, 80), (50, 85), (51, 90), (52, 95), (58, 99),
        ];
        if which[12] & 1 != 0 {
            for (k, pct) in RED_STEPS {
                p[k] = red.percentile(pct);
            }
        }
        for (k, h) in red_in.iter().enumerate().filter(|&(k, _)| which[12] >> (3 + k) & 1 != 0) {
            p[32 + k] = h.percentile(10);
            p[55 + k] = h.percentile(95);
        }
        x[OCCUPIED + 7] = neutral.occupied()?;
        x[OCCUPIED + 12] = neutral_middle.occupied()?;
        x[OCCUPIED + 13] = red.occupied()?;
        if which[19] & 4 != 0 {
            x[OCCUPIED] = blue.occupied()?;
        }
        if which[19] & 0x1000 != 0 {
            x[OCCUPIED + 18] = red_in[2].occupied()?;
        }
        x[MODES] = neutral.mode();
        Ok(())
    }

    /// The frame's grey at `density`, GM and ILL (`FUN_1028ae00`): the roll's axis there, plus the mean
    /// distance from the axis of the samples near it (textured or dense ones, if enough), weighted
    /// towards grey. Thin frames go part of the way to the film base's colour.
    fn grey(&self, f: &Frame, fos: Option<&Fos>, density: i32) -> Result<[i32; 2], String> {
        let p = |tag| self.pcode.param(tag);
        let aim = [self.aim[GM], self.aim[ILL]];
        // The axis: slope (per 10000) and offset.
        let steep = p(0x26)?;
        let axis = match fos {
            None => [[0, 0]; 2],
            Some(f) if f.axis.iter().any(|a| a[0] as i32 > steep || (a[0] as i32) < -steep) => {
                std::array::from_fn(|c| [0, (f.centre[c] as i32 - aim[c]) as i16 as i32])
            }
            Some(f) => f.axis.map(|a| a.map(i32::from)),
        };
        let base = density + p(0x1A)?;
        let on_axis: [i32; 2] = if fos.is_some() { axis.map(|[slope, offset]| slope * base / 10000 + offset) } else { [0; 2] };

        let mean_n = f.work.features[N];
        let near_dense = p(0x18)?.pow(2);
        let least = p(0x16)?;
        let mut count = 0;
        let (mut near, mut all) = ([0i32; 2], [0i32; 2]);
        for i in 0..SAMPLES {
            let [_, _, _, n, gm, ill] = f.samples.at(i, &self.aim).map(|v| v as i16 as i32);
            let off: [i32; 2] = std::array::from_fn(|c| [gm, ill][c] - axis[c][0] * n / 10000 - axis[c][1]);
            let row = ((off[0] / 16) as i16 as i32 + (sfs::ROWS as i32 - 1) / 2).clamp(0, sfs::ROWS as i32 - 1);
            let col = ((off[1] / 16) as i16 as i32 + (sfs::COLS as i32 - 1) / 2).clamp(0, sfs::COLS as i32 - 1);
            let w = self.weights[row as usize * sfs::COLS + col as usize] as i32;
            let d2 = off[0] * off[0] + off[1] * off[1];
            if count < least {
                all = std::array::from_fn(|c| all[c] + w * off[c]);
            }
            if f.work.textured[i] && d2 < 4_000_000 || mean_n < n && d2 < near_dense {
                count += 1;
                near = std::array::from_fn(|c| near[c] + w * off[c]);
            }
        }
        let (sum, of) = if count < least { (all, SAMPLES as i32) } else { (near, count) };
        let grey: [i32; 2] = std::array::from_fn(|c| div_round(sum[c], of * 100) + on_axis[c]);
        let Some(fos) = fos else { return Ok(grey) };

        let thin = self.thinness(f, fos)?;
        let [_, gm, ill] = opponent(fos.dmin[0] as i32, fos.dmin[1] as i32, fos.dmin[2] as i32);
        let film = [gm - aim[0], ill - aim[1]];
        let share = p(0x1E)?; // of the frame's mean colour against the film base's
        let mean = f.work.mean();
        Ok(std::array::from_fn(|c| {
            div_round(((100 - share) * thin).wrapping_mul(film[c]), 100_000)
                + div_round((mean[c] * share).wrapping_mul(thin), 100_000)
                + div_round((1000 - thin).wrapping_mul(grey[c]), 1000)
        }))
    }

    /// How far the frame is unexposed, per 1000: from the number of samples hardly above the film base.
    fn thinness(&self, f: &Frame, fos: &Fos) -> Result<i32, String> {
        let [base, ..] = opponent(fos.dmin[0] as i32, fos.dmin[1] as i32, fos.dmin[2] as i32);
        let limit = self.pcode.param(0x20)? - self.aim[N] + base;
        let thin = f.samples.planes[N].iter().filter(|&&n| (n as i32 - self.aim[N]) < limit).count() as i32;
        // The share of the frame this starts at, and the share over which it runs to 1000.
        let pct = self.pcode.param(0x21)?;
        let start = div_round(pct * SAMPLES as i32, 100);
        let run = div_round((100 - pct) * SAMPLES as i32, 100).max(1);
        Ok(match start {
            0 => 1000,
            _ if thin <= start => 0,
            _ => div_round((thin - start) * 1000, run),
        })
    }

    /// `FUN_1028c780`: the RPD shift that prints `grey` (N, GM, ILL) as the film's aim.
    fn preference(&self, grey: [i16; 3]) -> [i16; 3] {
        let film = &self.film;
        let [n0, gm0, ill0] = opponent_f64(film.fpo.map(f64::from));
        let [n, gm, ill] = grey.map(f64::from);
        let class = film.class as f64;
        let over = class + n - n0;
        // How a grey `over` the aim moves along each axis, per unit.
        let milli = 0.001f32 as f64;
        let [r, g, b] = if over <= 0.0 { film.under } else { film.over }.map(f64::from);
        let mean = (g + r + b) * milli * 0.3333333333333333;
        let (dgm, dill) = ((g * milli - mean) * RT2, (b * milli - r * milli) * RT6);
        let [a_n, a_gm, a_ill] = opponent_f64(film.aim.map(f64::from));
        let colour = film.colour as f64 * milli;

        let over = ftol(over) as f64;
        let n = mean * over + a_n + n0;
        let gm = ftol(gm - gm0) as f64 * colour + over * dgm + a_gm + gm0;
        let ill = ftol(ill - ill0) as f64 * colour + over * dill + a_ill + ill0;
        let mut t = film.balance_point as f64 - (n - class);
        if let Some([lo, hi]) = film.limits.map(|l| l.map(f64::from)) {
            t = if t < lo { lo } else if t > hi { hi } else { t };
        }
        opponent_to_rgb([t, -gm, -ill]).map(|v| ftol(v) as i16)
    }
}

// -- rolls --------------------------------------------------------------------------

/// One frame's scene balance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameBalance {
    /// The RPD shift, R, G, B.
    pub shift: [i16; 3],
    /// The film base (RPD) of the last round of the balance: FUGC's ([`super::fugc`]).
    pub dmin: [i16; 3],
    /// Ansel's exposure level, in half steps: how much denser than the film's aim the frame is, before the
    /// SCP LUTs. The lens falloff is left out of frames far from normal by it.
    pub exposure: f32,
}

/// One roll's scene balance, frame by frame: the roll stage (FOS over
/// the first `maxFramesToFos` roll frames) runs once, then each frame's
/// shift costs one pass 1 + pass 2. With fewer than `mff` roll frames each
/// frame is balanced on its own (FOS off), as the OEM does.
pub struct RollBalance {
    balance: Balance,
    dmin: Option<[i64; 3]>,
    fos: Option<Fos>,
    scp: Option<ScpLuts>,
    /// The film base and FOS of the round before the SCP LUTs, when there are any.
    before: Option<(Option<[i64; 3]>, Fos)>,
    /// Put the shift together from both rounds ([`scp::combine`]).
    combine: bool,
}

impl RollBalance {
    /// `roll`: the roll's analysis images; `dmin` its film base (RPD). `scp`: run the SCP stage when the
    /// roll has a FOS (as the OEM: without FOS results it has no input). With `use_scp` off or without a FOS
    /// the shifts are only put together as after that stage; `None`: the balance alone.
    pub fn new(balance: Balance, roll: &[Array3<i16>], dmin: Option<[i64; 3]>, scp: Option<&ScpParams>) -> Result<RollBalance, String> {
        let combine = scp.is_some();
        if (roll.len() as i64) < (balance.film.min_frames as i64).max(1) {
            return Ok(RollBalance { balance, dmin, fos: None, scp: None, before: None, combine });
        }
        let roll = &roll[..roll.len().min(balance.film.max_frames.max(0) as usize)];
        let frames = roll.iter().map(|f| balance.pass1(f.view(), dmin)).collect::<Result<Vec<_>, _>>()?;
        let fos = balance.fos(&frames)?;
        let Some(p) = scp.filter(|p| p.use_scp) else {
            return Ok(RollBalance { balance, dmin, fos: Some(fos), scp: None, before: None, combine });
        };
        // "afterSCPLutSba", "afterSCPLutFos": again on the straightened roll.
        let luts = scp::build(fos.axis_words(), fos.dmin, p)?;
        // The second round's film base is the one the first found, not the one given: every capture of the DLL.
        let base = std::array::from_fn(|c| if p.modify_dmin { luts[c][fos.dmin[c].clamp(0, 4095) as usize] as i64 } else { fos.dmin[c] as i64 });
        let (before, dmin) = (Some((dmin, fos)), Some(base));
        let frames = roll.iter().map(|f| balance.pass1(scp::apply(f.view(), &luts).view(), dmin)).collect::<Result<Vec<_>, _>>()?;
        let fos = balance.fos(&frames)?;
        Ok(RollBalance { balance, dmin, fos: Some(fos), scp: Some(luts), before, combine })
    }

    /// The roll's SCP LUTs, when the stage ran.
    pub fn scp(&self) -> Option<&ScpLuts> {
        self.scp.as_ref()
    }

    /// The frame's RPD shift (R, G, B) for its analysis image (before the SCP LUTs).
    pub fn shift(&self, frame: ArrayView3<i16>) -> Result<[i16; 3], String> {
        Ok(self.frame(frame)?.shift)
    }

    /// The frame's whole balance for its analysis image (before the SCP LUTs).
    pub fn frame(&self, frame: ArrayView3<i16>) -> Result<FrameBalance, String> {
        let mapped = self.scp.as_ref().map(|l| scp::apply(frame, l));
        let second = self.round(mapped.as_ref().map_or_else(|| frame.view(), |m| m.view()), self.dmin, self.fos.as_ref())?;
        Ok(match (&self.before, &self.scp) {
            _ if !self.combine => second,
            (Some((dmin, fos)), Some(luts)) => {
                let first = self.round(frame, *dmin, Some(fos))?;
                FrameBalance { shift: scp::combine(first.shift, second.shift, luts), dmin: second.dmin, exposure: first.exposure }
            }
            // No LUTs, so both rounds are equal; the DLL still puts the shift together, which rounds it.
            _ => FrameBalance { shift: scp::combine(second.shift, second.shift, &scp::identity()), ..second },
        })
    }

    fn round(&self, frame: ArrayView3<i16>, dmin: Option<[i64; 3]>, fos: Option<&Fos>) -> Result<FrameBalance, String> {
        let mut f = self.balance.frame(frame, dmin)?;
        let shift = match fos {
            None => self.balance.alone(&mut f)?,
            Some(fos) => {
                f = self.balance.first(f)?;
                self.balance.pass2(&mut f, fos)?
            }
        };
        Ok(FrameBalance { shift, dmin: f.dmin, exposure: f.exposure })
    }
}

/// Per-frame balances for analysis images (12-bit RPD, turned as the OEM has them:
/// [`super::picture::lores_image`]), balanced
/// against `roll` (the whole roll's analysis images; default the frames), and
/// the roll's SCP LUTs when that stage ran. The OEM balances against the
/// roll, not the frames picked. `dir`: `oem/ansel/sba`; `dpi`: a file of its `SbaDPI`.
pub fn roll_balance(
    dir: &Path,
    frames: &[Array3<i16>],
    dpi: &str,
    roll: Option<&[Array3<i16>]>,
    dmin: Option<[i64; 3]>,
    scp: Option<&ScpParams>,
) -> Result<(Vec<FrameBalance>, Option<ScpLuts>), String> {
    let rb = RollBalance::new(Balance::new(dir, dpi)?, roll.unwrap_or(frames), dmin, scp)?;
    let out = frames.iter().map(|f| rb.frame(f.view())).collect::<Result<_, _>>()?;
    Ok((out, rb.scp))
}
