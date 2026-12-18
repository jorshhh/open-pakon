//! Clean-room port of FDIA's class stage (subject 0x3bea0, kao 0x397c8, class map 0x2e8b8).

pub mod class_map;
pub mod kao;
pub mod subject;

/// Clean-room class-stage pipeline: `0x3bea0` (subject) -> `0x397c8` (kao) -> `0x2e8b8` (class map).
/// Returns `(n, scores, lattice_cls)` matching `crate::class_stage::ClassMaps`.
pub fn class_maps_own(
    img_s: &[u16],
    w: usize,
    h: usize,
    post: &[u16],
    pw: usize,
    ph: usize,
    tbl: &[i16],
    par: &[u8],
) -> Result<(u8, Vec<i64>, Vec<u8>), String> {
    if tbl.len() < 4096 {
        return Err(format!("tbl too short: {}", tbl.len()));
    }
    let wi = w as i16;
    let hi = h as i16;
    let face = [0i16, 0, wi, hi, wi, hi, wi / 2, hi / 2];
    let src_rgb: Vec<i16> = img_s.iter().map(|&v| v as i16).collect();
    let mut dst_mask = vec![0u8; w * h];
    let mut out_boxes = vec![subject::SubjectBox::default(); 256];
    let mut out_count = 0u8;

    let ret_s = subject::fun_1003bea0(
        &face,
        tbl,
        &src_rgb,
        wi,
        hi,
        &mut dst_mask,
        wi,
        hi,
        &mut out_boxes,
        &mut out_count,
    );
    if ret_s != 0 {
        return Err(format!("subject 0x3bea0 returned {ret_s}"));
    }

    let n = out_count as usize;
    let mut scores = Vec::with_capacity(n);
    if n > 0 {
        let mut cands: Vec<kao::KaoCandidate> = out_boxes[..n]
            .iter()
            .map(|b| kao::KaoCandidate {
                x0: b.x0 as u16,
                y0: b.y0 as u16,
                x1: b.x1 as u16,
                y1: b.y1 as u16,
                score: b.class_id as u16,
                pad: b.label as u16,
            })
            .collect();
        let pwi = pw as i16;
        let phi = ph as i16;
        let kimg = kao::KaoImage {
            data: post,
            width: pwi,
            height: phi,
            box_w: pwi,
            box_h: phi,
            center_x: pwi / 2,
            center_y: phi / 2,
        };
        let ret_k = kao::fun_100397c8_from_dict(&kimg, par, out_count as i8, &mut cands);
        if ret_k != 0 {
            return Err(format!("kao 0x397c8 returned {ret_k}"));
        }
        for c in &cands {
            scores.push(c.score as i64);
        }
    }

    let lat = crate::units::lattice(h as i64, w as i64, 5)?;
    let (th, tw) = (lat.shape.0 as usize, lat.shape.1 as usize);
    let (mx, my, sx, sy) = lat.par;
    let src_img = class_map::ClassImage {
        data: dst_mask,
        width: wi,
        height: hi,
    };
    let grid = class_map::ClassMapGrid {
        start_x: mx as i32,
        start_y: my as i32,
        step_x: sx as i32,
        step_y: sy as i32,
    };
    let mut dst_img = class_map::ClassImage {
        data: vec![0u8; tw * th],
        width: tw as i16,
        height: th as i16,
    };
    let ret_m = class_map::rebuild_class_map(&src_img, wi, hi, &grid, &mut dst_img);
    if ret_m != 0 {
        return Err(format!("class_map 0x2e8b8 returned {ret_m}"));
    }

    Ok((out_count, scores, dst_img.data))
}

#[cfg(test)]
mod unicorn_fixture_tests {
    use super::class_map::{rebuild_class_map, ClassImage, ClassMapGrid};
    use super::kao::{fun_100397c8_from_dict, KaoCandidate, KaoImage};
    use super::subject::{fun_1003bea0, SubjectBox};
    use std::path::PathBuf;

    fn fixtures_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("archive/class_port_own/fixtures")
    }

    fn rd_i16(b: &[u8], off: usize) -> i16 {
        i16::from_le_bytes([b[off], b[off + 1]])
    }
    fn rd_u16(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }
    fn rd_i32(b: &[u8], off: usize) -> i32 {
        i32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
    fn rd_u32(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    #[test]
    fn test_2e8b8_against_unicorn() {
        let dir = fixtures_dir().join("2e8b8");
        if !dir.is_dir() { eprintln!("skipping: no 2e8b8 fixtures (gitignored, local only)"); return; }
        if !dir.exists() {
            return;
        }
        let mut count = 0;
        for idx in 0..20 {
            let hdr_p = dir.join(format!("call_{idx:02}.hdr"));
            if !hdr_p.exists() {
                break;
            }
            let hdr = std::fs::read(&hdr_p).unwrap();
            let src_w = rd_i16(&hdr, 0);
            let src_h = rd_i16(&hdr, 2);
            let crop_w = rd_i16(&hdr, 4);
            let crop_h = rd_i16(&hdr, 6);
            let grid = ClassMapGrid {
                start_x: rd_i32(&hdr, 8),
                start_y: rd_i32(&hdr, 12),
                step_x: rd_i32(&hdr, 16),
                step_y: rd_i32(&hdr, 20),
            };
            let dst_w = rd_i32(&hdr, 24) as i16;
            let dst_h = rd_i32(&hdr, 28) as i16;
            let exp_ret = rd_u32(&hdr, 32) as i32;

            let src_data = std::fs::read(dir.join(format!("call_{idx:02}.src"))).unwrap();
            let exp_dst = std::fs::read(dir.join(format!("call_{idx:02}.dst"))).unwrap();

            let src = ClassImage {
                data: src_data,
                width: src_w,
                height: src_h,
            };
            let mut dst = ClassImage {
                data: vec![0u8; (dst_w as usize) * (dst_h as usize)],
                width: dst_w,
                height: dst_h,
            };
            let ret = rebuild_class_map(&src, crop_w, crop_h, &grid, &mut dst);
            assert_eq!(ret, exp_ret, "2e8b8 call_{idx:02} ret mismatch");
            let diff = dst.data.iter().zip(exp_dst.iter()).filter(|(a, b)| a != b).count();
            assert_eq!(diff, 0, "2e8b8 call_{idx:02} dst mismatch ({diff} bytes differ)");
            count += 1;
        }
        assert!(count > 0, "no 2e8b8 fixtures found");
    }

    #[test]
    fn test_3bea0_against_unicorn() {
        let dir = fixtures_dir().join("3bea0");
        if !dir.is_dir() { eprintln!("skipping: no 3bea0 fixtures (gitignored, local only)"); return; }
        if !dir.exists() {
            return;
        }
        let mut count = 0;
        for idx in 0..20 {
            let hdr_p = dir.join(format!("call_{idx:02}.hdr"));
            if !hdr_p.exists() {
                break;
            }
            let hdr = std::fs::read(&hdr_p).unwrap();
            let src_w = rd_i16(&hdr, 0);
            let src_h = rd_i16(&hdr, 2);
            let dst_w = rd_i16(&hdr, 4);
            let dst_h = rd_i16(&hdr, 6);
            let exp_cnt = hdr[8];
            let exp_ret = rd_u32(&hdr, 9) as i32;

            let face_b = std::fs::read(dir.join(format!("call_{idx:02}.face"))).unwrap();
            let lut_b = std::fs::read(dir.join(format!("call_{idx:02}.lut"))).unwrap();
            let src_b = std::fs::read(dir.join(format!("call_{idx:02}.src"))).unwrap();
            let exp_mask = std::fs::read(dir.join(format!("call_{idx:02}.mask"))).unwrap();
            let exp_boxes_b = std::fs::read(dir.join(format!("call_{idx:02}.boxes"))).unwrap();

            let face: Vec<i16> = face_b.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
            let lut: Vec<i16> = lut_b.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
            let src_rgb: Vec<i16> = src_b.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
            let exp_boxes: Vec<SubjectBox> = exp_boxes_b
                .as_chunks::<12>().0.iter()
                .map(|c| SubjectBox {
                    x0: rd_i16(c, 0),
                    y0: rd_i16(c, 2),
                    x1: rd_i16(c, 4),
                    y1: rd_i16(c, 6),
                    class_id: rd_i16(c, 8),
                    label: rd_i16(c, 10),
                })
                .collect();

            let mut dst_mask = vec![0u8; (dst_w as usize) * (dst_h as usize)];
            let mut out_boxes = vec![SubjectBox::default(); 256];
            let mut out_count = 0u8;

            let ret = fun_1003bea0(
                &face,
                &lut,
                &src_rgb,
                src_w,
                src_h,
                &mut dst_mask,
                dst_w,
                dst_h,
                &mut out_boxes,
                &mut out_count,
            );
            assert_eq!(ret, exp_ret, "3bea0 call_{idx:02} ret mismatch");
            assert_eq!(out_count, exp_cnt, "3bea0 call_{idx:02} out_count mismatch");
            assert_eq!(&out_boxes[..out_count as usize], &exp_boxes[..], "3bea0 call_{idx:02} boxes mismatch");
            let diff = dst_mask.iter().zip(exp_mask.iter()).filter(|(a, b)| a != b).count();
            assert_eq!(diff, 0, "3bea0 call_{idx:02} mask mismatch ({diff} bytes differ)");
            count += 1;
        }
        assert!(count > 0, "no 3bea0 fixtures found");
    }

    #[test]
    fn test_397c8_against_unicorn() {
        let dir = fixtures_dir().join("397c8");
        if !dir.is_dir() { eprintln!("skipping: no 397c8 fixtures (gitignored, local only)"); return; }
        if !dir.exists() {
            return;
        }
        let mut count = 0;
        for idx in 0..20 {
            let hdr_p = dir.join(format!("call_{idx:02}.hdr"));
            if !hdr_p.exists() {
                break;
            }
            let hdr = std::fs::read(&hdr_p).unwrap();
            let w = rd_i16(&hdr, 0);
            let h = rd_i16(&hdr, 2);
            let bw = rd_i16(&hdr, 4);
            let bh = rd_i16(&hdr, 6);
            let cx = rd_i16(&hdr, 8);
            let cy = rd_i16(&hdr, 10);
            let num_cand = hdr[12] as i8;
            let exp_ret = rd_u32(&hdr, 13);

            let img_b = std::fs::read(dir.join(format!("call_{idx:02}.img"))).unwrap();
            let dict_b = std::fs::read(dir.join(format!("call_{idx:02}.dict"))).unwrap();
            let cin_b = std::fs::read(dir.join(format!("call_{idx:02}.cin"))).unwrap();
            let cout_b = std::fs::read(dir.join(format!("call_{idx:02}.cout"))).unwrap();

            let img_u16: Vec<u16> = img_b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let parse_cands = |b: &[u8]| -> Vec<KaoCandidate> {
                b.as_chunks::<12>().0.iter()
                    .map(|c| KaoCandidate {
                        x0: rd_u16(c, 0),
                        y0: rd_u16(c, 2),
                        x1: rd_u16(c, 4),
                        y1: rd_u16(c, 6),
                        score: rd_u16(c, 8),
                        pad: rd_u16(c, 10),
                    })
                    .collect()
            };
            let mut cands = parse_cands(&cin_b);
            let exp_cands = parse_cands(&cout_b);

            let img = KaoImage {
                data: &img_u16,
                width: w,
                height: h,
                box_w: bw,
                box_h: bh,
                center_x: cx,
                center_y: cy,
            };
            let ret = fun_100397c8_from_dict(&img, &dict_b, num_cand, &mut cands);
            assert_eq!(ret, exp_ret, "397c8 call_{idx:02} ret mismatch");
            assert_eq!(cands, exp_cands, "397c8 call_{idx:02} candidates mismatch");
            count += 1;
        }
        assert!(count > 0, "no 397c8 fixtures found");
    }
}
