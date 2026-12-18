//! The live screen feed.
//!
//! While a session is active a background thread records the main display
//! continuously (ScreenCaptureKit on macOS via `xcap`'s video recorder, with
//! Open Skydive's own windows excluded), scales each frame and encodes it as JPEG
//! straight away. The agent never "requests a screenshot": it takes whatever
//! frames the feed already has, so a turn starts the moment the model is
//! ready, and it gets several frames over time so it can see motion
//! (loading bars, animations, typing).

use crate::shared::Shared;
use image::{imageops, RgbaImage};
use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Frame {
    pub jpeg: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub at: Instant,
    /// When this image was really captured. `at` is moved forward while
    /// the screen is still (no new frames come then); this is not.
    pub captured: Instant,
    /// Tiny grayscale fingerprint used to tell when the screen has settled.
    pub signature: Arc<[u8]>,
}

impl Frame {
    pub fn base64(&self) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(self.jpeg.as_slice())
    }

    /// Mean absolute difference between two fingerprints, 0..255.
    pub fn difference(&self, other: &Frame) -> f32 {
        if self.signature.len() != other.signature.len() || self.signature.is_empty() {
            return 255.0;
        }
        let sum: u32 = self
            .signature
            .iter()
            .zip(other.signature.iter())
            .map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs())
            .sum();
        sum as f32 / self.signature.len() as f32
    }
}

#[derive(Default)]
struct Buffers {
    /// Every frame from the last couple of seconds.
    recent: VecDeque<Frame>,
    /// About one frame per second going back further, so a turn that took a
    /// while still sees how the screen changed.
    history: VecDeque<Frame>,
}

const RECENT_KEEP: Duration = Duration::from_secs(2);
const HISTORY_EVERY: Duration = Duration::from_millis(900);
const HISTORY_LEN: usize = 15;

pub struct LiveFeed {
    shared: Arc<Shared>,
    active: AtomicBool,
    /// Keep streaming until this time even without a session (pre-warm while
    /// the user is typing or speaking, so the first turn has frames ready).
    warm_until: Mutex<Option<Instant>>,
    buffers: Mutex<Buffers>,
    new_frame: Condvar,
    wake: Condvar,
    wake_lock: Mutex<()>,
}

impl LiveFeed {
    /// Whether this process may record the screen. On macOS a process without
    /// Screen Recording permission still gets frames, but they show only the
    /// desktop wallpaper, so check up front. Asks macOS to show its permission
    /// prompt (once per app) when access is missing.
    pub fn screen_access(prompt: bool) -> bool {
        #[cfg(target_os = "macos")]
        {
            #[link(name = "CoreGraphics", kind = "framework")]
            unsafe extern "C" {
                fn CGPreflightScreenCaptureAccess() -> bool;
                fn CGRequestScreenCaptureAccess() -> bool;
            }
            // SAFETY: both are plain C functions without arguments (macOS 10.15+).
            unsafe {
                if CGPreflightScreenCaptureAccess() {
                    return true;
                }
                if prompt {
                    CGRequestScreenCaptureAccess();
                }
                false
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = prompt;
            true
        }
    }

    pub fn start(shared: Arc<Shared>) -> Arc<Self> {
        let feed = Arc::new(Self {
            shared,
            active: AtomicBool::new(false),
            warm_until: Mutex::new(None),
            buffers: Mutex::new(Buffers::default()),
            new_frame: Condvar::new(),
            wake: Condvar::new(),
            wake_lock: Mutex::new(()),
        });
        let f = feed.clone();
        std::thread::Builder::new()
            .name("live-feed".into())
            .spawn(move || f.run())
            .expect("spawn live feed thread");
        feed
    }

    /// Start or stop streaming. Nothing is captured while inactive.
    pub fn set_active(&self, on: bool) {
        let was = self.active.swap(on, Ordering::SeqCst);
        if on && !was {
            let _g = self.wake_lock.lock();
            self.wake.notify_all();
        }
        if !on {
            *self.warm_until.lock() = None;
            let mut b = self.buffers.lock();
            b.recent.clear();
            b.history.clear();
        }
    }

    /// Start streaming ahead of a session for up to `dur`.
    pub fn warm(&self, dur: Duration) {
        let until = Instant::now() + dur;
        let mut w = self.warm_until.lock();
        if w.is_none_or(|t| t < until) {
            *w = Some(until);
        }
        drop(w);
        let _g = self.wake_lock.lock();
        self.wake.notify_all();
    }

    fn wanted(&self) -> bool {
        self.active.load(Ordering::SeqCst)
            || self.warm_until.lock().is_some_and(|t| Instant::now() < t)
    }

    /// Wait for a frame captured after `after`.
    /// After an action: wait up to `timeout` for the screen to differ from
    /// `before` by at least `min_diff`, then for it to settle (up to
    /// `settle`). Returns the frame and whether the screen changed. Slow
    /// reactions (a page load, a network round trip) still count, unlike a
    /// plain settle wait, which returns on a still screen at once.
    pub fn wait_reaction(
        &self,
        before: &Frame,
        after: Instant,
        min_diff: f32,
        timeout: Duration,
        settle: Duration,
    ) -> (Option<Frame>, bool) {
        let deadline = Instant::now() + timeout;
        let mut b = self.buffers.lock();
        loop {
            if let Some(f) = b.recent.back()
                && f.at > after
                && f.difference(before) >= min_diff
            {
                let at = f.at;
                drop(b);
                return (self.wait_settled(at, settle), true);
            }
            if self.new_frame.wait_until(&mut b, deadline).timed_out() {
                return (b.recent.back().cloned(), false);
            }
        }
    }

    /// The newest frame, if any.
    pub fn latest(&self) -> Option<Frame> {
        self.buffers.lock().recent.back().cloned()
    }

    pub fn wait_newer_than(&self, after: Instant, timeout: Duration) -> Option<Frame> {
        let deadline = Instant::now() + timeout;
        let mut b = self.buffers.lock();
        loop {
            if let Some(f) = b.recent.back()
                && f.at > after {
                    return Some(f.clone());
                }
            if self.new_frame.wait_until(&mut b, deadline).timed_out() {
                return b.recent.back().cloned();
            }
        }
    }

    /// After an action, wait until the screen has reacted and stopped
    /// changing (two consecutive near-identical frames), or `timeout`.
    /// Returns as soon as possible, so a fast app means a fast agent.
    pub fn wait_settled(&self, after: Instant, timeout: Duration) -> Option<Frame> {
        let deadline = Instant::now() + timeout;
        let mut b = self.buffers.lock();
        loop {
            let n = b.recent.len();
            if n >= 2 {
                let last = &b.recent[n - 1];
                let prev = &b.recent[n - 2];
                // At least one real capture since `after`: re-stamped
                // copies of the old screen are not a settled new one (a
                // page that takes a second to react would look done).
                if last.at > after
                    && prev.at > after
                    && last.captured > after
                    && last.difference(prev) < 1.5
                    && last.at.duration_since(after) > Duration::from_millis(120)
                {
                    return Some(last.clone());
                }
            }
            if self.new_frame.wait_until(&mut b, deadline).timed_out() {
                return b.recent.back().cloned();
            }
        }
    }

    /// Up to `n` frames spread across the time since `since`, oldest first,
    /// always ending with the newest frame.
    pub fn frames_since(&self, since: Instant, n: usize) -> Vec<Frame> {
        let b = self.buffers.lock();
        let mut all: Vec<&Frame> = b
            .history
            .iter()
            .chain(b.recent.iter())
            .filter(|f| f.at >= since)
            .collect();
        all.sort_by_key(|f| f.at);
        // A static screen re-stamps the same image; keep the newest copy.
        all.reverse();
        all.dedup_by(|a, b| Arc::ptr_eq(&a.jpeg, &b.jpeg));
        all.reverse();
        if all.is_empty() {
            return b.recent.back().cloned().into_iter().collect();
        }
        let n = n.max(1);
        if all.len() <= n {
            return all.into_iter().cloned().collect();
        }
        let last = all.len() - 1;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let idx = if n == 1 { last } else { i * last / (n - 1) };
            out.push(all[idx].clone());
        }
        out.dedup_by(|a, b| Arc::ptr_eq(&a.jpeg, &b.jpeg));
        out
    }

    fn run(self: Arc<Self>) {
        loop {
            {
                let mut g = self.wake_lock.lock();
                while !self.wanted() {
                    self.wake.wait_for(&mut g, Duration::from_millis(500));
                }
            }
            if let Err(e) = self.stream_session() {
                log::warn!("video stream unavailable ({e:#}); falling back to polling");
                self.poll_session();
            }
        }
    }

    pub(crate) fn primary_monitor() -> anyhow::Result<xcap::Monitor> {
        let monitors = xcap::Monitor::all()?;
        let mut primary = None;
        for m in &monitors {
            if m.is_primary().unwrap_or(false) {
                primary = Some(m.clone());
            }
        }
        primary
            .or_else(|| monitors.into_iter().next())
            .ok_or_else(|| anyhow::anyhow!("no monitor found"))
    }

    /// Continuous capture through the platform's video API.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn stream_session(&self) -> anyhow::Result<()> {
        use xcap::{OutputSize, VideoRecorderOptions};
        let monitor = Self::primary_monitor()?;
        let fps = self.shared.config.read().capture.fps.max(1);
        let opts = VideoRecorderOptions::default()
            .fps(fps)
            .captures_cursor(true)
            .excludes_own_windows(true)
            .output_size(OutputSize::Logical)
            .channel_capacity(2);
        let (recorder, rx) = monitor.video_recorder_with_options(opts)?;
        recorder.start()?;
        log::info!("live feed started at {fps} fps");
        let mut got_any = false;
        let started = Instant::now();
        while self.wanted() {
            match rx.recv_timeout(Duration::from_millis(300)) {
                Ok(frame) => {
                    if frame.hdr.is_some() || frame.raw.is_empty() {
                        continue;
                    }
                    got_any = true;
                    if let Some(img) = RgbaImage::from_raw(frame.width, frame.height, frame.raw) {
                        self.ingest(img);
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    // ScreenCaptureKit only delivers frames when the screen
                    // changes; keep the latest frame "fresh" for waiters.
                    if !got_any && started.elapsed() > Duration::from_secs(3) {
                        let _ = recorder.stop();
                        anyhow::bail!("no frames from video recorder");
                    }
                    self.refresh_latest_timestamp();
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    anyhow::bail!("video recorder disconnected");
                }
            }
        }
        let _ = recorder.stop();
        let mut b = self.buffers.lock();
        b.recent.clear();
        b.history.clear();
        drop(b);
        log::info!("live feed stopped");
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    fn stream_session(&self) -> anyhow::Result<()> {
        anyhow::bail!("video recorder not used on this platform")
    }

    /// Fallback: grab frames in a loop.
    fn poll_session(&self) {
        let monitor = match Self::primary_monitor() {
            Ok(m) => m,
            Err(e) => {
                self.shared
                    .notice(format!("Screen capture failed: {e:#}. Grant Screen Recording permission."));
                self.active.store(false, Ordering::SeqCst);
                return;
            }
        };
        while self.wanted() {
            let t = Instant::now();
            match monitor.capture_image() {
                Ok(img) => self.ingest(img),
                Err(e) => {
                    self.shared.notice(format!(
                        "Screen capture failed: {e}. Grant Screen Recording permission."
                    ));
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            let fps = self.shared.config.read().capture.fps.max(1);
            let period = Duration::from_millis(1000 / fps as u64);
            if let Some(rest) = period.checked_sub(t.elapsed()) {
                std::thread::sleep(rest);
            }
        }
    }

    /// When the screen is static no new frames arrive; re-stamp the latest
    /// frame so "frame newer than X" waits still return promptly.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn refresh_latest_timestamp(&self) {
        let mut b = self.buffers.lock();
        if let Some(last) = b.recent.back().cloned() {
            let mut f = last;
            f.at = Instant::now();
            b.recent.push_back(f);
            Self::trim(&mut b);
            drop(b);
            self.new_frame.notify_all();
        }
    }

    fn ingest(&self, img: RgbaImage) {
        let private = self.shared.config.read().privacy.private_mode;
        let (width, quality) = {
            let c = self.shared.config.read();
            let w = match c.behavior.speed {
                crate::config::SpeedTier::Fastest => c.capture.image_width.min(1024),
                crate::config::SpeedTier::Default => c.capture.image_width,
            };
            (w.max(320), c.capture.jpeg_quality.clamp(20, 95))
        };
        let frame = if private {
            // Shrink first: masking a 1280-wide frame is a fifth of the work.
            let mut small = if img.width() > width {
                let h = (img.height() as u64 * width as u64 / img.width() as u64).max(1) as u32;
                imageops::thumbnail(&img, width, h)
            } else {
                img
            };
            private::mask(&mut small);
            encode_frame(&small, width, quality)
        } else {
            encode_frame(&img, width, quality)
        };
        let mut b = self.buffers.lock();
        let push_history = b
            .history
            .back()
            .is_none_or(|h| frame.at.duration_since(h.at) >= HISTORY_EVERY);
        if push_history {
            b.history.push_back(frame.clone());
            while b.history.len() > HISTORY_LEN {
                b.history.pop_front();
            }
        }
        b.recent.push_back(frame);
        Self::trim(&mut b);
        drop(b);
        self.new_frame.notify_all();
    }

    fn trim(b: &mut Buffers) {
        let now = Instant::now();
        while b.recent.len() > 2
            && b
                .recent
                .front()
                .is_some_and(|f| now.duration_since(f.at) > RECENT_KEEP)
        {
            b.recent.pop_front();
        }
        while b.recent.len() > 64 {
            b.recent.pop_front();
        }
    }
}

/// Scale to `max_width`, JPEG-encode and fingerprint one frame.
/// Private mode: black out everything but the app in front.
pub mod private {
    use image::RgbaImage;
    use parking_lot::Mutex;
    use std::time::{Duration, Instant};

    /// A rectangle in screen points: x, y, width, height.
    pub type Rect = (f64, f64, f64, f64);

    /// The menu bar's height in points (37 on a notched MacBook), kept so
    /// menus stay usable.
    const MENU_BAR: f64 = 38.0;
    const REFRESH: Duration = Duration::from_millis(500);

    struct Cache {
        at: Option<Instant>,
        keep: Vec<Rect>,
        screen_w: f64,
        app: Option<String>,
    }
    static CACHE: Mutex<Cache> = Mutex::new(Cache { at: None, keep: Vec::new(), screen_w: 0.0, app: None });

    /// What to keep: the front app's windows and the menu bar (screen
    /// points), refreshed twice a second. While Open Skydive itself is in
    /// front, the app before it is kept.
    fn keep() -> (Vec<Rect>, f64) {
        let mut c = CACHE.lock();
        if c.at.is_some_and(|t| t.elapsed() < REFRESH) {
            return (c.keep.clone(), c.screen_w);
        }
        c.at = Some(Instant::now());
        let front = crate::apps::front().filter(|a| !crate::apps::same_app(a, "Open Skydive"));
        if front.is_some() {
            c.app = front;
        }
        let screen_w = super::LiveFeed::primary_monitor().ok().and_then(|m| m.width().ok()).unwrap_or(0) as f64;
        let mut keep = vec![(0.0, 0.0, screen_w.max(1.0), MENU_BAR)];
        if let (Some(app), Ok(windows)) = (c.app.clone(), xcap::Window::all()) {
            for w in windows {
                let ours = w.app_name().is_ok_and(|n| crate::apps::same_app(&n, &app));
                if !ours || w.is_minimized().unwrap_or(false) {
                    continue;
                }
                if let (Ok(x), Ok(y), Ok(wd), Ok(ht)) = (w.x(), w.y(), w.width(), w.height())
                    && wd > 1
                    && ht > 1
                {
                    keep.push((x as f64, y as f64, wd as f64, ht as f64));
                }
            }
        }
        c.keep = keep;
        c.screen_w = screen_w;
        (c.keep.clone(), c.screen_w)
    }

    pub fn mask(img: &mut RgbaImage) {
        let (keep, screen_w) = keep();
        if screen_w <= 0.0 {
            return;
        }
        let scale = img.width() as f64 / screen_w;
        black_out(img, &keep, scale);
    }

    /// Paint everything outside `keep` (screen points, `scale` pixels per
    /// point) a flat dark grey.
    pub fn black_out(img: &mut RgbaImage, keep: &[Rect], scale: f64) {
        let px: Vec<(u32, u32, u32, u32)> = keep
            .iter()
            .map(|&(x, y, w, h)| {
                let x0 = (x * scale).floor().max(0.0) as u32;
                let y0 = (y * scale).floor().max(0.0) as u32;
                let x1 = ((x + w) * scale).ceil().max(0.0) as u32;
                let y1 = ((y + h) * scale).ceil().max(0.0) as u32;
                (x0, y0, x1, y1)
            })
            .collect();
        let width = img.width();
        for (y, row) in img.enumerate_rows_mut() {
            // The kept spans on this row, then paint the gaps.
            let mut spans: Vec<(u32, u32)> = px.iter().filter(|r| y >= r.1 && y < r.3).map(|r| (r.0, r.2.min(width))).collect();
            spans.sort_unstable();
            for (x, _, p) in row {
                if !spans.iter().any(|&(a, b)| x >= a && x < b) {
                    p.0 = [24, 24, 24, 255];
                }
            }
        }
    }
}

pub fn encode_frame(img: &RgbaImage, max_width: u32, quality: u8) -> Frame {
    let at = Instant::now();
    let scaled;
    let src = if img.width() > max_width {
        let h = (img.height() as u64 * max_width as u64 / img.width() as u64).max(1) as u32;
        scaled = imageops::thumbnail(img, max_width, h);
        &scaled
    } else {
        img
    };
    let rgb = image::DynamicImage::ImageRgba8(src.clone()).to_rgb8();
    let mut jpeg = Vec::with_capacity(200_000);
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality);
    if let Err(e) = enc.encode_image(&rgb) {
        log::warn!("jpeg encode failed: {e}");
    }
    let sig_img = imageops::thumbnail(src, 48, 30);
    let signature: Vec<u8> = sig_img
        .pixels()
        .map(|p| ((p[0] as u16 * 3 + p[1] as u16 * 6 + p[2] as u16) / 10) as u8)
        .collect();
    Frame {
        jpeg: Arc::new(jpeg),
        width: src.width(),
        height: src.height(),
        at,
        captured: at,
        signature: signature.into(),
    }
}

// ----------------------------------------------------------------------
// Fast raw frames for the reflex engine
// ----------------------------------------------------------------------

/// One raw RGBA frame for the reflex engine. Never JPEG-encoded, never
/// stored: it lives only until the next frame replaces it.
pub struct RawFrame {
    /// Tightly packed RGBA, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Screen point (main display, top-left origin) of the frame's top-left pixel.
    pub origin: (f64, f64),
    /// Frame pixels per screen point (1.0 for logical-size frames, 2.0 for
    /// native frames on a Retina display).
    pub scale: f64,
    /// When this process received the frame.
    pub at: Instant,
}

enum FastSource {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    Video {
        recorder: xcap::VideoRecorder,
        rx: xcap::FrameReceiver,
        pool: xcap::FrameBufferPool,
    },
    Poll {
        monitor: xcap::Monitor,
        period: Duration,
        last: Mutex<Option<Instant>>,
    },
}

/// A dedicated high-frame-rate capture of (part of) the main display,
/// separate from the [`LiveFeed`] the model sees: no scaling, no JPEG, no
/// history, just the newest raw frame as soon as the compositor has it.
/// Open Skydive's own windows (bar, overlay, ripples) are excluded and the
/// cursor is not drawn, so neither can hide or fake a target.
pub struct FastStream {
    source: FastSource,
    /// Captured rectangle in screen points: x, y, width, height.
    region: (u32, u32, u32, u32),
}

impl FastStream {
    /// Open a stream of `region` (screen points; `None` = whole main display)
    /// at up to `fps` frames per second.
    pub fn open(region: Option<(i32, i32, i32, i32)>, fps: u32) -> anyhow::Result<Self> {
        let monitor = LiveFeed::primary_monitor()?;
        let (mw, mh) = (monitor.width()?.max(1), monitor.height()?.max(1));
        let region = clamp_region(region, mw, mh)
            .ok_or_else(|| anyhow::anyhow!("the reflex region is outside the screen"))?;
        let fps = fps.clamp(1, 240);
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            use xcap::{CaptureRegion, OutputSize, VideoRecorderOptions};
            let pool = xcap::FrameBufferPool::new(4);
            let mut opts = VideoRecorderOptions::default()
                .fps(fps)
                .captures_cursor(false)
                .excludes_own_windows(true)
                .output_size(OutputSize::Logical)
                .channel_capacity(1)
                .buffer_pool(pool.clone());
            if region != (0, 0, mw, mh) {
                opts = opts.region(CaptureRegion {
                    x: region.0,
                    y: region.1,
                    width: region.2,
                    height: region.3,
                });
            }
            match monitor.video_recorder_with_options(opts) {
                Ok((recorder, rx)) => {
                    recorder.start()?;
                    return Ok(Self { source: FastSource::Video { recorder, rx, pool }, region });
                }
                Err(e) => log::warn!("fast stream: video recorder unavailable ({e}); polling"),
            }
        }
        Ok(Self {
            source: FastSource::Poll {
                monitor,
                period: Duration::from_micros(1_000_000 / fps as u64),
                last: Mutex::new(None),
            },
            region,
        })
    }

    /// The captured rectangle in screen points (x, y, width, height).
    pub fn region(&self) -> (u32, u32, u32, u32) {
        self.region
    }

    /// The next frame, or `None` if nothing new arrived within `timeout`
    /// (ScreenCaptureKit only sends frames when the screen changes).
    pub fn next(&self, timeout: Duration) -> anyhow::Result<Option<RawFrame>> {
        let (rx, ry, rw, rh) = self.region;
        match &self.source {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            FastSource::Video { rx: frames, .. } => match frames.recv_timeout(timeout) {
                Ok(f) => {
                    if f.hdr.is_some() || f.raw.len() < (f.width * f.height * 4) as usize {
                        return Ok(None);
                    }
                    Ok(Some(RawFrame {
                        scale: f.width as f64 / rw.max(1) as f64,
                        rgba: f.raw,
                        width: f.width,
                        height: f.height,
                        origin: (rx as f64, ry as f64),
                        at: Instant::now(),
                    }))
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Ok(None),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    anyhow::bail!("screen capture stopped")
                }
            },
            FastSource::Poll { monitor, period, last } => {
                let mut last = last.lock();
                if let Some(rest) = last.and_then(|t| (t + *period).checked_duration_since(Instant::now())) {
                    std::thread::sleep(rest.min(timeout));
                }
                *last = Some(Instant::now());
                let img = monitor.capture_region(rx, ry, rw, rh)?;
                let (width, height) = img.dimensions();
                Ok(Some(RawFrame {
                    scale: width as f64 / rw.max(1) as f64,
                    rgba: img.into_raw(),
                    width,
                    height,
                    origin: (rx as f64, ry as f64),
                    at: Instant::now(),
                }))
            }
        }
    }

    /// Hand a frame's buffer back for reuse (saves a large allocation per frame).
    pub fn recycle(&self, frame: RawFrame) {
        match &self.source {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            FastSource::Video { pool, .. } => pool.recycle(frame.rgba),
            FastSource::Poll { .. } => drop(frame),
        }
    }
}

impl Drop for FastStream {
    fn drop(&mut self) {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let FastSource::Video { recorder, .. } = &self.source {
            let _ = recorder.stop();
        }
    }
}

/// Clamp a screen-point rectangle (x, y, w, h) to a `mw` x `mh` display.
/// `None` means the whole display; an empty intersection gives `None`.
pub fn clamp_region(region: Option<(i32, i32, i32, i32)>, mw: u32, mh: u32) -> Option<(u32, u32, u32, u32)> {
    let Some((x, y, w, h)) = region else {
        return Some((0, 0, mw, mh));
    };
    let x0 = x.clamp(0, mw as i32);
    let y0 = y.clamp(0, mh as i32);
    let x1 = x.saturating_add(w).clamp(0, mw as i32);
    let y1 = y.saturating_add(h).clamp(0, mh as i32);
    (x1 > x0 && y1 > y0).then(|| (x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_mode_keeps_only_the_front_app_and_the_menu_bar() {
        // A 100x60 pt screen at 2x: menu bar 0-10 pt, the app's window at
        // (20, 20) 40x20 pt; everything else goes dark.
        let mut img = solid(200, 120, 200);
        private::black_out(&mut img, &[(0.0, 0.0, 100.0, 10.0), (20.0, 20.0, 40.0, 20.0)], 2.0);
        let dark = |x: u32, y: u32| img.get_pixel(x, y).0 == [24, 24, 24, 255];
        assert!(!dark(150, 5), "menu bar kept");
        assert!(!dark(60, 60), "front window kept");
        assert!(dark(10, 60), "left of the window");
        assert!(dark(150, 100), "another app's corner");
        assert!(dark(60, 30), "between the menu bar and the window");
        assert!(!dark(41, 41) && dark(39, 39), "window edge at 2x");
    }

    #[test]
    fn clamps_fast_regions() {
        assert_eq!(clamp_region(None, 100, 50), Some((0, 0, 100, 50)));
        assert_eq!(clamp_region(Some((10, 10, 20, 20)), 100, 50), Some((10, 10, 20, 20)));
        assert_eq!(clamp_region(Some((-5, 40, 20, 20)), 100, 50), Some((0, 40, 15, 10)));
        assert_eq!(clamp_region(Some((200, 0, 20, 20)), 100, 50), None);
    }

    fn solid(w: u32, h: u32, v: u8) -> RgbaImage {
        RgbaImage::from_pixel(w, h, image::Rgba([v, v, v, 255]))
    }

    fn idle_feed() -> Arc<LiveFeed> {
        Arc::new(LiveFeed {
            shared: crate::shared::Shared::new(crate::config::Config::default()),
            active: AtomicBool::new(false),
            warm_until: Mutex::new(None),
            buffers: Mutex::new(Buffers::default()),
            new_frame: Condvar::new(),
            wake: Condvar::new(),
            wake_lock: Mutex::new(()),
        })
    }

    /// Feed `img` like a static screen: re-stamped every 50 ms for `for_ms`.
    /// Put `frame` on screen for a while: captured once when it appears,
    /// then re-stamped like a still screen.
    fn show(feed: &LiveFeed, frame: &Frame, for_ms: u64) {
        let until = Instant::now() + Duration::from_millis(for_ms);
        let captured = Instant::now();
        while Instant::now() < until {
            let mut f = frame.clone();
            f.at = Instant::now();
            f.captured = captured;
            feed.buffers.lock().recent.push_back(f);
            feed.new_frame.notify_all();
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn a_slow_reaction_still_counts_as_a_change() {
        // The bug: a click on a page that reacts after a second was called
        // a miss, because the unchanged screen "settled" at once.
        let feed = idle_feed();
        let before = encode_frame(&solid(96, 60, 10), 96, 70);
        let after_img = encode_frame(&solid(96, 60, 200), 96, 70);
        feed.buffers.lock().recent.push_back(before.clone());
        let acted = Instant::now();
        let f2 = feed.clone();
        let (b2, a2) = (before.clone(), after_img.clone());
        let t = std::thread::spawn(move || {
            show(&f2, &b2, 1000);
            show(&f2, &a2, 1500);
        });
        let (frame, changed) =
            feed.wait_reaction(&before, acted, 0.3, Duration::from_millis(2500), Duration::from_millis(600));
        t.join().unwrap();
        assert!(changed, "the page reacted after a second");
        assert!(frame.expect("a frame").difference(&before) > 100.0);
    }

    #[test]
    fn a_still_old_screen_is_not_settled() {
        // The bug: compose_email's window took a second to open, and the
        // re-stamped old screen was taken as the settled result.
        let feed = idle_feed();
        let before = encode_frame(&solid(96, 60, 10), 96, 70);
        let after_img = encode_frame(&solid(96, 60, 200), 96, 70);
        let acted = Instant::now();
        let f2 = feed.clone();
        let (b2, a2) = (before.clone(), after_img.clone());
        let t = std::thread::spawn(move || {
            let mut old = b2.clone();
            old.captured = acted - Duration::from_millis(500);
            for _ in 0..16 {
                let mut f = old.clone();
                f.at = Instant::now();
                f2.buffers.lock().recent.push_back(f);
                f2.new_frame.notify_all();
                std::thread::sleep(Duration::from_millis(50));
            }
            show(&f2, &a2, 600);
        });
        let frame = feed.wait_settled(acted, Duration::from_millis(2500));
        t.join().unwrap();
        assert!(frame.expect("a frame").difference(&before) > 100.0, "waited for the new screen");
    }

    #[test]
    fn a_still_screen_is_no_change() {
        let feed = idle_feed();
        let before = encode_frame(&solid(96, 60, 10), 96, 70);
        feed.buffers.lock().recent.push_back(before.clone());
        let acted = Instant::now();
        let f2 = feed.clone();
        let b2 = before.clone();
        let t = std::thread::spawn(move || show(&f2, &b2, 700));
        let (_, changed) =
            feed.wait_reaction(&before, acted, 0.3, Duration::from_millis(500), Duration::from_millis(200));
        t.join().unwrap();
        assert!(!changed);
    }

    #[test]
    fn encode_scales_down_and_keeps_aspect() {
        let f = encode_frame(&solid(2000, 1000, 10), 1000, 70);
        assert_eq!((f.width, f.height), (1000, 500));
        assert!(f.jpeg.starts_with(&[0xFF, 0xD8]), "not a JPEG");
    }

    #[test]
    fn difference_detects_change() {
        let a = encode_frame(&solid(200, 100, 10), 200, 70);
        let b = encode_frame(&solid(200, 100, 10), 200, 70);
        let c = encode_frame(&solid(200, 100, 200), 200, 70);
        assert!(a.difference(&b) < 1.0);
        assert!(a.difference(&c) > 100.0);
    }
}
