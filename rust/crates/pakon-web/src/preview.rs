//! In-memory live scan preview handle bridging `pakon_scan::scan::LiveTap`
//! and `pakon_image::live::LiveStrip` for `/api/scan/live-preview`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use pakon_image::flat::{self, FlatJson};
use pakon_image::live::{LiveConfig, LiveStrip};
use pakon_scan::scan::{LiveInfo, LiveTap};

/// Thread-safe handle to a rolling [`LiveStrip`] updated by the scan loop and
/// read concurrently by HTTP preview requests without touching `device_lock()`.
pub struct LivePreviewHandle {
    seq: AtomicU64,
    /// Monotonic generation bumped on every `reconfigure()` so a render snapshotted before a
    /// reset can never populate `cached_jpeg` for a subsequent scan that reaches the same `seq`.
    gen: AtomicU64,
    strip: Mutex<LiveStrip>,
    /// Cached encoded JPEG for the last rendered `(gen, seq)` so repeated/concurrent
    /// requests at the same sequence do not lock `strip` or re-encode.
    cached_jpeg: Mutex<Option<(u64, u64, axum::body::Bytes)>>,
}

impl LivePreviewHandle {
    pub fn new(strip: LiveStrip) -> Self {
        Self {
            seq: AtomicU64::new(strip.seq()),
            gen: AtomicU64::new(0),
            strip: Mutex::new(strip),
            cached_jpeg: Mutex::new(None),
        }
    }

    pub fn new_auto(is_negative: bool, grey: bool) -> Self {
        Self::new(LiveStrip::auto(is_negative, grey))
    }

    pub fn new_configured(cfg: LiveConfig) -> Self {
        Self::new(LiveStrip::new(cfg))
    }

    pub fn seq(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    /// Reconfigure the strip from the calibrated scan: its row layout, and
    /// the flat field the scan records in the sidecar.
    pub fn reconfigure(&self, info: &LiveInfo) {
        let flat = serde_json::from_str::<FlatJson>(info.flat).ok().and_then(|ff| flat::load_flat_field(&ff, info.width).ok());
        let (flat_dark, flat_gain) = match flat {
            Some(f) => (
                (0..info.width).map(|x| [f.dark[(x, 0)], f.dark[(x, 1)], f.dark[(x, 2)]]).collect(),
                (0..info.width).map(|x| [f.gain[(x, 0)], f.gain[(x, 1)], f.gain[(x, 2)]]).collect(),
            ),
            None => (Vec::new(), Vec::new()),
        };
        let cfg = LiveConfig {
            row_samples: info.row_samples,
            ir_lane: info.ir,
            is_negative: info.film.is_negative(),
            grey: info.film.is_grey(),
            flat_dark,
            flat_gain,
        };
        let mut strip = crate::lock(&self.strip);
        *strip = LiveStrip::new(cfg);
        self.gen.fetch_add(1, Ordering::AcqRel);
        self.seq.store(0, Ordering::Release);
        *crate::lock(&self.cached_jpeg) = None;
    }

    /// Push raw 0x86 bytes into the strip and update the sequence counter.
    pub fn push_bytes(&self, bytes: &[u8]) -> u64 {
        let s = {
            let mut strip = crate::lock(&self.strip);
            strip.push_bytes(bytes)
        };
        self.seq.store(s, Ordering::Release);
        s
    }

    /// Return the cached JPEG if `(gen, seq)` has not advanced; otherwise copy the
    /// snapshot under the strip mutex and encode JPEG outside the lock.
    pub fn render_jpeg(&self) -> Option<axum::body::Bytes> {
        let cur_gen = self.gen.load(Ordering::Acquire);
        let cur_seq = self.seq();
        if cur_seq > 0 {
            if let Some((g, s, ref b)) = *crate::lock(&self.cached_jpeg) {
                if g == cur_gen && s == cur_seq {
                    return Some(b.clone());
                }
            }
        }
        let (snap, is_negative, grey, snap_seq, snap_gen) = {
            let strip = crate::lock(&self.strip);
            (strip.snapshot_u16(), strip.is_negative(), strip.grey(), strip.seq(), self.gen.load(Ordering::Acquire))
        };
        let (h, cols, data) = snap?;
        let jpeg = axum::body::Bytes::from(LiveStrip::render_snapshot_jpeg(h, cols, data, is_negative, grey).ok()?);
        if snap_seq > 0 {
            let mut cache = crate::lock(&self.cached_jpeg);
            if self.gen.load(Ordering::Acquire) == snap_gen {
                *cache = Some((snap_gen, snap_seq, jpeg.clone()));
            }
        }
        Some(jpeg)
    }
}

impl LiveTap for LivePreviewHandle {
    fn configure(&mut self, info: &LiveInfo) {
        self.reconfigure(info);
    }

    fn push(&mut self, bytes: &[u8]) {
        self.push_bytes(bytes);
    }
}

/// [`LiveTap`] adapter for an `Arc<LivePreviewHandle>`.
pub struct HandleTap(pub Arc<LivePreviewHandle>);

impl LiveTap for HandleTap {
    fn configure(&mut self, info: &LiveInfo) {
        self.0.reconfigure(info);
    }

    fn push(&mut self, bytes: &[u8]) {
        self.0.push_bytes(bytes);
    }
}
