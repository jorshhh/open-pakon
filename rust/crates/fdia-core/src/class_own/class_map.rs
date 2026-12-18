//! Clean-room translation of the `class_map` module (`0x05e5c`, `0x2e8b8`).

/// 8-byte image buffer descriptor (`void *data; short width; short height;`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClassImage {
    pub data: Vec<u8>,
    pub width: i16,
    pub height: i16,
}

/// Sampling grid parameters read from `param_4` at offsets `0x7a224..=0x7a230`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClassMapGrid {
    /// Offset `+0x7a224`: starting X coordinate in the cropped image.
    pub start_x: i32,
    /// Offset `+0x7a228`: starting Y coordinate in the cropped image.
    pub start_y: i32,
    /// Offset `+0x7a22c`: horizontal sampling step (in pixels).
    pub step_x: i32,
    /// Offset `+0x7a230`: vertical sampling step (in rows).
    pub step_y: i32,
}

/// Allocates and zero-initializes a `ClassImage` buffer (`FUN_10005e5c` @ `0x05e5c`).
///
/// Parameter order matches the original function: `(img, height, width)`.
/// Returns `0` on success, or `0x11` if allocation fails or `(width as i32) * (height as i32) < 0`.
pub fn alloc_class_image(img: &mut ClassImage, height: i16, width: i16) -> i32 {
    img.width = width;
    img.height = height;
    let byte_count = (width as i32).wrapping_mul(height as i32);
    if byte_count < 0 {
        img.data = Vec::new();
        return 0x11;
    }
    let len = byte_count as usize;
    let mut buf = Vec::new();
    if buf.try_reserve_exact(len).is_err() {
        img.data = Vec::new();
        return 0x11;
    }
    buf.resize(len, 0u8);
    img.data = buf;
    0
}

/// Rebuilds the staggered class map from `src` (`FUN_1002e8b8` @ `0x2e8b8`).
///
/// Center-crops `src` to `(crop_width, crop_height)` into a temporary buffer, then samples
/// rows in pairs into `dst`: even rows start at `(start_x, start_y + r * step_y)` and
/// odd rows are staggered horizontally by `step_x / 2` (C signed division toward zero).
///
/// Returns `0` on success, or `0x11` if allocating the temporary cropped image fails.
pub fn rebuild_class_map(
    src: &ClassImage,
    crop_width: i16,
    crop_height: i16,
    grid: &ClassMapGrid,
    dst: &mut ClassImage,
) -> i32 {
    let start_x = grid.start_x;
    let start_y = grid.start_y;
    let step_x = grid.step_x;
    let step_y = grid.step_y;
    let dst_w = dst.width as i32;
    let dst_h = dst.height;

    let mut cropped = ClassImage::default();
    let err = alloc_class_image(&mut cropped, crop_height, crop_width);
    if err != 0 {
        return err;
    }

    let src_w = src.width as i32;
    let src_h = src.height as i32;
    let mut src_idx =
        (src_w - (crop_width as i32)) / 2 + src_w * ((src_h - (crop_height as i32)) / 2);


    let crop_w_stride: i32 = if crop_height < 1 {
        cropped.width as i32
    } else {
        let copy_len = crop_width as usize;
        let mut dst_idx = 0usize;
        for _ in 0..crop_height {
            let s = src_idx as usize;
            cropped.data[dst_idx..dst_idx + copy_len]
                .copy_from_slice(&src.data[s..s + copy_len]);
            dst_idx += cropped.width as usize;
            src_idx += src_w;
        }
        cropped.width as i32
    };

    let row_step_bytes = crop_w_stride.wrapping_mul(step_y);
    let mut pu_idx = start_x.wrapping_add(start_y.wrapping_mul(crop_w_stride));
    let mut out_idx = 0usize;
    let half_step_x = step_x / 2;

    let mut y: i32 = 0;
    if 0 < dst_h {
        let dst_h_i32 = dst_h as i32;
        while y < dst_h_i32 {
            // Even row (y)
            if 0 < dst_w {
                for _ in 0..dst_w {
                    dst.data[out_idx] = cropped.data[pu_idx as usize];
                    pu_idx = pu_idx.wrapping_add(step_x);
                    out_idx += 1;
                }
            }
            pu_idx = pu_idx
                .wrapping_add(half_step_x.wrapping_sub(step_x.wrapping_mul(dst_w)))
                .wrapping_add(row_step_bytes);

            // Odd row (y + 1)
            if 0 < dst_w && out_idx + (dst_w as usize) <= dst.data.len() {
                for _ in 0..dst_w {
                    dst.data[out_idx] = cropped.data[pu_idx as usize];
                    pu_idx = pu_idx.wrapping_add(step_x);
                    out_idx += 1;
                }
            }
            pu_idx = pu_idx.wrapping_add(
                row_step_bytes.wrapping_sub(step_x.wrapping_mul(dst_w).wrapping_add(half_step_x)),
            );

            y += 2;
        }
    }

    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alloc_image_initializes_zeroed_buffer() {
        let mut img = ClassImage::default();
        assert_eq!(alloc_class_image(&mut img, 3, 4), 0);
        assert_eq!(img.width, 4);
        assert_eq!(img.height, 3);
        assert_eq!(img.data, vec![0u8; 12]);
    }

    #[test]
    fn alloc_image_negative_size_returns_0x11() {
        let mut img = ClassImage::default();
        assert_eq!(alloc_class_image(&mut img, -2, 4), 0x11);
        assert!(img.data.is_empty());
    }

    #[test]
    fn rebuild_class_map_crops_and_samples_staggered_grid() {
        // 8x6 source image where each pixel encodes y * 10 + x
        let mut src_data = Vec::with_capacity(48);
        for y in 0..6u8 {
            for x in 0..8u8 {
                src_data.push(y * 10 + x);
            }
        }
        let src = ClassImage {
            data: src_data,
            width: 8,
            height: 6,
        };
        // Center-crop to 6x4 -> source x in [1..7), y in [1..5)
        let grid = ClassMapGrid {
            start_x: 0,
            start_y: 0,
            step_x: 2,
            step_y: 1,
        };
        let mut dst = ClassImage::default();
        assert_eq!(alloc_class_image(&mut dst, 4, 2), 0);

        assert_eq!(rebuild_class_map(&src, 6, 4, &grid, &mut dst), 0);
        // Cropped row 0 = src row 1 starting at x=1: 11,12,13,14,15,16
        // Row 0 (even): x=0,2 -> 11, 13
        // Row 1 (odd, +step_x/2 = +1): x=1,3 -> 22, 24
        // Row 2 (even): x=0,2 -> 31, 33
        // Row 3 (odd): x=1,3 -> 42, 44
        assert_eq!(dst.data, vec![11, 13, 22, 24, 31, 33, 42, 44]);
    }

    #[test]
    fn rebuild_class_map_width_ge_6_matches_scalar_loop() {
        let mut src_data = Vec::with_capacity(20 * 4);
        for y in 0..4u8 {
            for x in 0..20u8 {
                src_data.push(y * 20 + x);
            }
        }
        let src = ClassImage {
            data: src_data,
            width: 20,
            height: 4,
        };
        let grid = ClassMapGrid {
            start_x: 1,
            start_y: 0,
            step_x: 2,
            step_y: 1,
        };
        let mut dst = ClassImage::default();
        assert_eq!(alloc_class_image(&mut dst, 2, 7), 0);
        assert_eq!(rebuild_class_map(&src, 18, 2, &grid, &mut dst), 0);

        // Cropped starts at src x=1, y=1:
        // row 0: src(y=1, x=1 + 1 + 2*col) = 20 + 2 + 2*col
        // row 1: src(y=2, x=1 + 1 + 1 + 2*col) = 40 + 3 + 2*col
        let mut expected = Vec::new();
        for col in 0..7u8 {
            expected.push(22 + 2 * col);
        }
        for col in 0..7u8 {
            expected.push(43 + 2 * col);
        }
        assert_eq!(dst.data, expected);
    }
}
