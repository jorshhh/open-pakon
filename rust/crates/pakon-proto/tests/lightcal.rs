//! Line statistics and calibration steps (port of test/test_lightcal.c).
//!
//! Duty values come from resources/scan.pakscan's calibration (serial 3054,
//! period 0x742); our formulas land within 3 ticks of every captured value.

use pakon_proto::lightcal::{self as lc, Film, B, G, IR, NCH, R};

fn near(a: i64, b: i64, tol: i64) -> bool {
    (a - b).abs() <= tol
}

#[test]
fn stats_synthetic() {
    // 1 lead sample, an IR block, then lines of RGB + IR.
    // Pixel p of line l: R = 1000 + p, G = 2000 + p, B = 3000 + l, IR = 400.
    const PX: usize = 50;
    const LINES: usize = 5;
    let n = 1 + PX + LINES * 4 * PX;
    let mut s = vec![0u16; n];
    let o = 1 + PX;
    for l in 0..LINES {
        let at = o + l * 4 * PX;
        for p in 0..PX {
            s[at + 3 * p] = (1000 + p) as u16;
            s[at + 3 * p + 1] = (2000 + p) as u16;
            s[at + 3 * p + 2] = (3000 + l) as u16;
            s[at + 3 * PX + p] = 400;
        }
    }
    let st = lc::stats_range(&s, PX, true, o, 10, 20).unwrap();
    assert_eq!(st.lines, LINES);
    assert_eq!((st.mean[R], st.peak[R]), (1014.5, 1019));
    assert_eq!(st.mean[G], 2014.5);
    assert_eq!(st.mean[B], 3002.0);
    assert_eq!(st.mean[IR], 400.0);
    assert!(lc::stats_range(&s, PX, true, o, 20, 20).is_none());
    assert!(lc::stats_range(&s[..10], PX, true, o, 0, 5).is_none());
}

#[test]
fn origin_search() {
    const PX: usize = 2037;
    const L: usize = 4 * PX;
    const LINES: usize = 8;
    const START: usize = 1234;
    let mut line: Vec<u16> = (0..L)
        .map(|i| {
            let ir = i >= 3 * PX;
            let p = if ir { i - 3 * PX } else { i / 3 };
            if p < 20 { 300 } else if ir { 40000 } else { 60000 }
        })
        .collect();
    let stream = |line: &[u16]| (0..LINES * L).map(|i| line[(START + i) % L]).collect::<Vec<_>>();
    assert_eq!(lc::find_origin(&stream(&line), PX, 20, 3000.0), Some(L - START));
    for (i, v) in line.iter_mut().enumerate() {
        *v = if i >= 3 * PX && i - 3 * PX >= 20 { 40000 } else { 300 };
    }
    assert_eq!(lc::find_origin(&stream(&line), PX, 20, 3000.0), Some(L - START), "IR block alone");
    assert_eq!(lc::find_origin(&vec![300; LINES * L], PX, 20, 3000.0), None, "no light");
}

#[test]
fn line_width() {
    let pxs = [2037usize, 1528, 1027]; // Base 16, 8, 4 shapes
    let win = [2037usize, 2037, 1027]; // register window
    // k = 3..5: the same widths with only the IR LED lit
    for k in 0..6 {
        let px = pxs[k % 3];
        let l_len = 4 * px;
        let lines = 400000 / l_len;
        let line: Vec<u16> = (0..l_len)
            .map(|i| {
                let ir = i >= 3 * px;
                let p = if ir { i - 3 * px } else { i / 3 };
                let lit = if p < 15 || (k >= 3 && !ir) {
                    300.0
                } else {
                    300.0 + 600.0 * p.min(100) as f64 * if ir { 0.6 } else { 1.0 } + 20.0 * (p % 37) as f64
                };
                lit as u16
            })
            .collect();
        let mut seed: u32 = 12345;
        let s: Vec<u16> = (0..lines * l_len)
            .map(|i| {
                seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                (line[(777 + i) % l_len] as u32 + (seed >> 16) % 101) as u16
            })
            .collect();
        let got = lc::find_line_px(&s, win[k % 3] * 5 / 8, win[k % 3] + 8, true);
        assert_eq!(got, Some(px), "width {px} k {k}");
    }
    assert_eq!(lc::find_line_px(&[0; 100], 10, 20, true), None);
}

#[test]
fn ir_off_marker() {
    const PX: usize = 1527;
    const LINES: usize = 60;
    const START: usize = 2345;
    let l_len = 3 * PX;
    let mut line: Vec<u16> = (0..l_len)
        .map(|i| {
            let p = i / 3;
            (if p < 35 { 300 } else { 60000 + 40 * (p % 37) }) as u16 & !1
        })
        .collect();
    line[0] |= 1;
    let mut s: Vec<u16> = (0..LINES * l_len).map(|i| line[(START + i) % l_len]).collect();
    let o = lc::marker_origin(&s, l_len).unwrap();
    assert_eq!(o, l_len - START);
    assert_eq!(lc::find_line_px(&s, 2036 * 5 / 8, 2036 + 8, false), Some(PX));
    let st = lc::stats_range(&s, PX, false, o, 0, 20).unwrap();
    assert_eq!(st.lines, LINES - 1);
    assert!((st.mean[0] - 300.0).abs() < 0.1);
    assert_eq!((st.mean[1], st.mean[IR], st.peak[IR]), (300.0, 0.0, 0));
    let mut sum = vec![0f64; NCH * PX];
    let mut lines = 0;
    assert_eq!(lc::column_accum(&s, PX, false, o, &mut sum, &mut lines), LINES - 1);
    assert_eq!(sum[PX + 100], (LINES - 1) as f64 * line[3 * 100 + 1] as f64);
    assert_eq!(sum[3 * PX + 100], 0.0);

    for (i, v) in s.iter_mut().enumerate() {
        *v = if (START + i).is_multiple_of(l_len) { 301 } else { 300 }; // dark
    }
    assert_eq!(lc::marker_origin(&s, l_len), Some(l_len - START));
    assert_eq!(lc::marker_line_len(&s), Some(l_len));
    s.fill(300);
    assert_eq!(lc::marker_origin(&s, l_len), None);
    assert_eq!(lc::marker_line_len(&s), None);
}

#[test]
fn ir_on_short_black_ir_block() {
    // the shape behind serial 1101's failure: 18 black IR pixels, not 20
    const PX: usize = 2052;
    const L: usize = 4 * PX;
    const LINES: usize = 40;
    const START: usize = 1234;
    let dark = [272u16, 284, 286];
    let mut line: Vec<u16> = (0..L)
        .map(|i| if i < 3 * PX { dark[i % 3] } else if i - 3 * PX < 18 { 300 } else { 9000 })
        .collect();
    line[0] |= 1;
    let mut s: Vec<u16> = (0..LINES * L).map(|i| line[(START + i) % L]).collect();
    let edge = lc::find_origin(&s, PX, 20, 3000.0).unwrap();
    let o = lc::origin(&s, PX, 20, true, 3000.0).unwrap();
    assert!(edge < L - START && o == L - START, "edge {edge}");
    let st = lc::stats_range(&s, PX, true, o, 0, 20).unwrap();
    assert!(lc::dark_ok(st.mean[0]) && lc::dark_ok(st.mean[1]) && lc::dark_ok(st.mean[2]));
    let st = lc::stats_range(&s, PX, true, edge, 0, 20).unwrap();
    assert!(!lc::dark_ok(st.mean[0]));
    for v in &mut s {
        *v &= !1;
    }
    assert_eq!(lc::origin(&s, PX, 20, true, 3000.0), Some(edge), "falls back to contrast");
    assert_eq!(lc::origin(&s, PX, 20, false, 3000.0), None);
}

#[test]
fn dark_offset() {
    assert_eq!(lc::offset_next(-38, 300.0), -38);
    // OEM step: trunc(-(mean - 300) * 3/112).
    assert_eq!(lc::offset_next(10, 3884.0), -86);
    assert_eq!(lc::offset_next(-250, 0.0), -242);
    // F-135+ serial 16402 Base 4 OEM capture: -51 clipped at 0 -> -43.
    assert_eq!(lc::offset_next(-51, 0.0), -43);
    assert_eq!(lc::offset_next(-38, 337.0), -39, "truncates to 0, nudged");
    assert_eq!(lc::offset_next(-38, 338.0), -39);
    assert_eq!(lc::offset_next(-38, 375.0), -40);
    assert_eq!(lc::offset_next(-250, 60000.0), -255);
    assert!(lc::dark_ok(332.0) && lc::dark_ok(268.0) && !lc::dark_ok(333.0));
    assert_eq!(lc::offset_next(-38, 334.0), -39, "2026-10-09 stall");
    assert_eq!(lc::offset_next(-38, 262.0), -37);
    assert_eq!(lc::offset_next(-38, 320.0), -38);
}

/// A channel's black mean against its A/D offset: about 54 counts per code
/// (measured on F-135 serial 3054; the OEM step assumes 37.3, so it
/// overshoots by ~1.45x), clipped at 0, zero at offset `z`.
fn black(off: i32, z: f64) -> f64 {
    ((off as f64 - z) * 54.0).clamp(0.0, 65535.0)
}

/// The dark-offset loop as calib.rs runs it, from offset 10; the passes
/// it took, or None if it did not converge.
fn dark_run(z: [f64; 3], clip_aware: bool, iters: u32) -> Option<u32> {
    let mut off = [10i32; 3];
    let mut run = [0u32; 3];
    for it in 1..=iters {
        let mut ok = true;
        for c in 0..3 {
            let m = black(off[c], z[c]);
            if !lc::dark_ok(m) {
                ok = false;
                off[c] = if clip_aware { lc::dark_next(off[c], m, &mut run[c]) } else { lc::offset_next(off[c], m) };
            }
        }
        if ok {
            return Some(it);
        }
    }
    None
}

#[test]
fn dark_offset_from_clipped() {
    // Windows / Linux reports (0.7.0-0.8.0, half-gain step): 0/0/0 from
    // offset 10 to 34, then green 121 and blue 176 at 38, red still 0.
    let reported = [40.0, 35.76, 34.74];
    assert_eq!(black(34, 34.74), 0.0);
    assert!((black(38, 35.76) - 121.0).abs() < 5.0 && (black(38, 34.74) - 176.0).abs() < 5.0);
    // With the OEM's full step the plain loop climbs +8 per clipped pass
    // and fits in the OEM's 8; the doubling overshoots here and costs at
    // most one pass.
    let plain = dark_run(reported, false, 8).expect("plain OEM step converges");
    let n = dark_run(reported, true, lc::DARK_ITERS).expect("converges");
    assert!(n <= plain + 1, "{n} passes vs {plain}");
    // Far darker still (zero near offset 120): +8 a pass runs out, the
    // doubling does not.
    let far = [120.0, 110.0, 118.0];
    assert_eq!(dark_run(far, false, lc::DARK_ITERS), None);
    assert!(dark_run(far, true, lc::DARK_ITERS).expect("converges") <= 8);
    // Units that start bright converge as they did (F-135+ serial 138:
    // 967/1183/1125 at offset 10, settled at -3/-8/-7).
    let bright = [-8.6, -13.6, -12.6];
    assert_eq!(dark_run(bright, true, lc::DARK_ITERS), dark_run(bright, false, lc::DARK_ITERS));
    assert!(dark_run(bright, true, lc::DARK_ITERS).is_some());
    // The run of clipped reads doubles the step, then resets.
    let mut run = 0;
    assert_eq!(lc::dark_next(10, 0.0, &mut run), 18);
    assert_eq!(lc::dark_next(18, 0.0, &mut run), 34);
    assert_eq!(lc::dark_next(34, 0.0, &mut run), 66);
    assert_eq!(lc::dark_next(66, 2200.0, &mut run), lc::offset_next(66, 2200.0));
    assert_eq!(run, 0);
    assert_eq!(lc::dark_next(250, 0.0, &mut 5), 255, "clamped");
}

#[test]
fn caps_and_windows() {
    assert!(!lc::peak_over_cap(G, 64000) && lc::peak_over_cap(G, 64001));
    assert!(!lc::peak_over_cap(B, 65500) && lc::peak_over_cap(IR, 40001));
    assert!(lc::peak_ok(R, 63936) && lc::peak_ok(R, 64000));
    assert!(!lc::peak_ok(R, 63935) && !lc::peak_ok(R, 64001));
    assert!(lc::peak_ok(IR, 39936) && !lc::peak_ok(IR, 40001));
}

#[test]
fn duties_vs_capture() {
    let period = 0x742;
    let cap_cap = [1335, 741, 359, 1856];
    let cur = [2, 3, 3, 2];
    let start_cap = [668, 494, 239, 930];
    let conv = [896u16, 708, 278, 1353];
    let scan_cap = [1247, 1775, 1442, 1352];
    for c in 0..4 {
        let d = lc::DENSITY_C41[c];
        let cap = lc::duty_cap(period, d);
        assert!(near(cap as i64, cap_cap[c], 3), "ch {c} cap {cap}");
        let st = lc::duty_start(cap_cap[c] as u16, cur[c]);
        assert!(near(st as i64, start_cap[c], 3), "ch {c} start {st}");
        let sc = lc::scan_duty(conv[c], d, period);
        assert!(near(sc as i64, scan_cap[c], 3), "ch {c} scan {sc}");
    }
    assert_eq!(lc::duty_next(B, 239, 53830, period), 284);
    assert_eq!(lc::duty_next(IR, 1000, 39968, period), 1000);
    assert_eq!(lc::duty_next(G, 1800, 30000, period), period - 2);
    assert_eq!(lc::duty_next(G, 100, 0, period), period - 2);
    assert!(lc::duty_settled(B, 273, 63958, period));
    assert!(lc::duty_settled(B, 273, 63899, period));
    assert!(!lc::duty_settled(B, 239, 54966, period));
    assert!(!lc::duty_settled(G, period - 2, 50000, period));
}

/// A F-135+ whose red peak swings ±1.1% at a fixed duty (Rybbit report,
/// 2026-11-13): those passes settle; a real miss or a clipped peak does not.
#[test]
fn refine_tolerates_peak_noise() {
    let period = 2468;
    for peak in [63267, 63361, 64565, 64588] {
        assert!(lc::duty_settled(R, 462, peak, period), "R {peak}");
    }
    assert!(lc::duty_settled(IR, 547, 39885, period));
    assert!(!lc::duty_settled(R, 462, 62200, period));
    assert!(!lc::duty_settled(R, 462, 65535, period), "clipped");
    // The A/D clips at 65534 (pakon.log, F-135+ 62158, 2026-11-16/17: B&W
    // B and a C-41 refresh's R/G/B settled there and streaked the scans).
    for peak in [65534, 65138, 65001] {
        assert!(!lc::duty_settled(B, 673, peak, period), "B {peak}");
        assert!(!lc::duty_settled(R, 392, peak, period), "R {peak}");
    }
    assert!(!lc::duty_settled(B, 40, 65534, period), "one-tick rule must not settle a clip");
    assert!(lc::duty_settled(R, 462, 64900, period));
    assert!(!lc::duty_settled(IR, 547, 38800, period));
}

/// The refine loop of `calib.rs` against a channel whose peak is `gain *
/// duty`, clipped at 65534: passes until two in a row settle.
fn refine_passes(ch: usize, duty: u16, gain: f64, period: u16) -> Option<u32> {
    let (mut duty, mut converged) = (duty, 0);
    for it in 1..=lc::REFINE_ITERS {
        let peak = (gain * duty as f64).min(65534.0) as u32;
        if lc::duty_settled(ch, duty, peak, period) {
            converged += 1;
            if converged == 2 {
                return Some(it);
            }
        } else {
            converged = 0;
            duty = lc::duty_next(ch, duty, peak, period);
        }
    }
    None
}

/// A clipped peak halves the duty, so even a far overshoot settles in a
/// few passes (pakon.log, F-135+ 62158: a C-41 refresh 2.2x over; serial
/// 138: B&W B 1.8x over took 26 passes at the old 2.4% a pass).
#[test]
fn refine_recovers_from_clipping() {
    let period = 599;
    assert_eq!(lc::duty_next(R, 392, 65534, period), 196);
    assert_eq!(lc::duty_next(B, 546, 65533, period), 273);
    assert_eq!(lc::duty_next(B, 1, 65534, period), 1);
    // over the settle limit but a real reading: the proportional step
    assert_eq!(lc::duty_next(G, 933, 65027, 2468), 918);
    for over in [1.03, 1.8, 2.2, 4.0, 30.0] {
        for (ch, duty, target) in [(R, 392u16, 63968.0), (B, 110, 63968.0), (IR, 587, 39968.0)] {
            let gain = over * target / duty as f64;
            let n = refine_passes(ch, duty, gain, period).unwrap_or_else(|| panic!("ch {ch} {over}x did not settle"));
            assert!(n <= 9, "ch {ch} {over}x: {n} passes");
        }
    }
}

#[test]
fn column_sums() {
    // Pixel p of line l: R = 100 + p, G = 200 + l, B = 300, IR = 50 + p.
    const PX: usize = 30;
    const LINES: usize = 3;
    let n = 7 + LINES * 4 * PX + 5;
    let mut s = vec![0u16; n];
    for l in 0..LINES {
        let at = 7 + l * 4 * PX;
        for p in 0..PX {
            s[at + 3 * p] = (100 + p) as u16;
            s[at + 3 * p + 1] = (200 + l) as u16;
            s[at + 3 * p + 2] = 300;
            s[at + 3 * PX + p] = (50 + p) as u16;
        }
    }
    let mut sum = vec![0f64; NCH * PX];
    let mut lines = 0;
    let a = lc::column_accum(&s, PX, true, 7, &mut sum, &mut lines);
    let b = lc::column_accum(&s, PX, true, 7, &mut sum, &mut lines);
    assert_eq!((a, b, lines), (LINES, LINES, 2 * LINES));
    assert_eq!(sum[4], 2.0 * LINES as f64 * 104.0);
    assert_eq!(sum[PX + 9], 2.0 * (200.0 + 201.0 + 202.0));
    assert_eq!(sum[3 * PX + 29], 2.0 * LINES as f64 * 79.0);
    assert_eq!(lc::column_accum(&s[..10], PX, true, 7, &mut sum, &mut lines), 0);
    assert_eq!(lines, 2 * LINES);
}

#[test]
fn gain_and_smear() {
    assert_eq!(lc::flat_gain(64300.0, 300.0, 300.0, 300.0), 1.0);
    assert_eq!(lc::flat_gain(32300.0, 300.0, 300.0, 300.0), 2.0);
    assert_eq!(lc::flat_gain(32300.0, 300.0, 310.0, 300.0), 64000.0 / 31990.0);
    assert_eq!(lc::flat_gain(10300.0, 300.0, 300.0, 300.0), 0x3ffff as f64 / 65536.0);
    assert_eq!(lc::flat_gain(300.0, 300.0, 300.0, 300.0), 0.0);
    assert_eq!(lc::smear(310.0, 300.0, 64300.0, 300.0), 10);
    assert_eq!(lc::smear(300.0, 300.0, 64300.0, 300.0), 0);
    assert_eq!(lc::smear(300.0 + 699.5, 300.0, 300.0 + 65536.0, 300.0), 699);
    assert_eq!(lc::smear(300.0 + 700.0, 300.0, 300.0 + 65536.0, 300.0), 0);
    assert_eq!(lc::smear(1300.0, 300.0, 64300.0, 300.0), 0);
}

#[test]
fn films() {
    assert_eq!(Film::C41.density(), &lc::DENSITY_C41);
    assert_eq!(Film::Bw.density(), &lc::DENSITY_OTHER);
    assert_eq!(Film::Slide.density(), &lc::DENSITY_SLIDE);
    assert_eq!(Film::BwC41.density(), &[0.10, 0.25, 0.25, 0.08]);
    assert_eq!(Film::ALL.map(Film::name), ["c41", "bw", "slide", "bwc41"]);
    for f in Film::ALL {
        assert_eq!(f.name().parse::<Film>(), Ok(f));
        assert_eq!(Film::from_u32(f as u32), Some(f));
    }
    assert!("e6".parse::<Film>().is_err());

    let period = 0x742;
    let bw_cap = [1856u16, 1732, 1856, 1544];
    let bw_scan = [896u16, 759, 278, 1627];
    let open = [896u16, 708, 278, 1353];
    for c in 0..4 {
        assert_eq!(lc::duty_cap(period, lc::DENSITY_OTHER[c]), bw_cap[c]);
        assert_eq!(lc::scan_duty(open[c], lc::DENSITY_OTHER[c], period), bw_scan[c]);
    }
    let cap = [1408u16, 1408, 1408, 1544];
    let open = [1400u16, 1100, 900, 1372];
    let scan = [1846u16, 1450, 1186, 1650];
    for c in 0..4 {
        assert_eq!(lc::duty_cap(period, lc::DENSITY_SLIDE[c]), cap[c]);
        assert_eq!(lc::scan_duty(open[c], lc::DENSITY_SLIDE[c], period), scan[c]);
        assert!(scan[c] <= period - 2);
    }
}

/// The black pixels the OEM averages, and the wider dark start lines are aligned on. Light reaches a line's
/// pixels from the 9th or 10th on (serials 17157, 2233), dim at first: the narrow window would put the line late.
#[test]
fn black_pixels_and_the_edge() {
    assert_eq!([lc::black_px(false), lc::black_px(true)], [6, 3]);
    assert_eq!([2000, 1500, 1000].map(lc::edge_px), [20, 15, 10]);
    const PX: usize = 2062;
    const L: usize = 4 * PX;
    const START: usize = 1234;
    let line: Vec<u16> = (0..L)
        .map(|i| {
            let ir = i >= 3 * PX;
            let p = if ir { i - 3 * PX } else { i / 3 };
            let top = if ir { 38000 } else { 60000 };
            if p < 9 { 300 } else { (10000 + 1600 * (p - 9)).min(top) as u16 }
        })
        .collect();
    let s: Vec<u16> = (0..8 * L).map(|i| line[(START + i) % L]).collect();
    assert_eq!(lc::find_origin(&s, PX, lc::edge_px(2000), 3000.0), Some(L - START));
    assert_ne!(lc::find_origin(&s, PX, lc::black_px(false), 3000.0), Some(L - START));
}
