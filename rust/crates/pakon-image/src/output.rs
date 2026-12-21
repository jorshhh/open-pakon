//! Export files (the writers in `web/decode.py` and `make_contact_sheet`):
//! 16-bit TIFFs (raw negative and positive) and 8-bit JPEGs with the film's
//! DX metadata, thumbnails, the preview strip and the contact sheet.

use std::cell::RefCell;
use std::io::Write;
use std::path::Path;

use jpeg_encoder::{ColorType, Encoder, ImageBuffer, JpegColorType, SamplingFactor};
use ndarray::{s, Array3, ArrayView2, ArrayView3, ArrayViewMut2, Axis};

use crate::film::{self, Film};

fn io_err(path: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |e| format!("{}: {e}", path.display())
}

/// Samples of a 16-bit picture: (H, W, 3) RGB or (H, W) grey.
pub enum Picture16<'a> {
    Rgb(ArrayView3<'a, u16>),
    Grey(ArrayView2<'a, u16>),
}

/// One TIFF tag: (tag, type, count, value bytes); types 1 BYTE, 2 ASCII,
/// 3 SHORT, 4 LONG, 7 UNDEFINED.
pub(crate) type Tag = (u16, u16, u32, Vec<u8>);

/// Bytes an IFD of `n` entries takes: the count, the entries and the
/// next-IFD offset.
pub(crate) fn ifd_len(n: usize) -> usize {
    2 + 12 * n + 4
}

/// `tags` as IFD entries, and the data area holding the values longer than
/// 4 bytes (each started on a word boundary), which goes at file offset
/// `data_at`.
pub(crate) fn ifd_entries(tags: &[Tag], data_at: usize) -> (Vec<[u8; 12]>, Vec<u8>) {
    let mut data = Vec::new();
    let entries = tags
        .iter()
        .map(|(tag, ty, count, v)| {
            let mut e = [0u8; 12];
            e[0..2].copy_from_slice(&tag.to_le_bytes());
            e[2..4].copy_from_slice(&ty.to_le_bytes());
            e[4..8].copy_from_slice(&count.to_le_bytes());
            if v.len() > 4 {
                e[8..12].copy_from_slice(&((data_at + data.len()) as u32).to_le_bytes());
                data.extend_from_slice(v);
                if data.len() % 2 == 1 {
                    data.push(0);
                }
            } else {
                e[8..8 + v.len()].copy_from_slice(v);
            }
            e
        })
        .collect();
    (entries, data)
}

/// `entries` as an IFD with no next IFD, onto `out`.
pub(crate) fn push_ifd(out: &mut Vec<u8>, entries: &[[u8; 12]]) {
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    entries.iter().for_each(|e| out.extend_from_slice(e));
    out.extend_from_slice(&0u32.to_le_bytes());
}

/// An uncompressed baseline TIFF, 16 bits per sample, one strip, little
/// endian; with a film, its name as ImageDescription and the XMP packet
/// (tag 700), as `dx.tiff_kwargs` gives tifffile.
pub fn tiff16_bytes(pic: &Picture16, film: Option<&Film>) -> Vec<u8> {
    let mut out = tiff16_header(pic, film);
    out.reserve(tiff16_pixel_len(pic));
    write_tiff16_pixels(&mut out, pic).expect("writing to a Vec does not fail");
    out
}

/// The pixels' byte count in [`tiff16_bytes`].
fn tiff16_pixel_len(pic: &Picture16) -> usize {
    2 * match pic {
        Picture16::Rgb(a) => a.len(),
        Picture16::Grey(a) => a.len(),
    }
}

/// [`tiff16_bytes`] up to its pixels (the header, the IFD and its values).
fn tiff16_header(pic: &Picture16, film: Option<&Film>) -> Vec<u8> {
    let (h, w, spp, photometric) = match pic {
        Picture16::Rgb(a) => (a.len_of(Axis(0)), a.len_of(Axis(1)), 3u16, 2u16),
        Picture16::Grey(a) => (a.nrows(), a.ncols(), 1, 1),
    };
    let pixels = tiff16_pixel_len(pic);

    let mut tags: Vec<Tag> = Vec::new();
    let short = |v: u16| v.to_le_bytes().to_vec();
    let long = |v: u32| v.to_le_bytes().to_vec();
    tags.push((256, 4, 1, long(w as u32)));
    tags.push((257, 4, 1, long(h as u32)));
    tags.push((258, 3, spp as u32, (0..spp).flat_map(|_| 16u16.to_le_bytes()).collect()));
    tags.push((259, 3, 1, short(1)));
    tags.push((262, 3, 1, short(photometric)));
    if let Some(name) = film.and_then(|f| f.name.as_ref()) {
        let mut b = name.as_bytes().to_vec();
        b.push(0);
        tags.push((270, 2, b.len() as u32, b));
    }
    tags.push((273, 4, 1, long(0))); // StripOffsets, patched below
    tags.push((277, 3, 1, short(spp)));
    tags.push((278, 4, 1, long(h as u32)));
    tags.push((279, 4, 1, long(pixels as u32)));
    tags.push((284, 3, 1, short(1)));
    if let Some(f) = film {
        let x = film::xmp(f);
        tags.push((700, 1, x.len() as u32, x));
    }

    let ifd_at = 8usize;
    let (mut entries, extra) = ifd_entries(&tags, ifd_at + ifd_len(tags.len()));
    let strip_at = (ifd_at + ifd_len(tags.len()) + extra.len()) as u32;
    if let Some(k) = tags.iter().position(|t| t.0 == 273) {
        entries[k][8..12].copy_from_slice(&strip_at.to_le_bytes());
    }
    let mut out = Vec::with_capacity(strip_at as usize);
    out.extend_from_slice(b"II*\0");
    out.extend_from_slice(&(ifd_at as u32).to_le_bytes());
    push_ifd(&mut out, &entries);
    out.extend_from_slice(&extra);
    out
}

/// Write a contiguous `u16` slice as little-endian bytes (zero-copy on little-endian hosts).
fn write_u16_slice(out: &mut impl Write, sl: &[u16], scratch: &mut Vec<u8>) -> std::io::Result<()> {
    #[cfg(target_endian = "little")]
    {
        let _ = scratch;
        // SAFETY: `&[u16]` is valid to view as `&[u8]` of twice the length; little-endian matches TIFF `II`.
        let bytes = unsafe { std::slice::from_raw_parts(sl.as_ptr().cast::<u8>(), std::mem::size_of_val(sl)) };
        out.write_all(bytes)
    }
    #[cfg(not(target_endian = "little"))]
    {
        scratch.clear();
        scratch.reserve(sl.len() * 2);
        for &v in sl {
            scratch.extend_from_slice(&v.to_le_bytes());
        }
        out.write_all(scratch)
    }
}

/// The pixels of [`tiff16_bytes`] onto `out`, a row at a time (ndarray's logical, row-major order whatever
/// the layout).
fn write_tiff16_pixels(out: &mut impl Write, pic: &Picture16) -> std::io::Result<()> {
    let mut row = vec![];
    match pic {
        Picture16::Rgb(a) => {
            if let Some(sl) = a.as_slice() {
                return write_u16_slice(out, sl, &mut row);
            }
            for r in a.outer_iter() {
                if let Some(sl) = r.as_slice() {
                    write_u16_slice(out, sl, &mut row)?;
                } else {
                    row.clear();
                    r.iter().for_each(|&v| row.extend_from_slice(&v.to_le_bytes()));
                    out.write_all(&row)?;
                }
            }
            Ok(())
        }
        Picture16::Grey(a) => {
            if let Some(sl) = a.as_slice() {
                return write_u16_slice(out, sl, &mut row);
            }
            for r in a.outer_iter() {
                if let Some(sl) = r.as_slice() {
                    write_u16_slice(out, sl, &mut row)?;
                } else {
                    row.clear();
                    r.iter().for_each(|&v| row.extend_from_slice(&v.to_le_bytes()));
                    out.write_all(&row)?;
                }
            }
            Ok(())
        }
    }
}

/// [`tiff16_bytes`] into `path`, streamed: no copy of the picture is made.
pub fn write_tiff16(path: &Path, pic: &Picture16, film: Option<&Film>) -> Result<(), String> {
    let f = std::fs::File::create(path).map_err(io_err(path))?;
    let mut w = std::io::BufWriter::with_capacity(1 << 20, f);
    w.write_all(&tiff16_header(pic, film)).map_err(io_err(path))?;
    write_tiff16_pixels(&mut w, pic).map_err(io_err(path))?;
    w.flush().map_err(io_err(path))
}

/// A 16-bit RGB TIFF that [`write_tiff16`] wrote (little-endian, uncompressed, one strip), read back.
pub fn read_tiff16_rgb(path: &Path) -> Result<Array3<u16>, String> {
    let b = std::fs::read(path).map_err(io_err(path))?;
    let bad = || format!("{}: not a 16-bit RGB TIFF written by this app", path.display());
    let u32_at = |i: usize| b.get(i..i + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
    if b.get(..4) != Some(b"II*\0") {
        return Err(bad());
    }
    let ifd = u32_at(4).ok_or_else(bad)? as usize;
    let tags = crate::meta::read_ifd(&b, ifd).ok_or_else(bad)?;
    // a SHORT or LONG value
    let value = |tag: u16| -> usize {
        tags.iter().find(|t| t.0 == tag).map_or(0, |t| match t.1 {
            3 => t.3.get(..2).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]) as usize),
            _ => t.3.get(..4).map_or(0, |v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]) as usize),
        })
    };
    let (w, h, spp, strip) = (value(256), value(257), value(277), value(273));
    let compression = if tags.iter().any(|t| t.0 == 259) { value(259) as u16 } else { 1 };
    if spp != 3 || compression != 1 || w == 0 || h == 0 || b.len() < strip + w * h * 6 {
        return Err(bad());
    }
    let px = &b[strip..strip + w * h * 6];
    Ok(Array3::from_shape_fn((h, w, 3), |(y, x, c)| {
        let i = 2 * ((y * w + x) * 3 + c);
        u16::from_le_bytes([px[i], px[i + 1]])
    }))
}

/// A Pakon planar raw, as the Pakon software saves a frame with no colour correction: a 16-byte header (u32
/// LE: header size 16, width, height, 48 bits per pixel), then the R, G and B planes of u16 LE, each `height`
/// rows of `width`. Its samples are the flat-fielded 14-bit counts with the dark level taken out (the open
/// gate at 16000): `a`'s counts (a raw negative, the open gate at 64300) as `(v - RAW_BLACK) / 4`.
pub fn write_planar_raw(path: &Path, a: ArrayView3<u16>) -> Result<(), String> {
    let (h, w, c) = a.dim();
    if c != 3 {
        return Err(format!("{}: a planar raw needs RGB, not {c} channels", path.display()));
    }
    let f = std::fs::File::create(path).map_err(io_err(path))?;
    let mut out = std::io::BufWriter::with_capacity(1 << 20, f);
    let mut head = vec![];
    for v in [16u32, w as u32, h as u32, 48] {
        head.extend_from_slice(&v.to_le_bytes());
    }
    out.write_all(&head).map_err(io_err(path))?;
    let mut row = Vec::with_capacity(w * 2);
    for k in 0..3 {
        for y in 0..h {
            row.clear();
            for x in 0..w {
                let v = ((a[(y, x, k)] as f32 - crate::RAW_BLACK) / 4.0).round().clamp(0.0, 16383.0) as u16;
                row.extend_from_slice(&v.to_le_bytes());
            }
            out.write_all(&row).map_err(io_err(path))?;
        }
    }
    out.flush().map_err(io_err(path))
}

/// libjpeg's RGB -> YCbCr (`jccolor.c`, 16-bit fixed point): Y rounds half
/// up, Cb / Cr round with `ONE_HALF - 1`.
fn ycbcr(r: u8, g: u8, b: u8) -> [i32; 3] {
    let (r, g, b) = (r as i32, g as i32, b as i32);
    [
        (19595 * r + 38470 * g + 7471 * b + 0x8000) >> 16,
        (-11059 * r - 21709 * g + 32768 * b + (128 << 16) + 0x7FFF) >> 16,
        (32768 * r - 27439 * g - 5329 * b + (128 << 16) + 0x7FFF) >> 16,
    ]
}

/// Cached odd-row luma and shared 2x2 chroma computed on the preceding even
/// row so each pixel is converted to YCbCr once instead of three times.
struct RowCache {
    odd_row: usize,
    luma: Vec<u8>,
    cb: Vec<u8>,
    cr: Vec<u8>,
}

/// An RGB picture for the encoder, with the chroma averaged over each 2x2
/// block as libjpeg does (`h2v2_downsample`: a box filter, bias 1, 2, 1, 2
/// along the row, edges replicated). jpeg-encoder downsamples by keeping
/// the top-left sample of each block, which aliases film grain into colour
/// noise; with the block's average at every pixel, the sample it keeps is
/// libjpeg's.
struct Rgb420<'a> {
    img: ArrayView3<'a, u8>,
    cache: RefCell<RowCache>,
}

impl<'a> Rgb420<'a> {
    fn new(img: ArrayView3<'a, u8>) -> Self {
        let w = img.dim().1;
        Rgb420 {
            img,
            cache: RefCell::new(RowCache {
                odd_row: usize::MAX,
                luma: Vec::with_capacity(w),
                cb: Vec::with_capacity(w),
                cr: Vec::with_capacity(w),
            }),
        }
    }

    #[inline(always)]
    fn px(&self, raw: Option<&[u8]>, w: usize, yy: usize, xx: usize) -> [i32; 3] {
        if let Some(s) = raw {
            let i = (yy * w + xx) * 3;
            ycbcr(s[i], s[i + 1], s[i + 2])
        } else {
            ycbcr(self.img[(yy, xx, 0)], self.img[(yy, xx, 1)], self.img[(yy, xx, 2)])
        }
    }
}

impl ImageBuffer for Rgb420<'_> {
    fn get_jpeg_color_type(&self) -> JpegColorType {
        JpegColorType::Ycbcr
    }
    fn width(&self) -> u16 {
        self.img.dim().1 as u16
    }
    fn height(&self) -> u16 {
        self.img.dim().0 as u16
    }
    fn fill_buffers(&self, y: u16, buffers: &mut [Vec<u8>; 4]) {
        let (h, w, _) = self.img.dim();
        let y = y as usize;
        let mut cache = self.cache.borrow_mut();
        if cache.odd_row == y {
            buffers[0].extend_from_slice(&cache.luma);
            buffers[1].extend_from_slice(&cache.cb);
            buffers[2].extend_from_slice(&cache.cr);
            return;
        }
        buffers[0].reserve(w);
        buffers[1].reserve(w);
        buffers[2].reserve(w);
        let raw = self.img.as_slice();
        let y0 = y & !1;
        let y1 = (y0 + 1).min(h - 1);
        if y == y0 && y1 != y0 {
            cache.odd_row = y1;
            cache.luma.clear();
            cache.cb.clear();
            cache.cr.clear();
            let mut x = 0;
            while x < w {
                let x1 = (x + 1).min(w - 1);
                let bias = if (x >> 1) & 1 == 0 { 1 } else { 2 };
                let p00 = self.px(raw, w, y0, x);
                let p01 = self.px(raw, w, y0, x1);
                let p10 = self.px(raw, w, y1, x);
                let p11 = self.px(raw, w, y1, x1);
                let cb = ((p00[1] + p01[1] + p10[1] + p11[1] + bias) >> 2) as u8;
                let cr = ((p00[2] + p01[2] + p10[2] + p11[2] + bias) >> 2) as u8;
                buffers[0].push(p00[0] as u8);
                buffers[1].push(cb);
                buffers[2].push(cr);
                cache.luma.push(p10[0] as u8);
                cache.cb.push(cb);
                cache.cr.push(cr);
                if x + 1 < w {
                    buffers[0].push(p01[0] as u8);
                    buffers[1].push(cb);
                    buffers[2].push(cr);
                    cache.luma.push(p11[0] as u8);
                    cache.cb.push(cb);
                    cache.cr.push(cr);
                }
                x += 2;
            }
        } else {
            let mut x = 0;
            while x < w {
                let x1 = (x + 1).min(w - 1);
                let bias = if (x >> 1) & 1 == 0 { 1 } else { 2 };
                let p00 = self.px(raw, w, y0, x);
                let p01 = self.px(raw, w, y0, x1);
                let p10 = self.px(raw, w, y1, x);
                let p11 = self.px(raw, w, y1, x1);
                let cb = ((p00[1] + p01[1] + p10[1] + p11[1] + bias) >> 2) as u8;
                let cr = ((p00[2] + p01[2] + p10[2] + p11[2] + bias) >> 2) as u8;
                let (l0, l1) = if y == y0 { (p00[0], p01[0]) } else { (p10[0], p11[0]) };
                buffers[0].push(l0 as u8);
                buffers[1].push(cb);
                buffers[2].push(cr);
                if x + 1 < w {
                    buffers[0].push(l1 as u8);
                    buffers[1].push(cb);
                    buffers[2].push(cr);
                }
                x += 2;
            }
        }
    }
}

/// An 8-bit (H, W, 3) or (H, W, 1) picture as JPEG at `quality` (4:2:0
/// like Pillow, the chroma averaged as libjpeg does), with the film's EXIF
/// and XMP.
pub fn jpeg_bytes(img: ArrayView3<u8>, quality: u8, film: Option<&Film>) -> Result<Vec<u8>, String> {
    let (h, w, c) = img.dim();
    if w > 65535 || h > 65535 {
        return Err(format!("{w}x{h} is too large for JPEG"));
    }
    let mut out = Vec::with_capacity((w * h / 4).max(16 * 1024));
    let mut enc = Encoder::new(&mut out, quality);
    enc.set_sampling_factor(SamplingFactor::F_2_2);
    if let Some(f) = film {
        enc.add_app_segment(1, &film::exif(f)).map_err(|e| format!("{e:?}"))?;
        let mut x = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        x.extend_from_slice(&film::xmp(f));
        enc.add_app_segment(1, &x).map_err(|e| format!("{e:?}"))?;
    }
    if c == 1 {
        let data: Vec<u8> = img.iter().copied().collect();
        enc.encode(&data, w as u16, h as u16, ColorType::Luma).map_err(|e| format!("{e:?}"))?;
    } else {
        enc.encode_image(Rgb420::new(img)).map_err(|e| format!("{e:?}"))?;
    }
    Ok(out)
}

pub fn write_jpeg(path: &Path, img: ArrayView3<u8>, quality: u8, film: Option<&Film>) -> Result<(), String> {
    std::fs::write(path, jpeg_bytes(img, quality, film)?).map_err(io_err(path))
}

/// 16-bit positive -> 8-bit (`pos >> 8`), (H, W, 3) or (H, W, 1).
pub fn to_u8(pic: &Picture16) -> Array3<u8> {
    use rayon::prelude::*;
    match pic {
        Picture16::Rgb(a) => {
            if let Some(sl) = a.as_slice() {
                let data: Vec<u8> = sl.par_iter().map(|&v| (v >> 8) as u8).collect();
                Array3::from_shape_vec(a.dim(), data).expect("shape matches")
            } else {
                a.mapv(|v| (v >> 8) as u8)
            }
        }
        Picture16::Grey(a) => {
            let (h, w) = a.dim();
            if let Some(sl) = a.as_slice() {
                let data: Vec<u8> = sl.par_iter().map(|&v| (v >> 8) as u8).collect();
                Array3::from_shape_vec((h, w, 1), data).expect("shape matches")
            } else {
                a.mapv(|v| (v >> 8) as u8).insert_axis(Axis(2))
            }
        }
    }
}

/// sRGB-encoded 16-bit sample -> linear light, 0..1.
fn srgb_to_linear(v: u16) -> f32 {
    let s = v as f32 / 65535.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// Linear light 0..1 -> sRGB-encoded 16-bit sample.
fn linear_to_srgb(l: f32) -> u16 {
    let l = l.clamp(0.0, 1.0);
    let s = if l <= 0.0031308 { 12.92 * l } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
    (s * 65535.0).round().clamp(0.0, 65535.0) as u16
}

/// An automatic black point for one channel of an sRGB-encoded 16-bit picture: its 0.1st percentile, in
/// linear light and at most 0.12, becomes black and the rest is stretched to keep white. For other
/// scanners' files and camera photos of film, whose shadows the render leaves grey.
pub fn auto_black_point(ch: ArrayViewMut2<u16>) {
    auto_black_point_within(ch, 0.0)
}

/// [`auto_black_point`], its shadows measured only inside the channel with `inset` (0..0.45) of its height
/// and width taken off each side (the sprocket holes and rebate a camera scan may hold); applied to all of it.
pub fn auto_black_point_within(mut ch: ArrayViewMut2<u16>, inset: f32) {
    let mut hist = vec![0u64; 65536];
    let (h, w) = ch.dim();
    let (dy, dx) = (inset_px(h, inset), inset_px(w, inset));
    let inner = ch.slice(ndarray::s![dy..h - dy, dx..w - dx]);
    for &v in inner.iter() {
        hist[v as usize] += 1;
    }
    let want = (inner.len() as f64 * 0.001) as u64;
    let (mut acc, mut at) = (0u64, 0u16);
    for (i, &c) in hist.iter().enumerate() {
        acc += c;
        if acc > want {
            at = i as u16;
            break;
        }
    }
    let b = srgb_to_linear(at).min(0.12);
    if b <= 0.0 {
        return;
    }
    let lut: Vec<u16> = (0..=65535u16).map(|v| linear_to_srgb((srgb_to_linear(v) - b) / (1.0 - b))).collect();
    ch.mapv_inplace(|v| lut[v as usize]);
}

/// Pixels taken off each end of a side of `n` by an inset of `inset` (0..0.45 of it; at least one pixel left).
pub fn inset_px(n: usize, inset: f32) -> usize {
    ((n as f32 * inset.clamp(0.0, 0.45)).round() as usize).min(n.saturating_sub(1) / 2)
}

/// The export thumbnail: every `step`-th pixel, `step` keeping both sides
/// near 600 (`rendered[::step, ::step]`).
pub fn thumbnail(img: ArrayView3<u8>) -> Array3<u8> {
    let (h, w, _) = img.dim();
    let step = (h / 600).max(w / 600).max(1);
    img.slice(s![..;step, ..;step, ..]).to_owned()
}

/// The preview strip: the ribbon's long axis horizontal (`np.rot90(k=1)`).
pub fn preview_strip(img: ArrayView3<u8>) -> Array3<u8> {
    let mut v = img;
    v.swap_axes(0, 1);
    v.invert_axis(Axis(0));
    v.as_standard_layout().into_owned()
}

/// A tiny 5x7 font for the contact-sheet labels when no TrueType font is
/// found ("Frame 0".."9").
fn bitmap_glyph(ch: char) -> Option<[u8; 7]> {
    Some(match ch {
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'r' => [0x00, 0x00, 0x16, 0x19, 0x10, 0x10, 0x10],
        'a' => [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F],
        'm' => [0x00, 0x00, 0x1A, 0x15, 0x15, 0x15, 0x15],
        'e' => [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0E],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ' ' => [0; 7],
        _ => return None,
    })
}

const FONTS: &[&str] = &["/System/Library/Fonts/Supplemental/Arial.ttf", "C:\\Windows\\Fonts\\arial.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"];

/// Draw `text` at (x, y) top-left onto an RGB canvas, 16 px.
fn draw_text(canvas: &mut image::RgbImage, x: i32, y: i32, text: &str, fg: [u8; 3], font: Option<&ab_glyph::FontVec>) {
    use ab_glyph::{Font, ScaleFont};
    let (cw, ch) = (canvas.width() as i32, canvas.height() as i32);
    let mut blend = |px: i32, py: i32, a: f32| {
        if px >= 0 && py >= 0 && px < cw && py < ch && a > 0.0 {
            let p = canvas.get_pixel_mut(px as u32, py as u32);
            for c in 0..3 {
                p[c] = (p[c] as f32 * (1.0 - a) + fg[c] as f32 * a).round() as u8;
            }
        }
    };
    match font {
        Some(f) => {
            let sf = f.as_scaled(ab_glyph::PxScale::from(16.0));
            let mut pen = x as f32;
            let base = y as f32 + sf.ascent();
            for c in text.chars() {
                let mut g = sf.scaled_glyph(c);
                g.position = ab_glyph::point(pen, base);
                pen += sf.h_advance(g.id);
                if let Some(o) = f.outline_glyph(g) {
                    let b = o.px_bounds();
                    o.draw(|gx, gy, a| blend(b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32, a));
                }
            }
        }
        None => {
            let mut pen = x;
            for c in text.chars() {
                if let Some(rows) = bitmap_glyph(c) {
                    for (ry, bits) in rows.iter().enumerate() {
                        for rx in 0..5 {
                            if bits >> (4 - rx) & 1 == 1 {
                                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                                    blend(pen + 2 * rx + dx, y + 2 * ry as i32 + dy, 1.0);
                                }
                            }
                        }
                    }
                }
                pen += 12;
            }
        }
    }
}

/// The size of a `w`×`h` picture fitted inside a `bw`×`bh` box, its shape
/// kept.
fn fit_in(w: u32, h: u32, bw: u32, bh: u32) -> (u32, u32) {
    let s = (bw as f64 / w.max(1) as f64).min(bh as f64 / h.max(1) as f64);
    (((w as f64 * s).round() as u32).clamp(1, bw), ((h as f64 * s).round() as u32).clamp(1, bh))
}

/// The contact sheet's cell: the long side `long`, the shape the roll's
/// frames have most (the median aspect), so a turned frame, a half frame
/// or a panorama among them keeps its own shape inside it.
fn cell_size(sizes: &[(u32, u32)], long: u32) -> (u32, u32) {
    let mut aspects: Vec<f64> = sizes.iter().map(|&(w, h)| w as f64 / h.max(1) as f64).collect();
    aspects.sort_by(f64::total_cmp);
    let a = aspects.get(aspects.len() / 2).copied().unwrap_or(1.5);
    if a >= 1.0 { (long, (long as f64 / a).round() as u32) } else { ((long as f64 * a).round() as u32, long) }
}

/// Tile the rendered frame JPEGs (index, path, degrees clockwise to turn
/// it) into one labelled sheet (`make_contact_sheet`): 6 columns of cells
/// 480 px on their long side, each frame turned, Lanczos-resized to fit its
/// cell with its own shape and centred, "Frame NN" under each.
pub fn contact_sheet(frames: &[(usize, &Path, i32)]) -> Result<Option<image::RgbImage>, String> {
    let (cols, long, pad, label_h) = (6u32, 480u32, 10u32, 26u32);
    let (bg, fg) = ([22u8, 22, 22], [226u8, 226, 226]);
    let items: Vec<&(usize, &Path, i32)> = frames.iter().filter(|(_, p, _)| p.is_file()).collect();
    if items.is_empty() {
        return Ok(None);
    }
    let quarter = |turn: i32| turn.rem_euclid(180) == 90;
    // each frame's size once turned
    let sizes: Vec<(u32, u32)> = items
        .iter()
        .map(|(_, p, turn)| {
            let (w, h) = image::image_dimensions(p).map_err(|e| format!("{}: {e}", p.display()))?;
            Ok(if quarter(*turn) { (h, w) } else { (w, h) })
        })
        .collect::<Result<_, String>>()?;
    let (cell_w, cell_h) = cell_size(&sizes, long);
    let cols = cols.min(items.len() as u32);
    let rows = (items.len() as u32).div_ceil(cols);
    let (sw, sh) = (cols * cell_w + (cols + 1) * pad, rows * (cell_h + label_h) + (rows + 1) * pad);
    let mut sheet = image::RgbImage::from_pixel(sw, sh, image::Rgb(bg));
    let font = FONTS.iter().find_map(|p| ab_glyph::FontVec::try_from_vec(std::fs::read(p).ok()?).ok());
    // decoding and shrinking the full-size frames is the work: all at once
    use rayon::prelude::*;
    let thumbs: Vec<image::RgbImage> = items
        .par_iter()
        .map(|(_, path, turn)| {
            let im = image::open(path).map(|i| i.to_rgb8()).map_err(|e| format!("{}: {e}", path.display()))?;
            // shrink first, turn the small one
            let (tw, th) = if quarter(*turn) { (im.height(), im.width()) } else { (im.width(), im.height()) };
            let (w, h) = fit_in(tw, th, cell_w, cell_h);
            let (rw, rh) = if quarter(*turn) { (h, w) } else { (w, h) };
            let small = image::imageops::resize(&im, rw, rh, image::imageops::FilterType::Lanczos3);
            Ok(match turn.rem_euclid(360) {
                90 => image::imageops::rotate90(&small),
                180 => image::imageops::rotate180(&small),
                270 => image::imageops::rotate270(&small),
                _ => small,
            })
        })
        .collect::<Result<_, String>>()?;
    for (k, ((index, _, _), thumb)) in items.iter().zip(&thumbs).enumerate() {
        let (r, c) = (k as u32 / cols, k as u32 % cols);
        let x = pad + c * (cell_w + pad);
        let y = pad + r * (cell_h + label_h + pad);
        let (dx, dy) = ((cell_w - thumb.width()) / 2, (cell_h - thumb.height()) / 2);
        image::imageops::replace(&mut sheet, thumb, (x + dx) as i64, (y + dy) as i64);
        draw_text(&mut sheet, x as i32 + 2, (y + cell_h + 4) as i32, &format!("Frame {index:02}"), fg, font.as_ref());
    }
    Ok(Some(sheet))
}

/// `contact_sheet` saved as a quality-90 JPEG; false when there are no frames.
pub fn write_contact_sheet(path: &Path, frames: &[(usize, &Path, i32)]) -> Result<bool, String> {
    let Some(sheet) = contact_sheet(frames)? else { return Ok(false) };
    let (w, h) = sheet.dimensions();
    let a = Array3::from_shape_vec((h as usize, w as usize, 3), sheet.into_raw()).map_err(|e| e.to_string())?;
    write_jpeg(path, a.view(), 90, None)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    #[test]
    fn raw_negative_to_planar_raw() {
        use ndarray::Array3;
        let dir = std::env::temp_dir().join(format!("planar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // a raw negative: the open gate (64300), the dark level (300), and below it
        let a = Array3::from_shape_fn((3, 5, 3), |(y, x, c)| [64300u16, 300, 100, 4300 + 4 * x as u16][(y + c) % 4]);
        let tif = dir.join("neg.tif");
        super::write_tiff16(&tif, &super::Picture16::Rgb(a.view()), None).unwrap();
        let back = super::read_tiff16_rgb(&tif).unwrap();
        assert_eq!(back, a, "the TIFF reads back as written");

        let raw = dir.join("neg.raw");
        super::write_planar_raw(&raw, back.view()).unwrap();
        let b = std::fs::read(&raw).unwrap();
        let word = |k: usize| u32::from_le_bytes(b[4 * k..4 * k + 4].try_into().unwrap());
        assert_eq!([word(0), word(1), word(2), word(3)], [16, 5, 3, 48]);
        assert_eq!(b.len(), 16 + 5 * 3 * 6);
        // plane c, row y, column x
        let at = |c: usize, y: usize, x: usize| u16::from_le_bytes(b[16 + 2 * ((c * 3 + y) * 5 + x)..][..2].try_into().unwrap());
        for (y, x, c) in [(0, 0, 0), (1, 2, 0), (2, 4, 1), (0, 3, 2), (2, 1, 2)] {
            let want = ((a[(y, x, c)] as f32 - 300.0) / 4.0).round().clamp(0.0, 16383.0) as u16;
            assert_eq!(at(c, y, x), want, "({y}, {x}, {c})");
        }
        assert_eq!(at(0, 0, 0), 16000, "the open gate at the Pakon's 16000");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn auto_black_point_lifts_grey_shadows_to_black() {
        use ndarray::Array2;
        // a ramp from 8000 (grey shadows) to white
        let mut a = Array2::from_shape_fn((100, 100), |(y, x)| (8000 + (y * 100 + x) * 5753 / 1000) as u16);
        super::auto_black_point(a.view_mut());
        let (lo, hi) = (*a.iter().min().unwrap(), *a.iter().max().unwrap());
        assert!(lo < 300, "darkest {lo}");
        assert!(hi > 65000, "lightest {hi}");
    }

    #[test]
    fn auto_black_point_leaves_black_alone() {
        use ndarray::Array2;
        // the first row (1 %) true black
        let mut a = Array2::from_shape_fn((100, 100), |(y, x)| ((y * 100 + x) * 6) as u16 * (y > 0) as u16);
        let before = a.clone();
        super::auto_black_point(a.view_mut());
        assert_eq!(a, before);
    }

    #[test]
    fn auto_black_point_stops_at_its_cap() {
        use ndarray::Array2;
        // everything mid grey: the black point is capped, so the picture darkens but keeps detail
        let mut a = Array2::from_elem((10, 10), 50000u16);
        super::auto_black_point(a.view_mut());
        assert!(a[(0, 0)] > 30000 && a[(0, 0)] < 50000, "{}", a[(0, 0)]);
    }

    use super::*;

    #[test]
    fn sheet_cells_keep_each_frame_shape() {
        // a roll of 3:2 frames with one turned and one panorama
        let sizes = [(3000, 2000), (3000, 2000), (2000, 3000), (5530, 2000), (3000, 2000)];
        let (cw, ch) = cell_size(&sizes, 480);
        assert_eq!((cw, ch), (480, 320));
        assert_eq!(fit_in(2000, 3000, cw, ch), (213, 320), "the turned frame stands up");
        assert_eq!(fit_in(5530, 2000, cw, ch), (480, 174), "the panorama stays wide");
        // a half-frame roll: portrait cells
        assert_eq!(cell_size(&[(1500, 2000), (1500, 2000)], 480), (360, 480));
    }
    use ndarray::Array2;

    #[test]
    fn libjpeg_colour_conversion() {
        assert_eq!(ycbcr(0, 0, 0), [0, 128, 128]);
        assert_eq!(ycbcr(255, 255, 255), [255, 128, 128]);
        assert_eq!(ycbcr(255, 0, 0), [76, 85, 255]);
        assert_eq!(ycbcr(0, 0, 255), [29, 255, 107]);
    }

    #[test]
    fn jpeg_chroma_is_the_block_average() {
        // each 2x2 block: red top-left, blue elsewhere. Kept top-left
        // chroma would decode reddish; the average is mostly blue.
        let img = Array3::from_shape_fn((64, 64, 3), |(y, x, c)| {
            let red = y % 2 == 0 && x % 2 == 0;
            match (red, c) {
                (true, 0) | (false, 2) => 255u8,
                _ => 0,
            }
        });
        let bytes = jpeg_bytes(img.view(), 95, None).unwrap();
        let dec = image::load_from_memory(&bytes).unwrap().to_rgb8();
        let mean = |c: usize| dec.pixels().map(|p| p[c] as f64).sum::<f64>() / (64.0 * 64.0);
        assert!(mean(2) > 150.0 && mean(0) < 120.0, "R {} B {}", mean(0), mean(2));
    }

    #[test]
    fn write_tiff16_is_tiff16_bytes() {
        let a = Array3::<u16>::from_shape_fn((5, 7, 3), |(y, x, c)| (y * 1000 + x * 10 + c) as u16);
        // turned: not in standard layout
        let t = a.view().permuted_axes([1, 0, 2]);
        let f = Film { name: Some("Kodak Gold 400 Gen 9".into()), iso: 400, product: 96, generation: 1 };
        let dir = std::env::temp_dir().join(format!("tiff16_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (k, pic) in [Picture16::Rgb(a.view()), Picture16::Rgb(t)].iter().enumerate() {
            let p = dir.join(format!("{k}.tif"));
            write_tiff16(&p, pic, Some(&f)).unwrap();
            assert_eq!(std::fs::read(&p).unwrap(), tiff16_bytes(pic, Some(&f)));
        }
        let g = Array2::<u16>::from_shape_fn((3, 4), |(y, x)| (y * 4 + x) as u16);
        let p = dir.join("g.tif");
        write_tiff16(&p, &Picture16::Grey(g.t()), None).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), tiff16_bytes(&Picture16::Grey(g.t()), None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tiff_layout() {
        let a = Array3::<u16>::from_shape_fn((3, 4, 3), |(y, x, c)| (y * 100 + x * 10 + c) as u16);
        let f = Film { name: Some("Kodak Gold 400 Gen 9".into()), iso: 400, product: 96, generation: 1 };
        let b = tiff16_bytes(&Picture16::Rgb(a.view()), Some(&f));
        assert_eq!(&b[..4], b"II*\0");
        let n = u16::from_le_bytes([b[8], b[9]]) as usize;
        let tag = |t: u16| {
            (0..n).map(|i| 10 + 12 * i).find(|&e| u16::from_le_bytes([b[e], b[e + 1]]) == t).map(|e| u32::from_le_bytes(b[e + 8..e + 12].try_into().unwrap()))
        };
        let off = tag(273).unwrap() as usize;
        assert_eq!(tag(279), Some(72));
        assert_eq!(u16::from_le_bytes([b[off + 2 * 7], b[off + 2 * 7 + 1]]), 21); // (0, 2, 1)
        assert_eq!(b.len(), off + 72);
        assert!(tag(700).is_some() && tag(270).is_some());
        let g = Array2::<u16>::zeros((2, 2));
        let b = tiff16_bytes(&Picture16::Grey(g.view()), None);
        assert_eq!(b.len(), 8 + 2 + 12 * 10 + 4 + 8);
    }

    #[test]
    fn rgb420_fill_buffers_matches_reference() {
        for (h, w) in [(6usize, 8usize), (5, 8), (6, 7), (5, 7), (1, 1)] {
            let img = Array3::from_shape_fn((h, w, 3), |(y, x, c)| ((y * 37 + x * 19 + c * 73) % 256) as u8);
            // Check both standard-layout and non-contiguous (transposed) views.
            let transposed = img.view().permuted_axes([1, 0, 2]);
            for view in [img.view(), transposed] {
                let (vh, vw, _) = view.dim();
                let buf = Rgb420::new(view);
                for y in 0..vh {
                    let mut got: [Vec<u8>; 4] = Default::default();
                    buf.fill_buffers(y as u16, &mut got);
                    let mut want: [Vec<u8>; 4] = Default::default();
                    let (y0, y1) = (y & !1, ((y & !1) + 1).min(vh - 1));
                    let px = |yy: usize, xx: usize| ycbcr(view[(yy, xx, 0)], view[(yy, xx, 1)], view[(yy, xx, 2)]);
                    let mut chroma = [0u8; 2];
                    for x in 0..vw {
                        if x % 2 == 0 {
                            let x1 = (x + 1).min(vw - 1);
                            let bias = if (x / 2) % 2 == 0 { 1 } else { 2 };
                            let q = [px(y0, x), px(y0, x1), px(y1, x), px(y1, x1)];
                            for c in 0..2 {
                                chroma[c] = ((q[0][c + 1] + q[1][c + 1] + q[2][c + 1] + q[3][c + 1] + bias) >> 2) as u8;
                            }
                        }
                        want[0].push(px(y, x)[0] as u8);
                        want[1].push(chroma[0]);
                        want[2].push(chroma[1]);
                    }
                    assert_eq!(got, want, "mismatch at {vh}x{vw} row {y}");
                }
            }
        }
    }

    #[test]
    fn jpeg_roundtrip_and_strip() {
        let a = Array3::<u8>::from_shape_fn((40, 60, 3), |(y, x, c)| (y * 3 + x * 2 + c * 40) as u8);
        let f = Film { name: Some("Kodak Gold 400 Gen 9".into()), iso: 400, product: 96, generation: 1 };
        let j = jpeg_bytes(a.view(), 92, Some(&f)).unwrap();
        let im = image::load_from_memory(&j).unwrap().to_rgb8();
        assert_eq!(im.dimensions(), (60, 40));
        assert!(j.windows(4).any(|w| w == b"Exif"));
        let p = preview_strip(a.view());
        assert_eq!(p.dim(), (60, 40, 3));
        assert_eq!(p[(0, 0, 0)], a[(0, 59, 0)]); // rot90: out[i, j] = a[j, W - 1 - i]
        assert_eq!(thumbnail(a.view()).dim(), (40, 60, 3));
    }
}
