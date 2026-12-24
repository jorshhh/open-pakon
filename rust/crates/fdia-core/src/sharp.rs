//! Port of fdia/chain/sharpness_np.py (FDIA Film Hyper-Sharpness YMIX). Python is the reference: keep this in step with it.
//!
//! `ymix` takes h*w*3 little-endian u16 codes (0..1023) and a level -3..+5, and returns the same
//! layout. It follows `sharpness_np.py` step by step, including its border handling, so the output is
//! meant to be bit-identical.

use std::f64::consts::PI;

const PARAM_LEN: usize = 0x2ede;

/// Fuji's sharpness data, passed in by the caller (nothing is compiled in): `stat` is the static head of every
/// parameter block (`sharp_static.bin`); `fuji` the print/monitor blocks (`hyper_sharp_fuji.bin`), needed only for
/// sharp codes >= [`FUJI_CODE`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Tables<'a> {
    pub stat: &'a [u8],
    pub fuji: Option<&'a [u8]>,
}

fn put_i16(p: &mut [u8], off: usize, v: i16) {
    p[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

fn get_i16(p: &[u8], off: usize) -> i32 {
    i16::from_le_bytes([p[off], p[off + 1]]) as i32
}

/// Python's `round()` on a float: halves go to the even neighbour.
fn pyround(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// Port of `sharp_param`: the 0x2ede-byte parameter block for a level.
/// Fuji's real print/monitor structs ([`Tables::fuji`]), baked by tools/reference/hyper_sharp_fuji.py (layout in its
/// docstring).
const FUJI_STRUCT: usize = 0x3000;
/// The only bytes that differ between Fuji blocks; the file is block 0 followed by this slice of each block.
const FUJI_VAR: (usize, usize) = (0x15b0, 0x25b0);
/// Sharp codes >= FUJI_CODE select a Fuji print block (sharpness_np.fuji_code); smaller ones are sharp_param levels.
pub const FUJI_CODE: i64 = 1000;

/// Sharp_Scnrng.prf +0x192a rounded cutoffs ((T_i + T_{i+1}) / 2 + 1) for FUN_10008a54 across all 7 profile slots.
pub const FUJI_SLOT_CUTOFFS: [(i64, i64, i64); 7] = [
    (222, 145, 79),   // slot 0: FilmKind 2, 3, 6 or 1 portrait (non-print)
    (222, 145, 79),   // slot 1: FilmKind 2, 3, 6 or 1 portrait (print)
    (258, 161, 83),   // slot 2: FilmKind 0 or 1 landscape (non-print)
    (258, 161, 83),   // slot 3: FilmKind 0 or 1 landscape (print; baked in hyper_sharp_fuji.bin)
    (294, 214, 131),  // slot 4: present in Sharp_Scnrng.prf, unused by FUN_10008108
    (329, 238, 157),  // slot 5: FilmKind 4, 5 portrait
    (328, 256, 197),  // slot 6: FilmKind 4, 5 landscape
];

/// sharpness_np.fuji_slot: profile threshold slot (0..6) selected by FdiaSetup FUN_10008108 ('Scnrng', print).
pub fn fuji_slot(kind: i64, portrait: bool) -> usize {
    match kind {
        2 | 3 | 6 => 1,
        1 => if portrait { 1 } else { 3 },
        4 | 5 => if portrait { 5 } else { 6 },
        _ => 3,
    }
}

/// sharpness_np.fuji_exposure_class: integer exposure class (0, -1, -2, -3) from +0x68 and FilmKind.
pub fn fuji_exposure_class(feature: i64, kind: i64, portrait: bool) -> i64 {
    let (c0, c1, c2) = FUJI_SLOT_CUTOFFS[fuji_slot(kind, portrait)];
    if feature <= 0 || feature < c2 { -3 }
    else if feature < c1 { -2 }
    else if feature < c0 { -1 }
    else { 0 }
}

/// sharpness_np.fuji_feature68: FS_STRUCT_FEATURE_DATA +0x68 on Fuji's UNDER_OVER=(True, 0) scale from our uo=0 analysis.
pub fn fuji_feature68(nega_ref: &[u8], t_own: i64, words_g: i64) -> Result<i64, String> {
    let i16_at = |o: usize| -> Result<i64, String> {
        nega_ref.get(o..o + 2)
            .map(|s| i16::from_le_bytes([s[0], s[1]]) as i64)
            .ok_or_else(|| format!("ValueError: NegaRefParam too short ({} bytes, need {})", nega_ref.len(), o + 2))
    };
    if words_g == 0 {
        return Ok(t_own - i16_at(0x3a)?);
    }
    let _ = i16_at(138 + 2 * 4095)?;
    let h = i16_at(0x32)?;
    if !(0..4096).contains(&h) {
        return Err(format!("ValueError: NegaRefParam h={} out of 0..4095", h));
    }
    let idx = (h + t_own - words_g).clamp(0, 4095) as usize;
    Ok(i16_at(138 + 2 * idx)? - i16_at(138 + 2 * (h as usize))?)
}

/// sharpness_np.fuji_code: one integer sharp code (>= 1000) for a Fuji print block.
pub fn fuji_code(step: i64, under: i64, exposure_class: i64) -> Result<i64, String> {
    if !(-3..=3).contains(&step) || !(-2..=0).contains(&under) || !(-3..=0).contains(&exposure_class) {
        return Err(format!("ValueError: ({step}, {under}, {exposure_class})"));
    }
    Ok(FUJI_CODE + 100 * -exposure_class + 10 * -under + step + 3)
}

/// sharpness_np.sharp_block: the parameter block for a sharp code.
pub fn param_for(code: i64, t: Tables) -> Result<Vec<u8>, String> {
    if code < FUJI_CODE { return sharp_param_block(code, t.stat); }
    let fuji = t.fuji.ok_or_else(|| format!("sharp code {code} needs hyper_sharp_fuji.bin"))?;
    let c = code - FUJI_CODE;
    let (ci, ui, si) = (c / 100, (c / 10) % 10, c % 10);
    if !(0..=3).contains(&ci) || !(0..=2).contains(&ui) || !(0..=6).contains(&si) {
        return Err(format!("ValueError: bad Fuji sharp code {code}"));
    }
    let i = (ci * 21 + ui * 7 + si) as usize;
    let (lo, hi) = FUJI_VAR;
    let n = hi - lo;
    if fuji.len() < FUJI_STRUCT + (i + 1) * n {
        return Err(format!("hyper_sharp_fuji.bin too short ({} bytes)", fuji.len()));
    }
    let mut p = fuji[..FUJI_STRUCT].to_vec();
    p[lo..hi].copy_from_slice(&fuji[FUJI_STRUCT + i * n..FUJI_STRUCT + (i + 1) * n]);
    Ok(p)
}

/// The parameter block for level `lv`, on `stat` (`sharp_static.bin`).
pub fn sharp_param_block(lv: i64, stat: &[u8]) -> Result<Vec<u8>, String> {
    if stat.is_empty() || stat.len() > PARAM_LEN {
        return Err(format!("sharpness needs sharp_static.bin (got {} bytes)", stat.len()));
    }
    let mut p = vec![0u8; PARAM_LEN];
    p[..stat.len()].copy_from_slice(stat);
    put_i16(&mut p, 0x26b0, 0);
    for (i, w) in [70i16, 56, 28, 8, 1].iter().enumerate() {
        put_i16(&mut p, 0x26b8 + 2 * i, *w);
    }
    put_i16(&mut p, 0x26ce, 2);
    put_i16(&mut p, 0x26d0, 1);
    let clip_v = (60 + 30 * lv.abs()).min(220) as i16;
    put_i16(&mut p, 0x26d8, -clip_v);
    put_i16(&mut p, 0x26da, clip_v);
    let step = PI / 8.0;
    for o in 0..8usize {
        let ang = o as f64 * step;
        let (nx, ny) = (ang.cos(), ang.sin());
        let (tx, ty) = (-ny, nx);
        for k in 0..10usize {
            let t = (k as f64 - 4.5) * 0.4;
            let px = pyround(4.0 + nx + tx * t).clamp(2, 6);
            let py = pyround(3.5 + ny + ty * t).clamp(2, 5);
            let mx = pyround(4.0 - nx + tx * t).clamp(2, 6);
            let my = pyround(3.5 - ny + ty * t).clamp(2, 5);
            let at = |j: usize| 0x13d0 + j * 80 + o * 10 + k;
            p[at(0)] = px as u8;
            p[at(1)] = py as u8;
            p[at(2)] = mx as u8;
            p[at(3)] = my as u8;
            let yx = 4 + (k as i64 % 3 - 1);
            let yy = 3 + (k as i64 / 3 - 1);
            p[at(4)] = yx.clamp(2, 6) as u8;
            p[at(5)] = yy.clamp(2, 5) as u8;
        }
    }
    for i in 0..512usize {
        let ramp = (i as f64 / 96.0).min(1.0);
        let (gm, gf) = if lv > 0 {
            (
                pyround(64.0 + (16 * lv) as f64 * ramp).min(255),
                pyround((4 * lv) as f64 * ramp).min(64),
            )
        } else {
            (pyround(64.0 + (18 * lv) as f64 * (1.0 - 0.5 * ramp)).max(0), 0)
        };
        for c in 0..3 {
            p[0x15b0 + c * 0x200 + i] = gm as u8;
            p[0x1bb0 + c * 0x200 + i] = gf as u8;
        }
        p[0x21b0 + i] = if lv > 0 { pyround(64.0 - 52.0 * ramp) as u8 } else { 64 };
        p[0x23b0 + i] = 8;
    }
    for i in 0..256usize {
        let th = (36 - (i as i16) / 10).max(12);
        for off in [0x26dc, 0x28dc, 0x2adc, 0x2cdc] {
            put_i16(&mut p, off + 2 * i, th);
        }
    }
    Ok(p)
}

/// One image plane, row-major.
pub(crate) struct Plane {
    pub(crate) h: usize,
    pub(crate) w: usize,
    pub(crate) d: Vec<i32>,
}

impl Plane {
    fn at(&self, r: usize, c: usize) -> i32 {
        self.d[r * self.w + c]
    }
}

/// Stage 1: 9-tap separable LPF on one channel, same border rules as `_lpf9`.
fn lpf9(x: &Plane, w: [i32; 5]) -> Plane {
    let (h, wd) = (x.h, x.w);
    let mut v = x.d.clone();
    if h > 8 {
        for r in 4..h - 4 {
            for c in 0..wd {
                v[r * wd + c] = (x.at(r, c) * w[0]
                    + (x.at(r - 1, c) + x.at(r + 1, c)) * w[1]
                    + (x.at(r - 2, c) + x.at(r + 2, c)) * w[2]
                    + (x.at(r - 3, c) + x.at(r + 3, c)) * w[3]
                    + (x.at(r - 4, c) + x.at(r + 4, c)) * w[4])
                    >> 8;
            }
        }
    }
    let mut out = v.clone();
    if wd > 8 && h > 4 {
        for r in 2..h - 2 {
            let s = &v[r * wd..(r + 1) * wd];
            for c in 4..wd - 4 {
                out[r * wd + c] = (s[c] * w[0]
                    + (s[c - 1] + s[c + 1]) * w[1]
                    + (s[c - 2] + s[c + 2]) * w[2]
                    + (s[c - 3] + s[c + 3]) * w[3]
                    + (s[c - 4] + s[c + 4]) * w[4])
                    >> 8;
            }
        }
    }
    Plane { h, w: wd, d: out }
}

/// 3-tap separable LPF, same as `_lpf3_channel` (the horizontal pass is not shifted; the vertical one is).
fn lpf3(ch: &Plane, w0: i32, w1: i32) -> Plane {
    let (h, wd) = (ch.h, ch.w);
    let mut hh = ch.d.clone();
    if wd > 8 {
        for r in 0..h {
            for c in 4..wd - 4 {
                hh[r * wd + c] = w0 * ch.at(r, c) + w1 * (ch.at(r, c - 1) + ch.at(r, c + 1));
            }
        }
    }
    let mut v = hh.clone();
    if h > 2 && wd > 8 {
        for r in 1..h - 1 {
            for c in 4..wd - 4 {
                v[r * wd + c] =
                    (w0 * hh[r * wd + c] + w1 * (hh[(r - 1) * wd + c] + hh[(r + 1) * wd + c])) >> 4;
            }
        }
    }
    Plane { h, w: wd, d: v }
}

/// `_classify_5x5`: orientation 0..7 per pixel.
pub(crate) fn classify(hp: &Plane, q_lut: &[u8], dir_lut: &[u8]) -> Vec<u8> {
    let (h, w) = (hp.h, hp.w);
    let mut out = vec![0u8; h * w];
    let last = q_lut.len() as i32 - 1;
    let mut csum = vec![0i32; w];
    let mut cdif = vec![0i32; w];
    for r in 2..h - 2 {
        for c in 0..w {
            let t2 = hp.at(r - 2, c) + hp.at(r - 1, c);
            let b2 = hp.at(r + 1, c) + hp.at(r + 2, c);
            csum[c] = t2 + hp.at(r, c) + b2;
            cdif[c] = t2 - b2;
        }
        for c in 3..w - 3 {
            let gy = cdif[c - 2] + cdif[c - 1] + cdif[c] + cdif[c + 1] + cdif[c + 2];
            let gx = (csum[c + 1] + csum[c + 2]) - (csum[c - 2] + csum[c - 1]);
            let iy = ((gy.wrapping_mul(0x3333) >> 17) + 0x3ff).clamp(0, last) as usize;
            let ix = ((gx.wrapping_mul(0x3333) >> 17) + 0x3ff).clamp(0, last) as usize;
            out[r * w + c] = dir_lut[q_lut[iy] as usize * 55 + q_lut[ix] as usize];
        }
    }
    out
}

/// One band (or a whole frame) of `sharpness_ymix(src, sharp_param(level))`: h*w*3 LE u16 in, same out.
pub fn ymix(src: &[u8], h: i64, w: i64, level: i64, t: Tables) -> Result<Vec<u8>, String> {
    let (h, w) = (h as usize, w as usize);
    if src.len() != h * w * 3 * 2 {
        return Err(format!("ValueError: cannot reshape array of size {} into shape ({h},{w},3)", src.len() / 2));
    }
    if level == 0 || h <= 12 || w <= 12 {
        return Ok(src.to_vec());
    }
    let p = param_for(level, t)?;
    let n = h * w;
    let mut orig: Vec<Plane> = (0..3).map(|_| Plane { h, w, d: vec![0; n] }).collect();
    for i in 0..n {
        for (c, pl) in orig.iter_mut().enumerate() {
            let o = (i * 3 + c) * 2;
            pl.d[i] = u16::from_le_bytes([src[o], src[o + 1]]) as i32;
        }
    }
    let w9 = [0, 1, 2, 3, 4].map(|i| get_i16(&p, 0x26b8 + 2 * i));
    let q_lut = &p[0..0x800];
    let dir_lut = &p[0x7ff..0x7ff + 55 * 55];
    let raw = |j: usize, o: usize, k: usize| p[0x13d0 + j * 80 + o * 10 + k] as i8 as isize - 4;
    let (w3_0, w3_1) = (get_i16(&p, 0x26ce), get_i16(&p, 0x26d0));
    let (clip_lo, clip_hi) = (get_i16(&p, 0x26d8), get_i16(&p, 0x26da));
    let th_y: Vec<i32> = (0..256).map(|i| get_i16(&p, 0x2cdc + 2 * i)).collect();

    let lp9: Vec<Plane> = orig.iter().map(|x| lpf9(x, w9)).collect();
    let lp3: Vec<Plane> = orig.iter().map(|x| lpf3(x, w3_0, w3_1)).collect();
    let sub = |a: &Plane, b: &Plane| Plane { h, w, d: a.d.iter().zip(&b.d).map(|(x, y)| x - y).collect() };
    let hp9: Vec<Plane> = (0..3).map(|c| sub(&orig[c], &lp9[c])).collect();
    let hp3: Vec<Plane> = (0..3).map(|c| sub(&orig[c], &lp3[c])).collect();
    let lum = |q: &[Plane]| -> Vec<i32> { (0..n).map(|i| (q[0].d[i] + 2 * q[1].d[i] + q[2].d[i]) >> 2).collect() };
    let y9 = lum(&hp9);
    let y3 = lum(&hp3);

    let mut out: Vec<Vec<i32>> = orig.iter().map(|x| x.d.clone()).collect();
    for c in 0..3 {
        let ori = classify(&hp9[c], q_lut, dir_lut);
        let th_c: Vec<i32> = (0..256).map(|i| get_i16(&p, 0x26dc + c * 0x200 + 2 * i)).collect();
        let g_med = &p[0x15b0 + c * 0x200..0x15b0 + c * 0x200 + 512];
        let g_fin = &p[0x1bb0 + c * 0x200..0x1bb0 + c * 0x200 + 512];
        let ym_med = &p[0x21b0..0x21b0 + 512];
        let ym_fin = &p[0x23b0..0x23b0 + 512];
        let hp = &hp9[c];
        for r in 4..h - 4 {
            for col in 4..w - 4 {
                let o = ori[r * w + col] as usize;
                let (mut ap, mut an, mut et) = (0i32, 0i32, 0i32);
                for k in 0..10 {
                    let at = |jr: usize, jc: usize, oo: usize| {
                        ((r as isize + raw(jr, oo, k)) as usize) * w + (col as isize + raw(jc, oo, k)) as usize
                    };
                    ap += hp.d[at(1, 0, o)];
                    an += hp.d[at(3, 2, o)];
                    et += y9[at(5, 4, 0)].abs();
                }
                let e_dir = (ap - an).abs() & 0xFFFF;
                let i = r * w + col;
                let l9 = lp9[c].d[i];
                let or_ = orig[c].d[i];
                let h3 = hp3[c].d[i];
                let (yh9, yh3) = (y9[i], y3[i]);
                let idx_d = (l9 >> 2) as usize;
                let i5 = (e_dir - th_c[idx_d]).clamp(0, 511);
                let i6 = (et - th_y[idx_d]).max(i5).clamp(0, 511);
                let (i5, i6) = (i5 as usize, i6 as usize);
                let wf = ym_fin[i5] as i32;
                let fine = ((g_fin[i6] as i32 * ((yh3 * (64 - wf) + wf * h3) >> 6)) >> 4).clamp(clip_lo, clip_hi);
                let wm = ym_med[i5] as i32;
                let med = (g_med[i6] as i32 * (((yh9 - yh3) * (64 - wm) + wm * ((or_ - h3) - l9)) >> 6)) >> 6;
                out[c][i] = (l9 + h3 + med + fine).clamp(0, 1023);
            }
        }
    }
    let mut res = vec![0u8; n * 6];
    for i in 0..n {
        for c in 0..3 {
            let o = (i * 3 + c) * 2;
            res[o..o + 2].copy_from_slice(&(out[c][i] as u16).to_le_bytes());
        }
    }
    Ok(res)
}
