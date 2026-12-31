//! A folder of camera raws (DNG, NEF, ARW, ...), another scanner's DNGs or 16-bit TIFFs, or a Pakon's own planar
//! raws, opened as a pakon-roll roll.
//!
//! Each file is decoded without white balance or camera matrix, framed (camera photos: the clear film and
//! the black holder around the picture are cut off), its film base scaled to the Pakon's, and the frames are
//! stacked into a ribbon the rest of the roll code uses as it is: one frame after the other along the rows,
//! upright (the export turns nothing), all scaled to the widest one's width.
//! [`stage`] decodes and finds the boxes, keeping only a small copy and a quick preview of each scan;
//! [`prescan`] decodes the raws again and cuts them to their boxes (changed or not) straight into the ribbon,
//! and gives the roll's [`Meta`] for pakon-roll's previewer and export. Nothing kept grows with a scan's
//! full size but the ribbon: a roll of three films (108 frames of 24 MP) would otherwise keep 16 GB of decoded
//! scans beside its 12 GB ribbon.
//! Portrait frames are stored turned to landscape and turned back by their saved edit.
//!
//! A Pakon's planar raw (its save of a frame without colour correction) is already in the Pakon's own counts: it
//! goes into the ribbon as it is, at the scanner's own calibration ([`decode_planar`]).
//!
//! Camera photos come out flat: their density is raised around the neutral by [`GAIN`] (contrast) and
//! [`SPREAD`] (colour) before the scaling, eased off in the highlights ([`boost`]).

use std::io::Write;
use std::path::{Path, PathBuf};

use ndarray::{s, Array2, Array3, ArrayView3, Axis};
use rayon::prelude::*;

use ndarray_npy::WriteNpyExt;
use pakon_image::colour;
use pakon_image::framing::Format;
use pakon_image::output::{self, Picture16};
use pakon_image::fallback;
use pakon_image::ansel::{picture, sba};
use pakon_roll::{emit_progress as emit, Env, FilmKind, Meta, Npy, Progress};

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

/// A density `d` above the film base -> raw counts for channel `c`, keeping the 300-count black offset
/// the density LUT subtracts. Scaling the whole count (without the offset) made the smallest channel
/// (red) fall into the offset first in the densest parts of the negative, turning highlights red.
fn counts_for_density(c: usize, d: f32) -> f32 {
    let black = pakon_image::RAW_BLACK;
    black + (TARGET[c] - black) * 10f32.powf(-d)
}

/// Camera photos' densities `d` (R, G, B) with [`GAIN`] and [`SPREAD`], eased off in the highlights: in full up
/// to the roll's median neutral density `mid`, then the contrast's slope and the colour's spread ease to none
/// over `span` (to the roll's 99.5th percentile), and stay none beyond. In full, a sunlit white went past the
/// top of the Pakon's range, flat, and cyan: a camera's blue sees little through the orange mask in the
/// densest parts of the negative, so the whites' blue strays furthest from neutral and the spread pushed it
/// further (DSC01189, a white umbrella: blue at 255 on 2.4 % of the frame, 0.3 % eased).
pub fn boost(d: [f32; 3], mid: f32, span: f32) -> [f32; 3] {
    let (k, sp) = (GAIN, SPREAD);
    let span = span.max(0.05);
    let dn = (d[0] + d[1] + d[2]) / 3.0;
    // 0 to 1 over the span
    let t = ((dn - mid) / span).clamp(0.0, 1.0);
    let n = if dn <= mid {
        k * dn
    } else {
        // the slope k at `mid`, easing linearly to 1 at `mid + span`, 1 beyond: continuous and rising
        let x = (dn - mid).min(span);
        k * mid + k * x + (1.0 - k) * x * x / (2.0 * span) + (dn - mid - x)
    };
    let chroma = (k + (1.0 - k) * t) * (sp + (1.0 - sp) * t);
    d.map(|c| n + chroma * (c - dn))
}

const EXTS: &[&str] = &["raw", "tif", "tiff", "dng", "nef", "nrw", "arw", "srf", "sr2", "cr2", "cr3", "crw", "raf", "orf", "rw2", "pef", "srw", "3fr", "iiq", "erf", "kdc", "mef", "mos"];

/// The raw files in `dir`, by name. A scanner's infrared plane beside its scan (`<name>_IR.tif`) is not one.
pub fn raw_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
                .filter(|p| p.extension().is_some_and(|e| EXTS.iter().any(|x| e.eq_ignore_ascii_case(x))))
                .filter(|p| !p.file_stem().is_some_and(|n| n.to_string_lossy().to_ascii_uppercase().ends_with("_IR")))
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    v
}

/// Where a file's samples come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A camera's (mosaic) raw: a photo of the film, framed and given the density gain.
    Camera,
    /// Another scanner's file (DNG, TIFF): used whole, its film base scaled to the Pakon's.
    Scanner,
    /// A Pakon's planar raw: already in the Pakon's counts, used whole and as it is.
    Pakon,
}

/// A decoded file: full-resolution linear RGB (0..65535; a Pakon's planar raw in the ribbon's counts), and
/// where it comes from.
fn decode(path: &Path) -> Result<(Array3<u16>, Source), String> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        // other cameras (Panasonic, Leica) write .raw too: a Pakon's is told by its header
        "raw" => match decode_planar(path)? {
            Some(rgb) => Ok((rgb, Source::Pakon)),
            None => decode_raw(path),
        },
        "tif" | "tiff" => Ok((decode_tiff(path)?, Source::Scanner)),
        _ => decode_raw(path),
    }
}

/// Read and validate a Pakon planar raw's 16-byte header, returning `(width, height)`.
fn read_planar_header(f: &mut std::fs::File) -> Result<Option<(usize, usize)>, std::io::Error> {
    use std::io::Read;
    let len = f.metadata()?.len();
    let mut head = [0u8; 16];
    if len < 16 || f.read_exact(&mut head).is_err() {
        return Ok(None);
    }
    let word = |k: usize| u32::from_le_bytes([head[4 * k], head[4 * k + 1], head[4 * k + 2], head[4 * k + 3]]) as u64;
    let (hs, w, h, bpp) = (word(0), word(1), word(2), word(3));
    if hs != 16 || bpp != 48 || w == 0 || h == 0 || w > 20000 || h > 20000 || len != 16 + w * h * 6 {
        return Ok(None);
    }
    Ok(Some((w as usize, h as usize)))
}

/// `path` is a Pakon's planar raw (its header and size, [`decode_planar`]); its samples are not read.
pub fn is_planar(path: &Path) -> bool {
    std::fs::File::open(path).ok().and_then(|mut f| read_planar_header(&mut f).ok().flatten()).is_some()
}

/// A Pakon's planar raw: a 16-byte header (u32 LE: header size 16, width, height, 48 bits per pixel), then the
/// R, G and B planes of u16 LE, each `height` rows of `width`. The samples are the Pakon's flat-fielded 14-bit
/// counts (its open gate at 16000, the dark level taken out); pakon-roll's ribbon keeps the A/D black, so
/// each becomes `RAW_BLACK + 4 v`. `None` when the header is not a planar raw's. A save with "Use Color
/// Correction" holds 12-bit RPD instead (nothing over 4095): that is refused, as it is no longer the scan.
pub fn decode_planar(path: &Path) -> Result<Option<Array3<u16>>, String> {
    use std::io::Read;
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut f = std::fs::File::open(path).map_err(err)?;
    let Some((w, h)) = read_planar_header(&mut f).map_err(err)? else {
        return Ok(None);
    };
    let black = pakon_image::RAW_BLACK;
    let mut out = Array3::<u16>::zeros((h, w, 3));
    // Stream each plane in row chunks instead of buffering all w*h*6 bytes up front (halves peak RAM).
    const CHUNK_ROWS: usize = 256;
    let mut buf = vec![0u8; w * h.min(CHUNK_ROWS) * 2];
    let mut top = 0u16;
    for c in 0..3 {
        let mut y0 = 0;
        while y0 < h {
            let rows = (h - y0).min(CHUNK_ROWS);
            let slice = &mut buf[..rows * w * 2];
            f.read_exact(slice).map_err(err)?;
            let chunk_top = out
                .slice_mut(s![y0..y0 + rows, .., c])
                .axis_iter_mut(Axis(0))
                .into_par_iter()
                .enumerate()
                .map(|(dy, mut row)| {
                    let mut row_top = 0u16;
                    let base = dy * w * 2;
                    for x in 0..w {
                        let raw = u16::from_le_bytes([slice[base + 2 * x], slice[base + 2 * x + 1]]);
                        if raw > row_top {
                            row_top = raw;
                        }
                        row[x] = (black + 4.0 * raw.min(16383) as f32).min(65535.0) as u16;
                    }
                    row_top
                })
                .max()
                .unwrap_or(0);
            top = top.max(chunk_top);
            y0 += rows;
        }
    }
    if top <= 4095 {
        return Err(format!(
            "{}: this Pakon raw was saved with colour correction (12-bit RPD). Save the frames again with \"Use Color Correction\" off.",
            path.display()
        ));
    }
    Ok(Some(out))
}

/// A 16-bit TIFF of the negative (RGB, RGBA or grey), its samples taken as linear. 8-bit and float TIFFs are
/// refused: an 8-bit TIFF is a finished picture, not a scan of the film.
fn decode_tiff(path: &Path) -> Result<Array3<u16>, String> {
    use tiff::decoder::{Decoder, DecodingResult};
    use tiff::ColorType;
    let err = |e: tiff::TiffError| format!("{}: {e}", path.display());
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut d = Decoder::new(std::io::BufReader::new(f)).map_err(err)?.with_limits(tiff::decoder::Limits::unlimited());
    let (w, h) = d.dimensions().map_err(err)?;
    let (w, h) = (w as usize, h as usize);
    let n = match d.colortype().map_err(err)? {
        ColorType::RGB(16) => 3,
        ColorType::RGBA(16) => 4,
        ColorType::Gray(16) => 1,
        t => return Err(format!("{}: a {t:?} TIFF; only 16-bit TIFFs of the negative (RGB or grey) can be inverted", path.display())),
    };
    let DecodingResult::U16(mut v) = d.read_image().map_err(err)? else {
        return Err(format!("{}: not 16-bit samples", path.display()));
    };
    if v.len() < w * h * n {
        return Err(format!("{}: {} samples for {w} x {h}", path.display(), v.len()));
    }
    if n == 3 {
        v.truncate(h * w * 3);
        return Array3::from_shape_vec((h, w, 3), v).map_err(|e| format!("{}: {e}", path.display()));
    }
    let mut out = Array3::<u16>::zeros((h, w, 3));
    out.axis_iter_mut(Axis(0)).into_par_iter().enumerate().for_each(|(y, mut row)| {
        for x in 0..w {
            let p = (y * w + x) * n;
            for c in 0..3 {
                row[(x, c)] = v[p + if n == 1 { 0 } else { c }];
            }
        }
    });
    Ok(out)
}

/// A file rawler decodes: a camera's raw or a DNG.
fn decode_raw(path: &Path) -> Result<(Array3<u16>, Source), String> {
    use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
    let raw = rawler::decode_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let source = if raw.cpp == 1 { Source::Camera } else { Source::Scanner };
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
    Ok((out, source))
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
    let bare = bare_light(small);
    // bare light reads as the black holder: not the picture, and not the brightest film either
    let grey = |y: usize, x: usize| if bare[(y, x)] { 0.0 } else { (small[(y, x, 0)] as f32 + small[(y, x, 1)] as f32 + small[(y, x, 2)] as f32) / 3.0 };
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
            clear.extend((0..h).filter(|&y| !bare[(y, x)]).map(|y| [0, 1, 2].map(|k| small[(y, x, k)] as f32)));
        }
    }
    if clear.is_empty() {
        for (y, &(c, _)) in rows.iter().enumerate() {
            if c {
                clear.extend((x0..x1).filter(|&x| !bare[(y, x)]).map(|x| [0, 1, 2].map(|k| small[(y, x, k)] as f32)));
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

/// A sample this high or higher is clipped.
const CLIPPED: u16 = 64000;

/// The light that reaches the camera past the film (through the sprocket holes, past its edges, between
/// strips): any channel clipped, and [`BARE_MARGIN`] pixels around it (their soft edges). It has no orange mask,
/// so taken for clear film it put the film base ~6× too bright in blue and ~2× in red: every frame came out
/// blue (DSC02863, a frame shot tight to the rebate). Clear film exposed to clip would be lost too, but its
/// counts then say nothing of the base.
fn bare_light(small: ArrayView3<u16>) -> Array2<bool> {
    let (h, w, _) = small.dim();
    let clipped = Array2::from_shape_fn((h, w), |(y, x)| (0..3).any(|c| small[(y, x, c)] >= CLIPPED));
    Array2::from_shape_fn((h, w), |(y, x)| {
        let (ya, yb) = (y.saturating_sub(BARE_MARGIN), (y + BARE_MARGIN + 1).min(h));
        let (xa, xb) = (x.saturating_sub(BARE_MARGIN), (x + BARE_MARGIN + 1).min(w));
        clipped.slice(s![ya..yb, xa..xb]).iter().any(|&c| c)
    })
}

/// Pixels of the shrunk scan around clipped light that count as bare light too.
const BARE_MARGIN: usize = 2;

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

/// A scan, decoded once to find its picture: what is kept of it in the work folder. The full picture is
/// decoded again from the raw when it is cut ([`assemble`]).
#[derive(Debug, Clone)]
pub struct Scan {
    /// The raw file.
    pub source: PathBuf,
    /// The scan shrunk [`STEP`] times (every [`STEP`]th pixel each way; .npy, u16, rows × cols × 3).
    pub small: PathBuf,
    /// The scan whole, quickly inverted ([`quick_invert`]), its long side at [`PREVIEW_PX`] or under (.jpg).
    pub preview: PathBuf,
    pub h: usize,
    pub w: usize,
    /// A camera's (mosaic) raw: framed and given the density gain; else a scanner's file, used whole.
    pub camera: bool,
    /// A Pakon's planar raw: in the Pakon's own counts, into the ribbon as it is.
    pub pakon: bool,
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

    /// The part of the box that is measured ([`Layout::measure_inset`]): `inset` (0..0.45) of its height
    /// and width taken off each side, the turn kept.
    pub fn inset(self, inset: f32) -> Crop {
        let (dy, dx) = (pakon_image::output::inset_px(self.y1 - self.y0, inset), pakon_image::output::inset_px(self.x1 - self.x0, inset));
        Crop { y0: self.y0 + dy, y1: self.y1 - dy, x0: self.x0 + dx, x1: self.x1 - dx, angle: self.angle }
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

/// Box `b` of a scan's small copy (square to the scan: a box's turn is a degree or two).
fn small_box(small: ArrayView3<u16>, b: Crop) -> ArrayView3<u16> {
    let (h, w, _) = small.dim();
    let at = |v: usize, n: usize| (v / STEP).min(n.saturating_sub(1));
    let (y0, x0) = (at(b.y0, h), at(b.x0, w));
    let (y1, x1) = ((b.y1 / STEP).clamp(y0 + 1, h), (b.x1 / STEP).clamp(x0 + 1, w));
    small.slice_move(s![y0..y1, x0..x1, ..])
}

/// Each camera photo's film base, measured only inside its box `boxes[i]`: the clear film the box holds (the
/// rebate or the gap between frames, when the box takes them in). Light outside the box (sprocket holes, past
/// the film's edge, the next frame) is never looked at. A box holding no clear film takes the median of the
/// others'; with none on the roll, its picture's thinnest part (each channel's 99.9th percentile in the box).
/// Other scans keep their own.
fn box_bases(scans: &[Scan], boxes: &[Crop]) -> Result<Vec<[f32; 3]>, String> {
    let mut own: Vec<Option<[f32; 3]>> = vec![None; scans.len()];
    let mut thin: Vec<[f32; 3]> = scans.iter().map(|s| s.base).collect();
    for (i, (st, b)) in scans.iter().zip(boxes).enumerate().filter(|(_, (s, _))| s.camera) {
        let npy = Npy::open(&st.small)?;
        let inside = small_box(npy.view3()?, *b);
        own[i] = find_in_small(inside).1;
        thin[i] = [0, 1, 2].map(|k| quantile(&mut inside.index_axis(Axis(2), k).iter().map(|&v| v as f32).collect::<Vec<_>>(), 0.999));
    }
    let found: Vec<[f32; 3]> = own.iter().flatten().copied().collect();
    let roll = (!found.is_empty()).then(|| [0, 1, 2].map(|k| quantile(&mut found.iter().map(|p| p[k]).collect::<Vec<_>>(), 0.5)));
    Ok(scans.iter().enumerate().map(|(i, st)| if st.camera { own[i].or(roll).unwrap_or(thin[i]) } else { st.base }).collect())
}

/// The median density (log10 of film base over value) per channel over the camera photos' boxes, sampled every
/// 16th pixel each way (from the small copies; zero for a roll of scanner files).
fn camera_median(scans: &[Scan], boxes: &[Crop], bases: &[[f32; 3]]) -> Result<([f32; 3], f32, f32), String> {
    let mut v: [Vec<f32>; 3] = Default::default();
    let mut n: Vec<f32> = vec![];
    for ((st, b), base) in scans.iter().zip(boxes).zip(bases).filter(|((s, _), _)| s.camera) {
        let npy = Npy::open(&st.small)?;
        for p in small_box(npy.view3()?, *b).slice(s![..;16 / STEP, ..;16 / STEP, ..]).lanes(Axis(2)) {
            let d = [0, 1, 2].map(|c| (base[c].max(1.0) / (p[c] as f32).max(1.0)).log10());
            for c in 0..3 {
                v[c].push(d[c]);
            }
            n.push((d[0] + d[1] + d[2]) / 3.0);
        }
    }
    let (mid, hi) = if n.is_empty() { (0.0, 1.0) } else { (quantile(&mut n, 0.5), quantile(&mut n, 0.995)) };
    Ok(([0, 1, 2].map(|c| if v[c].is_empty() { 0.0 } else { quantile(&mut v[c], 0.5) }), mid, hi))
}

/// How [`assemble`] lays the frames on the ribbon.
#[derive(Debug, Clone, Copy, Default)]
pub struct Layout {
    /// Rows of clear film (the roll's film base) between frames, as on a scan of the roll.
    pub gap: usize,
    /// Each frame with its long side along the ribbon, as a scan's frames lie, turned a quarter
    /// counter-clockwise (pakon-roll's export turns them back with its usual 90). Else across it, landscape.
    pub along: bool,
    /// What is measured of each frame (its film base, the roll's density, the scene balance, the black point)
    /// is measured only inside its box with this share (0..0.45) of each side taken off, so a box may take
    /// in the sprocket holes and rebate: they are cut, not measured. 0: the whole box.
    pub measure_inset: f32,
}

/// The film base as the ribbon holds it: a Pakon's planar raws keep their own counts, so theirs (the median
/// of their 99.9th percentiles: their thinnest picture, these files hold no clear film); every other file is
/// scaled to [`TARGET`].
pub fn ribbon_base(scans: &[Scan]) -> [f32; 3] {
    let pakon: Vec<&Scan> = scans.iter().filter(|s| s.pakon).collect();
    if pakon.is_empty() {
        return TARGET;
    }
    [0, 1, 2].map(|k| quantile(&mut pakon.iter().map(|s| s.base[k]).collect::<Vec<_>>(), 0.5))
}

/// What [`assemble`] made: the ribbon's size, and per frame its rows on the ribbon and its turn (degrees
/// clockwise that put it upright again).
pub struct Built {
    pub rows: usize,
    pub cols: usize,
    pub frames: Vec<(usize, usize)>,
    pub turns: Vec<i32>,
}

/// Raws decoded at once: a 24 MP raw takes ~0.5 GB while rawler develops it (a third did not open a roll faster).
const DECODERS: usize = 2;

/// The scan previews' long side, at most (the box editor asks for up to 3000).
pub const PREVIEW_PX: usize = 3000;

/// A scan quickly inverted for placing its box, shrunk `f` times (every `f`th pixel): each channel's density
/// from its film base `base`, stretched between its 0.5th and 99.5th percentiles within the picture `found`
/// (not the holder or the clear film around it).
pub fn quick_invert(a: ArrayView3<u16>, f: usize, base: [f32; 3], found: Crop) -> Array3<u8> {
    let (fh, fw, _) = a.dim();
    let (h, w) = (fh.div_ceil(f), fw.div_ceil(f));
    let d = Array3::from_shape_fn((h, w, 3), |(y, x, c)| (base[c].max(1.0) / (a[(y * f, x * f, c)] as f32).max(1.0)).log10());
    let inside = |y: usize, x: usize| (found.y0..found.y1).contains(&(y * f)) && (found.x0..found.x1).contains(&(x * f));
    let mut out = Array3::<u8>::zeros((h, w, 3));
    for c in 0..3 {
        let plane = d.index_axis(Axis(2), c);
        let mut ch: Vec<f32> = plane.indexed_iter().filter(|((y, x), _)| inside(*y, *x)).map(|(_, v)| *v).collect();
        if ch.is_empty() {
            ch = plane.iter().copied().collect();
        }
        let (lo, hi) = (quantile(&mut ch, 0.005), quantile(&mut ch, 0.995));
        let span = (hi - lo).max(1e-3);
        out.index_axis_mut(Axis(2), c).zip_mut_with(&plane, |o, v| *o = (((v - lo) / span).clamp(0.0, 1.0).powf(0.8) * 255.0).round() as u8);
    }
    out
}

/// Decode `files` and find each one's picture and film base (stage 1 of [`build`]: the boxes can be changed
/// before [`assemble`]). Each scan's small copy and preview go into `work`; the full picture is let go.
pub fn stage(files: &[PathBuf], work: &Path, progress: Option<Progress>) -> Result<Vec<Scan>, String> {
    let n = files.len();
    let done = std::sync::atomic::AtomicUsize::new(0);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(DECODERS).build().map_err(|e| e.to_string())?;
    let scans: Vec<Result<Scan, String>> = pool.install(|| {
        files
            .par_iter()
            .enumerate()
            .map(|(i, f)| {
                let (rgb, source) = decode(f)?;
                let (camera, pakon) = (source == Source::Camera, source == Source::Pakon);
                let (h, w, _) = rgb.dim();
                let (found, base) = if camera {
                    let (found, base) = find_frame_turned(rgb.view());
                    let base = base.unwrap_or_else(|| p999(rgb.slice(s![found.y0..found.y1, found.x0..found.x1, ..])));
                    (found, base)
                } else {
                    (Crop::straight(0, h, 0, w), p999(rgb.view()))
                };
                let small = work.join(format!("scan_{i:03}.npy"));
                write_npy(&small, &rgb.slice(s![..;STEP, ..;STEP, ..]).as_standard_layout())?;
                let preview = work.join(format!("scan_{i:03}.jpg"));
                let quick = quick_invert(rgb.view(), h.max(w).div_ceil(PREVIEW_PX).max(1), base, found);
                drop(rgb);
                output::write_jpeg(&preview, quick.view(), 90, None)?;
                let d = done.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                emit(progress, &format!("Read {d}/{n}"), d as f64 / n as f64);
                Ok(Scan { source: f.clone(), small, preview, h, w, camera, pakon, base, found })
            })
            .collect()
    });
    scans.into_iter().collect()
}

/// `a` resized to `w` columns (and rows in proportion), bilinear.
fn resize_to_width(a: ArrayView3<u16>, w: usize) -> Array3<u16> {
    let (h0, w0, _) = a.dim();
    let h = rows_at_width(h0, w0, w);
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

/// The rows `a` gets once [`resize_to_width`] brings its `w0` columns to `w` (`h0` when it is that wide).
fn rows_at_width(h0: usize, w0: usize, w: usize) -> usize {
    if w0 == w {
        h0
    } else {
        ((h0 as f64 * w as f64 / w0 as f64).round() as usize).max(1)
    }
}

/// Decode each scan again, cut it to its box and write the ribbon to `ribbon` (.npy, u16, rows × cols × 3):
/// portrait boxes turned to landscape, every frame scaled to the widest one's width (boxes of different sizes
/// keep all of their picture; a frame as wide as the widest is not resampled), its film base scaled to the
/// Pakon's. [`DECODERS`] raws at a time; each frame goes to the file as it is done.
pub fn assemble(scans: &[Scan], boxes: &[Crop], ribbon: &Path, layout: Layout, progress: Option<Progress>) -> Result<Built, String> {
    if boxes.len() != scans.len() {
        return Err(format!("{} boxes for {} scans", boxes.len(), scans.len()));
    }
    let n = scans.len();
    let boxes: Vec<Crop> = scans.iter().zip(boxes).map(|(s, b)| b.clamp(s.h, s.w)).collect();
    // clearly portrait only (along the ribbon: clearly landscape): a square 6x6 frame stays as it is
    let turned: Vec<bool> = boxes
        .iter()
        .map(|b| {
            let (h, w) = (b.y1 - b.y0, b.x1 - b.x0);
            if layout.along {
                w * 10 > h * 11
            } else {
                h * 10 > w * 11
            }
        })
        .collect();
    // each box's (rows, cols) once laid on the ribbon
    let upright = |b: &Crop, t: bool| if t { (b.x1 - b.x0, b.y1 - b.y0) } else { (b.y1 - b.y0, b.x1 - b.x0) };
    let cols = boxes.iter().zip(&turned).map(|(b, &t)| upright(b, t).1).max().unwrap_or(0);
    // every frame's rows known first, so the header goes before the frames
    let heights: Vec<usize> = boxes.iter().zip(&turned).map(|(b, &t)| upright(b, t)).map(|(h0, w0)| rows_at_width(h0, w0, cols)).collect();
    let mut frames = vec![];
    let mut rows = 0usize;
    for (i, &h) in heights.iter().enumerate() {
        if i > 0 {
            rows += layout.gap;
        }
        frames.push((rows, rows + h));
        rows += h;
    }
    // the clear film between frames: the film base, as the ribbon holds it
    let fill = ribbon_base(scans).map(|v| v.round().clamp(0.0, 65535.0) as u16);

    // scanner files share the roll's film base (the median of their own); a Pakon's raws keep their counts
    let scan: Vec<&Scan> = scans.iter().filter(|s| !s.camera && !s.pakon).collect();
    let roll_base = (!scan.is_empty()).then(|| [0, 1, 2].map(|k| quantile(&mut scan.iter().map(|s| s.base[k]).collect::<Vec<_>>(), 0.5)));

    // camera photos: the roll's median density per channel, about which [`CHANNEL`] scales
    let inner: Vec<Crop> = boxes.iter().map(|b| b.inset(layout.measure_inset)).collect();
    let bases = box_bases(scans, &inner)?;
    let (pivot, mid, hi) = camera_median(scans, &inner, &bases)?;
    let span = hi - mid;

    // frame `i` on the ribbon: its rows of interleaved R, G, B
    let frame = |i: usize| -> Result<Vec<u16>, String> {
        let st = &scans[i];
        let (full, _) = decode(&st.source)?;
        if full.dim().0 != st.h || full.dim().1 != st.w {
            return Err(format!("{}: changed since the folder was opened", st.source.display()));
        }
        let b = boxes[i];
        let tilted = (b.angle != 0.0).then(|| cut_turned(full.view(), b));
        let mut v = match &tilted {
            Some(t) => t.view(),
            None => full.slice(s![b.y0..b.y1, b.x0..b.x1, ..]),
        };
        if turned[i] {
            v.swap_axes(0, 1);
            if layout.along {
                // counter-clockwise, its long side along the ribbon: the export's usual 90 turns it back
                v.invert_axis(Axis(0));
            } else {
                // clockwise to landscape; the saved edit turns it back counter-clockwise (270)
                v.invert_axis(Axis(1));
            }
        }
        let resized = (v.dim().1 != cols).then(|| resize_to_width(v, cols));
        let a = resized.as_ref().map_or(v, |r| r.view());
        let h = heights[i];
        debug_assert_eq!(a.dim().0, h);
        let base = if st.camera { bases[i] } else { roll_base.unwrap_or(st.base) };
        let m = if st.camera { CHANNEL } else { [1.0; 3] };
        let mut buf = vec![0u16; cols * 3 * h];
        if st.pakon {
            buf.par_chunks_mut(cols * 3).enumerate().for_each(|(y, row)| {
                for x in 0..cols {
                    for c in 0..3 {
                        row[x * 3 + c] = a[(y, x, c)];
                    }
                }
            });
            return Ok(buf);
        }
        buf.par_chunks_mut(cols * 3).enumerate().for_each(|(y, row)| {
            for x in 0..cols {
                let d = [0, 1, 2].map(|c| pivot[c] + m[c] * ((base[c].max(1.0) / (a[(y, x, c)] as f32).max(1.0)).log10() - pivot[c]));
                let d = if st.camera { boost(d, mid, span) } else { d };
                for c in 0..3 {
                    row[x * 3 + c] = counts_for_density(c, d[c]).clamp(0.0, 65535.0) as u16;
                }
            }
        });
        Ok(buf)
    };

    let f = std::fs::File::create(ribbon).map_err(|e| format!("{}: {e}", ribbon.display()))?;
    let mut out = std::io::BufWriter::with_capacity(1 << 22, f);
    let io = |e: std::io::Error| format!("{}: {e}", ribbon.display());
    out.write_all(&npy_header(&[rows, cols, 3])).map_err(io)?;
    let pool = rayon::ThreadPoolBuilder::new().num_threads(DECODERS).build().map_err(|e| e.to_string())?;
    let mut bytes = vec![];
    for start in (0..n).step_by(DECODERS) {
        let end = (start + DECODERS).min(n);
        emit(progress, &format!("Framing {end}/{n}"), start as f64 / n as f64);
        let done: Vec<Result<Vec<u16>, String>> = pool.install(|| (start..end).into_par_iter().map(frame).collect());
        for (k, buf) in done.into_iter().enumerate() {
            if start + k > 0 && layout.gap > 0 {
                bytes.clear();
                for _ in 0..layout.gap * cols {
                    bytes.extend(fill.iter().flat_map(|v| v.to_le_bytes()));
                }
                out.write_all(&bytes).map_err(io)?;
            }
            for chunk in buf?.chunks(1 << 20) {
                bytes.clear();
                bytes.extend(chunk.iter().flat_map(|v| v.to_le_bytes()));
                out.write_all(&bytes).map_err(io)?;
            }
        }
    }
    out.flush().map_err(io)?;
    // the turn that puts each frame upright: across the ribbon, back from portrait; along it, the export's 90
    // does that for a frame laid there, and one already along it (portrait, square) needs a turn back
    let turns = turned
        .iter()
        .map(|&t| match (layout.along, t) {
            (false, true) | (true, false) => 270,
            _ => 0,
        })
        .collect();
    Ok(Built { rows, cols, frames, turns })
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
pub fn prescan(env: &Env, scans: &[Scan], boxes: &[Crop], film: FilmKind, fmt: Format, layout: Layout, progress: Option<Progress>) -> Result<(Meta, Built), String> {
    std::fs::create_dir_all(&env.work_dir).map_err(|e| format!("{}: {e}", env.work_dir.display()))?;
    env.clear_work(false);
    let _ = std::fs::remove_file(env.ir_ribbon_path());
    let _ = std::fs::remove_file(env.ir_noise_path());
    let framing = |s: &str, p: f64| emit(progress, s, 0.9 * p);
    let built = assemble(scans, boxes, &env.ribbon_path(), layout, Some(&framing))?;
    let meta = meta(env, &built, ribbon_base(scans), film, fmt, layout.measure_inset, progress)?;
    Ok((meta, built))
}

/// The Pakon's planar raws in `dir`, by name (its other files left out).
pub fn planar_files(dir: &Path) -> Vec<PathBuf> {
    raw_files(dir).into_iter().filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("raw")) && is_planar(p)).collect()
}

/// A folder of a Pakon's planar raws (its saves of frames without colour correction) as a roll, nothing else
/// in it: each raw one frame, whole, in the Pakon's own counts. Gives the roll's [`Meta`] (its frames in
/// order on the ribbon, `centres`) and each frame's rows.
pub fn planar_roll(env: &Env, dir: &Path, film: FilmKind, progress: Option<Progress>) -> Result<(Meta, Vec<usize>), String> {
    let files = planar_files(dir);
    if files.is_empty() {
        return Err(format!("no Pakon planar raws in {}", dir.display()));
    }
    std::fs::create_dir_all(&env.work_dir).map_err(|e| format!("{}: {e}", env.work_dir.display()))?;
    let reading = |s: &str, p: f64| emit(progress, s, 0.3 * p);
    let scans = stage(&files, &env.work_dir, Some(&reading))?;
    let boxes: Vec<Crop> = scans.iter().map(|s| s.found).collect();
    // laid as a scan's frames: long side along the ribbon, 2 mm of clear film between 36 mm frames
    let long = scans.iter().map(|s| s.h.max(s.w)).max().unwrap_or(0);
    let layout = Layout { gap: long / 18, along: true, ..Layout::default() };
    let framing = |s: &str, p: f64| emit(progress, s, 0.3 + 0.7 * p);
    let (meta, built) = prescan(env, &scans, &boxes, film, Format::Full, layout, Some(&framing))?;
    Ok((meta, built.widths()))
}

/// The preview strip's height (pakon-roll's).
const PREVIEW_H: f64 = 500.0;

/// The roll's [`Meta`] from its ribbon: the boxes placed, the roll balance, a preview strip.
fn meta(env: &Env, built: &Built, base: [f32; 3], film: FilmKind, fmt: Format, inset: f32, progress: Option<Progress>) -> Result<Meta, String> {
    let npy = Npy::open(&env.ribbon_path())?;
    let rgb = npy.view3()?;
    let (rows, cols) = (built.rows, built.cols);
    let centres: Vec<i64> = built.frames.iter().map(|&(a, b)| ((a + b) / 2) as i64).collect();
    let frame_w = built.widths().into_iter().max().unwrap_or(rows);
    // from one frame to the next (gaps between them included)
    let mut steps: Vec<f32> = centres.windows(2).map(|c| (c[1] - c[0]) as f32).collect();
    let pitch = if steps.is_empty() { frame_w } else { quantile(&mut steps, 0.5).round() as usize };

    emit(progress, "Rendering preview", 0.92);
    let ds = ((rows as f64 / 20000.0).ceil() as usize).max((cols as f64 / PREVIEW_H).round() as usize).max(1);
    let small = rgb.slice(s![..;ds, ..;ds, ..]).to_owned();
    let oem = env.oem_path();
    let base = base.map(|v| v as f64);
    let mut rpd_balance = None;
    let (sba_dpi, scene_dmin) = match &oem {
        Some(o) => (
            sba::dpi_for(&sba::sba_dir(&env.repo), None, None, sba::SOURCE_NEGATIVE_35).ok(),
            env.sba_dmin.then(|| picture::film_base_rpd(base, &o.negmat, &o.lut)),
        ),
        None => (None, None),
    };
    let pos = match &oem {
        Some(o) => {
            // as a scan's strip: the roll's mean scene balance over its frames
            let (out, bal) = pakon_roll::oem_strip(env, rgb, small.view(), &centres, frame_w as i64, inset, o, sba_dpi.as_deref(), scene_dmin, film.grey());
            rpd_balance = Some(bal);
            out
        }
        None => fallback::invert_c41(small.view(), base.map(|v| v as f32), &colour::c41_lut()),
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
        pitch,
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
        leader: None,
        duty_ratio: None,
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

    #[test]
    fn planar_raw_from_open_pakon_reads_back() {
        // open-pakon's "Pakon RAWs" export, opened here: the counts come back as they were (to the 4 a step)
        let dir = std::env::temp_dir().join(format!("planar-folder-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = Array3::from_shape_fn((4, 6, 3), |(y, x, c)| (300 + 4 * (2000 + 2300 * y + 900 * x + 1000 * c)) as u16);
        let raw = dir.join("frame_01.raw");
        output::write_planar_raw(&raw, a.view()).unwrap();
        let back = decode_planar(&raw).unwrap().expect("read as a planar raw");
        assert_eq!(back, a);
        std::fs::remove_dir_all(&dir).unwrap();
    }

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
    fn bare_light_is_not_the_film_base() {
        // a frame shot tight: the picture, a band of clear film above and below, sprocket holes in the lower
        // band and a strip past the film's right edge letting the light through (green clipped, no mask)
        let (h, w) = (800usize, 1200usize);
        let light = [34000u16, 65535, 51000];
        let film = [16000u16, 23700, 8100];
        let a = Array3::from_shape_fn((h, w, 3), |(y, x, c)| {
            if x >= 1170 || (y >= 720 && (x % 150) < 60) {
                light[c]
            } else if !(120..680).contains(&y) {
                film[c]
            } else {
                film[c] / 3 + ((x * 7 + y * 3) % 900) as u16 // the picture
            }
        });
        let (b, base) = find_frame_turned(a.view());
        assert_eq!(b.angle, 0.0, "{b:?}");
        let base = base.unwrap();
        assert!((0..3).all(|c| (base[c] - film[c] as f32).abs() < 0.03 * film[c] as f32), "{base:?}");
        assert!(b.x1 <= 1170 && b.y0 >= 120 && b.y1 <= 680, "{b:?}");
    }

    #[test]
    fn film_base_comes_from_inside_the_box() {
        // sprocket holes left of the box let bright, unmasked light through (not clipped); inside the box, the
        // picture and a strip of clear film on its right
        let (h, w) = (800usize, 1200usize);
        let light = [22000u16, 40000, 28000];
        let film = [7000u16, 5000, 1100];
        let a = Array3::from_shape_fn((h, w, 3), |(y, x, c)| {
            if x < 80 && (y % 100) < 50 {
                light[c]
            } else if !(100..1060).contains(&x) {
                film[c]
            } else {
                film[c] / 3 + ((x * 7 + y * 3) % 600) as u16 // the picture
            }
        });
        let dir = std::env::temp_dir().join(format!("pakon-folder-box-base-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let small = dir.join("scan.npy");
        write_npy(&small, &a.slice(s![..;STEP, ..;STEP, ..]).as_standard_layout()).unwrap();
        let st = Scan { source: dir.join("x.raw"), small, preview: dir.join("x.jpg"), h, w, camera: true, pakon: false, base: [light[0] as f32, light[1] as f32, light[2] as f32], found: Crop::straight(0, h, 0, w) };
        let bases = box_bases(&[st], &[Crop::straight(0, h, 100, 1120)]).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert!((0..3).all(|c| (bases[0][c] - film[c] as f32).abs() < 0.03 * film[c] as f32), "{bases:?}");
    }

    #[test]
    fn density_to_counts_keeps_the_black_offset() {
        for c in 0..3 {
            assert!((counts_for_density(c, 0.0) - TARGET[c]).abs() < 1e-3);
        }
        // Equal densities above the base must raise the LUT density equally in every channel through the
        // u16 ribbon encoding and pakon_image's density LUT; without the black offset, red fell into
        // RAW_BLACK at d >= ~1.38 and highlights turned red.
        let lut = colour::c41_lut();
        let m = colour::pos_matrix_default();
        let to_rpd = |d: f32| {
            let px = [0, 1, 2].map(|c| counts_for_density(c, d).clamp(0.0, 65535.0) as u16 as f32);
            colour::rpd(px, &m, &lut, false)
        };
        let base = to_rpd(0.0);
        for d in [1.25f32, 1.5] {
            let got = to_rpd(d);
            let want = 0.25 * 3500.0 * d;
            for c in 0..3 {
                let rise = got[c] - base[c];
                assert!((rise - want).abs() < 5.0, "d={d} ch {c}: {rise} vs {want}");
            }
        }
    }

    #[test]
    fn boost_is_in_full_below_the_median_and_eases_off_above() {
        let (mid, span) = (0.6, 0.8);
        // below the median: GAIN and SPREAD as they were
        let d = [0.3, 0.5, 0.7];
        let dn = 0.5;
        let old = d.map(|c| GAIN * (dn + SPREAD * (c - dn)));
        let got = boost(d, mid, span);
        assert!(got.iter().zip(old).all(|(g, o)| (g - o).abs() < 1e-5), "{got:?} {old:?}");
        // past the span: the colour is the scan's own (no spread), the neutral one rises at slope 1
        let hi = boost([1.4, 1.6, 2.0], mid, span);
        let n = (hi[0] + hi[1] + hi[2]) / 3.0;
        assert!(((hi[2] - n) - (2.0 - 5.0 / 3.0)).abs() < 1e-5, "{hi:?}");
        let further = boost([1.5, 1.7, 2.1], mid, span);
        assert!((further[1] - hi[1] - 0.1).abs() < 1e-5);
        // the neutral tone is continuous and keeps rising through the span
        let grey = |v: f32| boost([v; 3], mid, span)[0];
        let mut last = grey(0.0);
        for k in 1..=300 {
            let v = k as f32 * 0.01;
            let g = grey(v);
            assert!(g > last && g - last < 0.013, "{v}: {last} -> {g}");
            last = g;
        }
    }

    #[test]
    fn clamp_limits_the_angle() {
        assert_eq!(Crop { angle: 80.0, ..Crop::straight(0, 10, 0, 10) }.clamp(100, 100).angle, 45.0);
        assert_eq!(Crop { angle: f32::NAN, ..Crop::straight(0, 10, 0, 10) }.clamp(100, 100).angle, 0.0);
    }
}
