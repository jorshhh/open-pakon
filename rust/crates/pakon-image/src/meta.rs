//! Photo details set at save time: the date taken, the camera, the lens, the
//! film's name and notes, written into a saved JPEG's EXIF or a saved TIFF's tags. The tags
//! already there (the film's ISO, the XMP packet) are kept.

use crate::film::escape;
use crate::output::{ifd_entries, ifd_len, push_ifd, Tag};
use std::path::Path;

/// What the page sets; `None` or empty leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PhotoInfo {
    /// `YYYY-MM-DD`, or with a time `YYYY-MM-DDTHH:MM[:SS]`.
    pub date: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    /// The film's name, in place of the one read from the DX code.
    pub film: Option<String>,
    pub lens: Option<String>,
    /// Free text, as EXIF's UserComment.
    pub notes: Option<String>,
}

impl PhotoInfo {
    pub fn is_empty(&self) -> bool {
        [&self.date, &self.make, &self.model, &self.film, &self.lens, &self.notes].iter().all(|v| v.as_deref().is_none_or(|s| s.trim().is_empty()))
    }
}

const EXIF_IFD: u16 = 0x8769;
const XMP: u16 = 700;
const LENS_MODEL: u16 = 0xA434;
const USER_COMMENT: u16 = 0x9286;

/// The page's date as EXIF's `YYYY:MM:DD HH:MM:SS`, or None if it is not one.
pub fn exif_date(s: &str) -> Option<String> {
    let s = s.trim();
    let (d, t) = s.split_once(['T', ' ']).unwrap_or((s, ""));
    let p: Vec<u32> = d.split('-').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let [y, mo, da] = p[..] else { return None };
    if !(1800..=9999).contains(&y) || !(1..=12).contains(&mo) || !(1..=31).contains(&da) {
        return None;
    }
    let mut hms = [0u32; 3];
    if !t.is_empty() {
        for (k, x) in t.split(':').enumerate() {
            *hms.get_mut(k)? = x.parse().ok()?;
        }
    }
    if hms[0] > 23 || hms[1] > 59 || hms[2] > 59 {
        return None;
    }
    Some(format!("{y:04}:{mo:02}:{da:02} {:02}:{:02}:{:02}", hms[0], hms[1], hms[2]))
}

fn ascii(s: &str) -> Vec<u8> {
    let mut b = s.as_bytes().to_vec();
    b.push(0);
    b
}

fn set(tags: &mut Vec<Tag>, tag: u16, ty: u16, v: Vec<u8>) {
    tags.retain(|t| t.0 != tag);
    // ASCII and UNDEFINED count bytes
    let count = if ty == 2 || ty == 7 { v.len() as u32 } else { 1 };
    tags.push((tag, ty, count, v));
}

fn text(tags: &[Tag], tag: u16) -> Option<String> {
    let t = tags.iter().find(|t| t.0 == tag)?;
    Some(String::from_utf8_lossy(&t.3).trim_end_matches('\0').to_string())
}

/// `info` onto IFD0 and the Exif IFD.
fn apply(ifd0: &mut Vec<Tag>, exif: &mut Vec<Tag>, info: &PhotoInfo) {
    let some = |v: &Option<String>| v.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    if let Some(name) = some(&info.film) {
        // the XMP packet names the film too
        if let (Some(old), Some(x)) = (text(ifd0, 270), ifd0.iter_mut().find(|t| t.0 == XMP)) {
            let s = String::from_utf8_lossy(&x.3).replace(&escape(&old), &escape(&name));
            x.3 = s.into_bytes();
            x.2 = x.3.len() as u32;
        }
        set(ifd0, 270, 2, ascii(&name));
    }
    if let Some(m) = some(&info.make) {
        set(ifd0, 271, 2, ascii(&m));
    }
    if let Some(m) = some(&info.model) {
        set(ifd0, 272, 2, ascii(&m));
    }
    if let Some(d) = some(&info.date).and_then(|d| exif_date(&d)) {
        set(ifd0, 306, 2, ascii(&d));
        set(exif, 0x9003, 2, ascii(&d));
        set(exif, 0x9004, 2, ascii(&d));
    }
    if let Some(l) = some(&info.lens) {
        set(exif, LENS_MODEL, 2, ascii(&l));
    }
    if let Some(n) = some(&info.notes) {
        // UTF-16 in the file's (little-endian) byte order, so any text fits
        let mut v = b"UNICODE\0".to_vec();
        v.extend(n.encode_utf16().flat_map(u16::to_le_bytes));
        set(exif, USER_COMMENT, 7, v);
    }
}

/// One IFD of a little-endian TIFF at `at`, its values read out.
pub(crate) fn read_ifd(b: &[u8], at: usize) -> Option<Vec<Tag>> {
    let u16_at = |i: usize| b.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    let u32_at = |i: usize| b.get(i..i + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
    let n = u16_at(at)? as usize;
    (0..n)
        .map(|k| {
            let e = at + 2 + 12 * k;
            let (tag, ty, count) = (u16_at(e)?, u16_at(e + 2)?, u32_at(e + 4)?);
            let size = match ty {
                3 | 8 => 2,
                4 | 9 | 11 => 4,
                5 | 10 | 12 => 8,
                _ => 1,
            } * count as usize;
            let v = if size <= 4 { b.get(e + 8..e + 8 + size)? } else { b.get(u32_at(e + 8)? as usize..)?.get(..size)? };
            Some((tag, ty, count, v.to_vec()))
        })
        .collect()
}

/// IFD0 and its Exif IFD (empty if none) read from a TIFF.
fn read_tiff(b: &[u8]) -> Option<(Vec<Tag>, Vec<Tag>)> {
    if b.get(..4) != Some(b"II*\0") {
        return None;
    }
    let at = u32::from_le_bytes(b.get(4..8)?.try_into().ok()?) as usize;
    let mut ifd0 = read_ifd(b, at)?;
    let exif = match ifd0.iter().find(|t| t.0 == EXIF_IFD) {
        Some(t) => read_ifd(b, u32::from_le_bytes(t.3.get(..4)?.try_into().ok()?) as usize).unwrap_or_default(),
        None => vec![],
    };
    ifd0.retain(|t| t.0 != EXIF_IFD);
    Some((ifd0, exif))
}

/// IFD0, its values, then the Exif IFD if any, as they go at file offset `at`.
fn ifds_bytes(mut ifd0: Vec<Tag>, mut exif: Vec<Tag>, at: usize) -> Vec<u8> {
    if !exif.is_empty() {
        ifd0.push((EXIF_IFD, 4, 1, vec![0; 4]));
    }
    ifd0.sort_by_key(|t| t.0);
    exif.sort_by_key(|t| t.0);
    let (mut e0, d0) = ifd_entries(&ifd0, at + ifd_len(ifd0.len()));
    let mut out = Vec::new();
    if !exif.is_empty() {
        let exif_at = at + ifd_len(ifd0.len()) + d0.len();
        let k = ifd0.iter().position(|t| t.0 == EXIF_IFD).unwrap();
        e0[k][8..12].copy_from_slice(&(exif_at as u32).to_le_bytes());
        push_ifd(&mut out, &e0);
        out.extend_from_slice(&d0);
        let (e1, d1) = ifd_entries(&exif, exif_at + ifd_len(exif.len()));
        push_ifd(&mut out, &e1);
        out.extend_from_slice(&d1);
    } else {
        push_ifd(&mut out, &e0);
        out.extend_from_slice(&d0);
    }
    out
}

/// A JPEG with `info` in its EXIF (the APP1 segment made or replaced).
pub fn jpeg_with_info(jpg: &[u8], info: &PhotoInfo) -> Result<Vec<u8>, String> {
    if jpg.get(..2) != Some(&[0xFF, 0xD8]) {
        return Err("not a JPEG".into());
    }
    // the segments before the image data, the old EXIF taken out
    let (mut keep, mut old_exif, mut i) = (Vec::new(), None, 2usize);
    let mut after_app0 = 0usize;
    while i + 4 <= jpg.len() && jpg[i] == 0xFF {
        let marker = jpg[i + 1];
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        let len = u16::from_be_bytes([jpg[i + 2], jpg[i + 3]]) as usize;
        let seg = jpg.get(i..i + 2 + len).ok_or("a cut-off JPEG")?;
        if marker == 0xE1 && seg[4..].starts_with(b"Exif\0\0") {
            old_exif = Some(seg[10..].to_vec());
        } else {
            keep.extend_from_slice(seg);
            if marker == 0xE0 {
                after_app0 = keep.len();
            }
        }
        i += 2 + len;
    }
    let (mut ifd0, mut exif) = old_exif.as_deref().and_then(read_tiff).unwrap_or_default();
    apply(&mut ifd0, &mut exif, info);
    let mut tiff = b"II*\0\x08\0\0\0".to_vec();
    tiff.extend(ifds_bytes(ifd0, exif, 8));
    let payload_len = 2 + 6 + tiff.len();
    if payload_len > 0xFFFF {
        return Err("EXIF too large".into());
    }
    let mut app1 = vec![0xFF, 0xE1];
    app1.extend_from_slice(&(payload_len as u16).to_be_bytes());
    app1.extend_from_slice(b"Exif\0\0");
    app1.extend(tiff);

    let mut out = Vec::with_capacity(jpg.len() + app1.len());
    out.extend_from_slice(&jpg[..2]);
    out.extend_from_slice(&keep[..after_app0]);
    out.extend(app1);
    out.extend_from_slice(&keep[after_app0..]);
    out.extend_from_slice(&jpg[i..]);
    Ok(out)
}

/// A TIFF with `info` in its tags: a new IFD0 goes at the end of the file
/// and the header points to it (the pixels and old values stay where they are).
pub fn tiff_with_info(tif: &[u8], info: &PhotoInfo) -> Result<Vec<u8>, String> {
    tiff_with_info_owned(tif.to_vec(), info)
}

/// [`tiff_with_info`] mutating an owned buffer in place (avoids cloning multi-MB TIFFs).
fn tiff_with_info_owned(mut out: Vec<u8>, info: &PhotoInfo) -> Result<Vec<u8>, String> {
    let (mut ifd0, mut exif) = read_tiff(&out).ok_or("not a TIFF this app wrote")?;
    apply(&mut ifd0, &mut exif, info);
    if out.len() % 2 == 1 {
        out.push(0);
    }
    let at = out.len();
    out.extend(ifds_bytes(ifd0, exif, at));
    out[4..8].copy_from_slice(&(at as u32).to_le_bytes());
    Ok(out)
}

/// Copy a saved JPEG or TIFF from `from` to `to` with `info` written in.
pub fn copy_with_info(from: &Path, to: &Path, info: &PhotoInfo) -> Result<(), String> {
    let b = std::fs::read(from).map_err(|e| format!("{}: {e}", from.display()))?;
    let out = match b.get(..2) {
        Some([0xFF, 0xD8]) => jpeg_with_info(&b, info)?,
        _ => tiff_with_info_owned(b, info)?,
    };
    std::fs::write(to, out).map_err(|e| format!("{}: {e}", to.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::film::Film;
    use crate::output::{jpeg_bytes, tiff16_bytes, Picture16};
    use ndarray::Array3;

    fn film() -> Film {
        Film { name: Some("Kodak Gold 200".into()), iso: 200, product: 1, generation: 1 }
    }
    fn info() -> PhotoInfo {
        PhotoInfo { date: Some("1998-07-04".into()), make: Some("Nikon".into()), model: Some("FM2".into()), film: None, lens: Some("Nikkor 50mm f/1.4".into()), notes: Some("Día de playa".into()) }
    }

    #[test]
    fn dates() {
        assert_eq!(exif_date("1998-07-04").as_deref(), Some("1998:07:04 00:00:00"));
        assert_eq!(exif_date("1998-07-04T14:30").as_deref(), Some("1998:07:04 14:30:00"));
        assert_eq!(exif_date("1998-13-04"), None);
        assert_eq!(exif_date("yesterday"), None);
    }

    #[test]
    fn jpeg_keeps_iso_and_gains_date() {
        let jpg = jpeg_bytes(Array3::<u8>::zeros((16, 16, 3)).view(), 90, Some(&film())).unwrap();
        let out = jpeg_with_info(&jpg, &PhotoInfo { film: Some("Portra 400".into()), ..info() }).unwrap();
        let at = out.windows(6).position(|w| w == b"Exif\0\0").unwrap();
        let (ifd0, exif) = read_tiff(&out[at + 6..]).unwrap();
        assert_eq!(text(&ifd0, 270).as_deref(), Some("Portra 400"));
        assert_eq!(text(&ifd0, 271).as_deref(), Some("Nikon"));
        assert_eq!(text(&ifd0, 272).as_deref(), Some("FM2"));
        assert_eq!(text(&exif, 0x9003).as_deref(), Some("1998:07:04 00:00:00"));
        assert_eq!(text(&exif, LENS_MODEL).as_deref(), Some("Nikkor 50mm f/1.4"));
        let c = &exif.iter().find(|t| t.0 == USER_COMMENT).unwrap().3;
        let u: Vec<u16> = c[8..].chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        assert_eq!((&c[..8], String::from_utf16(&u).unwrap().as_str()), (&b"UNICODE\0"[..], "Día de playa"));
        assert_eq!(exif.iter().find(|t| t.0 == 0x8827).map(|t| t.3.clone()), Some(200u16.to_le_bytes().to_vec()));
        assert_eq!(out.windows(6).filter(|w| *w == b"Exif\0\0").count(), 1, "the old EXIF is replaced");
        assert_eq!(&out[out.len() - 2..], &[0xFF, 0xD9]);
    }

    #[test]
    fn tiff_keeps_pixels_and_gains_date() {
        let a = Array3::from_shape_fn((4, 5, 3), |(y, x, c)| (y * 100 + x * 10 + c) as u16);
        let tif = tiff16_bytes(&Picture16::Rgb(a.view()), Some(&film()));
        let out = tiff_with_info(&tif, &PhotoInfo { film: Some("Portra 400".into()), ..info() }).unwrap();
        let d = std::env::temp_dir().join(format!("pakon-meta-{}.tif", std::process::id()));
        std::fs::write(&d, &out).unwrap();
        let back = crate::output::read_tiff16_rgb(&d).unwrap();
        let _ = std::fs::remove_file(&d);
        assert_eq!(back, a);
        let (ifd0, exif) = read_tiff(&out).unwrap();
        assert_eq!(text(&ifd0, 306).as_deref(), Some("1998:07:04 00:00:00"));
        assert_eq!(text(&exif, 0x9003).as_deref(), Some("1998:07:04 00:00:00"));
        let xmp = text(&ifd0, XMP).unwrap();
        assert!(xmp.contains("Portra 400") && !xmp.contains("Kodak Gold"));
    }
}
