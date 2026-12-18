//! The transparent, click-through layer above the whole screen.

use super::icons;
use crate::config::parse_hex_color;
use crate::shared::{Mark, Shared, Status};
use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2,
};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub struct OverlayState {
    /// Smoothed agent cursor position (screen points).
    cursor: Option<Pos2>,
    started: Instant,
}

impl Default for OverlayState {
    fn default() -> Self {
        Self {
            cursor: None,
            started: Instant::now(),
        }
    }
}

#[derive(Clone)]
struct Style {
    bg: Color32,
    text: Color32,
    accent: Color32,
    font: f32,
}

fn color(hex: &str, fallback: Color32) -> Color32 {
    parse_hex_color(hex)
        .map(|c| Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]))
        .unwrap_or(fallback)
}

fn fade(created: Instant, ttl: Duration) -> f32 {
    let age = created.elapsed().as_secs_f32();
    let left = ttl.as_secs_f32() - age;
    (age / 0.18).min(1.0).min(left / 0.45).clamp(0.0, 1.0)
}

/// Whether anything is visible (so the caller can repaint quickly).
pub fn is_animating(shared: &Shared) -> bool {
    let ui = shared.ui.lock();
    shared.running.load(Ordering::SeqCst)
        || !ui.annotations.is_empty()
        || !ui.captions.is_empty()
        || !ui.ripples.is_empty()
}

pub fn prune(shared: &Shared) {
    let mut ui = shared.ui.lock();
    ui.annotations.retain(|a| a.created.elapsed() < a.ttl);
    ui.captions.retain(|c| c.created.elapsed() < c.ttl);
    ui.ripples.retain(|r| r.created.elapsed() < Duration::from_millis(650));
    while ui.captions.len() > 3 {
        ui.captions.remove(0);
    }
}

/// Paint the overlay. `origin` is the overlay window's top-left in screen
/// points (the OS may keep it below the menu bar).
pub fn paint(p: &Painter, origin: Pos2, screen: Vec2, shared: &Shared, st: &mut OverlayState) {
    let cfg = shared.config.read().overlay.clone();
    let style = Style {
        bg: color(&cfg.background, Color32::from_rgba_unmultiplied(11, 18, 32, 230)),
        text: color(&cfg.text, Color32::WHITE),
        accent: color(&cfg.accent, super::theme::ACCENT),
        font: cfg.font_size.clamp(10.0, 48.0),
    };
    let to_local = |x: f32, y: f32| pos2(x - origin.x, y - origin.y);
    let t = st.started.elapsed().as_secs_f32();
    let status = shared.status();
    let running = shared.running.load(Ordering::SeqCst);
    let full = Rect::from_min_size(pos2(-origin.x, -origin.y), screen);

    // 1. Edge glow while Open Skydive is in control.
    if running && !matches!(status, Status::Paused) {
        let pulse = 0.75 + 0.25 * (t * 2.2).sin();
        let glow = if matches!(status, Status::Review(_)) {
            Color32::from_rgb(0xF5, 0x9E, 0x0B)
        } else {
            style.accent
        };
        for i in 0..14 {
            let k = 1.0 - i as f32 / 14.0;
            let a = (k * k * 110.0 * pulse) as u8;
            p.rect_stroke(
                full.shrink(i as f32 * 2.0),
                CornerRadius::same(12),
                Stroke::new(2.0, glow.gamma_multiply(a as f32 / 255.0)),
                StrokeKind::Inside,
            );
        }
    }

    let ui = shared.ui.lock();

    // 2. Spotlights dim everything else.
    for a in &ui.annotations {
        if let Mark::Spotlight { x, y, w, h } = a.mark {
            let alpha = fade(a.created, a.ttl);
            let hole = Rect::from_min_size(to_local(x, y), vec2(w, h)).expand(6.0);
            let dim = Color32::from_black_alpha((120.0 * alpha) as u8);
            for r in [
                Rect::from_min_max(full.min, pos2(full.max.x, hole.min.y)),
                Rect::from_min_max(pos2(full.min.x, hole.max.y), full.max),
                Rect::from_min_max(pos2(full.min.x, hole.min.y), pos2(hole.min.x, hole.max.y)),
                Rect::from_min_max(pos2(hole.max.x, hole.min.y), pos2(full.max.x, hole.max.y)),
            ] {
                p.rect_filled(r, 0.0, dim);
            }
            p.rect_stroke(
                hole,
                CornerRadius::same(10),
                Stroke::new(3.0, style.accent.gamma_multiply(alpha)),
                StrokeKind::Outside,
            );
        }
    }

    // 3. Annotations, drawn in with a short animation.
    for a in &ui.annotations {
        let alpha = fade(a.created, a.ttl);
        let grow = (a.created.elapsed().as_secs_f32() / 0.35).min(1.0);
        let ease = 1.0 - (1.0 - grow).powi(3);
        let stroke = Stroke::new(4.0, style.accent.gamma_multiply(alpha));
        let soft = style.accent.gamma_multiply(0.14 * alpha);
        
        let label_at: Option<Pos2> = match &a.mark {
            Mark::Circle { x, y, r } => {
                let c = to_local(*x, *y);
                let n = 64;
                let upto = ((n as f32) * ease) as usize;
                let pts: Vec<Pos2> = (0..=upto)
                    .map(|i| {
                        let ang = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * i as f32 / n as f32;
                        c + vec2(ang.cos(), ang.sin()) * (*r + 4.0 * (1.0 - ease))
                    })
                    .collect();
                p.circle_filled(c, *r, soft);
                p.add(Shape::line(pts, stroke));
                Some(c + vec2(*r * 0.75, *r * 0.85))
            }
            Mark::Box { x, y, w, h } => {
                let r = Rect::from_min_size(to_local(*x, *y), vec2(*w, *h)).expand(4.0 + 6.0 * (1.0 - ease));
                p.rect_filled(r, CornerRadius::same(8), soft);
                p.rect_stroke(r, CornerRadius::same(8), stroke, StrokeKind::Outside);
                Some(r.left_bottom() + vec2(0.0, 8.0))
            }
            Mark::Arrow { x1, y1, x2, y2 } => {
                let a0 = to_local(*x1, *y1);
                let b = to_local(*x2, *y2);
                let tip = a0 + (b - a0) * ease;
                arrow(p, a0, tip, stroke);
                Some(a0 + vec2(-6.0, 10.0))
            }
            Mark::Path { points } => {
                let upto = ((points.len() as f32) * ease).ceil() as usize;
                let pts: Vec<Pos2> = points.iter().take(upto.max(1)).map(|(x, y)| to_local(*x, *y)).collect();
                p.add(Shape::line(pts.clone(), stroke));
                pts.last().map(|q| *q + vec2(8.0, 8.0))
            }
            Mark::Spotlight { x, y, h, .. } => {
                Some(to_local(*x, *y + *h) + vec2(0.0, 12.0))
            }
            Mark::Text { x, y } => {
                Some(to_local(*x, *y))
            }
        };
        if let (Some(label), Some(at)) = (&a.label, label_at) {
            bubble(p, at, label, &style, alpha, Align2::LEFT_TOP, 360.0);
        }
    }

    // 4. Click ripples.
    for r in &ui.ripples {
        let k = (r.created.elapsed().as_secs_f32() / 0.6).min(1.0);
        let c = to_local(r.x, r.y);
        p.circle_stroke(
            c,
            6.0 + 30.0 * k,
            Stroke::new(3.0 * (1.0 - k) + 0.5, style.accent.gamma_multiply(1.0 - k)),
        );
        p.circle_filled(c, 5.0 * (1.0 - k), style.accent.gamma_multiply(0.6 * (1.0 - k)));
    }

    // 5. Captions (on-screen replies), top centre.
    let mut y = 46.0 - origin.y.min(40.0);
    let cx = screen.x / 2.0 - origin.x;
    // Only the newest caption, kept short: the full text is in the feed.
    if let Some(c) = ui.captions.last() {
        let alpha = fade(c.created, c.ttl);
        let small = Style { font: (style.font * 0.8).max(12.0), ..style.clone() };
        let text = clip_caption(&c.text, 150);
        let r = bubble(p, pos2(cx, y), &text, &small, alpha, Align2::CENTER_TOP, 520.0);
        y = r.max.y + 10.0;
    }
    let _ = y;
    drop(ui);

    // 6. The agent cursor, following the real one with a little lag.
    let visible = shared.agent_cursor_visible.load(Ordering::SeqCst) && running;
    if visible {
        let (ax, ay) = shared.agent_pos();
        let target = to_local(ax as f32, ay as f32);
        let cur = st.cursor.get_or_insert(target);
        *cur += (target - *cur) * 0.45;
        let pos = *cur;
        let base = pos + vec2(14.0, 16.0);
        let breathe = 0.5 + 0.5 * (t * 3.0).sin();
        for i in 0..6 {
            p.circle_filled(
                base + vec2(6.0, 6.0),
                12.0 + i as f32 * 3.0 + breathe * 2.0,
                style.accent.gamma_multiply(0.05),
            );
        }
        icons::pointer(
            p,
            base,
            20.0,
            super::theme::NAVY,
            Some(Stroke::new(2.0, Color32::WHITE)),
        );
        if let Status::Review(rv) = &status {
            // Countdown ring.
            let n = 48;
            let left = 1.0 - rv.progress();
            let pts: Vec<Pos2> = (0..=((n as f32 * left) as usize))
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * i as f32 / n as f32;
                    base + vec2(6.0, 6.0) + vec2(a.cos(), a.sin()) * 22.0
                })
                .collect();
            p.add(Shape::line(pts, Stroke::new(3.0, Color32::from_rgb(0xF5, 0x9E, 0x0B))));
        }
        let label = match &status {
            Status::Acting(s) => Some(s.clone()),
            Status::Thinking => Some("Thinking…".to_string()),
            Status::Review(r) => Some(format!("Review: {}", r.reason)),
            _ => None,
        };
        if let Some(l) = label {
            let small = Style { font: (style.font * 0.75).max(11.0), ..style };
            bubble(p, base + vec2(26.0, 18.0), &l, &small, 0.95, Align2::LEFT_TOP, 320.0);
        }
    } else {
        st.cursor = None;
    }
}

fn arrow(p: &Painter, from: Pos2, to: Pos2, stroke: Stroke) {
    let v = to - from;
    let len = v.length();
    if len < 2.0 {
        return;
    }
    let dir = v / len;
    let n = vec2(-dir.y, dir.x);
    let head = (len * 0.25).clamp(12.0, 26.0);
    p.line_segment([from, to - dir * head * 0.6], stroke);
    let fill = stroke.color;
    p.add(Shape::convex_polygon(
        vec![to, to - dir * head + n * head * 0.55, to - dir * head - n * head * 0.55],
        fill,
        Stroke::NONE,
    ));
}

/// A rounded label in the overlay colours. Returns its rect.
/// First `max` characters, cut at a word, with an ellipsis.
fn clip_caption(text: &str, max: usize) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= max {
        return one_line;
    }
    let cut: String = one_line.chars().take(max).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(a, _)| a).trim_end_matches([',', '.', ';', ':']);
    format!("{cut}…")
}

fn bubble(p: &Painter, at: Pos2, text: &str, style: &Style, alpha: f32, align: Align2, wrap: f32) -> Rect {
    let galley = p.layout(
        text.to_string(),
        super::theme::body(style.font),
        style.text.gamma_multiply(alpha),
        wrap,
    );
    let pad = vec2(style.font * 0.8, style.font * 0.55);
    let size = galley.size() + pad * 2.0;
    let rect = align.anchor_size(at, size);
    p.rect_filled(
        rect.translate(vec2(0.0, 3.0)),
        CornerRadius::same((style.font * 0.8) as u8),
        Color32::from_black_alpha((40.0 * alpha) as u8),
    );
    p.rect_filled(rect, CornerRadius::same((style.font * 0.8) as u8), style.bg.gamma_multiply(alpha));
    p.galley(rect.min + pad, galley, style.text);
    rect
}
