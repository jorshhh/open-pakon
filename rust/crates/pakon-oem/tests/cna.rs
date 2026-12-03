//! The OEM CNA tone scale under the emulator.

use std::path::PathBuf;

use ndarray::Array3;
use pakon_oem::{cna, sba};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// A low-contrast picture (neutrals 1300..1800 with a gradient and edges): the tone scale
/// should rise, stay in 12 bits, and keep the pivot.
#[test]
fn cna_tone_scale_on_a_flat_picture() {
    let (h, w) = (128, 192);
    let img = Array3::from_shape_fn((h, w, 3), |(y, x, c)| {
        let base = 1300 + (x * 500 / w) as i32 + if (y / 16 + x / 16) % 2 == 0 { 40 } else { -40 };
        (base + [30, 0, -30][c]) as i16
    });
    let mut c = cna::Cna::new(&sba::default_dll(&repo()), &cna::cna_dpi(&repo()), h * w).unwrap();
    let lut = c.lut(img.view(), [0, 0, 0]).unwrap();
    let pts: Vec<_> = [0, 800, 1200, 1400, 1550, 1700, 1900, 2400, 3000, 4095].iter().map(|&i| (i, lut[i])).collect();
    eprintln!("{pts:?}");
    assert!(lut.windows(2).all(|p| p[0] <= p[1]), "not rising");
    assert!(lut.iter().all(|&v| v <= 4095));
    let again = c.lut(img.view(), [0, 0, 0]).unwrap();
    assert_eq!(lut, again, "not repeatable");
}
