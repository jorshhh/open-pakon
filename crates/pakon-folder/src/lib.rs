//! A folder of camera raws (DNG, NEF, ARW, ...) or another scanner's DNGs opened as a pakon-roll roll.
//!
//! Each file is decoded without white balance or camera matrix, framed (camera photos: the clear film and
//! the black holder around the picture are cut off), its film base scaled to the Pakon's, and the frames are
//! stacked into a ribbon the rest of the roll code uses as it is: one frame after the other along the rows,
//! upright (the export turns nothing), all scaled to the widest one's width.
//! [`stage`] decodes and finds the boxes, [`prescan`] cuts to them (changed or not), writes the ribbon and
//! gives the roll's [`Meta`] for pakon-roll's previewer and export.
//! Portrait frames are stored turned to landscape and turned back by their saved edit.
//!
//! Camera photos come out flat: their density is raised around the neutral by [`GAIN`] (contrast) and
//! [`SPREAD`] (colour) before the scaling.

use std::io::Write;
use std::path::{Path, PathBuf};

use ndarray::{s, Array2, Array3, ArrayView3, Axis};
use rayon::prelude::*;

use ndarray_npy::WriteNpyExt;
use pakon_image::colour;
use pakon_image::framing::Format;
use pakon_image::output::{self, Picture16};
use pakon_image::{balance, fallback};
use pakon_oem::sba;
use pakon_roll::{Env, FilmKind, Meta, Npy, Progress};

fn emit(p: Option<Progress>, step: &str, pct: f64) {
    if let Some(p) = p {
        p(step, (pct * 1000.0).round_ties_even() / 1000.0);
    }
}

fn write_npy<A: WriteNpyExt>(path: &Path, a: &A) -> Result<(), String> {
    let f = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    a.write_npy(std::io::BufWriter::new(f)).map_err(|e| format!("{}: {e}", path.display()))
}

/// The .npy v1 header for a little-endian u16 array of `shape`.
fn npy_header(shape: &[usize]) -> Vec<u8> {
    let dims: Vec<String> = shape.iter().map(|d| d.to_string()).collect();
    let shape = if dims.len() == 1 { format!("({},)", dims[0]) } else { format!("({})", dims.join(", ")) };
    let mut dict = format!("{{'descr': '<u2', 'fortran_order': False, 'shape': {shape}, }}");
    // magic (6) + version (2) + length (2) + dict + '\n', to a multiple of 64
    let total = (10 + dict.len() + 1).div_ceil(64) * 64;
    dict.push_str(&" ".repeat(total - 10 - dict.len() - 1));
    dict.push('\n');
    let mut h = b"\x93NUMPY\x01\x00".to_vec();
    h.extend_from_slice(&(dict.len() as u16).to_le_bytes());
    h.extend_from_slice(dict.as_bytes());
    h
}

/// Where the Pakon's film base sits in raw counts (R, G, B).
pub const TARGET: [f32; 3] = [7200.0, 15000.0, 27000.0];
/// Camera photos: density contrast around the neutral.
pub const GAIN: f32 = 1.2;
/// Camera photos: colour spread from the neutral.
pub const SPREAD: f32 = 1.3;
/// Camera photos: each channel's density contrast, scaled about the roll's median density in that channel. A
/// camera's red sees the cyan dye less than the Pakon's does, so its density range comes out short: unscaled,
/// a roll's deepest shadows go warm and its greys from the mid-tones up go teal. 1.3 made the cast the same at
/// every tone on three Sony ARW rolls. About the median, not the film base: the roll's overall colour stays
/// where it was (from the base, a dense roll of warm scenes went red, the roll balance taking out only half).
pub const CHANNEL: [f32; 3] = [1.3, 1.0, 1.0];

const EXTS: &[&str] = &["dng", "nef", "nrw", "arw", "srf", "sr2", "cr2", "cr3", "crw", "raf", "orf", "rw2", "pef", "srw", "3fr", "iiq", "erf", "kdc", "mef", "mos"];

/// The raw files in `dir`, by name.
pub fn raw_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
                .filter(|p| p.extension().is_some_and(|e| EXTS.iter().any(|x| e.eq_ignore_ascii_case(x))))
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    v
}

/// A decoded file: full-resolution linear RGB (0..65535), and whether it is a camera's (mosaic) raw.
fn decode(path: &Path) -> Result<(Array3<u16>, bool), String> {
    use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
    let raw = rawler::decode_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let camera = raw.cpp == 1;
    let dev = RawDevelop::new_with(&[ProcessingStep::Rescale, ProcessingStep::Demosaic, ProcessingStep::CropActiveArea]);
    let Intermediate::ThreeColor(rgb) = dev.develop_intermediate(&raw).map_err(|e| format!("{}: {e}", path.display()))? else {
        return Err(format!("{}: not an RGB raw", path.display()));
    };
    let (w, h) = (rgb.width, rgb.height);
    let mut out = Array3::<u16>::zeros((h, w, 3));
    out.axis_iter_mut(Axis(0)).into_par_iter().enumerate().for_each(|(y, mut row)| {
        for x in 0..w {
            let p = rgb.data[y * w + x];
            for c in 0..3 {
                row[(x, c)] = (p[c] * 65535.0).clamp(0.0, 65535.0) as u16;
            }
        }
    });
    Ok((out, camera))
}

/// The `q` quantile (0..1) of `v` (sorted in place).
fn quantile(v: &mut [f32], q: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let k = ((v.len() - 1) as f32 * q).round() as usize;
    *v.select_nth_unstable_by(k, |a, b| a.total_cmp(b)).1
}

/// The longest run of `false` in `bad`, as a range.
fn longest_good(bad: &[bool]) -> (usize, usize) {
    let (mut best, mut start) = ((0, bad.len()), None);
    let mut best_len = 0;
    for i in 0..=bad.len() {
        let good = i < bad.len() && !bad[i];
        match (good, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                if i - s > best_len {
                    best_len = i - s;
                    best = (s, i);
                }
                start = None;
            }
            _ => {}
        }
    }
    if best_len == 0 {
        (0, bad.len())
    } else {
        best
    }
}

/// A camera photo's picture and film base: lines (columns, then rows within the picture's columns) that are
/// clear film (even and bright: 10th percentile > 0.72 × the brightest and > 0.9 × its own 90th) or black
/// holder (90th percentile < 0.06 × the brightest) are cut; the picture is the longest run of other lines,
/// cut 2 % further in. The film base is the median of the clear-film pixels beside it (None: none in view).
fn find_frame(rgb: ArrayView3<u16>) -> ((usize, usize, usize, usize), Option<[f32; 3]>) {
    let ((y0, y1, x0, x1), base) = find_in_small(rgb.slice(s![..;STEP, ..;STEP, ..]));
    let full = |v: usize, n: usize| (v * STEP).min(n);
    let (fh, fw, _) = rgb.dim();
    ((full(y0, fh), full(y1, fh).max(full(y0, fh) + 1), full(x0, fw), full(x1, fw).max(full(x0, fw) + 1)), base)
}

/// The scans are looked at shrunk this many times.
const STEP: usize = 8;

/// [`find_frame`] on the scan shrunk [`STEP`] times: the picture in its rows and columns, and the film base.
fn find_in_small(small: ArrayView3<u16>) -> ((usize, usize, usize, usize), Option<[f32; 3]>) {
    let (h, w, _) = small.dim();
    let grey = |y: usize, x: usize| (small[(y, x, 0)] as f32 + small[(y, x, 1)] as f32 + small[(y, x, 2)] as f32) / 3.0;
    let mut all: Vec<f32> = (0..h).flat_map(|y| (0..w).map(move |x| (y, x))).map(|(y, x)| grey(y, x)).collect();
    let top = quantile(&mut all, 0.995).max(1.0);
    let classify = |mut line: Vec<f32>| -> (bool, bool) {
        let p10 = quantile(&mut line, 0.10);
        let p90 = quantile(&mut line, 0.90);
        (p10 > 0.72 * top && p10 > 0.9 * p90, p90 < 0.06 * top)
    };
    let cols: Vec<(bool, bool)> = (0..w).map(|x| classify((0..h).map(|y| grey(y, x)).collect())).collect();
    let (x0, x1) = longest_good(&cols.iter().map(|&(c, b)| c || b).collect::<Vec<_>>());
    let rows: Vec<(bool, bool)> = (0..h).map(|y| classify((x0..x1).map(|x| grey(y, x)).collect())).collect();
    let (y0, y1) = longest_good(&rows.iter().map(|&(c, b)| c || b).collect::<Vec<_>>());

    let mut clear: Vec<[f32; 3]> = vec![];
    for (x, &(c, _)) in cols.iter().enumerate() {
        if c {
            clear.extend((0..h).map(|y| [0, 1, 2].map(|k| small[(y, x, k)] as f32)));
        }
    }
    if clear.is_empty() {
        for (y, &(c, _)) in rows.iter().enumerate() {
            if c {
                clear.extend((x0..x1).map(|x| [0, 1, 2].map(|k| small[(y, x, k)] as f32)));
            }
        }
    }
    let base = (!clear.is_empty()).then(|| [0, 1, 2].map(|k| quantile(&mut clear.iter().map(|p| p[k]).collect::<Vec<_>>(), 0.5)));

    let inset = |a: usize, b: usize| {
        let m = (b - a) / 50;
        (a + m, b - m)
    };
    let (y0, y1) = inset(y0, y1);
    let (x0, x1) = inset(x0, x1);
    ((y0, y1, x0, x1), base)
}

/// How far the film lies turned on a camera photo, degrees clockwise (0 when it cannot tell): the turn
/// within ±4° that makes the clear film's edges (the gaps between frames, the film's own edges) sharpest
/// across the rows and down the columns. Only the clear film counts (within 25 % of the brightest), so the
/// picture's own lines do not lead it.
fn film_tilt(small: ArrayView3<u16>) -> f32 {
    let (h, w, _) = small.dim();
    if h < 16 || w < 16 {
        return 0.0;
    }
    let grey = Array2::from_shape_fn((h, w), |(y, x)| (small[(y, x, 0)] as f32 + small[(y, x, 1)] as f32 + small[(y, x, 2)] as f32) / 3.0);
    let mut all: Vec<f32> = grey.iter().copied().collect();
    let top = quantile(&mut all, 0.995).max(1.0);
    let clear = grey.mapv(|v| (v > 0.75 * top) as u8 as f32);
    let share = clear.sum() / (h * w) as f32;
    if !(0.01..=0.6).contains(&share) {
        return 0.0;
    }
    // the middle 85 % sampled along the turned axes (stays inside the picture up to ±4°)
    let (hh, hw) = (h as f32 * 0.425, w as f32 * 0.425);
    let (cy, cx) = (h as f32 / 2.0, w as f32 / 2.0);
    let (nh, nw) = ((2.0 * hh) as usize, (2.0 * hw) as usize);
    let score = |deg: f32| -> f32 {
        let (sin, cos) = deg.to_radians().sin_cos();
        let (mut cols, mut rows) = (vec![0f32; nw], vec![0f32; nh]);
        for j in 0..nh {
            let dy = j as f32 - hh;
            for i in 0..nw {
                let dx = i as f32 - hw;
                // bilinear, so the score changes smoothly with the turn (a nearest read ties nearby turns)
                let (x, y) = ((cx + dx * cos - dy * sin - 0.5).max(0.0), (cy + dx * sin + dy * cos - 0.5).max(0.0));
                let (x0, y0) = ((x as usize).min(w - 2), (y as usize).min(h - 2));
                let (fx, fy) = ((x - x0 as f32).min(1.0), (y - y0 as f32).min(1.0));
                let top = clear[(y0, x0)] * (1.0 - fx) + clear[(y0, x0 + 1)] * fx;
                let bottom = clear[(y0 + 1, x0)] * (1.0 - fx) + clear[(y0 + 1, x0 + 1)] * fx;
                let v = top * (1.0 - fy) + bottom * fy;
                cols[i] += v;
                rows[j] += v;
            }
        }
        let edge = |p: &[f32], n: f32| p.windows(2).map(|q| ((q[1] - q[0]) / n).powi(2)).sum::<f32>();
        edge(&cols, nh as f32) + edge(&rows, nw as f32)
    };
    let best = |from: f32, to: f32, step: f32| {
        let n = ((to - from) / step).round() as i32;
        // a tie goes to the smaller turn
        (0..=n).map(|k| from + k as f32 * step).map(|a| (a, score(a))).max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.abs().total_cmp(&a.0.abs()))).map_or(0.0, |b| b.0)
    };
    let coarse = best(-4.0, 4.0, 0.25);
    let fine = best(coarse - 0.25, coarse + 0.25, 0.05);
    // a lean too small to see is left alone
    if fine.abs() < 0.1 {
        0.0
    } else {
        (fine * 20.0).round() / 20.0
    }
}

/// A camera photo's picture as a box turned with the film ([`film_tilt`]), and the film base.
fn find_frame_turned(rgb: ArrayView3<u16>) -> (Crop, Option<[f32; 3]>) {
    let tilt = film_tilt(rgb.slice(s![..;STEP, ..;STEP, ..]));
    if tilt == 0.0 {
        let ((y0, y1, x0, x1), base) = find_frame(rgb);
        return (Crop::straight(y0, y1, x0, x1), base);
    }
    // the scan shrunk along the film's axes, then framed as if it lay straight
    let (fh, fw, _) = rgb.dim();
    let (h, w) = (fh / STEP, fw / STEP);
    let (sin, cos) = tilt.to_radians().sin_cos();
    let (cy, cx) = (fh as f32 / 2.0, fw as f32 / 2.0);
    let to_scan = |dx: f32, dy: f32| (cx + dx * cos - dy * sin, cy + dx * sin + dy * cos);
    let small = Array3::from_shape_fn((h, w, 3), |(y, x, c)| {
        let (dx, dy) = ((x as f32 + 0.5 - w as f32 / 2.0) * STEP as f32, (y as f32 + 0.5 - h as f32 / 2.0) * STEP as f32);
        let (sx, sy) = to_scan(dx, dy);
        if sx < 0.0 || sy < 0.0 || sx >= fw as f32 || sy >= fh as f32 {
            0 // past the scan: reads as the black holder
        } else {
            rgb[(sy as usize, sx as usize, c)]
        }
    });
    let ((y0, y1, x0, x1), base) = find_in_small(small.view());
    let s = STEP as f32;
    let (bw, bh) = ((x1 - x0) as f32 * s, (y1 - y0) as f32 * s);
    let (mx, my) = (((x0 + x1) as f32 / 2.0 - w as f32 / 2.0) * s, ((y0 + y1) as f32 / 2.0 - h as f32 / 2.0) * s);
    let (ccx, ccy) = to_scan(mx, my);
    let at = |v: f32, n: usize| v.round().clamp(0.0, n as f32) as usize;
    let crop = Crop { x0: at(ccx - bw / 2.0, fw), x1: at(ccx + bw / 2.0, fw), y0: at(ccy - bh / 2.0, fh), y1: at(ccy + bh / 2.0, fh), angle: tilt };
    (crop.clamp(fh, fw), base)
}

/// Each channel's 99.9th percentile (a scanner file's film base).
fn p999(rgb: ArrayView3<u16>) -> [f32; 3] {
    let small = rgb.slice(s![..;4, ..;4, ..]);
    [0, 1, 2].map(|k| quantile(&mut small.index_axis(Axis(2), k).iter().map(|&v| v as f32).collect::<Vec<_>>(), 0.999))
}

/// A scan decoded whole into the work folder, with where its picture was found.
#[derive(Debug, Clone)]
pub struct Scan {
    /// The raw file.
    pub source: PathBuf,
    /// The decoded picture (.npy, u16, rows × cols × 3), uncropped.
    pub path: PathBuf,
    pub h: usize,
    pub w: usize,
    /// A camera's (mosaic) raw: framed and given the density gain; else a scanner's file, used whole.
    pub camera: bool,
    /// Its film base (camera: the clear film beside the picture; scanner: its 99.9th percentile).
    pub base: [f32; 3],
    /// The picture found: rows `y0..y1`, columns `x0..x1` (the whole scan for a scanner's file).
    pub found: Crop,
}

/// A box on a scan: rows `y0..y1`, columns `x0..x1`, turned by `angle` degrees clockwise about its centre
/// (a scan laid a little crooked; 0: square to the scan).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Crop {
    pub y0: usize,
    pub y1: usize,
    pub x0: usize,
    pub x1: usize,
    pub angle: f32,
}

impl Crop {
    /// Square to the scan.
    pub fn straight(y0: usize, y1: usize, x0: usize, x1: usize) -> Crop {
        Crop { y0, y1, x0, x1, angle: 0.0 }
    }

    /// Inside a `h` × `w` scan (before its turn) and at least 16 pixels each way; the angle within ±45°.
    pub fn clamp(self, h: usize, w: usize) -> Crop {
        let y0 = self.y0.min(h.saturating_sub(16));
        let x0 = self.x0.min(w.saturating_sub(16));
        let angle = if self.angle.is_finite() { self.angle.clamp(-45.0, 45.0) } else { 0.0 };
        Crop { y0, x0, y1: self.y1.clamp(y0 + 16.min(h - y0), h), x1: self.x1.clamp(x0 + 16.min(w - x0), w), angle }
    }
}

/// The box `b` of `a`, turned by its angle about its centre so it comes out square: bilinear, the scan's edge
/// repeated where a corner reaches past it.
fn cut_turned(a: ArrayView3<u16>, b: Crop) -> Array3<u16> {
    let (h0, w0, _) = a.dim();
    let (h, w) = (b.y1 - b.y0, b.x1 - b.x0);
    let (cy, cx) = ((b.y0 + b.y1) as f32 / 2.0, (b.x0 + b.x1) as f32 / 2.0);
    let (sin, cos) = b.angle.to_radians().sin_cos();
    let mut out = Array3::<u16>::zeros((h, w, 3));
    out.axis_iter_mut(Axis(0)).into_par_iter().enumerate().for_each(|(y, mut row)| {
        let dy = y as f32 + 0.5 - h as f32 / 2.0;
        for x in 0..w {
            let dx = x as f32 + 0.5 - w as f32 / 2.0;
            // clockwise on the scan (rows run down)
            let sx = (cx + dx * cos - dy * sin - 0.5).clamp(0.0, (w0 - 1) as f32);
            let sy = (cy + dx * sin + dy * cos - 0.5).clamp(0.0, (h0 - 1) as f32);
            let (x0, tx, y0, ty) = (sx as usize, sx.fract(), sy as usize, sy.fract());
            let (x1, y1) = ((x0 + 1).min(w0 - 1), (y0 + 1).min(h0 - 1));
            for c in 0..3 {
                let v = |yy: usize, xx: usize| a[(yy, xx, c)] as f32;
                let top = v(y0, x0) * (1.0 - tx) + v(y0, x1) * tx;
                let bot = v(y1, x0) * (1.0 - tx) + v(y1, x1) * tx;
                row[(x, c)] = (top * (1.0 - ty) + bot * ty).round() as u16;
            }
        }
    });
    out
}

/// The median density (log10 of film base over value) per channel over the camera photos' boxes, sampled every
/// 16th pixel each way (zero for a roll of scanner files).
fn camera_median(scans: &[Scan], boxes: &[Crop]) -> Result<[f32; 3], String> {
    let mut v: [Vec<f32>; 3] = Default::default();
    for (st, b) in scans.iter().zip(boxes).filter(|(s, _)| s.camera) {
        let npy = Npy::open(&st.path)?;
        let full = npy.view3()?;
        for p in full.slice(s![b.y0..b.y1;16, b.x0..b.x1;16, ..]).lanes(Axis(2)) {
            for c in 0..3 {
                v[c].push((st.base[c].max(1.0) / (p[c] as f32).max(1.0)).log10());
            }
        }
    }
    Ok([0, 1, 2].map(|c| if v[c].is_empty() { 0.0 } else { quantile(&mut v[c], 0.5) }))
}

/// What [`assemble`] made: the ribbon's size, and per frame its rows on the ribbon and its turn (degrees
/// clockwise that put it upright again).
pub struct Built {
    pub rows: usize,
    pub cols: usize,
    pub frames: Vec<(usize, usize)>,
    pub turns: Vec<i32>,
}

/// Decode `files` whole into `work` and find each one's picture and film base (stage 1 of [`build`]: the
/// boxes can be changed before [`assemble`]).
pub fn stage(files: &[PathBuf], work: &Path, progress: Option<Progress>) -> Result<Vec<Scan>, String> {
    let n = files.len();
    let done = std::sync::atomic::AtomicUsize::new(0);
    // a 24 MP frame is ~145 MB as u16 and twice that while decoding: a few at a time
    let pool = rayon::ThreadPoolBuilder::new().num_threads(3).build().map_err(|e| e.to_string())?;
    let scans: Vec<Result<Scan, String>> = pool.install(|| {
        files
            .par_iter()
            .enumerate()
            .map(|(i, f)| {
                let (rgb, camera) = decode(f)?;
                let (h, w, _) = rgb.dim();
                let (found, base) = if camera {
                    let (found, base) = find_frame_turned(rgb.view());
                    let base = base.unwrap_or_else(|| p999(rgb.slice(s![found.y0..found.y1, found.x0..found.x1, ..])));
                    (found, base)
                } else {
                    (Crop::straight(0, h, 0, w), p999(rgb.view()))
                };
                let path = work.join(format!("folder_{i:03}.npy"));
                write_npy(&path, &rgb)?;
                let d = done.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                emit(progress, &format!("Read {d}/{n}"), d as f64 / n as f64);
                Ok(Scan { source: f.clone(), path, h, w, camera, base, found })
            })
            .collect()
    });
    scans.into_iter().collect()
}

/// `a` resized to `w` columns (and rows in proportion), bilinear.
fn resize_to_width(a: ArrayView3<u16>, w: usize) -> Array3<u16> {
    let (h0, w0, _) = a.dim();
    let h = ((h0 as f64 * w as f64 / w0 as f64).round() as usize).max(1);
    let (sy, sx) = (h0 as f32 / h as f32, w0 as f32 / w as f32);
    let mut out = Array3::<u16>::zeros((h, w, 3));
    out.axis_iter_mut(Axis(0)).into_par_iter().enumerate().for_each(|(y, mut row)| {
        let fy = ((y as f32 + 0.5) * sy - 0.5).clamp(0.0, (h0 - 1) as f32);
        let (y0, ty) = (fy as usize, fy.fract());
        let y1 = (y0 + 1).min(h0 - 1);
        for x in 0..w {
            let fx = ((x as f32 + 0.5) * sx - 0.5).clamp(0.0, (w0 - 1) as f32);
            let (x0, tx) = (fx as usize, fx.fract());
            let x1 = (x0 + 1).min(w0 - 1);
            for c in 0..3 {
                let v = |yy: usize, xx: usize| a[(yy, xx, c)] as f32;
                let top = v(y0, x0) * (1.0 - tx) + v(y0, x1) * tx;
                let bot = v(y1, x0) * (1.0 - tx) + v(y1, x1) * tx;
                row[(x, c)] = (top * (1.0 - ty) + bot * ty).round() as u16;
            }
        }
    });
    out
}

/// Cut each scan to its box and write the ribbon to `ribbon` (.npy, u16, rows × cols × 3): portrait boxes
/// turned to landscape, every frame scaled to the widest one's width (boxes of different sizes keep all of
/// their picture; a frame as wide as the widest is not resampled), its film base scaled to the Pakon's.
pub fn assemble(scans: &[Scan], boxes: &[Crop], ribbon: &Path, progress: Option<Progress>) -> Result<Built, String> {
    if boxes.len() != scans.len() {
        return Err(format!("{} boxes for {} scans", boxes.len(), scans.len()));
    }
    let n = scans.len();
    let boxes: Vec<Crop> = scans.iter().zip(boxes).map(|(s, b)| b.clamp(s.h, s.w)).collect();
    // clearly portrait only: a square 6x6 frame stays as it is
    let turned: Vec<bool> = boxes.iter().map(|b| (b.y1 - b.y0) * 10 > (b.x1 - b.x0) * 11).collect();
    let width = |b: &Crop, t: bool| if t { b.y1 - b.y0 } else { b.x1 - b.x0 };
    let cols = boxes.iter().zip(&turned).map(|(b, &t)| width(b, t)).max().unwrap_or(0);

    // scanner files share the roll's film base (the median of their own)
    let scan: Vec<&Scan> = scans.iter().filter(|s| !s.camera).collect();
    let roll_base = (!scan.is_empty()).then(|| [0, 1, 2].map(|k| quantile(&mut scan.iter().map(|s| s.base[k]).collect::<Vec<_>>(), 0.5)));

    // camera photos: the roll's median density per channel, about which [`CHANNEL`] scales
    let pivot = camera_median(scans, &boxes)?;

    let tmp = ribbon.with_extension("body");
    let f = std::fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let mut out = std::io::BufWriter::with_capacity(1 << 22, f);
    let (mut frames, mut rows) = (vec![], 0usize);
    for (i, st) in scans.iter().enumerate() {
        emit(progress, &format!("Framing {}/{n}", i + 1), i as f64 / n as f64);
        let npy = Npy::open(&st.path)?;
        let full = npy.view3()?;
        let b = boxes[i];
        let tilted = (b.angle != 0.0).then(|| cut_turned(full, b));
        let mut v = match &tilted {
            Some(t) => t.view(),
            None => full.slice(s![b.y0..b.y1, b.x0..b.x1, ..]),
        };
        if turned[i] {
            // clockwise to landscape; the saved edit turns it back counter-clockwise (270)
            v.swap_axes(0, 1);
            v.invert_axis(Axis(1));
        }
        let a: Array3<u16> = if v.dim().1 == cols { v.as_standard_layout().into_owned() } else { resize_to_width(v, cols) };
        let h = a.dim().0;
        let base = if st.camera { st.base } else { roll_base.unwrap_or(st.base) };
        let (k, sp) = if st.camera { (GAIN, SPREAD) } else { (1.0, 1.0) };
        let m = if st.camera { CHANNEL } else { [1.0; 3] };
        let mut buf = vec![0u16; cols * 3 * h];
        buf.par_chunks_mut(cols * 3).enumerate().for_each(|(y, row)| {
            for x in 0..cols {
                let d = [0, 1, 2].map(|c| pivot[c] + m[c] * ((base[c].max(1.0) / (a[(y, x, c)] as f32).max(1.0)).log10() - pivot[c]));
                let dn = (d[0] + d[1] + d[2]) / 3.0;
                for c in 0..3 {
                    let dd = k * (dn + sp * (d[c] - dn));
                    row[x * 3 + c] = (TARGET[c] * 10f32.powf(-dd)).clamp(0.0, 65535.0) as u16;
                }
            }
        });
        let bytes: Vec<u8> = buf.iter().flat_map(|v| v.to_le_bytes()).collect();
        out.write_all(&bytes).map_err(|e| e.to_string())?;
        frames.push((rows, rows + h));
        rows += h;
    }
    out.flush().map_err(|e| e.to_string())?;
    drop(out);
    // the header needs the rows: write it, then the body after it
    {
        let f = std::fs::File::create(ribbon).map_err(|e| format!("{}: {e}", ribbon.display()))?;
        let mut w = std::io::BufWriter::with_capacity(1 << 22, f);
        w.write_all(&npy_header(&[rows, cols, 3])).map_err(|e| e.to_string())?;
        let mut body = std::fs::File::open(&tmp).map_err(|e| e.to_string())?;
        std::io::copy(&mut body, &mut w).map_err(|e| e.to_string())?;
        w.flush().map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_file(&tmp);
    Ok(Built { rows, cols, frames, turns: turned.iter().map(|&t| if t { 270 } else { 0 }).collect() })
}

impl Built {
    /// Each frame's rows on the ribbon (its box width once upright), in order.
    pub fn widths(&self) -> Vec<usize> {
        self.frames.iter().map(|&(a, b)| b - a).collect()
    }
}

/// pakon-roll's prescan for staged scans: cut each to its box in `boxes` (the boxes found, or moved by
/// hand), write the ribbon to the work folder, and give the roll's [`Meta`] (the frames placed, the roll
/// balance, a preview strip) and the frames' layout on the ribbon.
pub fn prescan(env: &Env, scans: &[Scan], boxes: &[Crop], film: FilmKind, fmt: Format, progress: Option<Progress>) -> Result<(Meta, Built), String> {
    std::fs::create_dir_all(&env.work_dir).map_err(|e| format!("{}: {e}", env.work_dir.display()))?;
    env.clear_work(false);
    let _ = std::fs::remove_file(env.ir_ribbon_path());
    let _ = std::fs::remove_file(env.ir_noise_path());
    let framing = |s: &str, p: f64| emit(progress, s, 0.9 * p);
    let built = assemble(scans, boxes, &env.ribbon_path(), Some(&framing))?;
    let meta = meta(env, &built, film, fmt, progress)?;
    Ok((meta, built))
}

/// The preview strip's height (pakon-roll's).
const PREVIEW_H: f64 = 500.0;

/// The roll's [`Meta`] from its ribbon: the boxes placed, the roll balance, a preview strip.
fn meta(env: &Env, built: &Built, film: FilmKind, fmt: Format, progress: Option<Progress>) -> Result<Meta, String> {
    let npy = Npy::open(&env.ribbon_path())?;
    let rgb = npy.view3()?;
    let (rows, cols) = (built.rows, built.cols);
    let centres: Vec<i64> = built.frames.iter().map(|&(a, b)| ((a + b) / 2) as i64).collect();
    let frame_w = built.widths().into_iter().max().unwrap_or(rows);

    emit(progress, "Rendering preview", 0.92);
    let ds = ((rows as f64 / 20000.0).ceil() as usize).max((cols as f64 / PREVIEW_H).round() as usize).max(1);
    let small = rgb.slice(s![..;ds, ..;ds, ..]).to_owned();
    let oem = env.oem_path();
    let base = TARGET.map(|v| v as f64);
    let mut rpd_balance = None;
    let (sba_dpi, scene_dmin) = match &oem {
        Some(o) => (
            sba::dpi_for(&sba::sba_dir(&env.repo), None, None, sba::SOURCE_NEGATIVE_35).ok(),
            env.sba_dmin.then(|| sba::film_base_rpd(base, &o.negmat, &o.lut)),
        ),
        None => (None, None),
    };
    let pos = match &oem {
        Some(o) => {
            let bal = balance::roll_balance(small.view(), &o.negmat, &o.lut, balance::OEM_BALANCE);
            rpd_balance = Some(bal);
            colour::render_oem_scp(small.view(), &o.negmat, &o.lut, &o.table, None, Some(&bal), None, None, None, None, film.grey())
        }
        None => fallback::invert_c41(small.view(), TARGET, &colour::c41_lut()),
    };
    let strip = output::preview_strip(output::to_u8(&Picture16::Rgb(pos.view())).view());
    output::write_jpeg(&env.preview_path(), strip.view(), 85, None)?;
    let (prev_h, prev_w, _) = strip.dim();
    emit(progress, "Done", 1.0);
    Ok(Meta {
        ribbon: env.ribbon_path().to_string_lossy().into_owned(),
        base,
        rpd_balance: rpd_balance.map(|b| [b.gain.map(|v| v as f64), b.offset.map(|v| v as f64)]),
        rows,
        cols,
        pitch: frame_w,
        frame_w,
        box_w: Format::ALL.iter().map(|f| (f.name().to_string(), frame_w)).collect(),
        format: fmt,
        centres,
        preview_w: prev_w,
        preview_h: prev_h,
        scale: prev_w as f64 / rows as f64,
        film,
        flare: None,
        ice: false,
        sba_dpi,
        scene_dmin,
        strips: vec![],
        dx_order: false,
        first_frame: Some(0),
        moved: None,
        adjustable: oem.is_some(),
        engines: pakon_roll::engines(env, film),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(h: usize, w: usize) -> Array3<u16> {
        Array3::from_shape_fn((h, w, 3), |(y, x, c)| (y * 1000 + x * 10 + c) as u16)
    }

    #[test]
    fn cut_turned_square_is_the_slice() {
        let a = ramp(40, 60);
        let b = Crop::straight(5, 25, 10, 50);
        assert_eq!(cut_turned(a.view(), b), a.slice(s![5..25, 10..50, ..]).to_owned());
    }

    #[test]
    fn cut_turned_half_turn_reverses_the_box() {
        let a = ramp(40, 60);
        let b = Crop { angle: 180.0, ..Crop::straight(5, 25, 10, 50) };
        let mut want = a.slice(s![5..25, 10..50, ..]).to_owned();
        want.invert_axis(Axis(0));
        want.invert_axis(Axis(1));
        let got = cut_turned(a.view(), b);
        let worst = got.iter().zip(want.iter()).map(|(&g, &w)| (g as i32 - w as i32).abs()).max().unwrap();
        assert!(worst <= 1, "off by {worst}");
    }

    /// A frame of film on a camera photo, turned `deg` clockwise: clear film around a darker picture and the
    /// next frames on either side, the corners the turn uncovers black.
    fn tilted_film(deg: f32) -> Array3<u16> {
        let (h, w) = (800usize, 1200usize);
        let (sin, cos) = deg.to_radians().sin_cos();
        Array3::from_shape_fn((h, w, 3), |(y, x, c)| {
            let (dx, dy) = (x as f32 - 600.0, y as f32 - 400.0);
            // back onto the film's own axes
            let (u, v) = (dx * cos + dy * sin, -dx * sin + dy * cos);
            let base = [9000u16, 7000, 2000][c];
            if v.abs() < 280.0 && (u.abs() < 420.0 || u.abs() > 470.0) {
                base / 3 + ((u * 7.0 + v * 3.0).abs() as u16 % 900) // the picture
            } else {
                base // clear film
            }
        })
    }

    #[test]
    fn film_tilt_finds_the_turn() {
        for deg in [0.0f32, 1.2, -2.0] {
            let a = tilted_film(deg);
            let got = film_tilt(a.slice(s![..;STEP, ..;STEP, ..]));
            assert!((got - deg).abs() <= 0.15, "{deg}° found as {got}°");
        }
    }

    #[test]
    fn find_frame_turned_boxes_the_picture() {
        let a = tilted_film(1.5);
        let (b, base) = find_frame_turned(a.view());
        assert!((b.angle - 1.5).abs() <= 0.15, "{b:?}");
        // the picture is 840 x 560 about the middle; the box is cut 2 % in
        let (cx, cy) = ((b.x0 + b.x1) as f32 / 2.0, (b.y0 + b.y1) as f32 / 2.0);
        assert!((cx - 600.0).abs() < 24.0 && (cy - 400.0).abs() < 24.0, "{b:?}");
        assert!(((b.x1 - b.x0) as f32 - 806.0).abs() < 40.0 && ((b.y1 - b.y0) as f32 - 538.0).abs() < 40.0, "{b:?}");
        let base = base.unwrap();
        assert!((base[0] - 9000.0).abs() < 200.0 && (base[2] - 2000.0).abs() < 100.0, "{base:?}");
    }

    #[test]
    fn clamp_limits_the_angle() {
        assert_eq!(Crop { angle: 80.0, ..Crop::straight(0, 10, 0, 10) }.clamp(100, 100).angle, 45.0);
        assert_eq!(Crop { angle: f32::NAN, ..Crop::straight(0, 10, 0, 10) }.clamp(100, 100).angle, 0.0);
    }
}
