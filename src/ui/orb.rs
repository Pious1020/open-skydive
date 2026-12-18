//! The compact presence: a soft, breathing orb with a small status pill
//! under it. A little card appears above the orb for reviews, the paused
//! banner, notices and the orb's menu (right-click). Clicking the orb opens
//! the full bar for typing; the window only ever covers what is drawn.

use super::theme::{body, Palette};
use super::{icons, notice, pill, pretty_hotkey, App};
use crate::agent::AgentCmd;
use crate::shared::Status;
use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Layout, Margin, Mesh, Painter,
    Pos2, Rect, Response, RichText, Sense, Shadow, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
    ViewportCommand,
};
use std::f32::consts::TAU;
use std::sync::atomic::Ordering;

/// Transparent room around the compact content, for the glow and shadows.
pub(super) const MARGIN: f32 = 12.0;
/// The square the orb is drawn in.
const ORB: f32 = 68.0;
/// Radius of the orb's body (the glow reaches further).
const ORB_R: f32 = 21.0;
const PILL_H: f32 = 24.0;
/// The round button inside the pill.
const BTN: f32 = 18.0;
const CARD_W: f32 = 272.0;
const CAPTION_W: f32 = 232.0;
const CAPTION_H: f32 = 24.0;
/// The pill tucks a little under the orb's glow.
const OVERLAP: f32 = 6.0;

/// The compact window's size before its first frame.
pub(super) fn initial_size() -> Vec2 {
    vec2(ORB.max(96.0), ORB + PILL_H - OVERLAP) + Vec2::splat(2.0 * MARGIN)
}

/// What the orb is expressing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Mood {
    Idle,
    Listening,
    Speaking,
    Thinking,
    Acting,
    Review,
    Paused,
}

impl Mood {
    pub(super) fn of(status: &Status, listening: bool, speaking: bool) -> Self {
        match status {
            Status::Thinking => Mood::Thinking,
            Status::Acting(_) => Mood::Acting,
            Status::Review(_) => Mood::Review,
            Status::Paused => Mood::Paused,
            _ if speaking => Mood::Speaking,
            Status::Listening => Mood::Listening,
            _ if listening => Mood::Listening,
            _ => Mood::Idle,
        }
    }

    /// Three lobe colours and the light core.
    fn colors(self) -> [Color32; 4] {
        let rgb = Color32::from_rgb;
        match self {
            Mood::Acting => [rgb(0x2F, 0x6B, 0xFF), rgb(0x63, 0x5B, 0xFF), rgb(0x22, 0xB8, 0xF5), rgb(0xC4, 0xDA, 0xFF)],
            Mood::Review => [rgb(0xF5, 0x9E, 0x0B), rgb(0xF9, 0x73, 0x16), rgb(0xFB, 0xBF, 0x24), rgb(0xFF, 0xF1, 0xC2)],
            Mood::Paused => [rgb(0x8E, 0x9B, 0xB8), rgb(0xA3, 0xA8, 0xD8), rgb(0x9C, 0xB8, 0xD0), rgb(0xE4, 0xE8, 0xF2)],
            _ => [rgb(0x6E, 0x95, 0xFF), rgb(0xA4, 0x96, 0xFF), rgb(0x86, 0xCC, 0xFF), rgb(0xE6, 0xEC, 0xFF)],
        }
    }
}

/// A soft radial blob: opaque-ish centre fading to nothing at `r`, with an
/// optional slow wobble of the outline so it reads as something alive.
fn blob(p: &Painter, c: Pos2, r: f32, color: Color32, alpha: f32, wobble: f32, phase: f32) {
    const N: u32 = 40;
    // (radius fraction, opacity) from the centre out: roughly Gaussian.
    const RINGS: [(f32, f32); 4] = [(0.42, 0.86), (0.68, 0.55), (0.86, 0.2), (1.0, 0.0)];
    let mut m = Mesh::default();
    m.colored_vertex(c, color.gamma_multiply(alpha));
    for (f, a) in RINGS {
        let col = color.gamma_multiply(alpha * a);
        for i in 0..N {
            let ang = i as f32 / N as f32 * TAU;
            let w = 1.0 + wobble * (0.6 * (3.0 * ang + phase).sin() + 0.4 * (2.0 * ang - 1.3 * phase).sin());
            m.colored_vertex(c + vec2(ang.cos(), ang.sin()) * (r * f * w), col);
        }
    }
    for i in 0..N {
        m.add_triangle(0, 1 + i, 1 + (i + 1) % N);
    }
    for ring in 0..RINGS.len() as u32 - 1 {
        let (a, b) = (1 + ring * N, 1 + (ring + 1) * N);
        for i in 0..N {
            let j = (i + 1) % N;
            m.add_triangle(a + i, b + i, b + j);
            m.add_triangle(a + i, b + j, a + j);
        }
    }
    p.add(Shape::mesh(m));
}

/// Paint the orb centred on `c`. `r` is the body radius; the glow reaches
/// about 1.7 r. `level` (0..1) is the smoothed microphone level and
/// `hover` (0..1) a hover highlight.
pub(super) fn paint_orb(p: &Painter, c: Pos2, r: f32, t: f32, mood: Mood, level: f32, hover: f32) {
    let [a, b, d, core] = mood.colors();
    let breath = (t * 1.5).sin();
    let (speed, swell) = match mood {
        Mood::Idle => (0.5, 0.035 * breath),
        Mood::Listening => (0.9, 0.03 * breath + 0.24 * level),
        Mood::Speaking => (1.1, 0.08 * (t * 6.0).sin().abs()),
        Mood::Thinking => (2.2, 0.04 * (t * 3.0).sin()),
        Mood::Acting => (1.6, 0.05 * (t * 4.0).sin()),
        Mood::Review => (1.0, 0.05 * (t * 5.0).sin()),
        Mood::Paused => (0.25, 0.0),
    };
    let s = r * (1.0 + swell + 0.06 * hover);
    let ph = t * speed;
    // Halo.
    let halo = match mood {
        Mood::Idle | Mood::Paused => 0.26 + 0.06 * breath,
        Mood::Listening => 0.3 + 0.35 * level,
        _ => 0.38,
    };
    blob(p, c, s * 1.75, a, halo + 0.1 * hover, 0.0, 0.0);
    // Three lobes drifting around each other.
    for (i, col) in [a, b, d].into_iter().enumerate() {
        let k = i as f32 * TAU / 3.0;
        let off = vec2((ph + k).cos(), (ph * 1.3 + k).sin()) * (s * 0.24);
        blob(p, c + off, s * 1.15, col, 0.8, 0.08, ph * 1.7 + k);
    }
    // Light core, a little up-left as if lit from above.
    blob(p, c + vec2(-0.14, -0.2) * s, s * 0.78, core, 0.8, 0.05, -ph);
    if mood == Mood::Thinking {
        // A sheen circling the rim.
        let ang = t * 3.4;
        blob(p, c + vec2(ang.cos(), ang.sin()) * (s * 0.55), s * 0.55, Color32::WHITE, 0.75, 0.0, 0.0);
    }
    // The pointer glyph.
    let g = r * 0.72;
    let ink = if mood == Mood::Review {
        Color32::from_rgb(0x4A, 0x2A, 0x05)
    } else {
        Color32::from_rgb(0x14, 0x1E, 0x46)
    };
    icons::pointer(p, c - vec2(g * 0.4, g * 0.42), g, ink.gamma_multiply(0.92), None);
}

/// The pill's round button.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Button {
    /// Stop the task (and any speech).
    Stop,
    /// Turn the microphone off.
    MicOff,
    /// Start listening.
    Mic,
}

/// The pill's words and button for the current state. In a live call the
/// button hangs up.
fn pill_state(status: &Status, listening: bool, speaking: bool, running: bool, chatting: bool, live: bool) -> (String, Button) {
    if live {
        let label = match status {
            Status::Review(r) => format!("Review · {:.0}s", r.remaining().as_secs_f32().ceil()),
            Status::Paused => "Paused".into(),
            Status::Thinking => "Connecting".into(),
            Status::Acting(s) => match first_word(s) {
                Some(w) => format!("Live · {w}"),
                None => "Live · Working".into(),
            },
            _ if speaking => "Live · Speaking".into(),
            _ => "Live · Listening".into(),
        };
        return (label, Button::Stop);
    }
    match status {
        Status::Review(r) => (format!("Review · {:.0}s", r.remaining().as_secs_f32().ceil()), Button::Stop),
        Status::Paused => ("Paused".into(), Button::Stop),
        Status::Thinking => ("Thinking".into(), Button::Stop),
        Status::Acting(s) => match first_word(s) {
            Some(w) => (format!("Working · {w}"), Button::Stop),
            None => ("Working".into(), Button::Stop),
        },
        _ if running => ("Working".into(), Button::Stop),
        _ if chatting => ("Replying".into(), Button::Stop),
        _ if speaking => ("Speaking".into(), Button::Stop),
        _ if listening || *status == Status::Listening => ("Listening".into(), Button::MicOff),
        _ => ("Ready".into(), Button::Mic),
    }
}

/// "Clicking “Export”" → "Clicking".
fn first_word(s: &str) -> Option<String> {
    let w: String = s
        .split_whitespace()
        .next()?
        .trim_matches(|c: char| !c.is_alphanumeric())
        .chars()
        .take(14)
        .collect();
    (!w.is_empty()).then_some(w)
}

/// The end of `text` that fits in `max_w`, with a leading ellipsis when cut.
fn tail_fit(p: &Painter, text: &str, size: f32, max_w: f32) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut start = chars.len().saturating_sub(90);
    loop {
        let s: String = if start > 0 {
            std::iter::once('…').chain(chars[start..].iter().copied()).collect()
        } else {
            chars.iter().collect()
        };
        if start + 1 >= chars.len() || p.layout_no_wrap(s.clone(), body(size), Color32::WHITE).size().x <= max_w {
            return s;
        }
        // Cut whole words when there is a word break ahead.
        start = match chars[start + 1..].iter().position(|c| c.is_whitespace()) {
            Some(i) if start + 1 + i + 4 < chars.len() => start + 2 + i,
            _ => start + 1,
        };
    }
}

fn small_shadow(pal: &Palette) -> Shadow {
    Shadow {
        offset: [0, 2],
        blur: 10,
        spread: 0,
        color: Color32::from_black_alpha(if pal.dark { 110 } else { 34 }),
    }
}

impl App {
    /// The compact window: orb, pill, an optional live caption and an
    /// optional card, stacked up from the bottom centre of the window.
    /// Returns the content size (without the margin).
    pub(super) fn compact_ui(&mut self, ui: &mut Ui, pal: &Palette) -> Vec2 {
        let ctx = ui.ctx().clone();
        let t = self.time();
        let status = self.shared.status();
        let listening = self.voice.is_listening() || self.fake_listen;
        let live = self.voice.in_call();
        let speaking = crate::speech::is_speaking() || (live && crate::speech::live_audible());
        let running = self.shared.running.load(Ordering::SeqCst);
        let chatting = self.shared.chatting.load(Ordering::SeqCst);
        let mood = Mood::of(&status, listening, speaking);

        // Microphone level, rising fast and falling slowly.
        let (raw, words, notices) = {
            let u = self.shared.ui.lock();
            let raw = if self.fake_listen {
                0.035 * (0.5 + 0.5 * (t * 7.0).sin()) * (0.6 + 0.4 * (t * 2.3).sin())
            } else {
                u.mic_levels.back().copied().unwrap_or(0.0)
            };
            let words = if self.fake_listen && t > 1.0 {
                "Open the photo editor and add a layer mask to the top layer".to_string()
            } else if listening {
                format!("{} {}", u.live_transcript, u.live_partial).trim().to_string()
            } else {
                String::new()
            };
            (raw, words, u.notices.clone())
        };
        let target = if listening { (raw * 16.0).clamp(0.0, 1.0) } else { 0.0 };
        self.level += (target - self.level) * if target > self.level { 0.5 } else { 0.12 };

        // Live words fade in above the orb while the user talks.
        if !words.is_empty() {
            self.caption = words.clone();
        }
        let cap_a = ctx.animate_bool_with_time(Id::unique("orb-caption"), !words.is_empty(), 0.25);
        let show_caption = cap_a > 0.01 && !self.caption.is_empty();

        let card = self.menu_open || !notices.is_empty() || matches!(status, Status::Review(_) | Status::Paused);
        let card_a = ctx.animate_bool_with_time(Id::unique("orb-card"), card, 0.16);

        let (label, button) = pill_state(&status, listening, speaking, running, chatting, live);
        let galley = ui.painter().layout_no_wrap(label, body(12.0), pal.text);
        let pill_w = (11.0 + galley.size().x + 7.0 + BTN + 3.0).ceil();

        let card_h = if card { self.compact_card_h } else { 0.0 };
        let mut width = ORB.max(pill_w);
        let mut height = ORB + PILL_H - OVERLAP;
        if show_caption {
            width = width.max(CAPTION_W);
            height += CAPTION_H + 2.0;
        }
        if card {
            width = width.max(CARD_W);
            height += card_h + 8.0;
        }

        // Lay out from the bottom centre of the window as it is now.
        let vr = ui.max_rect();
        let base = pos2(vr.center().x.round(), vr.max.y - MARGIN);
        let pill_rect = Rect::from_min_size(pos2(base.x - pill_w / 2.0, base.y - PILL_H), vec2(pill_w, PILL_H));
        let orb_rect = Rect::from_center_size(
            pos2(base.x, pill_rect.top() + OVERLAP - ORB / 2.0),
            Vec2::splat(ORB),
        );
        let btn_rect = Rect::from_center_size(pos2(pill_rect.right() - 3.0 - BTN / 2.0, pill_rect.center().y), Vec2::splat(BTN));
        let mut top = orb_rect.top();

        // Interaction: the orb and the pill (but not its button) open the
        // bar, drag the window and offer the menu on right-click.
        let body_rect = Rect::from_min_max(pill_rect.min, pos2(btn_rect.left() - 2.0, pill_rect.max.y));
        let resp = ui
            .interact(orb_rect.shrink(6.0), Id::unique("orb"), Sense::click_and_drag())
            .union(ui.interact(body_rect, Id::unique("orb-pill"), Sense::click_and_drag()));
        let btn = ui.interact(btn_rect, Id::unique("orb-button"), Sense::click());
        self.orb_input(&ctx, &resp);
        let hover = ctx.animate_bool_with_time(Id::unique("orb-hover"), resp.hovered(), 0.15);

        // Paint: orb, then the pill over its glow.
        let p = ui.painter();
        paint_orb(p, orb_rect.center(), ORB_R, t, mood, self.level, hover);
        p.add(small_shadow(pal).as_shape(pill_rect, CornerRadius::same((PILL_H / 2.0) as u8)));
        p.rect_filled(pill_rect, PILL_H / 2.0, pal.surface);
        p.rect_stroke(pill_rect, PILL_H / 2.0, Stroke::new(1.0, pal.surface_stroke), StrokeKind::Inside);
        let text_pos = pos2(pill_rect.left() + 11.0, pill_rect.center().y - galley.size().y / 2.0);
        p.galley(text_pos, galley, pal.text);
        let fill = if btn.hovered() { pal.hover.gamma_multiply(2.2) } else { pal.raised };
        p.circle_filled(btn_rect.center(), BTN / 2.0, fill);
        p.circle_stroke(btn_rect.center(), BTN / 2.0, Stroke::new(1.0, pal.surface_stroke));
        match button {
            Button::Stop => icons::stop_square(p, btn_rect.center(), 19.0, pal.text),
            Button::MicOff => icons::close(p, btn_rect.center(), 15.0, pal.text),
            Button::Mic => icons::mic(p, btn_rect.center(), 13.0, pal.text),
        }
        let btn = if live { btn.on_hover_text("End the live call") } else { btn };
        if btn.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            self.pill_button(button, running || chatting);
        }

        if show_caption {
            let text = tail_fit(p, &self.caption, 12.5, CAPTION_W - 22.0);
            let g = p.layout_no_wrap(text, body(12.5), pal.text.gamma_multiply(cap_a));
            let w = (g.size().x + 22.0).min(CAPTION_W);
            let r = Rect::from_min_size(pos2(base.x - w / 2.0, top - 2.0 - CAPTION_H), vec2(w, CAPTION_H));
            p.add(small_shadow(pal).as_shape(r, CornerRadius::same(12)));
            p.rect_filled(r, 12.0, pal.surface.gamma_multiply(0.94 * cap_a));
            p.galley(pos2(r.left() + 11.0, r.center().y - g.size().y / 2.0), g, pal.text);
            top = r.top();
        } else if words.is_empty() {
            self.caption.clear();
        }

        if card {
            let x = base.x - CARD_W / 2.0;
            let room = Rect::from_min_size(pos2(x, top - 8.0 - card_h), vec2(CARD_W, 4000.0));
            let mut child = ui.new_child(UiBuilder::new().max_rect(room).layout(Layout::top_down(Align::Min)));
            // Measured one frame late: stay invisible until then.
            child.set_opacity(if self.compact_card_h > 0.0 { card_a } else { 0.0 });
            self.compact_card(&mut child, pal, &status, &notices);
            let h = child.min_rect().height().ceil();
            if (h - self.compact_card_h).abs() > 0.5 {
                self.compact_card_h = h;
                ctx.request_repaint();
            }
        }

        vec2(width.ceil(), height.ceil())
    }

    /// Clicks, drags and right-clicks on the orb and the pill.
    fn orb_input(&mut self, ctx: &egui::Context, resp: &Response) {
        if resp.drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if resp.secondary_clicked() {
            self.menu_open = !self.menu_open;
            self.had_focus = false;
        } else if resp.clicked() {
            self.open_bar();
        }
        if resp.hovered() {
            ctx.set_cursor_icon(CursorIcon::PointingHand);
        }
    }

    fn pill_button(&mut self, button: Button, busy: bool) {
        match button {
            Button::Stop if self.voice.in_call() => {
                // Hang up: the call, its voice and the microphone stop.
                log::info!("live: hung up from the pill");
                self.voice.stop();
                crate::speech::stop();
            }
            Button::Stop => {
                if busy {
                    self.stop();
                }
                crate::speech::stop();
            }
            Button::MicOff => {
                if self.fake_listen {
                    self.fake_listen = false;
                } else {
                    self.voice.toggle();
                }
            }
            Button::Mic => {
                self.shared.voice_to_chat.store(false, Ordering::SeqCst);
                self.voice.toggle();
                if self.voice.is_listening() {
                    self.warm_feed();
                }
            }
        }
    }

    /// The small card above the orb: notices, the review countdown, the
    /// paused banner and the orb's menu.
    fn compact_card(&mut self, ui: &mut Ui, pal: &Palette, status: &Status, notices: &[String]) {
        Frame::NONE
            .fill(pal.surface)
            .stroke(Stroke::new(1.0, pal.surface_stroke))
            .corner_radius(CornerRadius::same(16))
            .shadow(small_shadow(pal))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(CARD_W - 20.0);
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                for n in notices {
                    if notice(ui, pal, n) {
                        self.shared.ui.lock().notices.retain(|x| x != n);
                    }
                }
                match status {
                    Status::Review(r) => self.compact_review(ui, pal, r),
                    Status::Paused => self.compact_paused(ui, pal),
                    _ => {}
                }
                if self.menu_open {
                    self.compact_menu(ui, pal);
                }
            });
    }

    fn compact_review(&mut self, ui: &mut Ui, pal: &Palette, r: &crate::shared::Review) {
        ui.label(RichText::new("Review before Open Skydive continues").strong().size(13.0));
        ui.add(egui::Label::new(RichText::new(&r.reason).size(12.5).color(pal.text)).wrap());
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
        ui.painter().rect_filled(bar, 2.0, pal.warn.gamma_multiply(0.25));
        let mut left = bar;
        left.set_width(bar.width() * (1.0 - r.progress()));
        ui.painter().rect_filled(left, 2.0, pal.warn);
        ui.horizontal(|ui| {
            let secs = r.remaining().as_secs_f32().ceil();
            ui.label(RichText::new(format!("Continuing in {secs:.0}s")).size(12.0).color(pal.muted));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if pill(ui, pal, "Continue", true).clicked() {
                    self.send(AgentCmd::ApproveReview);
                }
                if pill(ui, pal, "Cancel", false).clicked() {
                    self.send(AgentCmd::CancelReview);
                }
            });
        });
    }

    fn compact_paused(&mut self, ui: &mut Ui, pal: &Palette) {
        let info = super::PauseInfo::read(&self.shared);
        ui.horizontal(|ui| {
            super::pause_badge(ui, pal);
            ui.label(RichText::new("Paused").strong().size(13.5));
        });
        let hint = if info.by_voice {
            "You asked to wait. Say \u{201c}continue\u{201d} or press Resume."
        } else {
            "You moved the mouse. Resume to carry on, or click the orb to change the task."
        };
        ui.add(egui::Label::new(RichText::new(hint).size(12.5).color(pal.muted)).wrap());
        if let Some(task) = &info.task {
            Frame::NONE
                .fill(pal.raised)
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(9, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(egui::Label::new(RichText::new(task).size(12.5).color(pal.text)).truncate())
                        .on_hover_text(task);
                });
        }
        // In a row: a bare right-to-left layout fills all the height it is
        // given, and the card is measured in a 4000 pt tall space, so the
        // window grew to the height of the screen.
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if pill(ui, pal, "Resume", true).clicked() {
                    self.send(AgentCmd::Resume);
                }
                if pill(ui, pal, "Stop", false).clicked() {
                    self.stop();
                }
            });
        });
    }

    fn compact_menu(&mut self, ui: &mut Ui, pal: &Palette) {
        let hotkey = pretty_hotkey(&self.shared.config.read().behavior.hotkey);
        if menu_row(ui, pal, "Type a message", &hotkey) {
            self.open_bar();
        }
        if menu_row(ui, pal, "Open chat", "") {
            self.menu_open = false;
            self.open_chat();
        }
        if menu_row(ui, pal, "Settings", "") {
            self.open_bar();
            self.settings_open = true;
        }
        let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(line, 0.0, pal.surface_stroke);
        if menu_row(ui, pal, "Quit Open Skydive", "") {
            ui.ctx().send_viewport_cmd_to(egui::ViewportId::ROOT, ViewportCommand::Close);
        }
    }
}

/// One row of the orb's menu. Returns true when clicked.
fn menu_row(ui: &mut Ui, pal: &Palette, label: &str, hint: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, 8.0, pal.hover);
    }
    p.text(pos2(rect.left() + 8.0, rect.center().y), Align2::LEFT_CENTER, label, body(13.0), pal.text);
    if !hint.is_empty() {
        p.text(pos2(rect.right() - 8.0, rect.center().y), Align2::RIGHT_CENTER, hint, body(12.0), pal.faint);
    }
    resp.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::Review;
    use std::time::{Duration, Instant};

    #[test]
    fn pill_words_follow_the_state() {
        let (l, b) = pill_state(&Status::Idle, false, false, false, false, false);
        assert_eq!((l.as_str(), b), ("Ready", Button::Mic));
        let (l, b) = pill_state(&Status::Idle, true, false, false, false, false);
        assert_eq!((l.as_str(), b), ("Listening", Button::MicOff));
        let (l, b) = pill_state(&Status::Acting("Clicking \u{201c}Export\u{201d}".into()), true, false, true, false, false);
        assert_eq!((l.as_str(), b), ("Working · Clicking", Button::Stop));
        let (l, _) = pill_state(&Status::Idle, false, true, false, false, false);
        assert_eq!(l, "Speaking");
        let review = Status::Review(Review {
            description: "Clicking".into(),
            reason: "Send".into(),
            started: Instant::now(),
            duration: Duration::from_secs(3),
        });
        assert_eq!(pill_state(&review, false, false, true, false, false).0, "Review · 3s");
        assert_eq!(Mood::of(&Status::Thinking, true, true), Mood::Thinking);
        assert_eq!(Mood::of(&Status::Idle, true, false), Mood::Listening);
    }

    #[test]
    fn live_call_pill_hangs_up() {
        // In a call the button is always the hang-up, even while listening.
        let (l, b) = pill_state(&Status::Listening, true, false, true, false, true);
        assert_eq!((l.as_str(), b), ("Live · Listening", Button::Stop));
        let (l, _) = pill_state(&Status::Listening, true, true, true, false, true);
        assert_eq!(l, "Live · Speaking");
        let (l, _) = pill_state(&Status::Acting("Clicking \u{201c}Send\u{201d}".into()), true, false, true, false, true);
        assert_eq!(l, "Live · Clicking");
        let (l, b) = pill_state(&Status::Thinking, true, false, false, false, true);
        assert_eq!((l.as_str(), b), ("Connecting", Button::Stop));
    }

    #[test]
    fn first_words() {
        assert_eq!(first_word("Pressing cmd+shift+e").as_deref(), Some("Pressing"));
        assert_eq!(first_word("  "), None);
    }
}
