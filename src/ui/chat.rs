//! The chat window: a full conversation view next to the bar, in the style
//! of a desktop chat app. A sidebar lists past conversations (the text
//! transcripts), the middle shows the conversation with formatted replies and
//! the agent's steps, and the composer at the bottom sends either a chat
//! message (text only, no screen) or, with "Use computer" on, a task for the
//! agent. It shows the same conversation as the bar.

use super::settings::SettingsPage;
use super::theme::{body, Palette};
use super::{feed_item, fmt_elapsed, group_feed, icons, is_steps, markdown, notice, pill, round_button, steps, FOLD_STEPS};
use crate::agent::AgentCmd;
use crate::capture::LiveFeed;
use crate::shared::{FeedItem, FeedKind, Shared, Status};
use crate::transcript::{self, SessionInfo};
use crossbeam_channel::Sender;
use egui::{
    vec2, Align, Color32, CornerRadius, Frame, Id, Key, KeyboardShortcut, Layout, Margin, Modifiers,
    RichText, Sense, Stroke, Ui, ViewportBuilder, ViewportId,
};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

pub const VIEWPORT: &str = "open-skydive-chat";
const COLUMN: f32 = 760.0;
const SIDEBAR_W: f32 = 264.0;
const INPUT_ID: &str = "osk-chat-input";

const SUGGESTIONS: &[(&str, bool)] = &[
    ("Explain how DNS works, simply", false),
    ("Write a polite reminder email to a client", false),
    ("What am I looking at on my screen?", true),
    ("Open Safari and find the weather in Lisbon", true),
];

enum Models {
    NotLoaded,
    Loading,
    Loaded(Vec<String>),
    Failed(String),
}

pub struct ChatWindow {
    shared: Arc<Shared>,
    agent: Sender<AgentCmd>,
    feed: Arc<LiveFeed>,
    pub open: bool,
    input: String,
    use_computer: bool,
    sidebar: bool,
    search: String,
    model_filter: String,
    sessions: Vec<SessionInfo>,
    sessions_at: Option<Instant>,
    models: Arc<parking_lot::Mutex<Models>>,
    focus: bool,
    started: Instant,
    task_started: Option<Instant>,
    /// The Settings page, while open (replaces the conversation).
    settings: Option<SettingsPage>,
}

/// The chat window's title (also how AppKit finds it).
pub const TITLE: &str = "Open Skydive";

pub fn viewport_id() -> ViewportId {
    ViewportId::from_hash_of(VIEWPORT)
}

impl ChatWindow {
    pub fn new(shared: Arc<Shared>, agent: Sender<AgentCmd>, feed: Arc<LiveFeed>, open: bool) -> Self {
        let settings = (std::env::var("OPEN_SKYDIVE_SNAPSHOT_VIEW").as_deref() == Ok("chat-settings"))
            .then(|| SettingsPage::new(&shared));
        let mut w = Self::build(shared, agent, feed, open);
        w.settings = settings;
        w
    }

    fn build(shared: Arc<Shared>, agent: Sender<AgentCmd>, feed: Arc<LiveFeed>, open: bool) -> Self {
        Self {
            shared,
            agent,
            feed,
            open,
            input: String::new(),
            use_computer: false,
            sidebar: true,
            search: String::new(),
            model_filter: String::new(),
            sessions: Vec::new(),
            sessions_at: None,
            models: Arc::new(parking_lot::Mutex::new(Models::NotLoaded)),
            focus: true,
            started: Instant::now(),
            task_started: None,
            settings: None,
        }
    }

    pub fn builder(screen: egui::Vec2) -> ViewportBuilder {
        // Sit between the menu bar and the floating bar, never under it.
        let top = 38.0;
        let bar_top = screen.y - super::BOTTOM_GAP - super::MARGIN - super::BAR_H - 12.0;
        let size = vec2(1080.0_f32.min(screen.x - 80.0), 740.0_f32.min(bar_top - top).max(440.0));
        let y = (bar_top - size.y).max(top);
        ViewportBuilder::default()
            .with_title(TITLE)
            .with_app_id("open-skydive")
            .with_inner_size(size)
            .with_min_inner_size(vec2(620.0, 440.0))
            .with_position(egui::pos2((screen.x - size.x) / 2.0, y))
            .with_icon(Arc::new(icons::app_icon(256)))
    }

    pub fn focus_input(&mut self) {
        self.focus = true;
    }

    fn busy(&self) -> bool {
        self.shared.running.load(Ordering::SeqCst) || self.shared.chatting.load(Ordering::SeqCst)
    }

    fn send(&self, cmd: AgentCmd) {
        let _ = self.agent.send(cmd);
    }

    fn submit(&mut self, text: Option<String>) {
        let text = text.unwrap_or_else(|| self.input.trim().to_string());
        if text.is_empty() {
            return;
        }
        if text == self.input.trim() {
            self.input.clear();
        }
        // "stop", "wait", "go ahead"… act instantly while working.
        if crate::intent::handle(&self.shared, &self.agent, &text) {
            self.focus = true;
            return;
        }
        let running = self.shared.running.load(Ordering::SeqCst);
        if self.use_computer
            || running
            || crate::intent::wants_computer(&text)
            || self.shared.task_ended_within(60.0)
        {
            self.feed.warm(Duration::from_secs(15));
            self.send(AgentCmd::Message(text));
        } else {
            self.send(AgentCmd::Chat(text));
        }
        self.focus = true;
    }

    fn stop(&self) {
        self.shared.request_stop();
        self.send(AgentCmd::Stop);
    }

    fn new_chat(&mut self) {
        if self.busy() {
            self.stop();
        }
        self.send(AgentCmd::NewSession);
        self.input.clear();
        self.focus = true;
        self.sessions_at = None;
    }

    fn refresh_sessions(&mut self) {
        if self.sessions_at.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
            self.sessions = transcript::list();
            self.sessions_at = Some(Instant::now());
        }
    }

    fn load_models(&self) {
        let mut m = self.models.lock();
        if !matches!(*m, Models::NotLoaded) {
            return;
        }
        *m = Models::Loading;
        drop(m);
        let cfg = self.shared.config.read().active_model().clone();
        let slot = self.models.clone();
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let r = crate::llm::list_models(&cfg);
            *slot.lock() = match r {
                Ok(list) => Models::Loaded(list),
                Err(e) => Models::Failed(format!("{e:#}")),
            };
            shared.repaint();
        });
    }

    /// Draw the whole window.
    pub fn ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) {
            self.open = false;
        }
        let rect = if self.open { ctx.input(|i| i.viewport().outer_rect) } else { None };
        self.shared.ui.lock().chat_rect = rect;
        let pal = Palette::for_mode(ui.visuals().dark_mode);
        let running = self.shared.running.load(Ordering::SeqCst);
        match (running, self.task_started) {
            (true, None) => self.task_started = Some(Instant::now()),
            (false, Some(_)) => self.task_started = None,
            _ => {}
        }
        if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::N))) {
            self.new_chat();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::S))) {
            self.sidebar = !self.sidebar;
        }
        if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Comma))) {
            self.toggle_settings();
        }
        self.refresh_sessions();
        self.load_models();

        if self.sidebar {
            egui::Panel::left("osk-chat-sidebar")
                .resizable(false)
                .exact_size(SIDEBAR_W)
                .frame(Frame::NONE.fill(pal.raised).inner_margin(Margin::symmetric(10, 10)))
                .show(ui, |ui| self.sidebar_ui(ui, &pal));
        }
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.surface))
            .show(ui, |ui| self.main_ui(ui, &pal));

        let busy = self.busy() || self.shared.status().is_active();
        ctx.request_repaint_after(if busy { Duration::from_millis(33) } else { Duration::from_millis(500) });
    }

    // ------------------------------------------------------------------
    // Sidebar
    // ------------------------------------------------------------------

    fn sidebar_ui(&mut self, ui: &mut Ui, pal: &Palette) {
        ui.horizontal(|ui| {
            let r = round_button(ui, 32.0, Color32::TRANSPARENT, pal.hover, |p, c| {
                icons::sidebar(p, c, 20.0, pal.muted)
            })
            .on_hover_text("Close sidebar  ⌘⇧S");
            if r.clicked() {
                self.sidebar = false;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let r = round_button(ui, 32.0, Color32::TRANSPARENT, pal.hover, |p, c| {
                    icons::compose(p, c, 20.0, pal.muted)
                })
                .on_hover_text("New chat  ⌘N");
                if r.clicked() {
                    self.new_chat();
                }
            });
        });
        ui.add_space(4.0);

        // Brand row doubles as "new chat".
        let r = ui
            .horizontal(|ui| {
                ui.add_space(4.0);
                let (g, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                icons::orb(ui.painter(), g.center(), 10.0, 0.2, super::theme::SKY, pal.navy);
                ui.label(RichText::new("Open Skydive").size(14.5).color(pal.text));
            })
            .response
            .interact(Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if r.clicked() {
            self.new_chat();
        }
        ui.add_space(6.0);

        Frame::NONE
            .fill(pal.surface)
            .stroke(Stroke::new(1.0, pal.surface_stroke))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(8, 2))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text(RichText::new("Search chats").color(pal.faint))
                        .frame(Frame::NONE)
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(2, 6)),
                );
            });
        ui.add_space(6.0);

        let current = self.shared.ui.lock().session_path.clone();
        let busy = self.busy();
        let q = self.search.trim().to_lowercase();
        let now = SystemTime::now();
        let mut open: Option<std::path::PathBuf> = None;
        let mut delete: Option<std::path::PathBuf> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(ui.available_height() - 44.0).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            let mut last_group = "";
            let mut any = false;
            for s in self.sessions.iter().filter(|s| q.is_empty() || s.title.to_lowercase().contains(&q)) {
                any = true;
                let group = age_group(now, s.modified);
                if group != last_group {
                    ui.add_space(if last_group.is_empty() { 2.0 } else { 10.0 });
                    ui.label(RichText::new(group).size(11.5).color(pal.faint));
                    ui.add_space(2.0);
                    last_group = group;
                }
                let selected = current.as_deref() == Some(s.path.as_path());
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
                let fill = if selected {
                    pal.hover.gamma_multiply(1.8)
                } else if resp.hovered() {
                    pal.hover
                } else {
                    Color32::TRANSPARENT
                };
                ui.painter().rect_filled(rect, 8.0, fill);
                let mut job = egui::text::LayoutJob::simple_singleline(s.title.clone(), body(13.5), pal.text);
                job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 16.0);
                let galley = ui.painter().layout_job(job);
                let pos = egui::pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0);
                ui.painter().galley(pos, galley, pal.text);
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.clicked() && !selected {
                    if busy {
                        self.shared.notice("Stop the current reply or task before opening another chat.");
                    } else {
                        open = Some(s.path.clone());
                    }
                }
                resp.context_menu(|ui| {
                    if ui.button("Delete chat").clicked() {
                        delete = Some(s.path.clone());
                        ui.close();
                    }
                });
            }
            if !any {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(if q.is_empty() { "Your chats will show up here." } else { "No chats match." })
                        .size(12.5)
                        .color(pal.faint),
                );
            }
        });
        if let Some(p) = open {
            self.send(AgentCmd::OpenSession(p));
            self.focus = true;
        }
        if let Some(p) = delete {
            if current.as_deref() == Some(p.as_path()) {
                self.new_chat();
            }
            let _ = std::fs::remove_file(&p);
            self.sessions_at = None;
        }

        // Footer: the model in use.
        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            let m = self.shared.config.read().active_model().clone();
            ui.horizontal(|ui| {
                ui.add_space(2.0);
                let r = round_button(ui, 30.0, Color32::TRANSPARENT, pal.hover, |p, c| {
                    icons::gear(p, c, 19.0, pal.muted, pal.raised)
                })
                .on_hover_text("Settings  ⌘,");
                if r.clicked() {
                    self.toggle_settings();
                }
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{} · {}", short_model(&m.name), super::host_of(&m.base_url)))
                            .size(11.5)
                            .color(pal.faint),
                    )
                    .truncate(),
                );
            });
        });
    }

    // ------------------------------------------------------------------
    // Conversation
    // ------------------------------------------------------------------

    /// Open the Settings page with a fresh draft, or close it.
    fn toggle_settings(&mut self) {
        self.settings = match self.settings {
            Some(_) => None,
            None => Some(SettingsPage::new(&self.shared)),
        };
    }

    fn main_ui(&mut self, ui: &mut Ui, pal: &Palette) {
        self.header(ui, pal);
        if let Some(page) = self.settings.as_mut() {
            if page.ui(ui, pal, &self.shared) {
                self.settings = None;
                self.focus = true;
            }
            return;
        }
        let items: Vec<FeedItem> = self.shared.ui.lock().feed.iter().cloned().collect();
        let notices = self.shared.ui.lock().notices.clone();

        // Composer at the bottom, measured first so the scroll area fits above it.
        let composer_h = 132.0;
        let avail = ui.available_rect_before_wrap();
        if items.is_empty() {
            self.empty_state(ui, pal, &notices);
            return;
        }
        let scroll_rect = egui::Rect::from_min_max(avail.min, egui::pos2(avail.max.x, avail.max.y - composer_h));
        let mut scroll_ui = ui.new_child(egui::UiBuilder::new().max_rect(scroll_rect));
        egui::ScrollArea::vertical()
            .id_salt("osk-chat-scroll")
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(&mut scroll_ui, |ui| {
                centered(ui, COLUMN, |ui| {
                    ui.add_space(12.0);
                    for n in &notices {
                        if notice(ui, pal, n) {
                            self.shared.ui.lock().notices.retain(|x| x != n);
                        }
                    }
                    self.conversation(ui, pal, &items);
                    ui.add_space(24.0);
                });
            });
        let composer_rect = egui::Rect::from_min_max(egui::pos2(avail.min.x, avail.max.y - composer_h), avail.max);
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(composer_rect));
        centered(&mut cui, COLUMN, |ui| {
            self.status_strip(ui, pal);
            self.composer(ui, pal);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(if self.use_computer {
                        "Use computer is on: Open Skydive acts on your screen. Move the mouse to take over."
                    } else {
                        "Open Skydive can make mistakes. Check important info."
                    })
                    .size(11.5)
                    .color(pal.faint),
                );
            });
        });
    }

    fn header(&mut self, ui: &mut Ui, pal: &Palette) {
        let h = 52.0;
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
        let mut hui = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(12.0, 8.0))).layout(Layout::left_to_right(Align::Center)));
        let ui = &mut hui;
        ui.spacing_mut().item_spacing.x = 4.0;
        if !self.sidebar {
            if round_button(ui, 32.0, Color32::TRANSPARENT, pal.hover, |p, c| icons::sidebar(p, c, 20.0, pal.muted))
                .on_hover_text("Open sidebar  ⌘⇧S")
                .clicked()
            {
                self.sidebar = true;
            }
            if round_button(ui, 32.0, Color32::TRANSPARENT, pal.hover, |p, c| icons::compose(p, c, 20.0, pal.muted))
                .on_hover_text("New chat  ⌘N")
                .clicked()
            {
                self.new_chat();
            }
            ui.add_space(4.0);
        }
        self.model_picker(ui, pal);
        let mut open_settings = false;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let on = self.settings.is_some();
            let r = round_button(ui, 32.0, if on { pal.hover } else { Color32::TRANSPARENT }, pal.hover, |p, c| {
                icons::gear(p, c, 20.0, pal.muted, pal.surface)
            })
            .on_hover_text(if on { "Close settings  ⌘," } else { "Settings  ⌘," });
            open_settings = r.clicked();
            ui.add_space(6.0);
            let status = self.shared.status();
            let label = match &status {
                Status::Thinking => Some("Thinking".to_string()),
                Status::Acting(s) => Some(s.clone()),
                Status::Review(_) => Some("Waiting for your review".into()),
                Status::Paused => Some("Paused".into()),
                Status::Listening => Some("Listening".into()),
                Status::Idle => None,
            };
            if let Some(mut l) = label {
                if let Some(t) = self.task_started {
                    l = format!("{l} · {}", fmt_elapsed(t.elapsed()));
                }
                let t = self.started.elapsed().as_secs_f32();
                let k = 0.6 + 0.4 * (t * 3.0).sin().abs();
                ui.label(RichText::new(l).size(12.5).color(pal.muted.gamma_multiply(k)));
                let (g, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                ui.painter().circle_filled(g.center(), 3.5, pal.accent.gamma_multiply(k));
            }
        });
        if open_settings {
            self.toggle_settings();
        }
        let line = rect.bottom();
        ui.painter().hline(rect.x_range(), line, Stroke::new(1.0, pal.surface_stroke.gamma_multiply(0.6)));
    }

    fn model_picker(&mut self, ui: &mut Ui, pal: &Palette) {
        // In a live call the realtime model is the one listening and acting.
        if self.shared.live.load(Ordering::SeqCst) {
            let rt = self.shared.config.read().realtime.clone();
            let name = rt.model.clone().unwrap_or_else(|| crate::realtime::default_model(rt.provider).to_string());
            ui.label(RichText::new(format!("{} · live", short_model(&name))).size(15.0).color(pal.text))
                .on_hover_text("Live call: voice and screen stream to this model");
            return;
        }
        let current = self.shared.config.read().active_model().name.clone();
        let mut chosen: Option<String> = None;
        egui::ComboBox::from_id_salt("osk-model")
            .selected_text(RichText::new(short_model(&current)).size(15.0).color(pal.text))
            .height(420.0)
            .width(280.0)
            .show_ui(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.model_filter)
                        .hint_text("Filter models")
                        .desired_width(f32::INFINITY),
                );
                ui.separator();
                let q = self.model_filter.to_lowercase();
                match &*self.models.lock() {
                    Models::Loaded(list) if !list.is_empty() => {
                        for m in list.iter().filter(|m| q.is_empty() || m.to_lowercase().contains(&q)) {
                            if ui.selectable_label(*m == current, RichText::new(m).size(13.0)).clicked() {
                                chosen = Some(m.clone());
                            }
                        }
                    }
                    Models::Loaded(_) => {
                        ui.label(RichText::new("The server listed no models.").color(pal.muted));
                    }
                    Models::Failed(e) => {
                        ui.label(RichText::new(format!("Couldn't load models: {e}")).size(12.0).color(pal.danger));
                    }
                    _ => {
                        ui.label(RichText::new("Loading models…").color(pal.muted));
                    }
                }
            })
            .response
            .on_hover_text("Model");
        if let Some(m) = chosen {
            let mut cfg = self.shared.config.write();
            match (cfg.behavior.speed, cfg.fastest_model.as_mut()) {
                (crate::config::SpeedTier::Fastest, Some(f)) => f.name = m,
                _ => cfg.model.name = m,
            }
            if let Err(e) = cfg.save() {
                log::warn!("saving config: {e:#}");
            }
        }
    }

    fn conversation(&mut self, ui: &mut Ui, pal: &Palette, items: &[FeedItem]) {
        let running = self.shared.running.load(Ordering::SeqCst);
        let chatting = self.shared.chatting.load(Ordering::SeqCst);
        let kinds: Vec<FeedKind> = items.iter().map(|i| i.kind).collect();
        let groups = group_feed(&kinds);
        let last_user = items.iter().rev().find(|i| i.kind == FeedKind::User).map(|i| i.text.clone());
        let t = self.started.elapsed().as_secs_f32();
        let mut retry: Option<String> = None;
        ui.spacing_mut().item_spacing.y = 14.0;
        let n = groups.len();
        for (gi, g) in groups.iter().enumerate() {
            let is_last = gi + 1 == n;
            let slice = &items[g.clone()];
            let it = &slice[0];
            if is_steps(it.kind) {
                ui.horizontal_top(|ui| {
                    avatar(ui, pal);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        steps(ui, pal, slice, is_last && running, !is_last && slice.len() >= FOLD_STEPS, t);
                    });
                });
                continue;
            }
            match it.kind {
                FeedKind::User => {
                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                        Frame::NONE
                            .fill(pal.user_bubble)
                            .corner_radius(CornerRadius::same(20))
                            .inner_margin(Margin::symmetric(16, 10))
                            .show(ui, |ui| {
                                ui.set_max_width(COLUMN * 0.72);
                                ui.add(egui::Label::new(RichText::new(&it.text).size(15.0).color(pal.text)).wrap());
                            });
                    });
                }
                FeedKind::Assistant => {
                    ui.horizontal_top(|ui| {
                        avatar(ui, pal);
                        ui.vertical(|ui| {
                            markdown::show(ui, pal, it.text.trim(), 15.0);
                            let streaming = is_last && chatting;
                            if !streaming {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 2.0;
                                    markdown::copy_button(ui, pal, it.text.trim(), ("msg-copy", gi));
                                });
                            }
                        });
                    });
                }
                _ => {
                    let can_retry = is_last && !running && !chatting && it.kind == FeedKind::Error && last_user.is_some();
                    if feed_item(ui, pal, it, can_retry) {
                        retry = last_user.clone();
                    }
                }
            }
        }
        // Waiting for the first words of a reply.
        let waiting = (chatting || running)
            && items.last().is_some_and(|i| i.kind == FeedKind::User)
            && matches!(self.shared.status(), Status::Thinking);
        if waiting {
            ui.horizontal(|ui| {
                avatar(ui, pal);
                let (r, _) = ui.allocate_exact_size(vec2(40.0, 24.0), Sense::hover());
                for k in 0..3 {
                    let ph = (t * 5.0 - k as f32 * 0.7).sin() * 0.5 + 0.5;
                    ui.painter().circle_filled(
                        r.left_center() + vec2(6.0 + 12.0 * k as f32, 0.0),
                        3.0 + 1.0 * ph,
                        pal.muted.gamma_multiply(0.4 + 0.6 * ph),
                    );
                }
            });
        }
        if let Some(text) = retry {
            self.submit(Some(text));
        }
    }

    fn empty_state(&mut self, ui: &mut Ui, pal: &Palette, notices: &[String]) {
        let avail = ui.available_rect_before_wrap();
        let top = avail.top() + (avail.height() * 0.26).max(40.0);
        let rect = egui::Rect::from_min_max(egui::pos2(avail.left(), top), avail.max);
        let mut e = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        centered(&mut e, COLUMN, |ui| {
            ui.vertical_centered(|ui| {
                let (g, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
                let t = self.started.elapsed().as_secs_f32();
                icons::orb(ui.painter(), g.center(), 22.0, 0.35 + 0.15 * (t * 1.6).sin(), super::theme::SKY, pal.navy);
                ui.add_space(6.0);
                ui.label(
                    RichText::new("What can I help with?")
                        .size(26.0)
                        .color(pal.text)
                        .variation("wght", 560.0),
                );
                ui.add_space(18.0);
            });
            for n in notices {
                if notice(ui, pal, n) {
                    self.shared.ui.lock().notices.retain(|x| x != n);
                }
            }
            self.composer(ui, pal);
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                for (s, computer) in SUGGESTIONS {
                    let r = ui
                        .add(
                            egui::Button::new(RichText::new(*s).size(13.0).color(pal.muted))
                                .fill(pal.surface)
                                .stroke(Stroke::new(1.0, pal.surface_stroke))
                                .corner_radius(CornerRadius::same(16)),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(if *computer { "Uses the computer" } else { "Chat" });
                    if r.clicked() {
                        self.use_computer = *computer;
                        self.submit(Some(s.to_string()));
                    }
                }
            });
        });
    }

    /// Review / paused banner above the composer.
    fn status_strip(&mut self, ui: &mut Ui, pal: &Palette) {
        match self.shared.status() {
            Status::Review(r) => {
                Frame::NONE
                    .fill(pal.warn_soft)
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{} · {:.0}s", r.description, r.remaining().as_secs_f32().ceil()))
                                    .size(13.0)
                                    .color(pal.text),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if pill(ui, pal, "Continue", true).clicked() {
                                    self.send(AgentCmd::ApproveReview);
                                }
                                if pill(ui, pal, "Cancel", false).clicked() {
                                    self.send(AgentCmd::CancelReview);
                                }
                            });
                        });
                    });
                ui.add_space(6.0);
            }
            Status::Paused => {
                let why = super::PauseInfo::read(&self.shared).why();
                Frame::NONE
                    .fill(pal.raised)
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            super::pause_badge(ui, pal);
                            ui.label(RichText::new(format!("Paused · {why}")).size(13.0).color(pal.text));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if pill(ui, pal, "Resume", true).clicked() {
                                    self.send(AgentCmd::Resume);
                                }
                                if pill(ui, pal, "Stop", false).clicked() {
                                    self.stop();
                                }
                            });
                        });
                    });
                ui.add_space(6.0);
            }
            _ => {}
        }
    }

    fn composer(&mut self, ui: &mut Ui, pal: &Palette) {
        let busy = self.busy();
        let listening = self.shared.ui.lock().listening;
        Frame::NONE
            .fill(pal.surface)
            .stroke(Stroke::new(1.0, pal.surface_stroke.gamma_multiply(1.4)))
            .corner_radius(CornerRadius::same(26))
            .shadow(egui::Shadow { offset: [0, 4], blur: 18, spread: 0, color: Color32::from_black_alpha(if pal.dark { 90 } else { 16 }) })
            .inner_margin(Margin { left: 18, right: 10, top: 12, bottom: 10 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let id = Id::unique(INPUT_ID);
                let hint = if listening {
                    "Listening…"
                } else if self.use_computer {
                    "Tell Open Skydive what to do on your computer"
                } else {
                    "Message Open Skydive"
                };
                let had_focus = ui.memory(|m| m.has_focus(id));
                let submit_now = had_focus
                    && ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift && !i.modifiers.command);
                if submit_now {
                    ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                }
                let r = egui::ScrollArea::vertical()
                    .id_salt("osk-composer-scroll")
                    .max_height(180.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.input)
                                .id(id)
                                .hint_text(RichText::new(hint).color(pal.faint).size(15.5))
                                .frame(Frame::NONE)
                                .font(body(15.5))
                                .desired_rows(1)
                                .desired_width(f32::INFINITY)
                                .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter))
                                .margin(Margin::symmetric(0, 4)),
                        )
                    })
                    .inner;
                if self.focus {
                    r.request_focus();
                    self.focus = false;
                }
                if submit_now {
                    self.submit(None);
                    r.request_focus();
                }
                if self.use_computer && r.has_focus() && !self.input.is_empty() {
                    self.feed.warm(Duration::from_secs(20));
                }

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    // "Use computer" toggle.
                    let on = self.use_computer;
                    let galley = ui.painter().layout_no_wrap("Use computer".into(), body(13.0), pal.text);
                    let size = vec2(galley.size().x + 44.0, 32.0);
                    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
                    let (fill, stroke, fg) = if on {
                        (pal.accent_soft, Stroke::new(1.0, pal.accent.gamma_multiply(0.5)), pal.accent_text)
                    } else if resp.hovered() {
                        (pal.hover, Stroke::new(1.0, pal.surface_stroke), pal.muted)
                    } else {
                        (Color32::TRANSPARENT, Stroke::new(1.0, pal.surface_stroke), pal.muted)
                    };
                    let p = ui.painter();
                    p.rect(rect, 16.0, fill, stroke, egui::StrokeKind::Inside);
                    icons::computer(p, rect.left_center() + vec2(18.0, 0.0), 18.0, fg);
                    p.text(rect.left_center() + vec2(32.0, 0.0), egui::Align2::LEFT_CENTER, "Use computer", body(13.0), fg);
                    let resp = resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(if on {
                            "On: Open Skydive sees your screen and uses the mouse and keyboard"
                        } else {
                            "Off: chat only, nothing on your screen is seen or touched"
                        });
                    if resp.clicked() {
                        self.use_computer = !self.use_computer;
                        self.focus = true;
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let has_text = !self.input.trim().is_empty();
                        if busy && !has_text {
                            let r = round_button(ui, 34.0, pal.primary, pal.primary, |p, c| {
                                icons::stop_square(p, c, 34.0, pal.on_primary)
                            })
                            .on_hover_text("Stop");
                            if r.clicked() {
                                self.stop();
                            }
                        } else {
                            let fill = if has_text { pal.primary } else { pal.disabled };
                            let r = round_button(ui, 34.0, fill, fill, |p, c| icons::arrow_up(p, c, 19.0, pal.on_primary))
                                .on_hover_text("Send  ⏎");
                            if r.clicked() && has_text {
                                self.submit(None);
                            }
                        }
                        let (fill, glyph) = if listening { (pal.accent, Color32::WHITE) } else { (Color32::TRANSPARENT, pal.muted) };
                        let r = round_button(ui, 34.0, fill, pal.hover, |p, c| icons::mic(p, c, 19.0, glyph))
                            .on_hover_text(if listening { "Stop listening" } else { "Talk" });
                        if r.clicked() {
                            self.shared.voice_to_chat.store(!self.use_computer, Ordering::SeqCst);
                            self.shared.ui.lock().mic_toggle = true;
                            self.shared.repaint();
                        }
                    });
                });
            });
    }
}

/// The assistant's little orb next to its messages.
fn avatar(ui: &mut Ui, pal: &Palette) {
    let (g, _) = ui.allocate_exact_size(vec2(28.0, 26.0), Sense::hover());
    ui.painter().circle_filled(g.center(), 13.0, pal.raised);
    ui.painter().circle_stroke(g.center(), 13.0, Stroke::new(1.0, pal.surface_stroke));
    icons::orb(ui.painter(), g.center(), 7.5, 0.0, super::theme::SKY, pal.navy);
    ui.add_space(6.0);
}

/// Lay out `add` in a column of at most `max` points, centred.
fn centered(ui: &mut Ui, max: f32, add: impl FnOnce(&mut Ui)) {
    let avail = ui.available_width();
    let w = avail.min(max).max(200.0);
    let pad = ((avail - w) / 2.0).max(16.0);
    ui.horizontal_top(|ui| {
        ui.add_space(pad);
        ui.vertical(|ui| {
            ui.set_width(w.min(avail - 2.0 * pad));
            add(ui);
        });
    });
}

/// "moonshotai/Kimi-K3" → "Kimi-K3".
fn short_model(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

fn age_group(now: SystemTime, t: SystemTime) -> &'static str {
    let days = now.duration_since(t).map(|d| d.as_secs() / 86_400).unwrap_or(0);
    match days {
        0 => "Today",
        1 => "Yesterday",
        2..=6 => "Previous 7 days",
        7..=29 => "Previous 30 days",
        _ => "Older",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_by_age() {
        let now = SystemTime::now();
        let day = Duration::from_secs(86_400);
        assert_eq!(age_group(now, now), "Today");
        assert_eq!(age_group(now, now - day), "Yesterday");
        assert_eq!(age_group(now, now - day * 3), "Previous 7 days");
        assert_eq!(age_group(now, now - day * 40), "Older");
        assert_eq!(short_model("moonshotai/Kimi-K3"), "Kimi-K3");
    }
}
