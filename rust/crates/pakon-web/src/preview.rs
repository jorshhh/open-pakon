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
    strip: Mutex<LiveStrip>,
}

impl LivePreviewHandle {
    pub fn new(strip: LiveStrip) -> Self {
        Self { seq: AtomicU64::new(strip.seq()), strip: Mutex::new(strip) }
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
            max_cols: 0,
        };
        let mut strip = self.strip.lock().unwrap_or_else(|e| e.into_inner());
        *strip = LiveStrip::new(cfg);
        self.seq.store(0, Ordering::Release);
    }

    /// Push raw 0x86 bytes into the strip and update the sequence counter.
    pub fn push_bytes(&self, bytes: &[u8]) -> u64 {
        let s = {
            let mut strip = self.strip.lock().unwrap_or_else(|e| e.into_inner());
            strip.push_bytes(bytes)
        };
        self.seq.store(s, Ordering::Release);
        s
    }

    /// Copy the current snapshot under the mutex, then encode JPEG outside the lock.
    pub fn render_jpeg(&self) -> Option<Vec<u8>> {
        let (snap, is_negative, grey) = {
            let strip = self.strip.lock().unwrap_or_else(|e| e.into_inner());
            (strip.snapshot_u16(), strip.is_negative(), strip.grey())
        };
        let (h, cols, data) = snap?;
        LiveStrip::render_snapshot_jpeg(h, cols, data, is_negative, grey).ok()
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
