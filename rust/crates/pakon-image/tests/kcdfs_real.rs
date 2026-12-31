//! PSI 2.4's scene balance (`ansel::kcdfs`) against the real `PakonIMAu.dll` on Windows: the thumbnails it was
//! given, and the SCP LUTs and shifts it returned. Set `PAKON_PSI24_KCDFS` to the capture's folder; without it
//! the test does nothing. `script.txt` there is what the DLL was called with, its numbers in hexadecimal.

use ndarray::Array3;
use pakon_image::ansel::kcdfs::{kcdfs_dir, Kcdfs};

#[test]
fn balance_matches_the_real_dll() {
    let Some(dir) = std::env::var_os("PAKON_PSI24_KCDFS").map(std::path::PathBuf::from) else { return };
    let bytes = |name: &str| std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    let u16s = |name: &str| -> Vec<u16> { bytes(name).chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect() };
    let hex = |s: &str| usize::from_str_radix(s.trim_start_matches("0x"), 16).unwrap();

    let script = String::from_utf8(bytes("script.txt")).unwrap();
    let (mut thumbs, mut dmin, mut asked) = (Vec::new(), None, Vec::new());
    for line in script.lines() {
        match line.split_whitespace().collect::<Vec<_>>()[..] {
            ["buf", _, "blob", path] => {
                // three planes of 192 rows x 128 columns: the picture on its side
                let v = u16s(path.trim_matches('"').rsplit(['/', '\\']).next().unwrap());
                assert_eq!(v.len(), 3 * 192 * 128, "{path}");
                thumbs.push(Array3::from_shape_fn((192, 128, 3), |(y, x, c)| v[(c * 192 + y) * 128 + x] as i16));
            }
            ["call", "PIKcdfsStartNewRoll", _, r, g, b] => dmin = Some([r, g, b].map(|v| hex(v) as i16)),
            ["callret", "sh", at, call, frame] => {
                let c = ["_R", "_G", "_B"].iter().position(|s| call.ends_with(s)).unwrap();
                asked.push((hex(at) / 4, hex(frame), c));
            }
            _ => {}
        }
    }
    assert!(!thumbs.is_empty() && !asked.is_empty(), "script.txt: no thumbnails or no shifts asked for");

    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let ours = Kcdfs::new(&kcdfs_dir(&repo)).unwrap().balance(&thumbs, None, dmin.unwrap(), true).unwrap();

    let luts: Vec<u16> = ours.scp_luts.unwrap().iter().flatten().copied().collect();
    assert!(luts == u16s("scp_lut.u16"), "SCP LUTs");

    let real: Vec<i32> = bytes("shifts_i32.bin").chunks_exact(4).map(|b| i32::from_le_bytes(b.try_into().unwrap())).collect();
    for (at, frame, c) in asked {
        // asked for a frame past the end, the DLL answers for the last one
        let frame = frame.min(thumbs.len() - 1);
        assert_eq!(ours.shifts[frame][c] as i32, real[at], "frame {frame}, channel {c}");
    }
}
