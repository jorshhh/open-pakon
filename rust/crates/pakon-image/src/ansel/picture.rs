//! What the analyses look at: a frame shrunk to a small 12-bit RPD picture, and the strip's film base.

use ndarray::{s, Array3, ArrayView3, Axis};
use rayon::prelude::*;

use super::sba::GRID_H;
use crate::colour::{self, Matrix};
use crate::stats;

/// The landscape analysis image of the retired Python pipeline ([`analysis_image`]).
pub const ANALYSIS_W: usize = 192;
pub const ANALYSIS_H: usize = 128;

/// Exact `stats::percentile` over a `[u32; 65536]` histogram of `u16` samples.
fn hist_percentile_u16(hist: &[u32; 65536], n: usize, pct: f64) -> f32 {
    if n == 0 {
        return f32::NAN;
    }
    let vi = (n - 1) as f64 * (pct / 100.0);
    let i = vi.floor() as usize;
    let g = vi - i as f64;
    let want_hi = (i + 1).min(n - 1);
    let (mut acc, mut lo, mut hi) = (0usize, 0f32, 0f32);
    let mut got_lo = false;
    for (val, &cnt) in hist.iter().enumerate() {
        if cnt == 0 {
            continue;
        }
        acc += cnt as usize;
        if !got_lo && acc > i {
            lo = val as f32;
            got_lo = true;
        }
        if acc > want_hi {
            hi = val as f32;
            break;
        }
    }
    let d = hi - lo;
    if g >= 0.5 { hi - d * (1.0 - g) as f32 } else { lo + d * g as f32 }
}

/// The retired Python pipeline's film base ([`strip_film_base`] is the OEM's): per channel the level
/// the brightest 0.1% of samples exceed, over the central 3/4 of the width,
/// on the clear film between the film's arrival (the first row below 90% of
/// the open gate) and the first frame. Raw 16-bit (R, G, B), or None when
/// that stretch is shorter than `min_mm`.
pub fn film_base(ribbon: ArrayView3<u16>, first_frame: usize, rows_per_mm: f64, margin_mm: f64, min_mm: f64) -> Option<[f64; 3]> {
    let w = ribbon.len_of(Axis(1));
    let (c0, c1) = (w / 8, w - w / 8);
    let ff = first_frame.min(ribbon.len_of(Axis(0)));
    if ff == 0 || c0 >= c1 {
        return None;
    }
    let mut row = vec![0f32; c1 - c0];
    let row_mean = |r: usize, buf: &mut [f32]| -> f32 {
        for (o, x) in buf.iter_mut().zip(c0..c1) {
            *o = ribbon[(r, x, 1)] as f32;
        }
        stats::pairwise_sum(buf) / buf.len() as f32
    };
    let k = ((2.0 * rows_per_mm) as usize).max(1).min(ff);
    let mut head = Vec::with_capacity(k);
    let mut gate = f32::NEG_INFINITY;
    for r in 0..k {
        let m = row_mean(r, &mut row);
        gate = gate.max(m);
        head.push(m);
    }
    let thr = (0.9 * gate as f64) as f32;
    let first = head.iter().position(|&v| v < thr).or_else(|| (k..ff).find(|&r| row_mean(r, &mut row) < thr))?;
    let m = (margin_mm * rows_per_mm) as i64;
    let (r0, r1) = (first as i64 + m, first_frame as i64 - m);
    if ((r1 - r0) as f64) < min_mm * rows_per_mm {
        return None;
    }
    let seg = ribbon.slice(s![r0 as usize..r1 as usize, c0..c1, ..]);
    let mut hists: [Box<[u32; 65536]>; 3] = std::array::from_fn(|_| Box::new([0u32; 65536]));
    let total = seg.len_of(Axis(0)) * seg.len_of(Axis(1));
    for row_view in seg.outer_iter() {
        if let Some(sl) = row_view.as_slice() {
            for px in sl.chunks_exact(3) {
                hists[0][px[0] as usize] += 1;
                hists[1][px[1] as usize] += 1;
                hists[2][px[2] as usize] += 1;
            }
        } else {
            for px in row_view.outer_iter() {
                hists[0][px[0] as usize] += 1;
                hists[1][px[1] as usize] += 1;
                hists[2][px[2] as usize] += 1;
            }
        }
    }
    Some(std::array::from_fn(|c| hist_percentile_u16(&hists[c], total, 99.9) as f64))
}

/// The scan line's width on the film, in micrometres (TLB.dll `0x10011d1a`).
const SCAN_WIDTH_UM: usize = 23700;

/// A line whose every channel is brighter than this on average is the bare light, not film: 95 % of the open
/// gate's 64000. (Clear C-41 film passes a third of the light, B&W film on a clear base up to nine tenths.)
pub(crate) const BARE_LIGHT: u32 = 300 + 64000 * 95 / 100;

/// The weights of the `n x n` pixels TLB.dll sums into one lo-res pixel, in 1/65536: its tables for a line of
/// 2000 (`0x10066160`), 1500 (`0x10066260`) and 1000 pixels (`0x10066120`), the middle ones heaviest. They are
/// the same in PSI 2.4's. Any other `n` (camera photos) gets an even average.
fn lores_weights(n: usize) -> Vec<u32> {
    // the top left quarter; the rest mirrors it
    let quarter: &[u32] = match n {
        8 => &[496, 571, 645, 695, 571, 695, 843, 964, 645, 843, 1159, 1555, 695, 964, 1555, 3478],
        6 => &[945, 1146, 1310, 1146, 1575, 2113, 1310, 2113, 4725],
        4 => &[2451, 3289, 3289, 7354],
        _ => {
            // whole numbers that add up to 65536
            let upto = |i: usize| (i * 65536 / (n * n)) as u32;
            return (0..n * n).map(|i| upto(i + 1) - upto(i)).collect();
        }
    };
    let near = |v: usize| v.min(n - 1 - v);
    (0..n * n).map(|i| quarter[near(i / n) * (n / 2) + near(i % n)]).collect()
}

/// One row of TLB.dll's lo-res picture from its `n` scan lines (`0x100246d0`): the weighted sum of each block of
/// the OEM's 14-bit samples (black taken off), cut to a whole number.
fn lores_row(lines: ArrayView3<u16>, weights: &[u32]) -> Vec<[u16; 3]> {
    let n = lines.len_of(Axis(0));
    let mut sums = vec![[0u32; 3]; lines.len_of(Axis(1)) / n];
    for (line, w) in lines.outer_iter().zip(weights.chunks_exact(n)) {
        for (x, px) in line.outer_iter().enumerate() {
            let acc = &mut sums[x / n];
            (0..3).for_each(|c| acc[c] += w[x % n] * (px[c].saturating_sub(300) >> 2) as u32);
        }
    }
    sums.iter().map(|s| s.map(|v| (v >> 16) as u16)).collect()
}

/// A strip's film base as TLB.dll measures it (`FN_bFindTmax`, `0x10005ae0`), raw 16-bit (R, G, B). On the
/// lo-res picture ([`LORES_COLS`]), over the central 3/4 of the width and six frame `pitch`es from half an
/// inch into the film, or to half an inch before its end on a shorter strip, pictures and all: per channel the
/// level that more than 0.1 % of the pixels reach. (The OEM gives up on a channel at 0x3fff, which its weights, a
/// little under 1 in all, never reach: a clipped channel keeps its level there too.) None for a strip the OEM finds too short (a pitch, an inch and 16 lo-res rows).
///
/// `strip` is the strip's rows, flat-fielded with the open gate at ~64300, and may have the open gate at either
/// end: the film runs from the first to the last row that is not bare light, and the rows within a millimetre of
/// bare light are left out.
pub fn strip_film_base(strip: ArrayView3<u16>, pitch: usize) -> Option<[f64; 3]> {
    let (rows, width, _) = strip.dim();
    let n = (width / LORES_COLS).max(1);
    let (cols, height, pitch) = (width / n, rows / n, pitch / n);
    let inch = 25400 * cols / SCAN_WIDTH_UM;
    let weights = lores_weights(n);
    let row = |y: usize| -> Vec<[u16; 3]> {
        let row = lores_row(strip.slice(s![y * n..(y + 1) * n, ..cols * n, ..]), &weights);
        row[cols / 8..cols / 8 + cols * 6 / 8].to_vec()
    };
    let bare = |row: &[[u16; 3]]| (0..3).all(|c| row.iter().map(|p| p[c] as u32).sum::<u32>() / row.len().max(1) as u32 > (BARE_LIGHT - 300) >> 2);

    let film = (0..height).find(|&y| !bare(&row(y)))?;
    let film_end = (film..height).rfind(|&y| !bare(&row(y)))? + 1;
    if film_end - film < pitch + inch + 16 {
        return None;
    }
    let start = film + inch / 2;
    let end = start + (6 * pitch).min(film_end - film - inch);
    let mm = (inch as f64 / 25.4).ceil() as usize;
    // with a millimetre more at both ends, to know the light there
    let from = start.saturating_sub(mm);
    let lores: Vec<_> = (from..(end + mm).min(height)).into_par_iter().map(row).collect();
    let light: Vec<bool> = lores.iter().map(|r| bare(r)).collect();
    let mut hists = vec![[0u32; 3]; 0x4000];
    let mut samples = 0;
    for (y, r) in lores.iter().enumerate().take(end - from).skip(start - from) {
        if light[y.saturating_sub(mm)..(y + mm + 1).min(light.len())].contains(&true) {
            continue;
        }
        samples += r.len() as u32;
        for px in r {
            (0..3).for_each(|c| hists[px[c].min(0x3fff) as usize][c] += 1);
        }
    }
    if samples == 0 {
        return None;
    }
    Some(std::array::from_fn(|c| {
        let mut above = 0;
        let top = (0..0x4000).rev().find(|&v| {
            above += hists[v][c];
            above > samples / 1000
        });
        (300 + 4 * top.unwrap_or(0)) as f64
    }))
}

/// numpy's `np.rint` for f32 (round half to even).
fn rint(x: f32) -> f32 {
    x.round_ties_even()
}

/// A raw (R, G, B) film base -> 12-bit RPD, the frames' conversion.
pub fn film_base_rpd(base: [f64; 3], negmat: &Matrix, lut: &[f32]) -> [i64; 3] {
    let px = base.map(|v| rint(v as f32).clamp(0.0, 65535.0) as u16 as f32);
    colour::rpd(px, negmat, lut, false).map(|v| (v as f64).round_ties_even() as i64)
}

/// A frame crop (raw 16-bit RGB) -> the retired Python pipeline's analysis image: landscape,
/// area-averaged to ANALYSIS_H x ANALYSIS_W in raw space, then 12-bit RPD.
pub fn analysis_image(raw: ArrayView3<u16>, negmat: &Matrix, lut: &[f32]) -> Array3<i16> {
    analysis_image_sized(raw, negmat, lut, ANALYSIS_H, ANALYSIS_W)
}

/// Columns of TLB.dll's lo-res picture at every base (a scan line of 2000, 1500 or 1000 pixels).
pub const LORES_COLS: usize = 250;

/// A frame's strip crop (raw 16-bit RGB: rows along the film, as scanned) -> the picture TLB.dll hands PSI 3
/// (`PIAnselAddScene`): its lo-res buffer, 250 columns and as many rows as the frame gives (375 for a full
/// frame), the strip crop turned half round; then 12-bit RPD. Ansel lays its sample grid over the picture as
/// it comes, so the turn is part of the result. (TLB.dll's `AnselOrientation` setting, 270 unless changed,
/// keeps the buffer as it lies.) Each pixel is the OEM's weighted sum of a block ([`lores_weights`]), centred; not
/// before the frame's dust removal.
///
/// A sliver of a frame, with fewer rows than the balance's grid ([`GRID_H`]), gets that many.
pub fn lores_image(raw: ArrayView3<u16>, negmat: &Matrix, lut: &[f32]) -> Array3<i16> {
    let (rh, rw, _) = raw.dim();
    let n = (rw / LORES_COLS).max(1);
    lores_rows(raw, n, if rh == 0 { 0 } else { (rh / n).max(GRID_H) }, negmat, lut)
}

/// [`lores_image`] of `h` rows from blocks of `n x n` pixels: the middle of a longer crop; in a shorter one the
/// blocks overlap, evenly from end to end.
fn lores_rows(raw: ArrayView3<u16>, n: usize, h: usize, negmat: &Matrix, lut: &[f32]) -> Array3<i16> {
    let (rh, rw, _) = raw.dim();
    let w = rw / n;
    let x0 = (rw - n * w) / 2;
    let top = |k: usize| if n * h <= rh { (rh - n * h) / 2 + k * n } else { k * rh.saturating_sub(n) / (h - 1).max(1) };
    let weights = lores_weights(n);
    let mut small = Array3::<u16>::zeros((h, w, 3));
    for (i, mut out) in small.outer_iter_mut().enumerate() {
        let top = top(h - 1 - i);
        let row = if top + n <= rh {
            lores_row(raw.slice(s![top..top + n, x0..x0 + n * w, ..]), &weights)
        } else {
            // not one block long: the last line again
            let lines: Vec<usize> = (0..n).map(|k| k.min(rh - 1)).collect();
            lores_row(raw.slice(s![.., x0..x0 + n * w, ..]).select(Axis(0), &lines).view(), &weights)
        };
        for (mut o, level) in out.outer_iter_mut().zip(row.iter().rev()) {
            (0..3).for_each(|c| o[c] = 300 + 4 * level[c]);
        }
    }
    colour::rpd_image(small.view(), negmat, lut).mapv(|v| rint(v) as i16)
}

/// PSI 2.4 KCDFS thumbnail geometry: the OEM's lo-res rect is 250 x 375 (portrait; landscape here).
/// 250/24 and 375/36 divide to 10 inside createAlgData, so it samples 92 % of the frame, against
/// 81 % with 128 x 192.
pub const KCDFS_H: usize = 250;
pub const KCDFS_W: usize = 375;

/// [`analysis_image`] at an explicit landscape size `h x w`. A full frame's KCDFS thumbnail is not averaged but
/// TLB.dll's one lo-res picture ([`lores_image`]), a quarter round from how PSI 3 gets it. A frame up to an eighth
/// shorter or longer counts as full, and gives `h x w` too.
pub fn analysis_image_sized(raw: ArrayView3<u16>, negmat: &Matrix, lut: &[f32], h: usize, w: usize) -> Array3<i16> {
    let (rh, rw, _) = raw.dim();
    let rotated = rh > rw;
    let (ah, aw) = if rotated { (rw, rh) } else { (rh, rw) };
    let (sy, sx) = (ah / h, aw / w);
    let full = |n: usize| rw / n == LORES_COLS && (rh / n).abs_diff(KCDFS_W) <= KCDFS_W / 8;
    if rotated && (h, w) == (KCDFS_H, KCDFS_W) && matches!(sy, 4 | 6 | 8) && full(sy) {
        let mut thumb = lores_rows(raw, sy, w, negmat, lut);
        thumb.invert_axis(Axis(0));
        thumb.swap_axes(0, 1);
        return thumb.as_standard_layout().into_owned();
    }
    let (y0, x0) = ((ah - sy * h) / 2, (aw - sx * w) / 2);
    let count = (sy * sx) as f32;
    let mut small = Array3::<u16>::zeros((h, w, 3));

    // When `sy * sx <= 256`, the exact integer sum of up to 256 `u16`s is at most `256 * 65535 < 2^24`,
    // which `f32` represents exactly. Accumulating in contiguous row-major order of `raw` is therefore
    // bit-identical to `y`-then-`x` `f32` summation while avoiding 12 KB cache-strided reads.
    if sy > 0 && sx > 0 && sy * sx <= 256 {
        if let Some(sl) = raw.as_slice() {
            let mut sums = vec![[0u32; 3]; h * w];
            if rotated {
                // rot90: a[ay, ax, c] == raw[ax, rw - 1 - ay, c]
                // ay in y0..y0 + h*sy -> col = rw - 1 - ay; ax in x0..x0 + w*sx -> row = ax.
                let col_hi = rw - 1 - y0;
                for j in 0..w {
                    let row_start = x0 + j * sx;
                    for rr in row_start..row_start + sx {
                        let base = rr * rw * 3;
                        for i in 0..h {
                            let c_end = col_hi - i * sy;
                            let c_start = c_end + 1 - sy;
                            let acc = &mut sums[i * w + j];
                            let mut p = base + c_start * 3;
                            for _ in 0..sy {
                                acc[0] += sl[p] as u32;
                                acc[1] += sl[p + 1] as u32;
                                acc[2] += sl[p + 2] as u32;
                                p += 3;
                            }
                        }
                    }
                }
            } else {
                for i in 0..h {
                    let row_start = y0 + i * sy;
                    for rr in row_start..row_start + sy {
                        let base = rr * rw * 3;
                        for j in 0..w {
                            let c_start = x0 + j * sx;
                            let acc = &mut sums[i * w + j];
                            let mut p = base + c_start * 3;
                            for _ in 0..sx {
                                acc[0] += sl[p] as u32;
                                acc[1] += sl[p + 1] as u32;
                                acc[2] += sl[p + 2] as u32;
                                p += 3;
                            }
                        }
                    }
                }
            }
            let out_sl = small.as_slice_mut().expect("contiguous");
            for (dst, s) in out_sl.chunks_exact_mut(3).zip(&sums) {
                dst[0] = rint(s[0] as f32 / count).clamp(0.0, 65535.0) as u16;
                dst[1] = rint(s[1] as f32 / count).clamp(0.0, 65535.0) as u16;
                dst[2] = rint(s[2] as f32 / count).clamp(0.0, 65535.0) as u16;
            }
            return colour::rpd_image(small.view(), negmat, lut).mapv(|v| rint(v) as i16);
        }
    }

    // Fallback (strided view or large blocks > 256 px): fused 3-channel pass in exact `y`-then-`x` order.
    let a = if rotated {
        let mut v = raw;
        v.swap_axes(0, 1);
        v.invert_axis(Axis(0));
        v
    } else {
        raw
    };
    for i in 0..h {
        for j in 0..w {
            let mut s = [0.0f32; 3];
            for y in 0..sy {
                for x in 0..sx {
                    let (yy, xx) = (y0 + i * sy + y, x0 + j * sx + x);
                    s[0] += a[(yy, xx, 0)] as f32;
                    s[1] += a[(yy, xx, 1)] as f32;
                    s[2] += a[(yy, xx, 2)] as f32;
                }
            }
            for c in 0..3 {
                small[(i, j, c)] = rint(s[c] / count).clamp(0.0, 65535.0) as u16;
            }
        }
    }
    colour::rpd_image(small.view(), negmat, lut).mapv(|v| rint(v) as i16)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RPD = density: `1` on the diagonal.
    fn identity() -> Matrix {
        std::array::from_fn(|r| std::array::from_fn(|c| (r == c) as u8 as f32))
    }

    /// The DLL's tables: mirrored both ways, and what they add up to.
    #[test]
    fn lores_weights_are_the_dlls() {
        for (n, sum, corner, middle) in [(8usize, 65496, 496, 3478), (6, 65532, 945, 4725), (4, 65532, 2451, 7354)] {
            let w = lores_weights(n);
            let at = |y: usize, x: usize| w[y * n + x];
            assert_eq!((w.len(), w.iter().sum::<u32>()), (n * n, sum));
            assert_eq!((at(0, 0), at(n / 2, n / 2 - 1)), (corner, middle));
            for (y, x) in (0..n).flat_map(|y| (0..n).map(move |x| (y, x))) {
                assert_eq!((at(y, x), at(y, x)), (at(x, y), at(n - 1 - y, x)), "{n}: ({y}, {x})");
            }
        }
        let row = |n: usize, y: usize| lores_weights(n)[y * n..(y + 1) * n].to_vec();
        assert_eq!(row(8, 2), [645, 843, 1159, 1555, 1555, 1159, 843, 645]);
        assert_eq!(row(6, 1), [1146, 1575, 2113, 2113, 1575, 1146]);
        assert_eq!(row(4, 0), [2451, 3289, 3289, 2451]);
    }

    /// One bright pixel counts by where it is in its block, for PSI 3's picture and KCDFS's alike.
    #[test]
    fn lores_weighs_a_pixel_by_its_place() {
        let lut: Vec<f32> = (0..16384).map(|i| i as f32).collect();
        for ((y, x), want) in [((8, 16), 496 * 16000 >> 16), ((11, 20), 3478 * 16000 >> 16), ((14, 19), 964 * 16000 >> 16)] {
            let mut raw = Array3::from_elem((3000, 2000, 3), 300u16);
            raw.slice_mut(s![y, x, ..]).fill(64300);
            let lores = lores_image(raw.view(), &identity(), &lut);
            assert_eq!((lores[(373, 247, 0)] as i32, lores.iter().filter(|&&v| v != lores[(0, 0, 0)]).count()), (want, 3), "({y}, {x})");
            let thumb = analysis_image_sized(raw.view(), &identity(), &lut, KCDFS_H, KCDFS_W);
            assert_eq!(thumb[(247, 1, 0)] as i32, want, "({y}, {x})");
        }
    }

    /// Each lo-res pixel is the weighted sum of its block, half round from where the strip has it, at every base
    /// and for a half frame. An even block comes out a hair under its level, as the weights do.
    #[test]
    fn lores_is_the_strip_turned_half_round() {
        let lut: Vec<f32> = (0..16384).map(|i| i as f32).collect();
        for (rows, cols, n, sum) in
            [(3000usize, 2000usize, 8usize, 65496), (2250, 1500, 6, 65532), (1500, 1000, 4, 65532), (1504, 2000, 8, 65496), (192, 128, 1, 65536)]
        {
            let (h, w) = (rows / n, cols / n);
            // the block's number, which the samples in it lie evenly about
            let raw = Array3::from_shape_fn((rows, cols, 3), |(y, x, c)| {
                let even = if (y + x) % 2 == 0 && n > 1 { 40 } else if n > 1 { -40 } else { 0 };
                (300 + 4 * (100 + 5 * (y / n) + 3 * (x / n) + c) as i32 + even) as u16
            });
            let got = lores_image(raw.view(), &identity(), &lut);
            assert_eq!(got.dim(), (h, w, 3));
            for ((y, x, c), &v) in got.indexed_iter() {
                assert_eq!(v as usize, (100 + 5 * (h - 1 - y) + 3 * (w - 1 - x) + c) * sum >> 16, "{rows} x {cols}: ({y}, {x}, {c})");
            }
            // the same from a view that is not contiguous
            let mut wide = Array3::<u16>::zeros((rows, cols + 3, 3));
            wide.slice_mut(s![.., 2..cols + 2, ..]).assign(&raw);
            assert_eq!(lores_image(wide.slice(s![.., 2..cols + 2, ..]), &identity(), &lut), got);
        }
    }

    /// A strip at Base 4: 40 rows of open gate, `film` rows of picture at `level`, the open gate again.
    fn strip(film: usize, level: u16, edit: impl Fn(usize) -> Option<u16>) -> Array3<u16> {
        Array3::from_shape_fn((film + 80, 1000, 3), |(y, _, c)| {
            if y < 40 || y >= film + 40 { 64300 } else { edit(y - 40).unwrap_or(level) + 400 * c as u16 }
        })
    }

    #[test]
    fn film_base_is_measured_over_six_pitches_of_picture() {
        let gap = |from: usize| move |y: usize| (from..from + 60).contains(&y).then_some(20300);
        // one 14-bit step under the strip's own, by the weights
        let base = |v: f64| Some([v - 4.0, v + 396.0, v + 796.0]);
        // half an inch is 133 lo-res rows, 532 at Base 4; six pitches end 9600 rows on
        assert_eq!(strip_film_base(strip(16000, 4300, |_| None).view(), 1603), base(4300.0));
        assert_eq!(strip_film_base(strip(16000, 4300, gap(5000)).view(), 1603), base(20300.0), "a gap between pictures");
        assert_eq!(strip_film_base(strip(16000, 4300, gap(400)).view(), 1603), base(4300.0), "the leader");
        assert_eq!(strip_film_base(strip(16000, 4300, gap(532 + 9600)).view(), 1603), base(4300.0), "the seventh picture");
        // 0.1 % of the rows: two of 2400 lo-res rows are not enough, four are
        let few = |n: usize| move |y: usize| (5000..5000 + 4 * n).contains(&y).then_some(20300);
        assert_eq!(strip_film_base(strip(16000, 4300, few(2)).view(), 1603), base(4300.0));
        assert_eq!(strip_film_base(strip(16000, 4300, few(4)).view(), 1603), base(20300.0));
    }

    #[test]
    fn film_base_is_never_the_open_gate() {
        // six pitches would run on past the film's end, into the gate
        assert_eq!(strip_film_base(strip(6000, 4300, |_| None).view(), 1603), Some([4296.0, 4696.0, 5096.0]));
        // light all through, and film shorter than a pitch, an inch and 16 rows (400 + 267 + 16 at lo-res)
        assert_eq!(strip_film_base(Array3::from_elem((8000, 1000, 3), 64300).view(), 1603), None);
        let bare = |film: usize| strip_film_base(strip(film, 4300, |_| None).slice(s![..film + 40, .., ..]), 1603);
        assert_eq!((bare(4 * 682), bare(4 * 683)), (None, Some([4296.0, 4696.0, 5096.0])));
    }

    /// A clipped channel keeps its level. As "no base" it would be the densest film there is, and the matrix
    /// would pull the other two channels along.
    #[test]
    fn a_clipped_channel_leaves_the_others_alone() {
        let (negmat, lut) = (colour::f135plus_neg_matrix_default(), colour::c41_lut());
        let film = [22000u16, 20000, 15000];
        let base = |clipped: Option<usize>| {
            let mut s = strip(6000, 4300, |_| None);
            for c in 0..3 {
                s.slice_mut(s![40..6040, .., c]).fill(if clipped == Some(c) { 65535 } else { film[c] });
            }
            film_base_rpd(strip_film_base(s.view(), 1603).unwrap(), &negmat, &lut)
        };
        let whole = base(None);
        for c in 0..3 {
            let got = base(Some(c));
            assert!(got[c] < whole[c], "{c}: {got:?} {whole:?}");
            // a brighter channel can only lower the others' base a little
            (0..3).filter(|&o| o != c).for_each(|o| assert!((got[o] - whole[o]).abs() < 100, "{c}: {got:?} {whole:?}"));
        }
    }

    /// Light just before the window counts as much as light just after it.
    #[test]
    fn film_base_keeps_off_light_outside_its_window() {
        // the window is 532..5464; light up to it or from it on, and half-lit rows on the film's side
        let lit = |light: std::ops::Range<usize>, edge: std::ops::Range<usize>| {
            strip_film_base(strip(6000, 4300, |y| if light.contains(&y) { Some(64300) } else { edge.contains(&y).then_some(45000) }).view(), 1603)
        };
        let film = Some([4296.0, 4696.0, 5096.0]);
        assert_eq!(lit(492..532, 532..544), film, "before");
        assert_eq!(lit(5464..5504, 5452..5464), film, "after");
    }

    /// B&W film on a clear base passes up to nine tenths of the light, and is film all the same.
    #[test]
    fn clear_based_film_is_not_the_light() {
        let mut s = strip(6000, 0, |_| None);
        s.slice_mut(s![40..6040, .., ..]).fill(25000);
        for gap in [40, 1643, 3246, 4849] {
            s.slice_mut(s![gap..gap + 103, .., ..]).fill(56000);
        }
        assert_eq!(strip_film_base(s.view(), 1603), Some([55996.0; 3]));
    }

    /// It has no central three quarters.
    #[test]
    fn no_film_base_on_a_line_of_one_pixel() {
        assert_eq!(strip_film_base(Array3::from_elem((20, 1, 3), 4300).view(), 0), None);
    }

    #[test]
    fn film_base_leaves_half_an_inch_at_both_ends_of_a_short_strip() {
        // half an inch is 133 lo-res rows of 4: the window is 532..6000 - 536
        let at = |from: usize| strip_film_base(strip(6000, 4300, |y| (from..from + 40).contains(&y).then_some(20300)).view(), 1603);
        let (film, light) = (Some([4296.0, 4696.0, 5096.0]), Some([20296.0, 20696.0, 21096.0]));
        assert_eq!((at(492), at(532)), (film, light), "the start");
        assert_eq!((at(5424), at(5464)), (light, film), "the end");
    }

    /// It is what KCDFS gets too (PSI 2.4 turns our upright thumbnail a quarter back itself), by TLB.dll's
    /// one lo-res picture.
    #[test]
    fn lores_is_the_kcdfs_thumbnail_a_quarter_round() {
        let lut = colour::c41_lut();
        let raw = Array3::from_shape_fn((3000, 2000, 3), |(y, x, c)| (300 + 4 * (200 + y / 8 * 7 + x / 8 * 11 + 90 * c)) as u16);
        let lores = lores_image(raw.view(), &identity(), &lut);
        let mut thumb = analysis_image_sized(raw.view(), &identity(), &lut, KCDFS_H, KCDFS_W);
        thumb.swap_axes(0, 1);
        thumb.invert_axis(Axis(0));
        assert_eq!(lores, thumb);
    }

    /// Every crop gives a picture the balance can take: a frame cut off by the strip's end at each base, a sliver of
    /// one, and wide camera photos.
    #[test]
    fn every_crop_can_be_balanced() {
        let dir = crate::ansel::sba::sba_dir(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."));
        let lut = colour::c41_lut();
        let crop = |rows: usize, cols: usize| {
            let raw = Array3::from_shape_fn((rows, cols, 3), |(y, x, c)| (9000 + (y * 7 + x * 3) % 9000 + 1500 * c) as u16);
            lores_image(raw.view(), &identity(), &lut)
        };
        let whole = crop(1500, 1000);
        let short = [(960, 2000), (768, 2000), (180, 2000), (5, 2000), (720, 1500), (480, 1000), (2880, 6000), (2304, 6000)];
        for (rows, cols) in short.into_iter().chain((96..600).step_by(4).map(|r| (r, 1000))) {
            let img = crop(rows, cols);
            assert!(img.dim().0 >= GRID_H, "{rows} x {cols}: {:?}", img.dim());
            let r = crate::ansel::sba::roll_balance(&dir, &[whole.clone(), img], "sba-CN-default.dpi", None, None, None);
            assert!(r.is_ok(), "{rows} x {cols}: {:?}", r.err());
        }
    }

    /// Any frame gives KCDFS the size it asks for. One a little short or long is still weighed as TLB.dll does.
    #[test]
    fn kcdfs_always_gets_its_size() {
        let lut: Vec<f32> = (0..16384).map(|i| i as f32).collect();
        for (rows, cols, weighed) in [
            (3000usize, 2000usize, true), (3062, 2000, true), (3240, 2000, true), (2999, 2000, true), (1520, 1000, true), (2250, 1500, true),
            (2400, 1600, false), (1504, 2000, false), (5530, 2000, false),
        ] {
            let mut raw = Array3::from_elem((rows, cols, 3), 300 + 4 * 1000u16);
            let thumb = |raw: &Array3<u16>| analysis_image_sized(raw.view(), &identity(), &lut, KCDFS_H, KCDFS_W);
            let flat = thumb(&raw);
            assert_eq!(flat.dim(), (KCDFS_H, KCDFS_W, 3), "{rows} x {cols}");
            // the weights add up to a hair under 1, an even average to 1
            assert_eq!(flat[(100, 100, 0)] == 999, weighed, "{rows} x {cols}: {}", flat[(100, 100, 0)]);
            // a line in the middle of the crop comes out in the middle (a half frame is not turned)
            raw.slice_mut(s![rows / 2 - 8..rows / 2 + 8, .., ..]).fill(300 + 4 * 9000);
            let t = thumb(&raw);
            let middle = if rows > cols { (100, KCDFS_W / 2, 0) } else { (KCDFS_H / 2, 100, 0) };
            assert!(t[middle] > 1500, "{rows} x {cols}");
        }
    }

    /// Camera photos are averaged evenly, without losing brightness.
    #[test]
    fn even_weights_add_up() {
        for n in [1usize, 2, 3, 5, 7, 12, 24, 33, 40] {
            let w = lores_weights(n);
            assert_eq!((w.len(), w.iter().sum::<u32>()), (n * n, 65536), "{n}");
            assert!(w.iter().max().unwrap() - w.iter().min().unwrap() <= 1, "{n}");
        }
    }
}
