//! Picture framing: where the pictures are on the ribbon (docs/IMAGING.md
//! "Framing"). The placement is `TLB.dll`'s (`FN_iFramePicturesSub`
//! `0x100072c0` and its helpers, PSI 3 3.1.0.28). What counts as film is
//! told in one of two ways, chosen in code by [`METHOD`].

use std::collections::BTreeMap;
use std::ops::Range;

use ndarray::{s, ArrayView3, Axis};
use rayon::prelude::*;

use crate::ansel::picture::BARE_LIGHT;

/// How film is told from the gaps between pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// As `TLB.dll`: whole 8-bit steps and one cutoff for the whole strip.
    Tlb,
    /// Ours: the same brightness unrounded, and a cutoff [`STEADY_STEP`]
    /// above the gap level near each block. A gap one step from the cutoff
    /// cannot move a picture, nor can the scan's overall level.
    Steady,
}

/// The method the app frames with.
pub const METHOD: Method = Method::Tlb;

/// [`Method::Steady`]: how far above the gap level film starts, in 8-bit
/// steps. On three scans of one roll 1.25 to 2.5 gave the same pictures
/// within 20 rows of TLX's.
const STEADY_STEP: f64 = 1.75;

/// A millimetre of film in blocks, at every base: the most that the light's edge can take on a slide.
const LIGHT_EDGE: usize = 11;

/// The A/D black the flat field leaves in.
const BLACK: u64 = crate::RAW_BLACK as u64;

/// Per sensor width: framing block (lines), picture length, pitch.
const GEOMETRY: [(usize, (usize, usize, usize)); 3] = [(2000, (8, 3000, 3206)), (1500, (6, 2250, 2405)), (1000, (4, 1500, 1603))];

/// Picture formats: (length, pitch) as fractions of the full-frame values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Full,
    Half,
    Pano,
}

impl Format {
    pub const ALL: [Format; 3] = [Format::Full, Format::Half, Format::Pano];

    fn fractions(self) -> (f64, f64) {
        match self {
            Format::Full => (1.0, 1.0),
            Format::Half => (0.5, 0.5),
            Format::Pano => (5530.0 / 3000.0, 5736.0 / 3206.0),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Format::Full => "full",
            Format::Half => "half",
            Format::Pano => "pano",
        }
    }
}

/// (block, length, pitch) in ribbon rows; a width with no OEM entry takes
/// the nearest resolution's (the first on a tie, as Python's `min`).
pub fn geometry(width: usize, fmt: Format) -> (usize, usize, usize) {
    let (_, (block, length, pitch)) = *GEOMETRY.iter().min_by_key(|(w, _)| w.abs_diff(width)).unwrap();
    let (kl, kp) = fmt.fractions();
    (block, (length as f64 * kl).round_ties_even() as usize, (pitch as f64 * kp).round_ties_even() as usize)
}

/// Per block of lines and channel, the sum over its lines of the line's mean
/// above black (`FUN_100246d0`, `0x10025877`..`0x100258d6`: every line of
/// the block, the full width, 16-bit scale). A last, incomplete block is
/// left out, as there.
fn block_sums(ribbon: ArrayView3<u16>, block: usize) -> Vec<[u64; 3]> {
    let (rows, cols, _) = ribbon.dim();
    if cols == 0 {
        return Vec::new();
    }
    (0..rows / block)
        .into_par_iter()
        .map(|i| {
            let mut out = [0u64; 3];
            for row in ribbon.slice(s![i * block..(i + 1) * block, .., ..]).axis_iter(Axis(0)) {
                let mut line = [0u64; 3];
                for px in row.axis_iter(Axis(0)) {
                    for (l, &v) in line.iter_mut().zip(px) {
                        *l += (v as u64).saturating_sub(BLACK);
                    }
                }
                for (o, l) in out.iter_mut().zip(line) {
                    *o += l / cols as u64;
                }
            }
            out
        })
        .collect()
}

/// The blocks with film: from the first to the last that is not bare light. `TLB.dll` stores a strip from
/// where the film starts to where it ends; our ribbons have some of the light at both ends, and on a slide it
/// would pass for pictures. A slide's gain takes back the extra light it is scanned with (1.32 times), so the
/// light, clipped, reads about 50000 there, and its clearest film (D 0.15) 45600. All of a ribbon with nothing
/// but light.
fn film(sums: &[[u64; 3]], block: usize, positive: bool) -> Range<usize> {
    let limit = if positive { 64000 * 74 / 100 } else { BARE_LIGHT as u64 - BLACK };
    let is_film = |s: &[u64; 3]| s.iter().any(|&v| v <= limit * block as u64);
    match (sums.iter().position(is_film), sums.iter().rposition(is_film)) {
        (Some(a), Some(b)) => a..b + 1,
        _ => 0..sums.len(),
    }
}

/// The DLL's profile: each channel's block mean cut to 8 bits
/// (`0x10025a7a`), then (R+G+B)/3, inverted for negatives (`FUN_10006870`).
fn profile(sums: &[[u64; 3]], block: usize, positive: bool) -> Vec<i32> {
    sums.iter()
        .map(|s| {
            let m = (s.iter().map(|&v| (v / (block as u64 * 256)).min(255)).sum::<u64>() / 3) as i32;
            if positive { m } else { 255 - m }
        })
        .collect()
}

fn histogram(prof: &[i32]) -> [i64; 256] {
    let mut h = [0i64; 256];
    for &v in prof {
        h[v as usize] += 1;
    }
    h
}

/// FUN_10005d20 mode −1: the level that 2% of the blocks lie at or below,
/// for a strip in which mode 0 finds fewer than two runs.
fn low_level(prof: &[i32]) -> i32 {
    let limit = prof.len() as f64 * 0.02f32 as f64;
    let mut sum = 0;
    histogram(prof).iter().take(250).position(|&v| { sum += v; sum as f64 > limit }).unwrap_or(250) as i32
}

/// FUN_10005d20 mode 0: the first significant histogram peak (the gap
/// level) and a cut just above it.
fn threshold(prof: &[i32]) -> i32 {
    let h = histogram(prof);
    let floor = (prof.len() / 150) as i64;
    let (mut peak, mut pk) = (0usize, 0i64);
    for (i, &hv) in h.iter().enumerate().take(0xfa + 2) {
        if pk > floor && hv < pk * 3 / 5 {
            break;
        }
        if hv > pk {
            pk = hv;
            peak = i;
        }
    }
    let mut lo = peak;
    while lo > 0 && h[lo] >= pk / 20 {
        lo -= 1;
    }
    let (mut hi, top) = (peak, (peak + 50).min(255));
    while hi < top && h[hi] >= pk / 10 {
        hi += 1;
    }
    if (peak - lo) * 4 < hi - peak {
        let mut t = peak;
        while t < 255 && h[t] >= pk / 2 {
            t += 1;
        }
        return t as i32;
    }
    (hi + (hi - peak) / 2) as i32
}

/// Runs of ones: (start, length).
fn runs(ones: &[bool]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < ones.len() {
        if ones[i] {
            let s = i;
            while i < ones.len() && ones[i] {
                i += 1;
            }
            out.push((s, i - s));
        } else {
            i += 1;
        }
    }
    out
}

/// Block lengths of a format: a picture, the pitch, and the run lengths that
/// count as one picture (95% to 115%).
#[derive(Clone, Copy)]
struct Sizes {
    plen: i64,
    pitch: i64,
    lo: i64,
    hi: i64,
}

impl Sizes {
    fn new(plen: usize, pitch: usize) -> Sizes {
        let (plen, pitch) = (plen as i64, pitch as i64);
        Sizes { plen, pitch, lo: plen * 95 / 100, hi: plen * 115 / 100 }
    }
}

/// `FUN_10006140`: the runs above `t`, and in `c` how many are picture-long,
/// longer and shorter. Without a gap before any run it finds none and leaves
/// `c` alone.
fn count(prof: &[i32], t: i32, z: Sizes, c: &mut [usize; 3]) -> Vec<(usize, usize)> {
    let r = runs(&prof.iter().map(|&v| v > t).collect::<Vec<_>>());
    if r.iter().all(|&(s, _)| s == 0) {
        return Vec::new();
    }
    *c = [0; 3];
    for &(_, l) in &r {
        let l = l as i64;
        c[if z.lo < l && l < z.hi { 0 } else if l > z.lo { 1 } else { 2 }] += 1;
    }
    r
}

/// The cutoff of `FN_iFramePicturesSub`: from the first estimate, +2 steps
/// while some runs are too long, then −2 steps while some are too short, as
/// long as the number of picture-long runs does not drop; the best.
fn cutoff(prof: &[i32], z: Sizes) -> i32 {
    let mut c = [0usize; 3];
    let mut t0 = threshold(prof);
    if count(prof, t0, z, &mut c).len() < 2 {
        t0 = low_level(prof);
    }
    let (mut best_n, mut best_t, mut level) = (c[0], t0, c[0]);
    let mut t = t0;
    while 0 < t && t < 0xfa && c[1] > 0 {
        t += 2;
        count(prof, t, z, &mut c);
        if c[0] > best_n {
            (best_n, best_t, level) = (c[0], t, c[0]);
        } else if c[0] < level {
            break;
        }
    }
    t = t0;
    let mut n = count(prof, t, z, &mut c).len();
    level = c[0];
    while 0x19 < t && t < 0x100 && (c[2] > 0 || n <= 1) {
        t -= 2;
        n = count(prof, t, z, &mut c).len();
        if c[0] > best_n {
            (best_n, best_t, level) = (c[0], t, c[0]);
        } else if c[0] < level {
            break;
        }
    }
    best_t
}

/// [`Method::Steady`]: film or gap per block. The gap level near a block is
/// the level that 2% of the blocks within 1.5 pitches lie at or below; open
/// light (negatives only: on slides it reads as picture, as in the DLL) and
/// the blocks next to it are left out of it.
fn steady(sums: &[[u64; 3]], block: usize, positive: bool, pitch: usize) -> Vec<bool> {
    const GUARD: usize = 8;
    const EVERY: usize = 25;
    let n = sums.len();
    let v: Vec<f64> = sums
        .iter()
        .map(|s| {
            let m = s.iter().sum::<u64>() as f64 / (3 * block * 256) as f64;
            if positive { m } else { 255.0 - m }
        })
        .collect();
    let light: Vec<bool> = v.iter().map(|&x| !positive && x < 8.0).collect();
    let usable: Vec<bool> = (0..n).map(|i| !light[i.saturating_sub(GUARD)..(i + GUARD + 1).min(n)].contains(&true)).collect();
    let half = pitch * 3 / 2;
    let mut knots: Vec<(usize, f64)> = Vec::new();
    for c in (0..n).step_by(EVERY) {
        let range = c.saturating_sub(half)..(c + half + 1).min(n);
        let mut w: Vec<f64> = range.filter(|&i| usable[i]).map(|i| v[i]).collect();
        if w.len() >= pitch / 4 {
            let k = w.len() / 50;
            knots.push((c, *w.select_nth_unstable_by(k, f64::total_cmp).1));
        }
    }
    let gap = |i: usize| -> Option<f64> {
        let k = knots.partition_point(|&(c, _)| c <= i);
        match (k.checked_sub(1).map(|k| knots[k]), knots.get(k)) {
            (Some((c0, g0)), Some(&(c1, g1))) => Some(g0 + (g1 - g0) * (i - c0) as f64 / (c1 - c0) as f64),
            (Some((_, g)), None) | (None, Some(&(_, g))) => Some(g),
            (None, None) => None,
        }
    };
    (0..n).map(|i| !light[i] && gap(i).is_some_and(|g| v[i] - g > STEADY_STEP)).collect()
}

/// `FUN_10006630`: whether there is film to frame from `from` towards
/// `bound` (forwards or backwards), judged by the nearest run that way.
fn film_ahead(runs: &[(i64, i64)], from: i64, bound: i64, gap: i64) -> bool {
    if bound > from {
        runs.iter().find(|&&(s, l)| s + l >= from).is_some_and(|&(s, l)| s - from <= 20 * gap || s + l < bound - 10)
    } else {
        bound < from && runs.iter().rev().find(|&&(s, _)| s + 2 * gap <= from).is_some_and(|&(s, l)| from - l - s <= 20 * gap || s > 10)
    }
}

/// `FN_iFramingFindPictures` (`0x10006e70`): picture starts in blocks,
/// sorted, each `plen` blocks long. One slot per half pitch; a later
/// picture takes the place of an earlier one in its slot. A picture at an end
/// of the film may run over it by `room` blocks (before, after).
fn place(ones: &[bool], z: Sizes, room: (i64, i64)) -> Vec<i64> {
    let Sizes { plen, pitch, lo, hi } = z;
    let n = ones.len() as i64;
    let runs: Vec<(i64, i64)> = runs(ones).into_iter().map(|(s, l)| (s as i64, l as i64)).collect();
    let mut pics: BTreeMap<i64, i64> = BTreeMap::new();

    // LookForNicePictures: whole pictures, and two with a lost gap.
    // Nothing starts on the strip's first block.
    for &(s, l) in &runs {
        if lo < l && l < hi {
            let p = (s + (l - plen) / 3).max(1);
            pics.insert((p * 2).div_euclid(pitch), p);
        } else if lo + pitch < l && l < hi + pitch {
            for p in [s + (l - pitch - plen) / 3, s + pitch] {
                pics.insert(p.max(1) * 2 / pitch, p.max(1));
            }
        }
    }
    if pics.is_empty() {
        // FramingBlindlyPlacePictures
        let off = (pitch - plen) / 2;
        return (0..((n - 4) / pitch).max(0)).map(|k| off + k * pitch).collect();
    }

    // LookInBetweenEnds: evenly fill the pictures missing between two found.
    let found: Vec<i64> = pics.values().copied().collect();
    for w in found.windows(2) {
        let span = w[1] - w[0];
        let mut k = span / pitch;
        if span - k * pitch < pitch / 4 {
            k -= 1;
        }
        for j in 1..=k {
            let p = w[0] + j * (span / (k + 1));
            pics.insert((p * 2).div_euclid(pitch), p);
        }
    }

    // LookAtEnd / LookAtBeginning: one pitch outward at a time while there
    // is film, where a picture-long window holds the most of it.
    let gap = pitch - plen;
    let mut cum = vec![0i64; ones.len() + 1];
    for (i, &o) in ones.iter().enumerate() {
        cum[i + 1] = cum[i] + o as i64;
    }
    // FN_iFramingEstimatePlacement (0x100064e0); ties nearest the centre
    let estimate = |start: i64| -> Option<i64> {
        (start..start + gap)
            .filter(|&p| p >= -room.0 && p + plen <= n + room.1)
            .max_by_key(|&p| (cum[(p + plen).min(n) as usize] - cum[p.max(0) as usize], -(p - start - gap / 2).abs(), -p))
    };
    // The DLL also places a picture cut off by either end of the strip; our
    // pictures all have the format's length, so those are left out.
    let end = n - 1;
    let mut at = pics.values().max().unwrap() + plen + gap / 2;
    while at < end - plen / 2 && film_ahead(&runs, at, end.min(at + pitch), gap) {
        let whole = end - at >= gap / 2 + pitch;
        let Some(p) = (if whole { estimate(at) } else { Some(at + gap).filter(|p| p + plen <= n + room.1) }) else { break };
        pics.insert((p * 2).div_euclid(pitch), p);
        if !whole {
            break;
        }
        at = p + plen + gap / 2;
    }
    let mut at = pics.values().min().unwrap() - gap / 2;
    while at > 0 && film_ahead(&runs, at, (at - pitch).max(0), gap) {
        let whole = at >= gap / 2 + pitch;
        let Some(p) = (if whole { estimate(at - pitch) } else { Some(at - gap / 2 - plen).filter(|&p| p > -room.0) }) else { break };
        pics.insert((p * 2).div_euclid(pitch), p);
        if !whole {
            break;
        }
        at = p - gap / 2;
    }
    let mut out: Vec<i64> = pics.into_values().collect();
    out.sort();
    out.dedup();
    out
}

/// Framing with [`METHOD`]: (starts, length, pitch) in ribbon rows; each
/// picture is rows `[start, start + length)`. None on a ribbon shorter than that.
pub fn frame_grid(ribbon: ArrayView3<u16>, positive: bool, fmt: Format) -> (Vec<usize>, usize, usize) {
    frame_grid_with(METHOD, ribbon, positive, fmt)
}

/// [`frame_grid`] with a given method.
pub fn frame_grid_with(method: Method, ribbon: ArrayView3<u16>, positive: bool, fmt: Format) -> (Vec<usize>, usize, usize) {
    let (block, length, pitch) = geometry(ribbon.len_of(Axis(1)), fmt);
    let rows = ribbon.len_of(Axis(0));
    if rows < length {
        return (Vec::new(), length, pitch);
    }
    let sums = block_sums(ribbon, block);
    let film = film(&sums, block, positive);
    let light = (film.start, sums.len() - film.end);
    let sums = &sums[film.clone()];
    let z = Sizes::new(length / block, pitch / block);
    let mut ones: Vec<bool> = match method {
        Method::Tlb => {
            let prof = profile(sums, block, positive);
            let t = cutoff(&prof, z);
            prof.iter().map(|&v| v > t).collect()
        }
        Method::Steady => steady(sums, block, positive, pitch / block),
    };
    if positive {
        // the light's edge on a slide: less than a millimetre of it is no picture
        for (s, l) in runs(&ones) {
            if l <= LIGHT_EDGE && (s == 0 && light.0 > 0 || s + l == ones.len() && light.1 > 0) {
                ones[s..s + l].fill(false);
            }
        }
    }
    let gap = z.pitch - z.plen;
    let room = ((light.0 as i64).min(gap), (light.1 as i64).min(gap));
    let row = |p: i64| ((film.start as i64 + p) * block as i64).clamp(0, (rows - length) as i64) as usize;
    let mut s: Vec<usize> = place(&ones, z, room).into_iter().map(row).collect();
    s.sort();
    s.dedup();
    (s, length, pitch)
}

#[cfg(test)]
mod tests {
    use ndarray::Array3;

    use super::*;

    /// A profile of (level, blocks) stretches with one step of noise.
    fn strip(parts: &[(i32, usize)]) -> Vec<i32> {
        let mut x = 0x2545_F491u32;
        let mut out = Vec::new();
        for &(level, n) in parts {
            for _ in 0..n {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                out.push(level + (x >> 16 & 1) as i32);
            }
        }
        out
    }

    const G: i32 = 181;
    /// Strips and where `TLB.dll` itself places the pictures on them.
    type Case = (&'static [(i32, usize)], usize, usize);
    const CASES: [Case; 6] = [
        // four whole pictures
        (&[(G, 300), (200, 377), (G, 22), (215, 375), (G, 26), (190, 380), (G, 20), (230, 374), (G, 200)], 375, 400),
        // the gap between the first two is lost, the fourth is too faint
        (&[(G, 300), (200, 777), (G, 22), (215, 375), (G, 26), (G, 380), (G, 20), (230, 374), (G, 300)], 375, 400),
        // a short run at each end: a leader exposure and a cut last picture
        (&[(G, 10), (210, 250), (G, 25), (200, 376), (G, 24), (215, 375), (G, 26), (190, 300), (G, 700)], 375, 400),
        // film right after the start, where a picture just fits
        (&[(G, 5), (190, 390), (G, 30), (200, 376), (G, 24), (215, 375), (G, 400)], 375, 400),
        // half frames
        (&[(G, 90), (200, 188), (G, 13), (215, 187), (G, 12), (190, 190), (G, 11), (230, 120), (G, 400)], 187, 200),
        // panorama
        (&[(G, 60), (200, 693), (G, 24), (215, 691), (G, 26), (190, 640), (G, 900)], 691, 717),
    ];
    const DLL: [&[i64]; 6] = [
        &[300, 699, 1101, 1500],
        &[300, 700, 1099, 1499, 1900],
        &[285, 685, 1084], // and the cut-off one at 1, 260 long
        &[10, 425, 825],
        &[90, 291, 491, 690],
        &[60, 777, 1494],
    ];

    fn tlb(prof: &[i32], z: Sizes) -> Vec<i64> {
        let t = cutoff(prof, z);
        place(&prof.iter().map(|&v| v > t).collect::<Vec<_>>(), z, (0, 0))
    }

    /// Block sums whose exact profile is `prof`, `shift` 16-bit counts brighter.
    fn sums(prof: &[f64], block: usize, positive: bool, shift: f64) -> Vec<[u64; 3]> {
        prof.iter()
            .map(|&p| [(((if positive { p } else { 255.0 - p }) * 256.0 + shift) * block as f64) as u64; 3])
            .collect()
    }

    #[test]
    fn tlb_places_as_the_dll() {
        for ((parts, plen, pitch), want) in CASES.iter().zip(DLL) {
            assert_eq!(tlb(&strip(parts), Sizes::new(*plen, *pitch)), want, "{parts:?}");
        }
    }

    #[test]
    fn steady_agrees_on_clear_strips() {
        for (parts, plen, pitch) in CASES {
            let prof: Vec<f64> = strip(parts).iter().map(|&v| v as f64).collect();
            let z = Sizes::new(plen, pitch);
            let want = tlb(&strip(parts), z);
            for positive in [false, true] {
                let got = place(&steady(&sums(&prof, 8, positive, 0.0), 8, positive, pitch), z, (0, 0));
                assert_eq!(got.len(), want.len(), "{parts:?}: {got:?} {want:?}");
                assert!(got.iter().zip(&want).all(|(a, b)| (a - b).abs() <= 2), "{parts:?}: {got:?} {want:?}");
            }
        }
    }

    /// Clear film within a step of a whole number: which of two whole values
    /// it reads as depends on the scan's level, and `Steady` must not care.
    #[test]
    fn steady_ignores_the_level_of_the_scan() {
        let z = Sizes::new(375, 400);
        let prof: Vec<f64> = [(0.0, 300), (20.0, 376), (0.0, 24), (3.0, 375), (0.0, 25), (30.0, 377), (0.0, 900)]
            .iter()
            .flat_map(|&(v, n)| (0..n).map(move |i| 180.7 + v + if i % 3 == 0 { 0.4 } else { 0.0 }))
            .collect();
        let at = |shift: f64| place(&steady(&sums(&prof, 8, false, shift), 8, false, 400), z, (0, 0));
        let want = at(0.0);
        assert_eq!(want, [300, 700, 1100]);
        for shift in (-1024..=1024).step_by(32) {
            assert_eq!(at(shift as f64), want, "shift {shift}");
        }
    }

    #[test]
    fn steady_leaves_out_open_light() {
        let z = Sizes::new(375, 400);
        let parts = [(3, 400), (G, 300), (200, 376), (G, 24), (215, 375), (G, 300), (3, 500)];
        let prof: Vec<f64> = strip(&parts).iter().map(|&v| v as f64).collect();
        assert_eq!(place(&steady(&sums(&prof, 8, false, 0.0), 8, false, 400), z, (0, 0)), [700, 1100]);
    }

    /// Every line of a block counts, 300 comes off, and each channel is cut
    /// to 8 bits before the three are averaged.
    #[test]
    fn profile_as_the_dll() {
        let mut rib = Array3::<u16>::from_elem((10, 5, 3), 300);
        rib.slice_mut(s![0..4, .., 0]).fill(300 + 40 * 256);
        rib.slice_mut(s![4..8, .., 0]).fill(300 + 43 * 256 - 1);
        rib.slice_mut(s![0..8, .., 1]).fill(300 + 256 - 1);
        rib.slice_mut(s![0..8, .., 2]).fill(100);
        let s = block_sums(rib.view(), 8);
        assert_eq!(s.len(), 1); // the two lines left over are no block
        assert_eq!(profile(&s, 8, true), [41 / 3]);
        assert_eq!(profile(&s, 8, false), [255 - 41 / 3]);
    }

    #[test]
    fn frame_grid_in_rows() {
        // Base 4: 4 lines a block; a slide and a negative
        for positive in [false, true] {
            let (gap, pic) = if positive { (400, 9000) } else { (20000, 9000) };
            let mut rib = Array3::<u16>::from_elem((5200, 1000, 3), gap);
            for s in [400, 2003] {
                rib.slice_mut(s![s..s + 1500, .., ..]).fill(pic);
            }
            for m in [Method::Tlb, Method::Steady] {
                let (starts, len, pitch) = frame_grid_with(m, rib.view(), positive, Format::Full);
                assert_eq!((len, pitch), (1500, 1603));
                assert_eq!(starts.len(), 2, "{m:?} {positive} {starts:?}");
                assert!(starts.iter().zip([400usize, 2003]).all(|(a, b)| a.abs_diff(b) <= 8), "{m:?} {positive} {starts:?}");
            }
        }
    }

    #[test]
    fn short_strips() {
        for m in [Method::Tlb, Method::Steady] {
            for rows in [0, 3, 40, 1500, 1700] {
                let rib = Array3::<u16>::from_elem((rows, 1000, 3), 9000);
                let (starts, len, _) = frame_grid_with(m, rib.view(), false, Format::Full);
                assert!(starts.iter().all(|s| s + len <= rows), "{m:?} {rows} {starts:?}");
            }
        }
    }

    /// A ribbon at Base 16 of (level, blocks) stretches.
    fn ribbon(parts: &[(u16, usize)]) -> Array3<u16> {
        let levels: Vec<u16> = parts.iter().flat_map(|&(v, n)| std::iter::repeat_n(v, 8 * n)).collect();
        Array3::from_shape_fn((levels.len(), 2000, 3), |(y, _, _)| levels[y])
    }

    /// A slide's open gate is as bright as a picture, and its leader is black: no pictures there.
    #[test]
    fn no_pictures_in_a_slides_open_gate() {
        // the light at full scale, and as a slide's gain leaves it; with a half-lit edge too
        for (light, edge) in [(64300, 0), (49700, 0), (49700, 4)] {
            let full = [(light, 25), (20000, edge), (400, 380 - edge), (9000, 375), (400, 25), (9000, 375), (400, 450 - edge), (20000, edge), (light, 25)];
            let half = [(light, 25), (20000, edge), (400, 220 - edge), (9000, 187), (400, 13), (9000, 187), (400, 220 - edge), (20000, edge), (light, 25)];
            for m in [Method::Tlb, Method::Steady] {
                assert_eq!(frame_grid_with(m, ribbon(&full).view(), true, Format::Full).0, [405 * 8, 805 * 8], "{m:?} {light} {edge}");
                assert_eq!(frame_grid_with(m, ribbon(&half).view(), true, Format::Half).0, [245 * 8, 445 * 8], "{m:?} {light} {edge}");
            }
        }
    }

    /// Clear slide film is not the light: a picture on it is found where it is.
    #[test]
    fn a_slides_clear_leader_is_film() {
        let sums = |v: u16| block_sums(ribbon(&[(49700, 5), (v, 20), (49700, 5)]).view(), 8);
        assert_eq!(film(&sums(45600), 8, true), 5..25);
        assert_eq!(film(&sums(50000), 8, true), 0..30, "nothing but light");
    }

    #[test]
    fn a_strip_of_one_negative() {
        let strip = ribbon(&[(64300, 25), (19500, 50), (11800, 375), (19500, 5), (64300, 25)]);
        for m in [Method::Tlb, Method::Steady] {
            assert_eq!(frame_grid_with(m, strip.view(), false, Format::Full).0, [75 * 8], "{m:?}");
        }
        // B&W film on a clear base, nearly as bright as the light
        let strip = ribbon(&[(64300, 25), (56000, 50), (25000, 375), (56000, 50), (64300, 25)]);
        for m in [Method::Tlb, Method::Steady] {
            assert_eq!(frame_grid_with(m, strip.view(), false, Format::Full).0, [75 * 8], "{m:?}");
        }
    }

    /// The film's end is not the ribbon's: a last picture that the cut takes a little of is still whole on the
    /// ribbon, and gets its place.
    #[test]
    fn a_picture_may_run_a_little_over_the_films_end() {
        let strip = ribbon(&[(64300, 25), (19500, 50), (11800, 375), (19500, 25), (11800, 368), (64300, 25)]);
        assert_eq!(frame_grid_with(Method::Tlb, strip.view(), false, Format::Full).0, [75 * 8, 473 * 8]);
        let strip = ribbon(&[(64300, 25), (11800, 368), (19500, 25), (11800, 375), (19500, 50), (64300, 25)]);
        assert_eq!(frame_grid_with(Method::Tlb, strip.view(), false, Format::Full).0, [26 * 8, 418 * 8]);
        // shorter than `lo` (356): placed only by LookAtBeginning / LookAtEnd using `room`
        let strip = ribbon(&[(64300, 25), (11800, 355), (19500, 25), (11800, 375), (19500, 50), (64300, 25)]);
        assert_eq!(frame_grid_with(Method::Tlb, strip.view(), false, Format::Full).0, [6 * 8, 405 * 8]);
        let strip = ribbon(&[(64300, 25), (19500, 50), (11800, 375), (19500, 25), (11800, 355), (19500, 15), (64300, 25)]);
        assert_eq!(frame_grid_with(Method::Tlb, strip.view(), false, Format::Full).0, [75 * 8, 487 * 8]);
    }

    #[test]
    fn no_pictures_on_an_empty_or_short_ribbon() {
        for m in [Method::Tlb, Method::Steady] {
            assert!(frame_grid_with(m, Array3::zeros((4, 0, 3)).view(), false, Format::Full).0.is_empty());
            assert!(frame_grid_with(m, Array3::zeros((4000, 0, 3)).view(), false, Format::Full).0.is_empty());
            let short = ribbon(&[(20000, 1), (9000, 361)]);
            assert!(frame_grid_with(m, short.view(), false, Format::Full).0.is_empty());
        }
    }
}
