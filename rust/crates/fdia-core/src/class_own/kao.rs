//! Clean-room translation of the `kao` class-stage module (9 functions, root `0x397c8`).
//!
//! Translated from Ghidra decompiled C and x86 ASM listings.

/// Input image and ROI descriptor corresponding to `param_1` of `FUN_100397c8`.
///
/// Layout in original binary:
/// - `+0x00`: `data` (`u16` pointer, 3-channel interleaved pixels, `width * height * 3` elements)
/// - `+0x04`: `width` (`i16`)
/// - `+0x06`: `height` (`i16`)
/// - `+0x08`: `box_w` (`i16`)
/// - `+0x0a`: `box_h` (`i16`)
/// - `+0x0c`: `center_x` (`i16`)
/// - `+0x0e`: `center_y` (`i16`)
#[derive(Debug, Clone, Copy)]
pub struct KaoImage<'a> {
    pub data: &'a [u16],
    pub width: i16,
    pub height: i16,
    pub box_w: i16,
    pub box_h: i16,
    pub center_x: i16,
    pub center_y: i16,
}

/// 12-byte candidate descriptor corresponding to elements of `param_4` in `FUN_100397c8`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KaoCandidate {
    pub x0: u16,
    pub y0: u16,
    pub x1: u16,
    pub y1: u16,
    pub score: u16,
    pub pad: u16,
}

/// Template images extracted from `param_2` of `FUN_100397c8`:
/// - `small[0..4]` at byte offsets `0xd582`, `0xd64a`, `0xd712`, `0xd7da` (`10x10` `u16` each)
/// - `large[0..4]` at byte offsets `0xd8a2`, `0xdbc2`, `0xdee2`, `0xe202` (`20x20` `u16` each)
#[derive(Debug, Clone)]
pub struct KaoTemplates {
    pub small: [[u16; 100]; 4],
    pub large: [[u16; 400]; 4],
}

impl KaoTemplates {
    /// Byte offset of the first `10x10` template in the dictionary buffer.
    pub const SMALL_OFFSETS: [usize; 4] = [0xd582, 0xd64a, 0xd712, 0xd7da];
    /// Byte offset of the four `20x20` templates in the dictionary buffer.
    pub const LARGE_OFFSETS: [usize; 4] = [0xd8a2, 0xdbc2, 0xdee2, 0xe202];
    /// Minimum byte length required for `from_dict_bytes` (`0xe202 + 20 * 20 * 2`).
    pub const MIN_DICT_BYTES: usize = 0xe522;

    /// Parse `KaoTemplates` from a raw little-endian dictionary byte slice.
    pub fn from_dict_bytes(dict: &[u8]) -> Option<Self> {
        if dict.len() < Self::MIN_DICT_BYTES {
            return None;
        }
        let mut small = [[0u16; 100]; 4];
        for (idx, &off) in Self::SMALL_OFFSETS.iter().enumerate() {
            for (k, slot) in small[idx].iter_mut().enumerate() {
                let p = off + k * 2;
                *slot = u16::from_le_bytes([dict[p], dict[p + 1]]);
            }
        }
        let mut large = [[0u16; 400]; 4];
        for (idx, &off) in Self::LARGE_OFFSETS.iter().enumerate() {
            for (k, slot) in large[idx].iter_mut().enumerate() {
                let p = off + k * 2;
                *slot = u16::from_le_bytes([dict[p], dict[p + 1]]);
            }
        }
        Some(Self { small, large })
    }
}

/// RVA `0x3a540` (`FUN_1003a540`): mean squared difference between two `width x height` `u16` images.
///
/// ASM verification:
/// - `_DAT_101336c8 = 0.0_f64`, `_DAT_101336c0 = 2.0_f64`.
/// - Accumulates `pow((img2[i] - img1[i]) as f64, 2.0_f64)` in `f64` (stored to `f64` each step).
/// - Divides by `(width * height) as f64` and converts with `FLDCW 0xc00` + `FISTP` (truncate toward zero).
pub fn fun_1003a540(img1: &[u16], img2: &[u16], width: i16, height: i16) -> i32 {
    let n = (width as i32) * (height as i32);
    let mut sum = 0.0_f64;
    if n > 0 {
        for i in 0..(n as usize) {
            let diff = (img2[i] as i32) - (img1[i] as i32);
            let sq = (diff as f64).powf(2.0_f64);
            sum += sq;
        }
    }
    (sum / (n as f64)) as i32
}

/// RVA `0x3a61c` (`FUN_1003a61c`): convert 3-channel `u16` image to 1-channel `u16` by `/ 3`.
pub fn fun_1003a61c(src: &[u16], width: i16, height: i16, dst: &mut [u16]) {
    let n = (width as i32) * (height as i32);
    if n > 0 {
        for i in 0..(n as usize) {
            let s = (src[i * 3] as u32) + (src[i * 3 + 1] as u32) + (src[i * 3 + 2] as u32);
            dst[i] = (s / 3) as u16;
        }
    }
}

/// RVA `0x3a76c` (`FUN_1003a76c`): crop inclusive rectangle `[x0..=x1] x [y0..=y1]` from `src`.
pub fn fun_1003a76c(
    src: &[u16],
    src_stride: i16,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    dst: &mut [u16],
) {
    let mut src_idx = x0 + (src_stride as i32) * y0;
    let mut dst_idx = 0usize;
    let mut y = y0;
    if y <= y1 {
        loop {
            if x0 <= x1 {
                for _x in x0..=x1 {
                    dst[dst_idx] = src[src_idx as usize];
                    src_idx += 1;
                    dst_idx += 1;
                }
            }
            let span = ((x1 as i16).wrapping_sub(x0 as i16)).wrapping_add(1) as i32;
            src_idx += (src_stride as i32) - span;
            y += 1;
            if y > y1 {
                break;
            }
        }
    }
}

/// RVA `0x3a864` (`FUN_1003a864`): two-segment piecewise linear contrast stretch using smoothed histogram peak.
///
/// ASM verification:
/// - `_DAT_101336d0 = 80.0_f32`, `_DAT_101336d4 = 100.0_f32`.
/// - Peak search floor is `0` if `80.0_f32 < ((low_sum as f32) / ((low_sum + high_sum) as f32)) * 100.0_f32`, else `350` (`0x15e`).
/// - Slopes and intercepts are computed and stored as `f32`.
/// - `v * slope + intercept` executes `FMUL` + `FADD` on x87 without intermediate `f32` store, then `FLDCW 0xc00` + `FISTP` (truncate toward zero).
pub fn fun_1003a864(
    src: &[u16],
    width: i16,
    height: i16,
    out_low: i32,
    out_mid: i32,
    out_high: i32,
    dst: &mut [u16],
) {
    let n = (width as i32) * (height as i32);
    let thresh = n / 200;

    let mut hist = [0i32; 4096];
    if n > 0 {
        for i in 0..(n as usize) {
            hist[src[i] as usize] += 1;
        }
    }

    let mut low_sum = 0i32;
    let mut high_sum = 0i32;
    for (idx, &count) in hist.iter().enumerate() {
        if idx < 0x15e {
            low_sum += count;
        } else {
            high_sum += count;
        }
    }

    let pct = ((low_sum as f32) / ((low_sum + high_sum) as f32)) * 100.0_f32;
    let min_peak_idx: i32 = if 80.0_f32 < pct { 0 } else { 0x15e };

    let mut best_avg = 0i32;
    let mut peak_idx = 0i32;
    for i in 0..0x1000_i32 {
        let mut sum = 0i32;
        let mut cnt = 0i32;
        for j in (i - 2)..=(i + 2) {
            if (0..0x1000).contains(&j) {
                sum += hist[j as usize];
                cnt += 1;
            }
        }
        let avg = sum / cnt;
        if best_avg <= avg && min_peak_idx <= i {
            best_avg = avg;
            peak_idx = i;
        }
    }

    let mut i1 = 0i32;
    let mut i4 = 0i32;
    let mut cum_lo = 0i32;
    let mut low_cut: i32;
    loop {
        let mut cnt = hist[i4 as usize];
        low_cut = i1;
        i1 = i4;
        if cnt != 0 {
            low_cut = i4;
        }
        loop {
            cum_lo += cnt;
            if thresh < cum_lo {
                break;
            }
            i4 = i1 + 1;
            low_cut = i1;
            if 0xfff < i4 {
                break;
            }
            if cum_lo == 0 {
                break;
            }
            cnt = hist[i4 as usize];
            i1 = i4;
        }
        if thresh < cum_lo || 0xfff < i4 {
            break;
        }
    }

    let mut j1 = 0xfff_i32;
    let mut j4 = 0xfff_i32;
    let mut cum_hi = 0i32;
    let mut high_cut: i32;
    loop {
        let mut cnt = hist[j4 as usize];
        high_cut = j1;
        j1 = j4;
        if cnt != 0 {
            high_cut = j4;
        }
        loop {
            cum_hi += cnt;
            if thresh < cum_hi {
                break;
            }
            j4 = j1 - 1;
            high_cut = j1;
            if j4 < 0 {
                break;
            }
            if cum_hi == 0 {
                break;
            }
            cnt = hist[j4 as usize];
            j1 = j4;
        }
        if thresh < cum_hi || j4 < 0 {
            break;
        }
    }

    let slope1: f32 = ((out_mid - out_low) as f32) / ((peak_idx - low_cut) as f32);
    let intercept1: f32 =
        (((out_mid * low_cut) as f32) - ((out_low * peak_idx) as f32)) / ((low_cut - peak_idx) as f32);
    let slope2: f32 = ((out_high - out_mid) as f32) / ((high_cut - peak_idx) as f32);
    let intercept2: f32 =
        (((peak_idx * out_high) as f32) - ((out_mid * high_cut) as f32)) / ((peak_idx - high_cut) as f32);

    if n < 1 {
        return;
    }

    for i in 0..(n as usize) {
        let v = src[i] as i32;
        if v < low_cut {
            dst[i] = out_low as u16;
        } else if high_cut < v {
            dst[i] = out_high as u16;
        } else if v <= peak_idx {
            let mut val = ((v as f32 as f64) * (slope1 as f64) + (intercept1 as f64)) as i32;
            val = val.clamp(0, 0xfff);
            dst[i] = val as u16;
        } else {
            let mut val = ((v as f32 as f64) * (slope2 as f64) + (intercept2 as f64)) as i32;
            val = val.clamp(0, 0xfff);
            dst[i] = val as u16;
        }
    }
}

/// RVA `0x3ad20` (`FUN_1003ad20`): compute 1% low, 99% high, and histogram-peak concentration percentage.
///
/// ASM verification:
/// - `_DAT_101336e8 = 60.0_f64`, `_DAT_101336e0 = 100.0_f64`, `_DAT_101336d8 = 1.0_f64`.
/// - `DAT_10133700` is 16 KiB of zeros in `.rdata` used to initialize `hist[4096]`.
/// - `(60.0_f64 * scale) as i32` uses `FLDCW 0xc00` + `FISTP` (truncate toward zero).
/// - All percentile computations use `f64`.
pub fn fun_1003ad20(
    img: &[u16],
    width: i16,
    height: i16,
    out_low: &mut i32,
    out_pct: &mut i32,
    out_high: &mut i32,
    scale: f64,
) {
    let n = (width as i32) * (height as i32);
    let half_win = (60.0_f64 * scale) as i32;
    let mut hist = [0i32; 4096];

    let w = width as i32;
    let h = height as i32;
    if h > 0 && w > 0 {
        for y in 0..(h as usize) {
            let row = y * (w as usize);
            for x in 0..(w as usize) {
                hist[img[row + x] as usize] += 1;
            }
        }
    }

    *out_pct = 0;
    let mut best_avg = 0i32;
    for i in 0..0x1000_i32 {
        let mut sum = 0i32;
        let mut cnt = 0i32;
        for j in (i - 2)..=(i + 2) {
            if (0..0x1000).contains(&j) {
                sum += hist[j as usize];
                cnt += 1;
            }
        }
        let avg = sum / cnt;
        if best_avg <= avg {
            *out_pct = i;
            best_avg = avg;
        }
    }

    *out_low = 0;
    let total_f = n as f64;
    let mut cum = 0i32;
    for (i, &count) in hist.iter().enumerate() {
        cum += count;
        if 1.0_f64 <= ((cum as f64) / total_f) * 100.0_f64 {
            *out_low = i as i32;
            break;
        }
    }

    *out_high = 0xfff;
    let mut high_val = 0xfff_i32;
    let mut cum_hi = 0i32;
    for i in (0..0x1000_i32).rev() {
        cum_hi += hist[i as usize];
        if 1.0_f64 <= ((cum_hi as f64) / total_f) * 100.0_f64 {
            high_val = i;
            *out_high = high_val;
            break;
        }
    }

    let peak = *out_pct;
    let low_cut = *out_low;
    let mut left = 0i32;
    if half_win > 0 {
        for k in 0..half_win {
            left = peak - k;
            if left == low_cut {
                break;
            }
        }
    }

    let mut right = 0i32;
    if half_win > 0 {
        for k in 0..half_win {
            right = k + peak;
            if right == high_val {
                break;
            }
        }
    }

    let i5 = peak - half_win;
    if i5 < left {
        right = (half_win + left + peak) - i5;
    }
    if right < half_win + peak {
        left = i5 - ((half_win - right) + peak);
    }

    let mut win_sum = 0i32;
    if left <= right {
        for idx in left..=right {
            if (0..0x1000).contains(&idx) {
                win_sum += hist[idx as usize];
            }
        }
    }
    *out_pct = (win_sum * 100) / n;
}

/// RVA `0x3b334` (`FUN_1003b334`): resize `src (src_w x src_h)` into `dst (dst_w x dst_h)`.
///
/// ASM verification (`Make_Reduced_img`):
/// - `_DAT_10137810 = 1.0_f64`, `_DAT_10137808 = 0.5_f64`, `_DAT_10137800 = 0.0_f64`.
/// - Scale factors `fx = (src_w as f32) / (dst_w as f32)` and `fy = (src_h as f32) / (dst_h as f32)`.
/// - Row coordinate product `(y_dst as f32) * fy` is explicitly stored to `f32` (`0x3b5ff`, `0x3b7fb`) before `FISTP` truncation.
/// - Column coordinate product `(x_dst as f32 as f64) * (fx as f64)` stays in x87 53-bit `f64` (`0x3b65f`, `0x3b857`) before `FISTP` truncation.
/// - Box-filter average uses `f64` and `FLDCW 0xc00` + `FISTP qword`.
pub fn fun_1003b334(
    src: &[u16],
    src_w: i16,
    src_h: i16,
    dst: &mut [u16],
    dst_w: i16,
    dst_h: i16,
) {
    let sw = src_w as i32;
    let sh = src_h as i32;
    let dw = dst_w as i32;
    let dh = dst_h as i32;

    let fx: f32 = (sw as f32) / (dw as f32);
    let fy: f32 = (sh as f32) / (dh as f32);
    let one = 1.0_f64;

    if (fx as f64) == one && (fy as f64) == one && dh > 0 {
        for y in 0..(dh as usize) {
            if dw > 0 {
                let d_row = y * (dw as usize);
                let s_row = y * (sw as usize);
                dst[d_row..d_row + dw as usize].copy_from_slice(&src[s_row..s_row + dw as usize]);
            }
        }
    }

    if (fx as f64) > one && (fy as f64) > one {
        let u1 = ((fx as f64) + 0.5_f64) as i32;
        let half_x_hi = u1 / 2;
        let half_x_lo = if (u1 & 1) == 0 {
            half_x_hi - 1
        } else {
            half_x_hi
        };

        let u2 = ((fy as f64) + 0.5_f64) as i32;
        let half_y_hi = u2 / 2;
        let half_y_lo = if (u2 & 1) == 0 {
            half_y_hi - 1
        } else {
            half_y_hi
        };

        if dh < 1 {
            return;
        }
        for y_dst in 0..dh {
            if dw > 0 {
                // `0x3b5ff`: float32 row product stored before truncation.
                let cy = ((y_dst as f32) * fy) as i32;
                let y0 = cy - half_y_lo;
                let y1 = cy + half_y_hi;
                let d_row = (y_dst as usize) * (dw as usize);
                for x_dst in 0..dw {
                    let mut cnt = 0i32;
                    let mut sum = 0.0_f64;
                    if y0 <= y1 {
                        // `0x3b65f`: no intermediate float32 store on column product.
                        let cx = ((x_dst as f32 as f64) * (fx as f64)) as i32;
                        let x0 = cx - half_x_lo;
                        let x1 = cx + half_x_hi;
                        for yy in y0..=y1 {
                            if x0 <= x1 {
                                for xx in x0..=x1 {
                                    let val = if xx >= 0 && xx < sw && yy >= 0 && yy < sh {
                                        cnt += 1;
                                        src[(yy * sw + xx) as usize] as f64
                                    } else {
                                        0.0_f64
                                    };
                                    sum += val;
                                }
                            }
                        }
                    }
                    dst[d_row + (x_dst as usize)] = ((sum / (cnt as f64)) as i64) as u16;
                }
            }
        }
        return;
    }

    if dh < 1 {
        return;
    }
    for y_dst in 0..dh {
        if dw > 0 {
            // `0x3b7fb`: float32 row product stored before truncation.
            let cy = ((y_dst as f32) * fy) as i32;
            let d_row = (y_dst as usize) * (dw as usize);
            for x_dst in 0..dw {
                // `0x3b857`: no intermediate float32 store on column product.
                let cx = ((x_dst as f32 as f64) * (fx as f64)) as i32;
                let val = if cx < 0 || sw <= cx || cy < 0 || sh <= cy {
                    let xx = if cx < sw { cx + 1 } else { cx - 1 };
                    let yy = if cy < sh { cy + 1 } else { cy - 1 };
                    src[(yy * sw + xx) as usize]
                } else {
                    src[(cy * sw + cx) as usize]
                };
                dst[d_row + (x_dst as usize)] = ((val as f64) as i64) as u16;
            }
        }
    }
}

/// RVA `0x3b978` (`FUN_1003b978`): box mean filter with `kernel_size x kernel_size` window.
///
/// ASM verification:
/// - `_DAT_10137820 = 1.0_f64`, `_DAT_10137818 = 0.0_f64`.
/// - Even kernel uses `[c - half + 1 ..= c + half]`; odd kernel uses `[c - half ..= c + half]`.
/// - Mean uses `f64` and `FLDCW 0xc00` + `FISTP qword` (truncate toward zero).
pub fn fun_1003b978(
    src: &[u16],
    width: i16,
    height: i16,
    kernel_size: i32,
    dst: &mut [u16],
) {
    let w = width as i32;
    let h = height as i32;
    let n = w * h;

    if (kernel_size as f64) == 1.0_f64 {
        if n > 0 {
            dst[..(n as usize)].copy_from_slice(&src[..(n as usize)]);
        }
        return;
    }

    let rem = kernel_size % 2;
    if rem == 0 {
        if h <= 0 {
            return;
        }
        let half = kernel_size / 2;
        for y in 0..h {
            if w > 0 {
                let y0 = (y - half) + 1;
                let y1 = y + half;
                let d_row = (y as usize) * (w as usize);
                for x in 0..w {
                    let mut cnt = 0i32;
                    let mut sum = 0.0_f64;
                    if y0 <= y1 {
                        let x0 = (x - half) + 1;
                        let x1 = x + half;
                        for yy in y0..=y1 {
                            if x0 <= x1 {
                                for xx in x0..=x1 {
                                    if xx >= 0 && xx < w && yy >= 0 && yy < h {
                                        cnt += 1;
                                        sum += src[(yy * w + xx) as usize] as f64;
                                    }
                                }
                            }
                        }
                    }
                    dst[d_row + (x as usize)] = ((sum / (cnt as f64)) as i64) as u16;
                }
            }
        }
    } else if rem == 1 && h > 0 {
        let half = kernel_size / 2;
        for y in 0..h {
            if w > 0 {
                let y0 = y - half;
                let y1 = y + half;
                let d_row = (y as usize) * (w as usize);
                for x in 0..w {
                    let mut cnt = 0i32;
                    let mut sum = 0.0_f64;
                    if y0 <= y1 {
                        let x0 = x - half;
                        let x1 = x + half;
                        for yy in y0..=y1 {
                            if x0 <= x1 {
                                for xx in x0..=x1 {
                                    if xx >= 0 && xx < w && yy >= 0 && yy < h {
                                        cnt += 1;
                                        sum += src[(yy * w + xx) as usize] as f64;
                                    }
                                }
                            }
                        }
                    }
                    dst[d_row + (x as usize)] = ((sum / (cnt as f64)) as i64) as u16;
                }
            }
        }
    }
}

/// RVA `0x3bd74` (`FUN_1003bd74`): mean absolute 3x3 neighbor difference metric.
pub fn fun_1003bd74(img: &[u16], width: i16, height: i16) -> i32 {
    let w = width as i32;
    let h = height as i32;
    let mut total = 0i32;

    if h > 0 {
        for y in 0..h {
            if w > 0 {
                let row = y * w;
                for x in 0..w {
                    let mut cnt = 0i32;
                    let mut diff_sum = 0i32;
                    let center = img[(row + x) as usize] as i32;
                    for yy in (y - 1)..=(y + 1) {
                        for xx in (x - 1)..=(x + 1) {
                            if xx >= 0 && xx < w && yy >= 0 && yy < h {
                                cnt += 1;
                                let nb = img[(yy * w + xx) as usize] as i32;
                                diff_sum = diff_sum.wrapping_add(nb - center);
                            }
                        }
                    }
                    total += diff_sum.wrapping_abs() / (cnt - 1);
                }
            }
        }
    }

    total / (w * h)
}

/// RVA `0x397c8` (`FUN_100397c8`): root `kao` candidate evaluation entry point.
///
/// ASM verification:
/// - Central 80% histogram (`0x39a68`–`0x39e2f`): `_DAT_101336a8 = 0.1_f64`, `_DAT_101336a0 = 0.9_f64`,
///   `_DAT_101336b0 = 1.0_f64`, `_DAT_101336b8 = 100.0_f64`, `_DAT_10133698 = 700.0_f64`.
///   Percentiles divide cumulative histogram counts by `box_w * box_h` (NOT the central 80% count).
/// - Candidate crop / template matching: `_DAT_10133690 = 0.2_f64`, `_DAT_10133688 = 1.21_f64`.
/// - Score piecewise mapping:
///   `_DAT_10133668 = -0.012_f64`, `_DAT_10133660 = 160.0_f64`,
///   `_DAT_10133680 = -0.00167_f64`, `_DAT_10133678 = 56.7_f64`, `_DAT_10133670 = 20.0_f64`.
pub fn fun_100397c8(
    img: &KaoImage<'_>,
    templates: &KaoTemplates,
    num_candidates: i8,
    candidates: &mut [KaoCandidate],
) -> u32 {
    let width = img.width as i32;
    let height = img.height as i32;
    let box_w = img.box_w as i32;
    let box_h = img.box_h as i32;

    let half_bw = ((box_w - 1) / 2) as i16;
    let roi_x0 = img.center_x.wrapping_sub(half_bw) as i32;
    let roi_x1 = img.center_x.wrapping_add(half_bw) as i32;
    let half_bh = ((box_h - 1) / 2) as i16;
    let roi_y0 = img.center_y.wrapping_sub(half_bh) as i32;
    let roi_y1 = img.center_y.wrapping_add(half_bh) as i32;

    let pix_count = (width as usize) * (height as usize);
    let mut grey = vec![0u16; pix_count * 3];
    let mut buf9 = vec![0u16; pix_count];
    let mut buf10 = vec![0u16; pix_count];
    let mut buf11 = vec![0u16; pix_count];

    fun_1003a61c(img.data, img.width, img.height, &mut grey);

    let box_area = box_w * box_h;
    let mut hist = [0i32; 4096];

    let w_f = width as f64;
    let h_f = height as f64;
    let w_lo = w_f * 0.1_f64;
    let w_hi = w_f * 0.9_f64;
    let h_lo = h_f * 0.1_f64;
    let h_hi = h_f * 0.9_f64;

    if roi_y0 < roi_y1 {
        for y in roi_y0..roi_y1 {
            if roi_x0 < roi_x1 {
                let y_f = y as f64;
                let row = y * width;
                for x in roi_x0..roi_x1 {
                    let x_f = x as f64;
                    if w_lo < x_f && x_f <= w_hi && h_lo < y_f && y_f <= h_hi {
                        let val = grey[(row + x) as usize] as usize;
                        hist[val] += 1;
                    }
                }
            }
        }
    }

    let denom = box_area as f64;
    let mut pct_low = 0xfff_i32;
    let mut cum_lo = 0i32;
    for (i, &count) in hist.iter().enumerate() {
        cum_lo += count;
        if 1.0_f64 <= ((cum_lo as f64) / denom) * 100.0_f64 {
            pct_low = i as i32;
            break;
        }
    }

    let mut pct_high = 0i32;
    let mut cum_hi = 0i32;
    for i in (0..0x1000_i32).rev() {
        cum_hi += hist[i as usize];
        if 1.0_f64 <= ((cum_hi as f64) / denom) * 100.0_f64 {
            pct_high = i;
            break;
        }
    }

    let range = (pct_high - pct_low) + 1;
    let scale = (range as f64) / 700.0_f64;

    let n_cands = num_candidates as i32;
    if n_cands > 0 {
        for cand in candidates.iter_mut().take(n_cands as usize) {
            let mut best_err = 0x7fff_ffff_i32;
            let mut small_flag = 0i32;

            let cx0 = cand.x0 as i32;
            let cy0 = cand.y0 as i32;
            let cx1 = cand.x1 as i32;
            let cy1 = cand.y1 as i32;
            let cw = ((cx1 - cx0 + 1) as i16) as i32;
            let ch = ((cy1 - cy0 + 1) as i16) as i32;

            let (tmpls, kernel_size, tw, th): ([&[u16]; 4], i32, i32, i32) =
                if cw < 0x14 && ch < 0x14 {
                    small_flag = 1;
                    (
                        [
                            &templates.small[0],
                            &templates.small[1],
                            &templates.small[2],
                            &templates.small[3],
                        ],
                        3,
                        10,
                        10,
                    )
                } else {
                    (
                        [
                            &templates.large[0],
                            &templates.large[1],
                            &templates.large[2],
                            &templates.large[3],
                        ],
                        5,
                        20,
                        20,
                    )
                };

            fun_1003a76c(&grey, img.width, cx0, cy0, cx1, cy1, &mut buf9);

            let mut out_low = 0i32;
            let mut out_pct = 0i32;
            let mut out_high = 0i32;
            fun_1003ad20(
                &buf9,
                cw as i16,
                ch as i16,
                &mut out_low,
                &mut out_pct,
                &mut out_high,
                scale,
            );
            let diff_score = fun_1003bd74(&buf9, cw as i16, ch as i16);

            let final_score: u16;
            if out_pct > 8 && out_pct < 0x53 && diff_score > 10 && diff_score < 0x37 {
                for iter in 0..=1_i32 {
                    let iter_f = iter as f64;
                    let dx = ((cw as f64 * 0.2_f64) * iter_f) as i32;
                    let dy = ((0.2_f64 * ch as f64) * iter_f) as i32;

                    fun_1003a76c(&grey, img.width, cx0 + dx, cy0 + dy, cx1 - dx, cy1 - dy, &mut buf9);

                    let crop_w = (cw - dx * 2) as i16;
                    let crop_h = (ch - dy * 2) as i16;
                    fun_1003b334(&buf9, crop_w, crop_h, &mut buf10, tw as i16, th as i16);
                    fun_1003b978(&buf10, tw as i16, th as i16, kernel_size, &mut buf11);
                    fun_1003a864(&buf11, tw as i16, th as i16, 0x164, 0x28a, 0x30b, &mut buf10);

                    let e0 = fun_1003a540(&buf10, tmpls[0], tw as i16, th as i16);
                    let e1 = fun_1003a540(&buf10, tmpls[1], tw as i16, th as i16);
                    let e2 = fun_1003a540(&buf10, tmpls[2], tw as i16, th as i16);
                    let e3 = fun_1003a540(&buf10, tmpls[3], tw as i16, th as i16);

                    let mut m = best_err;
                    if e0 < m {
                        m = e0;
                    }
                    if e1 < m {
                        m = e1;
                    }
                    if e2 < m {
                        m = e2;
                    }
                    if e3 < m {
                        m = e3;
                    }
                    best_err = m;
                }

                if small_flag == 1 {
                    best_err = ((best_err as f64) * 1.21_f64) as i32;
                }

                if best_err < 0 {
                    final_score = 0x14;
                    cand.score = final_score;
                } else if best_err < 0x1388 {
                    final_score = 0x64;
                    cand.score = final_score;
                } else if best_err < 0x2710 {
                    final_score = (((best_err as f64) * -0.012_f64 + 160.0_f64) as i64) as u16;
                    cand.score = final_score;
                } else if best_err < 0x55f0 {
                    let v = (best_err as f64) * -0.00167_f64 + 56.7_f64;
                    if v < 20.0_f64 {
                        final_score = 0x14;
                        cand.score = final_score;
                    } else {
                        final_score = (v as i64) as u16;
                        cand.score = final_score;
                    }
                } else {
                    final_score = 0x14;
                    cand.score = final_score;
                }
            } else if out_pct >= 0x53 || diff_score >= 0x37 {
                final_score = 4;
                cand.score = final_score;
            } else if out_pct <= 8 || diff_score <= 10 {
                final_score = 1;
                cand.score = final_score;
            } else {
                final_score = cand.score;
            }

            if final_score == 10 {
                break;
            }
        }
    }

    0
}

/// Convenience wrapper accepting raw dictionary bytes (`param_2` from the binary) directly.
///
/// Returns `0` on success, or `0x11` if `dict` is shorter than `KaoTemplates::MIN_DICT_BYTES`.
pub fn fun_100397c8_from_dict(
    img: &KaoImage<'_>,
    dict: &[u8],
    num_candidates: i8,
    candidates: &mut [KaoCandidate],
) -> u32 {
    match KaoTemplates::from_dict_bytes(dict) {
        Some(templates) => fun_100397c8(img, &templates, num_candidates, candidates),
        None => 0x11,
    }
}
