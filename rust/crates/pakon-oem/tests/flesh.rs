//! The OEM flesh (skin) analysis under the emulator.

use std::path::PathBuf;

use ndarray::Array3;
use pakon_oem::{flesh, sba};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// A grey picture with no skin: no shift. The same picture with a large skin-coloured
/// patch: the analysis runs and gives one shift for R, G and B alike.
#[test]
fn flesh_runs() {
    let (h, w) = (128, 192);
    let mut f = flesh::Flesh::new(&sba::default_dll(&repo()), &flesh::flesh_dir(&repo()), h * w).unwrap();
    let grey = Array3::from_shape_fn((h, w, 3), |(y, x, _)| (1400 + ((x + y) % 7) as i32 * 5) as i16);
    let r = f.analyze(grey.view(), [0, 0, 0], 0.0).unwrap();
    eprintln!("grey: {r:?}");
    let skin = Array3::from_shape_fn((h, w, 3), |(y, x, c)| {
        let inside = (32..96).contains(&y) && (64..128).contains(&x);
        let v = if inside { [1825, 1616, 1587][c] } else { 1400 };
        (v + ((x + y) % 7) as i32 * 5) as i16
    });
    let r2 = f.analyze(skin.view(), [0, 0, 0], 0.0).unwrap();
    eprintln!("skin: {r2:?}");
    assert_eq!(r2.shift[0], r2.shift[1]);
    assert_eq!(r2.shift[1], r2.shift[2]);
    let again = f.analyze(skin.view(), [0, 0, 0], 0.0).unwrap();
    assert_eq!(r2, again, "not repeatable");
}
