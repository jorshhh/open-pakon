//! The command layer against a simulated scanner.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use pakon_proto::setup::{self, Seq, LED_PERIOD_F135};
use pakon_proto::frame::PacketType;
use pakon_scan::cmd::{self, Pic};
use pakon_scan::link::Link;
use pakon_scan::ScanError;

/// Answers every frame like a healthy scanner, with per-(type, addr)
/// queues of overrides (status or flags byte, or a whole reply).
#[derive(Default)]
struct Sim {
    sent: Vec<Vec<u8>>,
    pending: VecDeque<Vec<u8>>,
    status: HashMap<(u8, u8), VecDeque<u8>>,
    replies: HashMap<(u8, u8), VecDeque<Vec<u8>>>,
    images: VecDeque<Vec<u8>>,
    /// Set once the images run out (the operator pressing Stop).
    stop_when_empty: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl Sim {
    fn queue_status(&mut self, ty: u8, addr: u8, v: &[u8]) {
        self.status.entry((ty, addr)).or_default().extend(v);
    }
}

impl Link for Sim {
    fn send_cmd(&mut self, wire: &[u8], _: Duration) -> Result<usize, ScanError> {
        self.sent.push(wire.to_vec());
        let (ty, a) = (wire[0], wire[2]);
        if let Some(r) = self.replies.get_mut(&(ty, a)).and_then(|q| q.pop_front()) {
            self.pending.push_back(r);
            return Ok(wire.len());
        }
        let st = self.status.get_mut(&(ty, a)).and_then(|q| q.pop_front()).unwrap_or(0);
        let r = match ty {
            1 => {
                let n = wire[3] as usize;
                let mut r = vec![1, (2 + n) as u8, a, st];
                r.extend(std::iter::repeat_n(0, n));
                r
            }
            3 => vec![3, 2, a, st],
            _ => vec![7, 2, a, st],
        };
        self.pending.push_back(r);
        Ok(wire.len())
    }
    fn recv_cmd(&mut self, buf: &mut [u8], _: Duration) -> Result<usize, ScanError> {
        let r = self.pending.pop_front().ok_or(ScanError::Timeout)?;
        buf[..r.len()].copy_from_slice(&r);
        Ok(r.len())
    }
    fn recv_image(&mut self, buf: &mut [u8], _: Duration) -> Result<usize, ScanError> {
        let Some(c) = self.images.pop_front() else {
            if let Some(s) = &self.stop_when_empty {
                s.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            return Err(ScanError::Timeout);
        };
        buf[..c.len()].copy_from_slice(&c);
        Ok(c.len())
    }
    fn control(&mut self, _: &pakon_usb::device::Control, _: Duration) -> Result<Vec<u8>, ScanError> {
        Ok(vec![])
    }
}

const T: Duration = Duration::from_millis(100);

#[test]
fn init_sequence_runs_frame_for_frame() {
    let mut seq = Seq::new();
    setup::init(&mut seq, 0x20, 0x24, LED_PERIOD_F135);
    let mut sim = Sim::default();
    cmd::run_seq(&mut sim, &seq, T).unwrap();
    let want: Vec<Vec<u8>> = seq.frames().iter().map(|f| f.to_bytes()).collect();
    assert_eq!(sim.sent, want);
}

#[test]
fn busy_poll_repeats_until_free() {
    let mut seq = Seq::new();
    seq.push(PacketType::ReadStatus, &[0x20]);
    let mut sim = Sim::default();
    sim.queue_status(3, 0x20, &[1, 1, 1, 0]);
    cmd::run_seq(&mut sim, &seq, T).unwrap();
    assert_eq!(sim.sent.len(), 4);
    let mut sim = Sim::default();
    sim.queue_status(3, 0x20, &[0x20]);
    assert_eq!(cmd::run_seq(&mut sim, &seq, T), Err(ScanError::Status(0x20)));
    // 0x04 is an error from a controller, not from the host
    let mut sim = Sim::default();
    sim.queue_status(3, 0x20, &[0x04]);
    assert_eq!(cmd::run_seq(&mut sim, &seq, T), Err(ScanError::Status(0x04)));
    let mut host = Seq::new();
    host.push(PacketType::ReadStatus, &[0x10]);
    let mut sim = Sim::default();
    sim.queue_status(3, 0x10, &[0x04]);
    assert!(cmd::run_seq(&mut sim, &host, T).is_ok());
}

#[test]
fn write_retries_and_errors() {
    let mut seq = Seq::new();
    seq.push(PacketType::Write, &[0x24, 0x01, 0xA2, 0x00]);
    let mut sim = Sim::default();
    sim.queue_status(2, 0x24, &[3, 6, 0]);
    cmd::run_seq(&mut sim, &seq, T).unwrap();
    assert_eq!(sim.sent.len(), 3);
    let mut sim = Sim::default();
    sim.queue_status(2, 0x24, &[9, 9, 9]);
    assert_eq!(cmd::run_seq(&mut sim, &seq, T), Err(ScanError::Status(9)));
    let mut sim = Sim::default();
    sim.queue_status(2, 0x24, &[1]);
    assert_eq!(cmd::run_seq(&mut sim, &seq, T), Err(ScanError::Status(1)));
    assert_eq!(sim.sent.len(), 1);
    let mut sim = Sim::default();
    sim.queue_status(2, 0x24, &[8]);
    assert!(cmd::run_seq(&mut sim, &seq, T).is_ok());
}

#[test]
fn unsafe_sequences_send_nothing() {
    for addr in [0x22u8, 0x26, 0x42, 0x46] {
        let mut seq = Seq::new();
        seq.push(PacketType::Write, &[0x20, 0x01, 0x80, 0x00]);
        seq.push(PacketType::Command, &[addr, 0x00, 0x0C]);
        let mut sim = Sim::default();
        assert!(matches!(cmd::run_seq(&mut sim, &seq, T), Err(ScanError::Param(_))));
        assert!(sim.sent.is_empty(), "nothing may go out before the check");
    }
}

#[test]
fn pic_probe() {
    let mut sim = Sim::default();
    assert_eq!(cmd::probe_pic(&mut sim, 0x20, T), Pic::Present);
    assert_eq!(sim.sent, vec![vec![4, 3, 0x20, 0, 0]]);
    sim.queue_status(4, 0x40, &[1]);
    assert_eq!(cmd::probe_pic(&mut sim, 0x40, T), Pic::Absent);
    sim.queue_status(4, 0x44, &[9]);
    assert_eq!(cmd::probe_pic(&mut sim, 0x44, T), Pic::Error(9));
    // a reply from the wrong address concludes nothing
    sim.replies.entry((4, 0x24)).or_default().push_back(vec![7, 2, 0x20, 0]);
    assert_eq!(cmd::probe_pic(&mut sim, 0x24, T), Pic::Error(0xFF));
}

#[test]
fn event_service_acks_low_then_scn() {
    let mut sim = Sim::default();
    // idle: one host poll, nothing else
    let ev = cmd::service_events(&mut sim, 0x20, 0x24, T, None).unwrap();
    assert_eq!((ev.host_flags, ev.serviced, sim.sent.len()), (0, 0, 1));

    let mut sim = Sim::default();
    sim.queue_status(3, 0x10, &[0x80]);
    sim.replies.entry((1, 0x20)).or_default().push_back(vec![1, 3, 0x20, 0x80, 0x02]);
    sim.replies.entry((1, 0x24)).or_default().push_back(vec![1, 3, 0x24, 0x00, 0x00]);
    let ev = cmd::service_events(&mut sim, 0x20, 0x24, T, None).unwrap();
    assert_eq!((ev.host_flags, ev.serviced, ev.low_status), (0x80, 1, 0x02));
    let mut seq = Seq::new();
    setup::event_followup(&mut seq, 0x20, 0x02, true);
    let mut want = vec![vec![3, 1, 0x10], setup::event_read_frame(0x20).to_bytes()];
    want.extend(seq.frames().iter().map(|f| f.to_bytes()));
    want.push(setup::event_read_frame(0x24).to_bytes());
    assert_eq!(sim.sent, want);
}

fn image_chunk(level: u16) -> Vec<u8> {
    (0..pakon_scan::calib::CHUNK / 2).flat_map(|_| level.to_le_bytes()).collect()
}

fn f135_state() -> setup::SetupState {
    let mut seq = Seq::new();
    setup::init(&mut seq, 0x20, 0x24, LED_PERIOD_F135)
}

#[test]
fn scan_loop_stops_after_the_strip() {
    use pakon_scan::scan::{self, WHITE_FRAC_CODE_PCT, WHITE_THRESH_CODE};
    let mut sim = Sim::default();
    sim.images.extend((0..5).map(|_| image_chunk(2400))); // dim leader
    sim.images.extend((0..3).map(|_| image_chunk(60000))); // open gate before the film
    sim.images.extend((0..10).map(|_| image_chunk(15000))); // film
    sim.images.extend((0..40).map(|_| image_chunk(60000))); // open gate after it
    let mut img = Vec::new();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let mut roll = pakon_proto::dx::Roll::new();
    let mut lines = Vec::new();
    let st = f135_state();
    let s = scan::scan_loop(&mut sim, &st, &mut img, pakon_scan::calib::CHUNK / 5, T, 0, (WHITE_THRESH_CODE, WHITE_FRAC_CODE_PCT), &stop, &mut roll, None, &mut |l| lines.push(l.to_string()));
    assert!(s.film_seen);
    assert_eq!(s.reads, 5 + 3 + 10 + 24, "stops on the 24th open-gate chunk after film");
    assert_eq!(img.len() as u64, s.bytes);
    assert_eq!(sim.images.len(), 16);
    assert!(lines.iter().any(|l| l.contains("film detected")));
    assert!(lines.iter().any(|l| l.contains("end-of-roll")));
}

/// As the scanners send it: open gate from the motor start until the film
/// arrives. Only the last 200 rows of it are written, for a roll or the
/// first strip.
#[test]
fn open_gate_before_the_film_is_not_written() {
    use pakon_scan::scan::{self, StripMode, WHITE_FRAC_CODE_PCT, WHITE_THRESH_CODE};
    use std::sync::{atomic::AtomicBool, Arc};
    let chunk = pakon_scan::calib::CHUNK;
    let row = chunk / 5; // 5 rows per chunk: 200 rows = 40 chunks
    for strips in [None, Some(StripMode { pitch: 3206, trigger: 1 })] {
        let stop = Arc::new(AtomicBool::new(false));
        let mut sim = Sim { stop_when_empty: Some(stop.clone()), ..Default::default() };
        sim.images.extend((0..300).map(|_| image_chunk(60000))); // open gate
        sim.images.extend((0..10).map(|_| image_chunk(2300))); // dense leader
        sim.images.extend((0..10).map(|_| image_chunk(15000))); // film
        sim.images.extend((0..30).map(|_| image_chunk(60000)));
        let mut img = Vec::new();
        let st = f135_state();
        let s = scan::scan_loop(&mut sim, &st, &mut img, row, T, 0, (WHITE_THRESH_CODE, WHITE_FRAC_CODE_PCT), &stop, &mut pakon_proto::dx::Roll::new(), strips, &mut |_| {});
        assert!(s.film_seen);
        assert_eq!(s.bytes, (300 + 20 + if strips.is_some() { 30 } else { 24 }) as u64 * chunk as u64);
        assert_eq!(s.written, (40 + 20 + 24) as u64 * chunk as u64, "the gate's last 200 rows, the leader, the film, the tail");
        assert_eq!(img.len() as u64, s.written);
        assert!(img[..40 * chunk].chunks(2).all(|b| u16::from_le_bytes([b[0], b[1]]) == 60000));
        if strips.is_some() {
            assert_eq!((s.strips[0].start, s.strips[0].film), (0, 250), "film after the 200-row lead and the leader");
        }
    }
}

#[test]
fn scan_loop_honours_stop_and_no_film() {
    use pakon_scan::scan;
    let mut sim = Sim::default();
    let stop = std::sync::atomic::AtomicBool::new(true);
    let mut roll = pakon_proto::dx::Roll::new();
    let st = f135_state();
    let s = scan::scan_loop(&mut sim, &st, &mut Vec::new(), pakon_scan::calib::CHUNK / 5, T, 0, (40000, 60), &stop, &mut roll, None, &mut |_| {});
    assert_eq!((s.reads, s.film_seen), (0, false));
    assert!(sim.sent.is_empty());
}

#[test]
fn teardown_runs_on_drop() {
    use pakon_scan::scan::Teardown;
    let st = f135_state();
    let mut want = Seq::new();
    setup::teardown(&mut want, &st);
    let want: Vec<Vec<u8>> = want.frames().iter().map(|f| f.to_bytes()).collect();
    let mut sim = Sim::default();
    {
        let _guard = Teardown::new(&mut sim, st, T);
        // an error or a panic here leaves the scope
    }
    assert_eq!(sim.sent, want);
    let mut sim = Sim::default();
    Teardown::new(&mut sim, st, T).finish().unwrap();
    assert_eq!(sim.sent, want, "finish sends it once");
}

#[test]
fn strip_mode_keeps_scanning_between_strips() {
    use pakon_scan::scan::{self, StripMode, WHITE_FRAC_CODE_PCT, WHITE_THRESH_CODE};
    use std::sync::{atomic::AtomicBool, Arc};
    const CHUNKS_ROW: usize = 5; // 5 rows per image chunk
    let row = pakon_scan::calib::CHUNK / CHUNKS_ROW;
    let stop = Arc::new(AtomicBool::new(false));
    let mut sim = Sim { stop_when_empty: Some(stop.clone()), ..Default::default() };
    let push = |sim: &mut Sim, n: usize, level: u16| sim.images.extend((0..n).map(|_| image_chunk(level)));
    push(&mut sim, 5, 2400); // dim leader
    push(&mut sim, 3, 60000); // open gate
    push(&mut sim, 10, 15000); // strip 1
    push(&mut sim, 30, 60000); // its tail, then waiting
    push(&mut sim, 60, 60000); // the operator feeds the next strip
    push(&mut sim, 10, 15000); // strip 2
    push(&mut sim, 30, 60000);
    let m = StripMode { pitch: 3206, trigger: 0x1234 };
    let mut img = Vec::new();
    let mut roll = pakon_proto::dx::Roll::new();
    let mut lines = Vec::new();
    let st = f135_state();
    let s = scan::scan_loop(&mut sim, &st, &mut img, pakon_scan::calib::CHUNK / 5, T, 0, (WHITE_THRESH_CODE, WHITE_FRAC_CODE_PCT), &stop, &mut roll, Some(m), &mut |l| lines.push(l.to_string()));
    assert!(s.film_seen);
    assert_eq!(s.reads, 148, "every chunk read: the strip end does not stop it");
    // written: up to strip 1's end (5+3+10+24), the lead (200 rows = 40
    // chunks of the 66 between), strip 2 and its 24 tail chunks
    let chunks = |n: usize| (n * pakon_scan::calib::CHUNK) as u64;
    assert_eq!(s.written, chunks(42 + 40 + 10 + 24));
    assert_eq!(img.len() as u64, s.written);
    assert_eq!(s.strips.len(), 2);
    assert_eq!((s.strips[0].start, s.strips[0].film, s.strips[0].end), (0, 8 * CHUNKS_ROW, 42 * CHUNKS_ROW));
    assert_eq!((s.strips[1].start, s.strips[1].film, s.strips[1].end), (42 * CHUNKS_ROW, 82 * CHUNKS_ROW, 116 * CHUNKS_ROW));
    // LOW 0x91 resent after each strip, then the LED blinks green
    let mut dx = Seq::new();
    setup::dx_start(&mut dx, &st, 0x1234);
    let dx_frame = dx.frames()[0].to_bytes();
    assert_eq!(sim.sent.iter().filter(|f| **f == dx_frame).count(), 2);
    assert!(lines.iter().any(|l| l.contains("strip 1 done")) && lines.iter().any(|l| l.contains("feed strip 2")));
    assert!(lines.iter().any(|l| l.contains("film detected · strip 2")));
    let json = scan::strips_json(row / 2, &s.strips);
    assert!(json.contains("\"row_samples\": 2048") && json.contains("\"start\": 210"));
}

#[test]
fn strip_mode_warns_on_a_long_strip_and_keeps_a_cut_one() {
    use pakon_scan::scan::{self, StripMode, WHITE_FRAC_CODE_PCT, WHITE_THRESH_CODE};
    use std::sync::{atomic::AtomicBool, Arc};
    let row = pakon_scan::calib::CHUNK / 5;
    let stop = Arc::new(AtomicBool::new(false));
    let mut sim = Sim { stop_when_empty: Some(stop.clone()), ..Default::default() };
    sim.images.extend((0..40).map(|_| image_chunk(15000))); // 200 rows, no end
    // a pitch of 20 rows: 6 frames = 125 rows at most
    let m = StripMode { pitch: 20, trigger: 1 };
    let mut lines = Vec::new();
    let s = scan::scan_loop(&mut sim, &f135_state(), &mut Vec::new(), row, T, 0, (WHITE_THRESH_CODE, WHITE_FRAC_CODE_PCT), &stop, &mut pakon_proto::dx::Roll::new(), Some(m), &mut |l| lines.push(l.to_string()));
    assert_eq!(lines.iter().filter(|l| l.contains("longer than 6 frames")).count(), 1);
    assert_eq!(s.strips.len(), 1, "Stop mid-strip keeps it");
    assert_eq!((s.strips[0].film, s.strips[0].end), (0, 200));
}

/// One lamp check per second: the `0x83` flags, then the `0x88` temperatures.
fn queue_lamp(sim: &mut Sim, flags: u8, lamp_c: f64) {
    let t = ((lamp_c * 16.0) as i16).to_le_bytes();
    let q = sim.replies.entry((1, 0x20)).or_default();
    q.push_back(vec![1, 3, 0x20, 0, flags]);
    q.push_back(vec![1, 6, 0x20, 0, t[0], t[1], 0x80, 0x01]);
}

#[test]
fn lamp_fault_ends_the_wait() {
    let mut sim = Sim::default();
    queue_lamp(&mut sim, 0x70, 30.0);
    let r = cmd::wait_lamp(&mut sim, 0x20, 0x24, T, Duration::from_secs(300), false, &mut |_, _| {});
    assert_eq!(r, Err(ScanError::Lamp(Some(0x70))));
}

#[test]
fn ignored_lamp_fault_still_stops_a_hot_lamp() {
    let mut sim = Sim::default();
    queue_lamp(&mut sim, 0x70, 45.0);
    let r = cmd::wait_lamp(&mut sim, 0x20, 0x24, T, Duration::from_secs(300), true, &mut |_, _| {});
    assert_eq!(r, Err(ScanError::Lamp(Some(0x70))));
}

#[test]
fn ignored_lamp_fault_waits_for_a_steady_cold_lamp() {
    let mut sim = Sim::default();
    // still warming for three reads, then steady at 30 degC
    for c in [28.0, 29.0, 29.5] {
        queue_lamp(&mut sim, 0x70, c);
    }
    for _ in 0..cmd::LAMP_STEADY_READS {
        queue_lamp(&mut sim, 0x70, 30.0);
    }
    let mut seen = Vec::new();
    let r = cmd::wait_lamp(&mut sim, 0x20, 0x24, T, Duration::from_secs(300), true, &mut |c, _| seen.push(c));
    assert_eq!(r, Ok(()));
    assert_eq!(seen.len(), 3 + cmd::LAMP_STEADY_READS, "goes on only after the steady reads");
    assert!(sim.replies[&(1, 0x20)].is_empty());
}

#[test]
fn live_tap_skips_held_open_gate_and_receives_lead_plus_film_in_order() {
    use pakon_proto::script::Line;
    use pakon_scan::{replay, scan::{self, LiveTap, WHITE_FRAC_CODE_PCT, WHITE_THRESH_CODE}};
    use std::sync::{atomic::AtomicBool, Arc};

    struct RecordTap {
        bytes: Vec<u8>,
        pushes: usize,
    }
    impl LiveTap for RecordTap {
        fn push(&mut self, b: &[u8]) {
            self.bytes.extend_from_slice(b);
            self.pushes += 1;
        }
    }

    let chunk = pakon_scan::calib::CHUNK;
    let row = chunk / 5; // 5 rows/chunk; LEAD_ROWS = 200 -> 40 chunks

    // 1. Only open-gate chunks before stop: LiveTap receives zero bytes.
    let stop = Arc::new(AtomicBool::new(false));
    let mut sim = Sim { stop_when_empty: Some(stop.clone()), ..Default::default() };
    sim.images.extend((0..100).map(|_| image_chunk(60000)));
    let mut tap = RecordTap { bytes: Vec::new(), pushes: 0 };
    let mut img = Vec::new();
    let s = scan::scan_loop_with_tap(&mut sim, &f135_state(), &mut img, row, T, 0, (WHITE_THRESH_CODE, WHITE_FRAC_CODE_PCT), &stop, &mut pakon_proto::dx::Roll::new(), None, &mut tap, &mut |_| {});
    assert!(!s.film_seen);
    assert_eq!(tap.pushes, 0);
    assert!(tap.bytes.is_empty());

    // 2. Open gate (300 chunks) followed by distinct film chunks and tail:
    //    LiveTap receives Lead (40 chunks of 60000) + leader + film + tail in exact order.
    let stop = Arc::new(AtomicBool::new(false));
    let mut sim = Sim { stop_when_empty: Some(stop.clone()), ..Default::default() };
    sim.images.extend((0..300).map(|_| image_chunk(60000)));
    let film_seq: Vec<Vec<u8>> = (0..5).map(|i| image_chunk(12000 + i * 500)).collect();
    sim.images.extend(film_seq.iter().cloned());
    sim.images.extend((0..24).map(|_| image_chunk(60000)));
    let mut tap = RecordTap { bytes: Vec::new(), pushes: 0 };
    let mut img = Vec::new();
    let s = scan::scan_loop_with_tap(&mut sim, &f135_state(), &mut img, row, T, 0, (WHITE_THRESH_CODE, WHITE_FRAC_CODE_PCT), &stop, &mut pakon_proto::dx::Roll::new(), None, &mut tap, &mut |_| {});
    assert!(s.film_seen);
    assert_eq!(tap.bytes, img, "tap bytes must exactly match written Lead + film + tail bytes");
    assert_eq!(tap.bytes.len(), (40 + 5 + 24) * chunk);

    // 3. replay_scan_with_tap: ignores reads before motor start, forwards armed + drain reads.
    let mut sim = Sim::default();
    let cal_chunk = image_chunk(11111);
    let film_chunk = image_chunk(22222);
    let drain_chunk = image_chunk(33333);
    sim.images.push_back(cal_chunk.clone());
    sim.images.push_back(film_chunk.clone());
    sim.images.push_back(drain_chunk.clone());
    let lines = vec![
        Line::Image(chunk),                    // calibration read before motor start
        Line::Out(vec![4, 3, 0x24, 0, 0xA0]),  // motor start
        Line::Image(chunk),                    // armed read
    ];
    let mut tap = RecordTap { bytes: Vec::new(), pushes: 0 };
    let mut img = Vec::new();
    replay::replay_scan_with_tap(&mut sim, &lines, &mut img, T, false, true, &AtomicBool::new(false), &mut tap, &mut |_| {}).unwrap();
    let mut expected = Vec::new();
    expected.extend_from_slice(&film_chunk);
    expected.extend_from_slice(&drain_chunk);
    assert_eq!(tap.bytes, expected);
}
