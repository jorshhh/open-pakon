//! `ebp::hq_params` / `hq_params_fast` on real frames give the decisions recorded before their single-core
//! loops were split across threads (integer histograms and sums only, so nothing may move). Set
//! `PAKON_OEM_RAWS` to a folder with the OEM 2.4 roll test's per-frame RPD raws (`10A.raw`, ...: a 16-byte
//! header, then planar u16 3 x 2000 x 3000); without it the test does nothing.
use pakon_image::ebp::{self, Gamma};
use pakon_image::psi24;

const W: usize = 3000;
const H: usize = 2000;

/// (raw, RPD shift added to the whole field as the brightness slider does, hq_params, hq_params_fast):
/// knee and no knee, Gamma from the edge statistic, estimated, clamped at 0.7 and the narrow-histogram 1.
const CASES: &[(&str, f32, &str, &str)] = &[
    ("10A.raw", 0.0, "HqParams { gain: GainInfo { lo: [0, 11, 27], hi: [224, 242, 245], lo2: 3, hi2: 252, k1: 1.0, p: 1.136701337295691, off: [0, 11, 27], s: [1.1383928571428572, 1.103896103896104, 1.1697247706422018], knee: None }, gamma: 0.7, nv: 0.695171058177948, bp_mean: 57.010167555555554 }", "HqParams { gain: GainInfo { lo: [0, 11, 27], hi: [224, 242, 245], lo2: 3, hi2: 252, k1: 1.0, p: 1.136701337295691, off: [0, 11, 27], s: [1.1383928571428572, 1.103896103896104, 1.1697247706422018], knee: None }, gamma: 0.7, nv: 0.695171058177948, bp_mean: 57.997650166666666 }"),
    ("10A.raw", 800.0, "HqParams { gain: GainInfo { lo: [3, 105, 208], hi: [255, 255, 255], lo2: 17, hi2: 166, k1: 1.3355704697986577, p: 2.2755265242672005, off: [3, 105, 208], s: [1.0, 1.0, 1.9921875], knee: Some([272.0, 2656.0, 176.0, 3360.0, 1.3355704697986577, 0.5056179775280899]) }, gamma: 0.8879747391254397, nv: 1.3899706602096558, bp_mean: 133.02280755555554 }", "HqParams { gain: GainInfo { lo: [3, 105, 208], hi: [255, 255, 255], lo2: 17, hi2: 166, k1: 1.3355704697986577, p: 2.2755265242672005, off: [3, 105, 208], s: [1.0, 1.0, 1.9921875], knee: Some([272.0, 2656.0, 176.0, 3360.0, 1.3355704697986577, 0.5056179775280899]) }, gamma: 0.8879747391254397, nv: 1.3899706602096558, bp_mean: 133.85832205555556 }"),
    ("15A.raw", 0.0, "HqParams { gain: GainInfo { lo: [0, 11, 29], hi: [151, 177, 194], lo2: 3, hi2: 135, k1: 1.4545454545454546, p: 2.308562806488118, off: [0, 11, 29], s: [1.6887417218543046, 1.536144578313253, 1.5454545454545454], knee: Some([48.0, 2160.0, 48.0, 3120.0, 1.4545454545454546, 0.5]) }, gamma: 0.9792629996788569, nv: 0.12266771495342255, bp_mean: 125.04221094444445 }", "HqParams { gain: GainInfo { lo: [0, 11, 29], hi: [151, 177, 194], lo2: 3, hi2: 135, k1: 1.4545454545454546, p: 2.308562806488118, off: [0, 11, 29], s: [1.6887417218543046, 1.536144578313253, 1.5454545454545454], knee: Some([48.0, 2160.0, 48.0, 3120.0, 1.4545454545454546, 0.5]) }, gamma: 0.9792629996788569, nv: 0.12266771495342255, bp_mean: 124.56656994444444 }"),
    ("22A.raw", -400.0, "HqParams { gain: GainInfo { lo: [0, 0, 3], hi: [35, 63, 103], lo2: 3, hi2: 63, k1: 1.0, p: 3.8636363636363638, off: [0, 0, 3], s: [1.9921875, 1.108695652173913, 1.0], knee: None }, gamma: 0.7583088144041983, nv: 0.09674324095249176, bp_mean: 52.985171944444446 }", "HqParams { gain: GainInfo { lo: [0, 0, 3], hi: [35, 63, 103], lo2: 3, hi2: 63, k1: 1.0, p: 3.8636363636363638, off: [0, 0, 3], s: [1.9921875, 1.108695652173913, 1.0], knee: None }, gamma: 0.7583088144041983, nv: 0.09674324095249176, bp_mean: 53.30544277777778 }"),
    ("0A.raw", -800.0, "HqParams { gain: GainInfo { lo: [2, 0, 0], hi: [2, 0, 0], lo2: 255, hi2: 3, k1: 1.0, p: 1.0, off: [0, 0, 0], s: [1.0, 1.0, 1.0], knee: None }, gamma: 1.0, nv: 4.53881227713282e-7, bp_mean: 0.3333341111111111 }", "HqParams { gain: GainInfo { lo: [2, 0, 0], hi: [2, 0, 0], lo2: 255, hi2: 3, k1: 1.0, p: 1.0, off: [0, 0, 0], s: [1.0, 1.0, 1.0], knee: None }, gamma: 1.0, nv: 4.53881227713282e-7, bp_mean: 0.6666648888888889 }"),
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
