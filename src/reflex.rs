//! Reflexes: fast perception → action loops that run locally.
//!
//! A model round trip takes a second or more, far too slow for anything that
//! needs a reaction ("click the square whenever it lights up", a game, a
//! button that appears after a build finishes). With the `reflex` tool the
//! model hands such a loop to this module instead: a dedicated raw capture
//! stream (no scaling, no JPEG, see [`FastStream`]) at the highest frame rate
//! the compositor gives us, colour-blob detection on each frame, and a direct
//! unanimated click ([`Controller::click_at`]). Reactions take
//! milliseconds; the model gets a summary when the loop ends.
//!
//! Per-frame stages: capture (≤ one frame interval at the display's refresh
//! rate, capped at 120 fps), blob scan (measured ~1.4 ms for a full 1512x982
//! logical frame in a release build, see the `detection_speed` test),
//! tracking (< 1 µs), and the click itself (three CGEventPost calls). The
//! summary returned to the model reports the measured per-stage times.

use crate::capture::FastStream;
use crate::control::{Controller, Interrupted};
use crate::shared::{Shared, Status};
use anyhow::Result;
use enigo::Button;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Upper bound for one reflex run.
pub const MAX_SECONDS: f64 = 120.0;
/// Frame-rate cap requested from the compositor.
const FPS: u32 = 120;
/// A clicked target that is still there after this long is clicked again
/// (the click probably didn't land), at most [`MAX_ATTEMPTS`] times.
const RETRY_AFTER: Duration = Duration::from_millis(450);
const MAX_ATTEMPTS: u32 = 3;
/// More blobs than this in one frame means the colour matches background
/// texture, not a target; keep the biggest ones.
const MAX_BLOBS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReflexAction {
    Click,
    DoubleClick,
    Move,
}

impl ReflexAction {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().replace(['-', ' '], "_").as_str() {
            "click" | "left_click" | "" => Some(Self::Click),
            "double_click" | "doubleclick" | "dblclick" => Some(Self::DoubleClick),
            "move" | "hover" | "move_mouse" | "track" | "follow" => Some(Self::Move),
            _ => None,
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::DoubleClick => "double-click",
            Self::Move => "move to",
        }
    }
}

/// What the model asked for. `region` is in the model's coordinate space
/// (the agent maps it to screen points before running).
#[derive(Debug, Clone, PartialEq)]
pub struct ReflexSpec {
    pub target: [u8; 3],
    pub tolerance: u8,
    /// x, y, width, height in model coordinates.
    pub region: Option<(f64, f64, f64, f64)>,
    /// Minimum blob width and height, in screen points.
    pub min_size: u32,
    pub action: ReflexAction,
    pub seconds: f64,
    pub max_hits: Option<u32>,
    pub stop_when_absent_seconds: Option<f64>,
}

impl ReflexSpec {
    pub fn describe(&self) -> String {
        let [r, g, b] = self.target;
        format!(
            "Reflex: {} #{r:02x}{g:02x}{b:02x} for up to {:.0}s",
            self.action.verb(),
            self.seconds
        )
    }
}

/// `#4f9cff`, `4f9cff`, `#4af` → RGB.
pub fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let h = s.trim().trim_start_matches('#');
    let h: String = match h.len() {
        3 => h.chars().flat_map(|c| [c, c]).collect(),
        6 | 8 => h[..6].to_string(),
        _ => return None,
    };
    let v = u32::from_str_radix(&h, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

// ----------------------------------------------------------------------
// Detection
// ----------------------------------------------------------------------

/// A rectangle in frame pixels, end-exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PxRect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

/// A connected group of pixels matching the target colour.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Blob {
    /// Bounding box in frame pixels, end-exclusive.
    pub bbox: PxRect,
    /// Matching pixels in the blob.
    pub area: u32,
}

impl Blob {
    /// Centre of the bounding box in continuous frame-pixel coordinates.
    pub fn centre(&self) -> (f64, f64) {
        (
            (self.bbox.x0 + self.bbox.x1) as f64 / 2.0,
            (self.bbox.y0 + self.bbox.y1) as f64 / 2.0,
        )
    }
    fn width(&self) -> u32 {
        self.bbox.x1 - self.bbox.x0
    }
    fn height(&self) -> u32 {
        self.bbox.y1 - self.bbox.y0
    }
}

/// Colour match criteria. `min_px` is the minimum blob width and height in
/// frame pixels.
#[derive(Debug, Clone, Copy)]
pub struct Matcher {
    pub rgb: [u8; 3],
    pub tolerance: u8,
    pub min_px: u32,
}

impl Matcher {
    #[inline]
    fn hit(&self, p: &[u8; 4]) -> bool {
        let t = self.tolerance;
        (p[0].abs_diff(self.rgb[0]) <= t) & (p[1].abs_diff(self.rgb[1]) <= t) & (p[2].abs_diff(self.rgb[2]) <= t)
    }
}

/// Connected-component labelling with buffers reused across frames, so a
/// frame costs one pass over the pixels and no allocation.
#[derive(Default)]
pub struct Detector {
    mask: Vec<u8>,
    stack: Vec<u32>,
}

impl Detector {
    /// Blobs of `m.rgb` (± `m.tolerance` per channel, 4-connected) inside
    /// `clip` (default: the whole frame) of a tightly packed RGBA frame.
    pub fn find(&mut self, rgba: &[u8], width: u32, height: u32, m: &Matcher, clip: Option<PxRect>) -> Vec<Blob> {
        let full = PxRect { x0: 0, y0: 0, x1: width, y1: height };
        let c = clip.map_or(full, |c| PxRect {
            x0: c.x0.min(width),
            y0: c.y0.min(height),
            x1: c.x1.min(width),
            y1: c.y1.min(height),
        });
        if c.x1 <= c.x0 || c.y1 <= c.y0 || rgba.len() < (width as usize * height as usize * 4) {
            return Vec::new();
        }
        let (cw, ch) = ((c.x1 - c.x0) as usize, (c.y1 - c.y0) as usize);
        self.mask.clear();
        self.mask.resize(cw * ch, 0);
        // Pass 1: branch-free colour test per pixel (vectorises well).
        let mut hits = 0u32;
        for y in 0..ch {
            let row = ((c.y0 as usize + y) * width as usize + c.x0 as usize) * 4;
            let px = &rgba[row..row + cw * 4];
            let mrow = &mut self.mask[y * cw..(y + 1) * cw];
            let mut row_hits = 0u32;
            for (dst, p) in mrow.iter_mut().zip(px.as_chunks::<4>().0) {
                let v = m.hit(p) as u8;
                *dst = v;
                row_hits += v as u32;
            }
            hits += row_hits;
        }
        if hits == 0 {
            return Vec::new();
        }
        // Pass 2: flood-fill each unvisited match (1 → 2 when claimed).
        let mut blobs = Vec::new();
        let mut from = 0;
        while let Some(off) = self.mask[from..].iter().position(|&v| v == 1) {
            let start = from + off;
            from = start + 1;
            self.mask[start] = 2;
            self.stack.clear();
            self.stack.push(start as u32);
            let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
            let mut area = 0u32;
            while let Some(i) = self.stack.pop() {
                let i = i as usize;
                let (x, y) = (i % cw, i / cw);
                area += 1;
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
                if x > 0 {
                    visit(i - 1, &mut self.mask, &mut self.stack);
                }
                if x + 1 < cw {
                    visit(i + 1, &mut self.mask, &mut self.stack);
                }
                if y > 0 {
                    visit(i - cw, &mut self.mask, &mut self.stack);
                }
                if y + 1 < ch {
                    visit(i + cw, &mut self.mask, &mut self.stack);
                }
            }
            let blob = Blob {
                bbox: PxRect {
                    x0: c.x0 + x0 as u32,
                    y0: c.y0 + y0 as u32,
                    x1: c.x0 + x1 as u32 + 1,
                    y1: c.y0 + y1 as u32 + 1,
                },
                area,
            };
            if blob.width() >= m.min_px && blob.height() >= m.min_px {
                blobs.push(blob);
            }
        }
        if blobs.len() > MAX_BLOBS {
            blobs.sort_by_key(|b| std::cmp::Reverse(b.area));
            blobs.truncate(MAX_BLOBS);
        }
        blobs
    }
}

/// A screen-point rectangle (x, y, w, h) as frame pixels, so detection
/// never looks outside the requested region even if the capture is larger.
pub fn region_clip((x, y, w, h): (i32, i32, i32, i32), origin: (f64, f64), scale: f64) -> PxRect {
    let a = screen_to_frame((x as f64, y as f64), origin, scale);
    let b = screen_to_frame(((x + w) as f64, (y + h) as f64), origin, scale);
    let px = |v: f64| v.max(0.0).round() as u32;
    PxRect { x0: px(a.0), y0: px(a.1), x1: px(b.0), y1: px(b.1) }
}

/// Flood-fill step: claim pixel `j` if it matches and is unvisited.
#[inline]
fn visit(j: usize, mask: &mut [u8], stack: &mut Vec<u32>) {
    if mask[j] == 1 {
        mask[j] = 2;
        stack.push(j as u32);
    }
}

// ----------------------------------------------------------------------
// Coordinates
// ----------------------------------------------------------------------

/// Frame pixel → screen point. `origin` is the screen point of the frame's
/// top-left pixel, `scale` the frame pixels per point (2.0 on Retina when
/// frames are native-size).
pub fn frame_to_screen(px: (f64, f64), origin: (f64, f64), scale: f64) -> (f64, f64) {
    let s = if scale > 0.0 { scale } else { 1.0 };
    (origin.0 + px.0 / s, origin.1 + px.1 / s)
}

/// Screen point → frame pixel (inverse of [`frame_to_screen`]).
pub fn screen_to_frame(pt: (f64, f64), origin: (f64, f64), scale: f64) -> (f64, f64) {
    let s = if scale > 0.0 { scale } else { 1.0 };
    ((pt.0 - origin.0) * s, (pt.1 - origin.1) * s)
}

// ----------------------------------------------------------------------
// Tracking and de-duplication
// ----------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Track {
    id: u64,
    blob: Blob,
    first_seen: Instant,
    /// Present in the latest frame.
    seen: bool,
    acted_at: Option<Instant>,
    attempts: u32,
}

/// The target to act on next.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pick {
    pub id: u64,
    /// Frame-pixel centre.
    pub at: (f64, f64),
    /// When the target first appeared (frame receive time).
    pub first_seen: Instant,
    /// A repeat click on a target that is still there.
    pub retry: bool,
}

/// Follows blobs from frame to frame so each target is acted on once: a
/// target stays "the same" while a blob overlaps where it was and its size
/// stays within 2x; a target that vanishes or changes is forgotten, and
/// anything new gets its own first-seen time for reaction measurement.
pub struct Tracker {
    tracks: Vec<Track>,
    next_id: u64,
    retry_after: Duration,
    max_attempts: u32,
}

fn overlap(a: &PxRect, b: &PxRect) -> u64 {
    let w = a.x1.min(b.x1).saturating_sub(a.x0.max(b.x0)) as u64;
    let h = a.y1.min(b.y1).saturating_sub(a.y0.max(b.y0)) as u64;
    w * h
}

impl Tracker {
    pub fn new(retry_after: Duration, max_attempts: u32) -> Self {
        Self { tracks: Vec::new(), next_id: 1, retry_after, max_attempts: max_attempts.max(1) }
    }

    /// Feed one frame's blobs. Returns how many acted-on targets vanished
    /// (the click worked).
    pub fn observe(&mut self, blobs: &[Blob], now: Instant) -> u32 {
        let mut matched = vec![false; self.tracks.len()];
        let mut next: Vec<Track> = Vec::with_capacity(blobs.len());
        for b in blobs {
            let best = self
                .tracks
                .iter()
                .enumerate()
                .filter(|(i, _)| !matched[*i])
                .map(|(i, t)| (i, overlap(&t.blob.bbox, &b.bbox)))
                .filter(|(_, o)| *o > 0)
                .max_by_key(|(_, o)| *o);
            let same = best.filter(|(i, _)| {
                let (old, new) = (self.tracks[*i].blob.area.max(1) as f64, b.area.max(1) as f64);
                let r = new / old;
                (0.5..=2.0).contains(&r)
            });
            match same {
                Some((i, _)) => {
                    matched[i] = true;
                    let mut t = self.tracks[i].clone();
                    t.blob = *b;
                    t.seen = true;
                    next.push(t);
                }
                None => {
                    next.push(Track {
                        id: self.next_id,
                        blob: *b,
                        first_seen: now,
                        seen: true,
                        acted_at: None,
                        attempts: 0,
                    });
                    self.next_id += 1;
                }
            }
        }
        let gone = self
            .tracks
            .iter()
            .zip(&matched)
            .filter(|(t, m)| !**m && t.acted_at.is_some())
            .count() as u32;
        self.tracks = next;
        gone
    }

    /// The next target to act on, marking it acted-on: never-touched targets
    /// first (newest first, then largest), then retries of targets that are
    /// still there after `retry_after`.
    pub fn pick(&mut self, now: Instant) -> Option<Pick> {
        let fresh = self
            .tracks
            .iter_mut()
            .filter(|t| t.seen && t.acted_at.is_none())
            .max_by(|a, b| a.first_seen.cmp(&b.first_seen).then(a.blob.area.cmp(&b.blob.area)));
        let t = match fresh {
            Some(t) => t,
            None => {
                let (after, max) = (self.retry_after, self.max_attempts);
                self.tracks
                    .iter_mut()
                    .filter(|t| {
                        t.seen
                            && t.attempts < max
                            && t.acted_at.is_some_and(|a| now.duration_since(a) >= after)
                    })
                    .min_by_key(|t| t.acted_at)?
            }
        };
        let retry = t.acted_at.is_some();
        t.acted_at = Some(now);
        t.attempts += 1;
        Some(Pick { id: t.id, at: t.blob.centre(), first_seen: t.first_seen, retry })
    }

    /// The newest visible target, without marking it (for `move`).
    pub fn newest(&self) -> Option<Pick> {
        self.tracks
            .iter()
            .filter(|t| t.seen)
            .max_by(|a, b| a.first_seen.cmp(&b.first_seen).then(a.blob.area.cmp(&b.blob.area)))
            .map(|t| Pick { id: t.id, at: t.blob.centre(), first_seen: t.first_seen, retry: false })
    }

    /// Whether any target is visible in the latest frame.
    pub fn any_visible(&self) -> bool {
        self.tracks.iter().any(|t| t.seen)
    }
}

// ----------------------------------------------------------------------
// The loop
// ----------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    Time,
    MaxHits,
    Absent,
    Stopped,
    TakenOver,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub action: ReflexAction,
    /// Distinct targets acted on.
    pub hits: u32,
    /// Targets that vanished after the click.
    pub confirmed: u32,
    /// Repeat clicks on targets that were still there.
    pub retries: u32,
    pub frames: u32,
    pub elapsed: Duration,
    /// First appearance (frame received) → input posted, per hit, in ms.
    pub reactions_ms: Vec<f64>,
    /// Blob scan time per frame, summed, in ms.
    pub detect_ms: f64,
    /// Input posting time per action, summed, in ms.
    pub act_ms: f64,
    pub stop: StopReason,
}

impl Report {
    fn new(action: ReflexAction) -> Self {
        Self {
            action,
            hits: 0,
            confirmed: 0,
            retries: 0,
            frames: 0,
            elapsed: Duration::ZERO,
            reactions_ms: Vec::new(),
            detect_ms: 0.0,
            act_ms: 0.0,
            stop: StopReason::Time,
        }
    }

    pub fn avg_reaction_ms(&self) -> Option<f64> {
        mean(&self.reactions_ms)
    }

    pub fn per_minute(&self) -> f64 {
        let s = self.elapsed.as_secs_f64();
        if s > 0.0 { self.hits as f64 * 60.0 / s } else { 0.0 }
    }

    pub fn fps(&self) -> f64 {
        let s = self.elapsed.as_secs_f64();
        if s > 0.0 { self.frames as f64 / s } else { 0.0 }
    }

    /// The text returned to the model.
    pub fn summary(&self) -> String {
        let why = match self.stop {
            StopReason::Time => "time limit reached",
            StopReason::MaxHits => "max_hits reached",
            StopReason::Absent => "target absent",
            StopReason::Stopped => "stopped by the user",
            StopReason::TakenOver => "the user took control of the mouse",
        };
        let verb = match self.action {
            ReflexAction::Click => "clicked",
            ReflexAction::DoubleClick => "double-clicked",
            ReflexAction::Move => "moved to",
        };
        let reaction = self
            .avg_reaction_ms()
            .map(|r| format!("{r:.0} ms avg reaction (detection to input)"))
            .unwrap_or_else(|| "no reactions".into());
        let frames = self.frames.max(1) as f64;
        format!(
            "reflex finished ({why}) after {:.1}s: {verb} {} target(s) ({:.0}/min), {} vanished \
             after the click, {} retried (still there after {} ms); {reaction}; {} frames at \
             {:.0} fps, {:.2} ms detection/frame, {:.2} ms per input.",
            self.elapsed.as_secs_f64(),
            self.hits,
            self.per_minute(),
            self.confirmed,
            self.retries,
            RETRY_AFTER.as_millis(),
            self.frames,
            self.fps(),
            self.detect_ms / frames,
            if self.hits + self.retries > 0 { self.act_ms / (self.hits + self.retries) as f64 } else { 0.0 },
        )
    }
}

pub fn mean(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

/// Run a reflex on the live screen until its time is up, `max_hits` is
/// reached, the target has been absent long enough, or the user stops or
/// takes over (reported via [`Report::stop`]). `region` is in screen points.
pub fn run(ctl: &mut Controller, shared: &Shared, spec: &ReflexSpec, region: Option<(i32, i32, i32, i32)>) -> Result<Report> {
    let stream = FastStream::open(region, FPS)?;
    let mut report = Report::new(spec.action);
    let mut det = Detector::default();
    let mut tracker = Tracker::new(RETRY_AFTER, MAX_ATTEMPTS);
    let start = Instant::now();
    let deadline = start + Duration::from_secs_f64(spec.seconds.clamp(0.1, MAX_SECONDS));
    let absent_limit = spec.stop_when_absent_seconds.map(|s| Duration::from_secs_f64(s.clamp(0.05, MAX_SECONDS)));
    let mut last_present = start;
    let mut last_status = start;
    let mut moved_to: Option<(u64, i32, i32)> = None;
    let button = Button::Left;
    // Frame → screen mapping of the latest frame (logical-size frames of
    // the captured region until the first one arrives).
    let mut mapping = {
        let (x, y, _, _) = stream.region();
        ((x as f64, y as f64), 1.0)
    };

    loop {
        let now = Instant::now();
        if shared.stop_requested() {
            report.stop = StopReason::Stopped;
            break;
        }
        if shared.takeover.load(Ordering::SeqCst) {
            report.stop = StopReason::TakenOver;
            break;
        }
        if now >= deadline {
            report.stop = StopReason::Time;
            break;
        }
        if spec.max_hits.is_some_and(|m| report.hits >= m) {
            report.stop = StopReason::MaxHits;
            break;
        }
        if absent_limit.is_some_and(|l| now.duration_since(last_present) >= l) {
            report.stop = StopReason::Absent;
            break;
        }
        if now.duration_since(last_status) > Duration::from_millis(250) {
            last_status = now;
            shared.set_status(Status::Acting(format!("Reflex: {} hits", report.hits)));
        }

        // A static screen sends no frames; keep checking for retries/stops.
        let wait = deadline.saturating_duration_since(now).min(Duration::from_millis(25));
        if let Some(f) = stream.next(wait)? {
            let t = Instant::now();
            let m = Matcher {
                rgb: spec.target,
                tolerance: spec.tolerance,
                min_px: ((spec.min_size as f64) * f.scale).round().max(1.0) as u32,
            };
            let clip = region.map(|r| region_clip(r, f.origin, f.scale));
            let blobs = det.find(&f.rgba, f.width, f.height, &m, clip);
            report.detect_ms += t.elapsed().as_secs_f64() * 1000.0;
            report.frames += 1;
            report.confirmed += tracker.observe(&blobs, f.at);
            mapping = (f.origin, f.scale);
            stream.recycle(f);
        }
        if tracker.any_visible() {
            last_present = Instant::now();
        }
        let (origin, scale) = mapping;

        match spec.action {
            ReflexAction::Move => {
                if let Some(p) = tracker.newest() {
                    let (sx, sy) = frame_to_screen(p.at, origin, scale);
                    let (sx, sy) = (sx.round() as i32, sy.round() as i32);
                    let new_target = moved_to.is_none_or(|(id, _, _)| id != p.id);
                    let shifted = moved_to.is_none_or(|(_, x, y)| (x - sx).abs() > 1 || (y - sy).abs() > 1);
                    if new_target || shifted {
                        let t = Instant::now();
                        let r = ctl.move_instant(sx, sy);
                        if let Some(stop) = interrupted(&r, shared) {
                            report.stop = stop;
                            break;
                        }
                        r?;
                        let done = Instant::now();
                        report.act_ms += done.duration_since(t).as_secs_f64() * 1000.0;
                        if new_target {
                            report.hits += 1;
                            report.reactions_ms.push(done.duration_since(p.first_seen).as_secs_f64() * 1000.0);
                        }
                        moved_to = Some((p.id, sx, sy));
                    }
                }
            }
            ReflexAction::Click | ReflexAction::DoubleClick => {
                let count = if spec.action == ReflexAction::DoubleClick { 2 } else { 1 };
                while let Some(p) = tracker.pick(Instant::now()) {
                    let (sx, sy) = frame_to_screen(p.at, origin, scale);
                    let t = Instant::now();
                    let r = ctl.click_at(sx.round() as i32, sy.round() as i32, button, count);
                    if let Some(stop) = interrupted(&r, shared) {
                        report.stop = stop;
                        break;
                    }
                    r?;
                    let done = Instant::now();
                    report.act_ms += done.duration_since(t).as_secs_f64() * 1000.0;
                    if p.retry {
                        report.retries += 1;
                    } else {
                        report.hits += 1;
                        report.reactions_ms.push(done.duration_since(p.first_seen).as_secs_f64() * 1000.0);
                    }
                    if spec.max_hits.is_some_and(|m| report.hits >= m) {
                        break;
                    }
                }
                if matches!(report.stop, StopReason::Stopped | StopReason::TakenOver) {
                    break;
                }
            }
        }
    }
    report.elapsed = start.elapsed();
    Ok(report)
}

/// Map an `Interrupted` error from the controller to a stop reason.
fn interrupted(r: &Result<()>, shared: &Shared) -> Option<StopReason> {
    match r {
        Err(e) if e.downcast_ref::<Interrupted>().is_some() => Some(if shared.takeover.load(Ordering::SeqCst) {
            StopReason::TakenOver
        } else {
            StopReason::Stopped
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BG: [u8; 3] = [10, 20, 40];
    const BLUE: [u8; 3] = [0x4f, 0x9c, 0xff];

    struct Canvas {
        w: u32,
        h: u32,
        px: Vec<u8>,
    }

    impl Canvas {
        fn new(w: u32, h: u32) -> Self {
            let mut px = Vec::with_capacity((w * h * 4) as usize);
            for _ in 0..w * h {
                px.extend_from_slice(&[BG[0], BG[1], BG[2], 255]);
            }
            Self { w, h, px }
        }
        fn fill(&mut self, x: u32, y: u32, w: u32, h: u32, c: [u8; 3]) {
            for yy in y..y + h {
                for xx in x..x + w {
                    let i = ((yy * self.w + xx) * 4) as usize;
                    self.px[i..i + 3].copy_from_slice(&c);
                }
            }
        }
        fn blobs(&self, m: &Matcher, clip: Option<PxRect>) -> Vec<Blob> {
            Detector::default().find(&self.px, self.w, self.h, m, clip)
        }
    }

    fn blue(tolerance: u8, min_px: u32) -> Matcher {
        Matcher { rgb: BLUE, tolerance, min_px }
    }

    #[test]
    fn parses_hex_colours() {
        assert_eq!(parse_hex("#4f9cff"), Some([0x4f, 0x9c, 0xff]));
        assert_eq!(parse_hex("4F9CFF"), Some([0x4f, 0x9c, 0xff]));
        assert_eq!(parse_hex("#4af"), Some([0x44, 0xaa, 0xff]));
        assert_eq!(parse_hex("#4f9cff80"), Some([0x4f, 0x9c, 0xff]));
        assert_eq!(parse_hex("blue"), None);
        assert_eq!(parse_hex("#12345"), None);
    }

    #[test]
    fn finds_one_square_and_its_centre() {
        let mut c = Canvas::new(100, 80);
        c.fill(20, 30, 10, 10, BLUE);
        let b = c.blobs(&blue(10, 4), None);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].bbox, PxRect { x0: 20, y0: 30, x1: 30, y1: 40 });
        assert_eq!(b[0].area, 100);
        assert_eq!(b[0].centre(), (25.0, 35.0));
    }

    #[test]
    fn colour_tolerance_is_per_channel() {
        let mut c = Canvas::new(60, 20);
        c.fill(2, 2, 8, 8, [0x4f + 12, 0x9c - 12, 0xff]); // off by 12
        c.fill(30, 2, 8, 8, [0x4f + 40, 0x9c, 0xff]); // off by 40
        assert_eq!(c.blobs(&blue(5, 1), None).len(), 0);
        assert_eq!(c.blobs(&blue(12, 1), None).len(), 1);
        assert_eq!(c.blobs(&blue(40, 1), None).len(), 2);
    }

    #[test]
    fn min_size_drops_small_and_thin_blobs() {
        let mut c = Canvas::new(120, 40);
        c.fill(5, 5, 3, 3, BLUE); // speck
        c.fill(20, 5, 40, 2, BLUE); // thin line
        c.fill(80, 5, 12, 12, BLUE); // target
        let b = c.blobs(&blue(10, 6), None);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].bbox.x0, 80);
        assert_eq!(c.blobs(&blue(10, 1), None).len(), 3);
    }

    #[test]
    fn separates_multiple_blobs_and_joins_touching_pixels() {
        let mut c = Canvas::new(100, 100);
        c.fill(10, 10, 10, 10, BLUE);
        c.fill(50, 50, 10, 10, BLUE);
        c.fill(20, 10, 5, 3, BLUE); // touches the first square: same blob
        let mut b = c.blobs(&blue(10, 2), None);
        b.sort_by_key(|b| b.bbox.x0);
        assert_eq!(b.len(), 2);
        assert_eq!(b[0].bbox, PxRect { x0: 10, y0: 10, x1: 25, y1: 20 });
        assert_eq!(b[0].area, 115);
        assert_eq!(b[1].bbox, PxRect { x0: 50, y0: 50, x1: 60, y1: 60 });
    }

    #[test]
    fn region_clipping_limits_and_cuts_blobs() {
        let mut c = Canvas::new(100, 100);
        c.fill(10, 10, 10, 10, BLUE);
        c.fill(60, 60, 20, 20, BLUE);
        let clip = PxRect { x0: 50, y0: 50, x1: 70, y1: 200 };
        let b = c.blobs(&blue(10, 2), Some(clip));
        assert_eq!(b.len(), 1);
        // The second square is cut at the clip's right edge.
        assert_eq!(b[0].bbox, PxRect { x0: 60, y0: 60, x1: 70, y1: 80 });
        assert!(c.blobs(&blue(10, 2), Some(PxRect { x0: 90, y0: 0, x1: 80, y1: 10 })).is_empty());
    }

    #[test]
    fn detector_reuses_buffers_between_frames() {
        let mut d = Detector::default();
        let mut c = Canvas::new(40, 40);
        c.fill(5, 5, 6, 6, BLUE);
        assert_eq!(d.find(&c.px, 40, 40, &blue(10, 2), None).len(), 1);
        let c2 = Canvas::new(40, 40);
        assert!(d.find(&c2.px, 40, 40, &blue(10, 2), None).is_empty());
        assert!(d.find(&c.px[..10], 40, 40, &blue(10, 2), None).is_empty(), "short buffer");
    }

    #[test]
    fn maps_frame_pixels_to_screen_points() {
        // Logical frame of a region at (100, 50).
        assert_eq!(frame_to_screen((10.0, 20.0), (100.0, 50.0), 1.0), (110.0, 70.0));
        // Retina native frame: 2 px per point.
        assert_eq!(frame_to_screen((10.0, 20.0), (100.0, 50.0), 2.0), (105.0, 60.0));
        assert_eq!(screen_to_frame((105.0, 60.0), (100.0, 50.0), 2.0), (10.0, 20.0));
        // Round trip, and a bad scale falls back to 1.
        let p = (333.5, 71.25);
        let s = frame_to_screen(p, (7.0, 9.0), 1.5);
        let back = screen_to_frame(s, (7.0, 9.0), 1.5);
        assert!((back.0 - p.0).abs() < 1e-9 && (back.1 - p.1).abs() < 1e-9);
        assert_eq!(frame_to_screen((4.0, 4.0), (0.0, 0.0), 0.0), (4.0, 4.0));
        // Region clip: a screen rect inside a Retina frame of a capture at (100, 50).
        assert_eq!(
            region_clip((110, 60, 20, 10), (100.0, 50.0), 2.0),
            PxRect { x0: 20, y0: 20, x1: 60, y1: 40 }
        );
        assert_eq!(region_clip((0, 0, 10, 10), (100.0, 50.0), 1.0), PxRect { x0: 0, y0: 0, x1: 0, y1: 0 });
    }

    fn blob(x: u32, y: u32, s: u32) -> Blob {
        Blob { bbox: PxRect { x0: x, y0: y, x1: x + s, y1: y + s }, area: s * s }
    }

    #[test]
    fn tracker_clicks_each_target_once_until_it_vanishes() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut tr = Tracker::new(Duration::from_millis(400), 3);
        assert_eq!(tr.observe(&[blob(10, 10, 20)], ms(0)), 0);
        let p = tr.pick(ms(1)).unwrap();
        assert_eq!(p.at, (20.0, 20.0));
        assert_eq!(p.first_seen, ms(0));
        assert!(!p.retry);
        // Still on screen in the next frames (the app hasn't reacted yet),
        // even shifted by a pixel: no second click.
        tr.observe(&[blob(11, 10, 20)], ms(16));
        assert!(tr.pick(ms(17)).is_none());
        // It vanishes and a new one appears elsewhere.
        assert_eq!(tr.observe(&[blob(200, 50, 20)], ms(33)), 1);
        let q = tr.pick(ms(34)).unwrap();
        assert_ne!(q.id, p.id);
        assert_eq!(q.first_seen, ms(33));
        assert!(tr.pick(ms(35)).is_none());
    }

    #[test]
    fn tracker_retries_a_target_that_stays() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut tr = Tracker::new(Duration::from_millis(400), 2);
        tr.observe(&[blob(0, 0, 10)], ms(0));
        assert!(!tr.pick(ms(0)).unwrap().retry);
        tr.observe(&[blob(0, 0, 10)], ms(100));
        assert!(tr.pick(ms(300)).is_none());
        assert!(tr.pick(ms(450)).unwrap().retry);
        // max_attempts reached.
        assert!(tr.pick(ms(2000)).is_none());
    }

    #[test]
    fn tracker_prefers_newest_target_and_treats_resized_blob_as_new() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut tr = Tracker::new(Duration::from_millis(400), 3);
        tr.observe(&[blob(0, 0, 10)], ms(0));
        tr.observe(&[blob(0, 0, 10), blob(100, 0, 10)], ms(20));
        let first = tr.pick(ms(21)).unwrap();
        assert_eq!(first.at, (105.0, 5.0), "the one that just appeared");
        assert_eq!(tr.pick(ms(22)).unwrap().at, (5.0, 5.0));
        assert!(tr.newest().is_some());
        // The clicked blob at 0,0 grows 4x: it changed, so it is a new target.
        tr.observe(&[blob(0, 0, 20), blob(100, 0, 10)], ms(40));
        let p = tr.pick(ms(41)).unwrap();
        assert_eq!(p.at, (10.0, 10.0));
        assert_eq!(p.first_seen, ms(40));
        tr.observe(&[], ms(60));
        assert!(!tr.any_visible());
        assert!(tr.pick(ms(61)).is_none());
    }

    /// Stage timing on a full Retina-logical frame: `cargo test --release
    /// detection_speed -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn detection_speed() {
        let (w, h) = (1512, 982);
        let mut c = Canvas::new(w, h);
        c.fill(700, 400, 28, 28, BLUE);
        let mut d = Detector::default();
        let m = blue(48, 12);
        let n = 200;
        let t = Instant::now();
        for _ in 0..n {
            assert_eq!(d.find(&c.px, w, h, &m, None).len(), 1);
        }
        let full = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
        let clip = PxRect { x0: 400, y0: 200, x1: 1300, y1: 800 };
        let t = Instant::now();
        for _ in 0..n {
            assert_eq!(d.find(&c.px, w, h, &m, Some(clip)).len(), 1);
        }
        let region = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
        let mut tr = Tracker::new(RETRY_AFTER, MAX_ATTEMPTS);
        let blobs = d.find(&c.px, w, h, &m, None);
        let t = Instant::now();
        for i in 0..n {
            tr.observe(&blobs, Instant::now());
            if i % 2 == 0 {
                tr.observe(&[], Instant::now());
            }
            let _ = tr.pick(Instant::now());
        }
        let track = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
        println!("detect full {w}x{h}: {full:.3} ms; 900x600 region: {region:.3} ms; track+pick: {track:.4} ms");
    }

    #[test]
    fn parses_actions_and_summarises() {
        assert_eq!(ReflexAction::parse("double-click"), Some(ReflexAction::DoubleClick));
        assert_eq!(ReflexAction::parse("Hover"), Some(ReflexAction::Move));
        assert_eq!(ReflexAction::parse("click"), Some(ReflexAction::Click));
        assert_eq!(ReflexAction::parse("drag"), None);
        let mut r = Report::new(ReflexAction::Click);
        r.hits = 10;
        r.frames = 120;
        r.elapsed = Duration::from_secs(2);
        r.reactions_ms = vec![10.0, 30.0];
        assert_eq!(r.per_minute(), 300.0);
        assert_eq!(r.avg_reaction_ms(), Some(20.0));
        assert_eq!(r.fps(), 60.0);
        let s = r.summary();
        assert!(s.contains("clicked 10 target(s)") && s.contains("20 ms avg reaction"), "{s}");
        assert_eq!(mean(&[]), None);
    }
}
