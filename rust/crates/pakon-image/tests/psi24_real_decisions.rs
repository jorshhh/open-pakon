//! `ebp::hq_params` / `hq_params_fast` on real frames give the decisions recorded before their single-core
//! loops were split across threads (integer histograms and sums only, so nothing may move). Recorded again when the
//! render took over the DLL's own CMM grid, its rounding in EBP and the edges of its noise estimate. Set
//! `PAKON_OEM_RAWS` to a folder with the OEM 2.4 roll test's per-frame RPD raws (`10A.raw`, ...: a 16-byte
//! header, then planar u16 3 x 2000 x 3000); without it the test does nothing.
use pakon_image::ebp::{self, Gamma};
use pakon_image::psi24;

const W: usize = 3000;
const H: usize = 2000;

/// (raw, RPD shift added to the whole field as the brightness slider does, hq_params, hq_params_fast):
/// knee and no knee, Gamma from the edge statistic, estimated, clamped at 0.7 and the narrow-histogram 1.
const CASES: &[(&str, f32, &str, &str)] = &[
    ("10A.raw", 0.0, "HqParams { gain: GainInfo { lo: [0, 11, 27], hi: [224, 242, 245], lo2: 3, hi2: 252, k1: 1.0, p: 1.136701337295691, off: [0, 11, 27], s: [1.1383928571428572, 1.103896103896104, 1.1697247706422018], knee: None }, gamma: 0.7, nv: 0.700646162033081, bp_mean: 56.84523211111111 }", "HqParams { gain: GainInfo { lo: [0, 11, 27], hi: [224, 242, 245], lo2: 3, hi2: 252, k1: 1.0, p: 1.136701337295691, off: [0, 11, 27], s: [1.1383928571428572, 1.103896103896104, 1.1697247706422018], knee: None }, gamma: 0.7, nv: 0.700646162033081, bp_mean: 57.77170022222222 }"),
    ("10A.raw", 800.0, "HqParams { gain: GainInfo { lo: [3, 105, 208], hi: [255, 255, 255], lo2: 17, hi2: 166, k1: 1.3355704697986577, p: 2.2755265242672005, off: [3, 105, 208], s: [1.0, 1.0, 1.9921875], knee: Some([272.0, 2656.0, 176.0, 3360.0, 1.3355704697986577, 0.5056179775280899]) }, gamma: 0.8893453817879575, nv: 1.3903334140777588, bp_mean: 133.17631322222223 }", "HqParams { gain: GainInfo { lo: [3, 105, 208], hi: [255, 255, 255], lo2: 17, hi2: 166, k1: 1.3355704697986577, p: 2.2755265242672005, off: [3, 105, 208], s: [1.0, 1.0, 1.9921875], knee: Some([272.0, 2656.0, 176.0, 3360.0, 1.3355704697986577, 0.5056179775280899]) }, gamma: 0.8893453817879575, nv: 1.3903334140777588, bp_mean: 134.0198155 }"),
    ("15A.raw", 0.0, "HqParams { gain: GainInfo { lo: [0, 11, 28], hi: [152, 178, 195], lo2: 3, hi2: 134, k1: 1.4580152671755726, p: 2.2950240316652533, off: [0, 11, 28], s: [1.6776315789473684, 1.526946107784431, 1.526946107784431], knee: Some([48.0, 2144.0, 48.0, 3104.0, 1.4580152671755726, 0.5041322314049587]) }, gamma: 0.9773275963528587, nv: 0.12089745700359344, bp_mean: 124.71367244444444 }", "HqParams { gain: GainInfo { lo: [0, 11, 28], hi: [152, 178, 195], lo2: 3, hi2: 134, k1: 1.4580152671755726, p: 2.2950240316652533, off: [0, 11, 28], s: [1.6776315789473684, 1.526946107784431, 1.526946107784431], knee: Some([48.0, 2144.0, 48.0, 3104.0, 1.4580152671755726, 0.5041322314049587]) }, gamma: 0.9773275963528587, nv: 0.12089745700359344, bp_mean: 124.22087888888889 }"),
    ("22A.raw", -400.0, "HqParams { gain: GainInfo { lo: [0, 0, 3], hi: [35, 62, 103], lo2: 3, hi2: 63, k1: 1.0, p: 3.883248730964467, off: [0, 0, 3], s: [1.9921875, 1.1233480176211454, 1.0], knee: None }, gamma: 0.7583014123583777, nv: 0.09671277552843094, bp_mean: 53.04832677777778 }", "HqParams { gain: GainInfo { lo: [0, 0, 3], hi: [35, 62, 103], lo2: 3, hi2: 63, k1: 1.0, p: 3.883248730964467, off: [0, 0, 3], s: [1.9921875, 1.1233480176211454, 1.0], knee: None }, gamma: 0.7583014123583777, nv: 0.09671277552843094, bp_mean: 53.357798333333335 }"),
    ("0A.raw", -800.0, "HqParams { gain: GainInfo { lo: [2, 0, 0], hi: [2, 0, 0], lo2: 255, hi2: 3, k1: 1.0, p: 1.0, off: [0, 0, 0], s: [1.0, 1.0, 1.0], knee: None }, gamma: 1.0, nv: 2.3697920426002383e-7, bp_mean: 8.333333333333333e-7 }", "HqParams { gain: GainInfo { lo: [2, 0, 0], hi: [2, 0, 0], lo2: 255, hi2: 3, k1: 1.0, p: 1.0, off: [0, 0, 0], s: [1.0, 1.0, 1.0], knee: None }, gamma: 1.0, nv: 2.3697920426002383e-7, bp_mean: 0.6666616111111111 }"),
];

fn field(path: &std::path::Path, off: f32) -> Vec<Vec<f32>> {
    let b = std::fs::read(path).unwrap();
    let v: Vec<u16> = b[16..].as_chunks::<2>().0.iter().map(|&v| u16::from_le_bytes(v)).collect();
    assert_eq!(v.len(), 3 * W * H);
    let v = &v;
    (0..H).map(|y| (0..W).flat_map(|x| (0..3).map(move |c| (v[c * W * H + y * W + x] as f32 + off).clamp(0.0, 4095.0))).collect()).collect()
}

#[test]
fn real_frame_decisions_unchanged() {
    let Ok(dir) = std::env::var("PAKON_OEM_RAWS") else { return };
    let gamma = Gamma::Auto { cap: psi24::GAMMA_CAP };
    for &(raw, off, exact, fast) in CASES {
        let mut q = psi24::pre_ebp(&field(&std::path::Path::new(&dir).join(raw), off));
        assert_eq!(format!("{:?}", ebp::hq_params_fast(&mut q.clone(), gamma)), fast, "{raw} {off:+}: hq_params_fast");
        assert_eq!(format!("{:?}", ebp::hq_params(&mut q, gamma)), exact, "{raw} {off:+}: hq_params");
    }
}
