//! PSI 3's PFD stage runs in Rust (`pakon_image::pfd`); this checks that port against
//! `oem/PakonIMAu.dll`'s pedestal filter (`FUN_10161ed0`) under Unicorn, on small pictures.

#[cfg(test)]
mod tests {
    use pakon_image::pfd::{Pfd, Plane};
    use unicorn_engine::RegisterX86;

    /// The pedestal filter: thiscall (input, pedestal, texture), each an image handle.
    const F_PEDESTAL: u32 = 0x1016_1ED0;
    /// Image handle constructor: thiscall (type, rows, cols, pixels, 0).
    const F_IMAGE: u32 = 0x104D_2FC0;
    /// The int16 image type.
    const INT16: u32 = 0x106C_8250;
    /// The int16 handle vtable callers write over the base one after constructing.
    const HANDLE: u32 = 0x1057_B100;

    fn dll() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../oem/PakonIMAu.dll")
    }

    /// The DLL's pedestal of `n` with the default settings, as they are: the op (`FUN_100aa3c0`) has
    /// `FUN_10127dd0` fit them to the picture's size on a copy, which it then drops.
    fn oem_pedestal(n: &Plane) -> Plane {
        let p = Pfd::default();
        let mut e = crate::flesh::machine(&dll()).unwrap();
        let algo = e.alloc(0x60, None).unwrap();
        let w = |e: &mut crate::emu::Machine<_>, a: u32, b: &[u8]| e.write(a, b).unwrap();
        w(&mut e, algo + 0x10, &(p.n_levels as i32).to_le_bytes());
        w(&mut e, algo + 0x14, &(-1i32).to_le_bytes());
        w(&mut e, algo + 0x18, &p.pedestal_sigma.to_le_bytes());
        let g: Vec<u8> = p.gradient_thresholds.iter().flat_map(|v| v.to_le_bytes()).collect();
        let gv = e.alloc(g.len() as u32, Some(&g)).unwrap();
        let end = gv + g.len() as u32;
        w(&mut e, algo + 0x24, &crate::emu::le_u32s(&[gv, end, end]));
        w(&mut e, algo + 0x30, &p.residual_threshold_factor.to_le_bytes());
        w(&mut e, algo + 0x38, &p.control_signal_threshold.to_le_bytes());
        w(&mut e, algo + 0x40, &p.control_signal_gain.to_le_bytes());
        w(&mut e, algo + 0x48, &p.n_base_filter_passes.to_le_bytes());

        let px = e.alloc(2 * (n.w * n.h) as u32, Some(&crate::emu::le_i16s(&n.d))).unwrap();
        let input = e.alloc(8, None).unwrap();
        let ty = e.u32(INT16);
        e.uc.reg_write(RegisterX86::ECX, input as u64).unwrap();
        e.call(F_IMAGE, &[ty, n.h as u32, n.w as u32, px, 0]).unwrap();
        e.write(input, &HANDLE.to_le_bytes()).unwrap();
        let ped = e.alloc(8, Some(&crate::emu::le_u32s(&[HANDLE, 0]))).unwrap();
        let tex = e.alloc(8, Some(&crate::emu::le_u32s(&[HANDLE, 0]))).unwrap();
        e.uc.reg_write(RegisterX86::ECX, algo as u64).unwrap();
        let trail = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let t2 = trail.clone();
        e.uc.add_block_hook(1, 0, move |_, a, _| {
            let mut t = t2.lock().unwrap();
            t.push_back(a as u32);
            if t.len() > 40 {
                t.pop_front();
            }
        })
        .unwrap();
        // The 53-bit precision a Windows program runs at: `int(5 * 1.4)` is 7 there and 6 at 64 bits.
        e.uc.reg_write(RegisterX86::FPCW, 0x27F).unwrap();
        if let Err(err) = e.call(F_PEDESTAL, &[input, ped, tex]) {
            let t: Vec<String> = trail.lock().unwrap().iter().map(|a| format!("{a:x}")).collect();
            panic!("{err}: {}", t.join(" "));
        }
        let imp = e.u32(ped + 4);
        let (rows, cols) = (e.u32(imp + 0x10) as usize, e.u32(imp + 0x14) as usize);
        assert_eq!((cols, rows), (n.w, n.h));
        let ptrs = e.u32(imp + 0x18);
        let d = (0..rows).flat_map(|y| e.s16(e.u32(ptrs + 4 * y as u32), cols)).collect();
        Plane { w: cols, h: rows, d }
    }

    fn picture(w: usize, h: usize) -> Plane {
        // A step, a ramp, a bright disc and pseudo-random noise.
        let mut s = 12345u32;
        let d = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as i32, (i / w) as i32);
                s = s.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let noise = ((s >> 16) % 61) as i32 - 30;
                let disc = if (x - 3 * w as i32 / 4).pow(2) + (y - h as i32 / 3).pow(2) < (h as i32 / 6).pow(2) { 900 } else { 0 };
                (if x < w as i32 / 3 { 900 } else { 1800 } + 4 * y + disc + noise).clamp(0, 4095) as i16
            })
            .collect();
        Plane { w, h, d }
    }

    /// The DLL's Gaussian (`FUN_102b4cb0`) of `n`.
    fn oem_blur(n: &Plane, sigma: f64) -> Plane {
        let mut e = crate::flesh::machine(&dll()).unwrap();
        let this = e.alloc(0x60, None).unwrap();
        let px = e.alloc(2 * (n.w * n.h) as u32, Some(&crate::emu::le_i16s(&n.d))).unwrap();
        let input = e.alloc(8, None).unwrap();
        let ty = e.u32(INT16);
        e.uc.reg_write(RegisterX86::ECX, input as u64).unwrap();
        e.call(F_IMAGE, &[ty, n.h as u32, n.w as u32, px, 0]).unwrap();
        e.write(input, &HANDLE.to_le_bytes()).unwrap();
        let tmp = e.alloc(8, Some(&crate::emu::le_u32s(&[HANDLE, 0]))).unwrap();
        let out = e.alloc(8, None).unwrap();
        e.uc.reg_write(RegisterX86::ECX, out as u64).unwrap();
        e.call(F_IMAGE, &[ty, n.h as u32, n.w as u32, 0, 0]).unwrap();
        e.write(out, &HANDLE.to_le_bytes()).unwrap();
        let s = sigma.to_le_bytes();
        e.uc.reg_write(RegisterX86::ECX, this as u64).unwrap();
        e.call(0x102B_4CB0, &[input, u32::from_le_bytes(s[..4].try_into().unwrap()), u32::from_le_bytes(s[4..].try_into().unwrap()), tmp, out])
            .unwrap();
        read_plane(&e, out)
    }

    fn read_plane(e: &crate::emu::Machine<crate::flesh::FleshState>, h: u32) -> Plane {
        let imp = e.u32(h + 4);
        let (rows, cols) = (e.u32(imp + 0x10) as usize, e.u32(imp + 0x14) as usize);
        let ptrs = e.u32(imp + 0x18);
        let d = (0..rows).flat_map(|y| e.s16(e.u32(ptrs + 4 * y as u32), cols)).collect();
        Plane { w: cols, h: rows, d }
    }

    /// Many tiny pictures of coarse noise: they meet the sums that fall next to a half, which a
    /// blur in floating point rounds the other way.
    #[test]
    fn rust_blur_rounds_like_the_dll() {
        let mut s = 7u32;
        for k in 0..60 {
            let (w, h) = [(5, 4), (4, 3), (6, 6), (9, 5)][k % 4];
            let d = (0..w * h)
                .map(|_| {
                    s = s.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    (1000 + (s >> 16) % 400) as i16
                })
                .collect();
            let n = Plane { w, h, d };
            assert_eq!(oem_blur(&n, 0.9), pakon_image::pfd::blur(&n, 0.9), "{n:?}");
        }
    }

    #[test]
    fn rust_blur_matches_the_dll() {
        let n = picture(23, 17);
        let oem = oem_blur(&n, 0.9);
        let ours = pakon_image::pfd::blur(&n, 0.9);
        for y in 0..n.h {
            let a: Vec<i16> = oem.d[y * n.w..(y + 1) * n.w].to_vec();
            let b: Vec<i16> = ours.d[y * n.w..(y + 1) * n.w].to_vec();
            if a != b {
                eprintln!("row {y}\n oem {a:?}\n us  {b:?}");
            }
        }
        assert_eq!(oem, ours);
    }

    #[test]
    fn rust_pedestal_matches_the_dll() {
        // A ramp and a noisy step, small enough that the coarse levels reach across them.
        let of = |f: fn(i32, i32) -> i32| Plane { w: 160, h: 120, d: (0..160 * 120).map(|i| f(i % 160, i / 160) as i16).collect() };
        let ramp = of(|x, y| 1000 + 5 * x + 3 * y);
        let step = of(|x, y| if x < 80 { 1000 } else { 2500 } + if (x + y) % 2 == 0 { 20 } else { -20 });
        let sizes = [(9, 7), (33, 20), (24, 33), (97, 64), (160, 121), (192, 128), (300, 200), (701, 660)];
        for n in sizes.map(|(w, h)| picture(w, h)).into_iter().chain([ramp, step]) {
            let (w, h) = (n.w, n.h);
            let oem = oem_pedestal(&n);
            let ours = Pfd::default().pedestal(&n);
            let diff: Vec<i32> = oem.d.iter().zip(&ours.d).map(|(a, b)| (*a as i32 - *b as i32).abs()).collect();
            let worst = diff.iter().max().unwrap();
            let off = diff.iter().filter(|&&d| d > 0).count();
            eprintln!("{w}x{h}: {off} of {} pixels differ, worst {worst}", diff.len());
            assert_eq!(*worst, 0, "{w}x{h}");
        }
    }
}
