//! State shared between the UI thread, the agent thread, the input watcher
//! and the voice pipeline.

use crate::config::Config;
use parking_lot::{Mutex, RwLock};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Receives microphone audio (samples, rate) as it is recorded.
pub type MicTap = crossbeam_channel::Sender<(Vec<f32>, u32)>;

/// What the agent is doing right now. Drives the status orb, the bar text
/// and the overlay.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Idle,
    /// Recording the microphone.
    Listening,
    /// Waiting for the model.
    Thinking,
    /// Executing an action; the text describes it ("Clicking Save").
    Acting(String),
    /// Waiting for the user to review a sensitive action.
    Review(Review),
    /// The user moved the mouse; the agent yields until resumed.
    Paused,
}

impl Status {
    pub fn is_active(&self) -> bool {
        !matches!(self, Status::Idle | Status::Listening)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Review {
    pub description: String,
    pub reason: String,
    pub started: Instant,
    pub duration: Duration,
}

impl Review {
    pub fn remaining(&self) -> Duration {
        self.duration.saturating_sub(self.started.elapsed())
    }
    pub fn progress(&self) -> f32 {
        if self.duration.is_zero() {
            return 1.0;
        }
        (self.started.elapsed().as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedKind {
    User,
    Assistant,
    /// The model's short note about what it sees / is about to do.
    Thought,
    Action,
    System,
    Error,
}

#[derive(Debug, Clone)]
pub struct FeedItem {
    pub kind: FeedKind,
    pub text: String,
    pub at: Instant,
}

/// Things drawn on the transparent overlay above the screen.
/// Coordinates are screen points (top-left origin of the main display).
#[derive(Debug, Clone)]
pub enum Mark {
    Circle { x: f32, y: f32, r: f32 },
    Box { x: f32, y: f32, w: f32, h: f32 },
    Arrow { x1: f32, y1: f32, x2: f32, y2: f32 },
    /// Freehand drawing.
    Path { points: Vec<(f32, f32)> },
    /// Dims the screen except for this rectangle.
    Spotlight { x: f32, y: f32, w: f32, h: f32 },
    Text { x: f32, y: f32 },
}

#[derive(Debug, Clone)]
pub struct Annotation {
    pub mark: Mark,
    pub label: Option<String>,
    pub created: Instant,
    pub ttl: Duration,
}

#[derive(Debug, Clone)]
pub struct Caption {
    pub text: String,
    pub created: Instant,
    pub ttl: Duration,
}

/// A click ripple at a point, for visual feedback.
#[derive(Debug, Clone, Copy)]
pub struct Ripple {
    pub x: f32,
    pub y: f32,
    pub created: Instant,
}

#[derive(Debug, Default)]
pub struct UiState {
    pub feed: VecDeque<FeedItem>,
    pub annotations: Vec<Annotation>,
    pub captions: Vec<Caption>,
    pub ripples: Vec<Ripple>,
    /// Partial transcript while listening.
    pub live_transcript: String,
    /// Words being recognised right now (live, before the phrase ends).
    pub live_partial: String,
    /// Microphone levels for the waveform, newest last.
    pub mic_levels: VecDeque<f32>,
    /// Last weekly usage figure, for the settings panel.
    pub usage_hours_this_week: f32,
    /// Set by the watcher when the hotkey fires; consumed by the UI.
    pub hotkey_fired: bool,
    /// Missing permissions etc. shown once in the bar.
    pub notices: Vec<String>,
    /// The transcript file of the open conversation (once it has one).
    pub session_path: Option<std::path::PathBuf>,
    /// The chat window asks the bar (which owns the microphone) to toggle it.
    pub mic_toggle: bool,
    /// The microphone is on (mirrored by the bar for the chat window).
    pub listening: bool,
    /// A live call ended without the user hanging up: turn the microphone
    /// off rather than let phrases go quietly to the turn-based agent.
    pub mic_off: bool,
    /// Where the chat window is on screen (points), when it's open. It is
    /// hidden from the model's screen capture, so the agent must not click
    /// into it by mistake.
    pub chat_rect: Option<egui::Rect>,
    /// The agent is about to click where the chat window is: the UI sends
    /// the window behind the others and clears this.
    pub lower_chat: bool,
    /// Where the floating bar/orb window is on screen (points). It is also
    /// hidden from the model's capture.
    pub bar_rect: Option<egui::Rect>,
    /// Until then the bar lets clicks through to the app below it.
    pub bar_click_through_until: Option<std::time::Instant>,
    /// The bar currently lets clicks through (set by the UI once applied).
    pub bar_click_through: bool,
}

pub struct Shared {
    pub status: Mutex<Status>,
    pub ui: Mutex<UiState>,
    pub config: RwLock<Config>,
    /// The agent has a task it is working on (even while paused).
    pub running: AtomicBool,
    /// Stop requested (stop button, double Escape, hotkey).
    pub stop: AtomicBool,
    /// The user took the mouse.
    pub takeover: AtomicBool,
    /// Live call: the user used the mouse or keyboard after the agent acted
    /// (consumed by the call, which tells the model).
    pub live_override: AtomicBool,
    /// A chat-only reply (no computer use) is streaming.
    pub chatting: AtomicBool,
    /// Voice phrases go to chat mode (started from the chat window with
    /// "Use computer" off) instead of the agent.
    pub voice_to_chat: AtomicBool,
    /// The pause came from a spoken/typed "wait", not from the mouse.
    pub voice_paused: AtomicBool,
    /// The agent is driving the mouse/keyboard right now; the watcher
    /// ignores input during this window.
    pub agent_busy: AtomicBool,
    /// The agent has used the mouse/keyboard in this task (reset by the
    /// watcher when the task ends).
    pub agent_acted: AtomicBool,
    /// Counts the agent's inputs, so a watcher polling slower than a fast
    /// click still notices that one happened.
    pub agent_input_seq: std::sync::atomic::AtomicU64,
    /// The microphone hears the user mid-phrase right now.
    pub user_speaking: AtomicBool,
    /// Phrases cut from the microphone and not yet transcribed and sent.
    pub phrases_in_flight: std::sync::atomic::AtomicU32,
    /// When the last computer-use task ended: follow-up speech right after
    /// it ("and then open LinkedIn") continues it.
    pub last_task_end: Mutex<Option<std::time::Instant>>,
    /// What the user last asked for, in their words (for the click decider).
    pub request: Mutex<String>,
    /// Raw microphone audio for a realtime model session (audio goes
    /// straight to the model). Never stored.
    pub mic_tap: Mutex<Option<MicTap>>,
    /// A live realtime-model session is running.
    pub live: AtomicBool,
    /// Where the agent last put the cursor (screen points).
    pub agent_x: AtomicI32,
    pub agent_y: AtomicI32,
    /// Whether the agent cursor glyph should be drawn.
    pub agent_cursor_visible: AtomicBool,
    pub egui_ctx: Mutex<Option<egui::Context>>,
    /// `--demo`: scripted UI, the watcher must not treat it as a session.
    pub demo: AtomicBool,
}

const FEED_LIMIT: usize = 200;

impl Shared {
    pub fn new(config: Config) -> Arc<Self> {
        Arc::new(Self {
            status: Mutex::new(Status::Idle),
            ui: Mutex::new(UiState::default()),
            config: RwLock::new(config),
            running: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            takeover: AtomicBool::new(false),
            live_override: AtomicBool::new(false),
            chatting: AtomicBool::new(false),
            voice_to_chat: AtomicBool::new(false),
            voice_paused: AtomicBool::new(false),
            agent_busy: AtomicBool::new(false),
            agent_acted: AtomicBool::new(false),
            agent_input_seq: std::sync::atomic::AtomicU64::new(0),
            user_speaking: AtomicBool::new(false),
            phrases_in_flight: std::sync::atomic::AtomicU32::new(0),
            last_task_end: Mutex::new(None),
            request: Mutex::new(String::new()),
            mic_tap: Mutex::new(None),
            live: AtomicBool::new(false),
            agent_x: AtomicI32::new(0),
            agent_y: AtomicI32::new(0),
            agent_cursor_visible: AtomicBool::new(false),
            egui_ctx: Mutex::new(None),
            demo: AtomicBool::new(false),
        })
    }

    pub fn repaint(&self) {
        if let Some(ctx) = self.egui_ctx.lock().as_ref() {
            ctx.request_repaint();
            ctx.request_repaint_of(egui::ViewportId::from_hash_of(crate::ui::chat::VIEWPORT));
        }
    }

    pub fn set_status(&self, s: Status) {
        *self.status.lock() = s;
        self.repaint();
    }

    pub fn status(&self) -> Status {
        self.status.lock().clone()
    }

    pub fn push_feed(&self, kind: FeedKind, text: impl Into<String>) {
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        let mut ui = self.ui.lock();
        ui.feed.push_back(FeedItem {
            kind,
            text,
            at: Instant::now(),
        });
        while ui.feed.len() > FEED_LIMIT {
            ui.feed.pop_front();
        }
        drop(ui);
        self.repaint();
    }

    /// Append streamed text to the last item if it has the same kind and is
    /// recent, otherwise start a new item.
    pub fn stream_feed(&self, kind: FeedKind, delta: &str) {
        let mut ui = self.ui.lock();
        match ui.feed.back_mut() {
            Some(last) if last.kind == kind && last.at.elapsed() < Duration::from_secs(30) => {
                last.text.push_str(delta);
            }
            _ => ui.feed.push_back(FeedItem {
                kind,
                text: delta.trim_start().to_string(),
                at: Instant::now(),
            }),
        }
        drop(ui);
        self.repaint();
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.repaint();
    }

    pub fn stop_requested(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// A computer-use task ended within `secs` seconds.
    pub fn task_ended_within(&self, secs: f32) -> bool {
        self.last_task_end.lock().is_some_and(|t| t.elapsed().as_secs_f32() < secs)
    }

    pub fn set_agent_pos(&self, x: i32, y: i32) {
        self.agent_x.store(x, Ordering::SeqCst);
        self.agent_y.store(y, Ordering::SeqCst);
    }

    pub fn agent_pos(&self) -> (i32, i32) {
        (
            self.agent_x.load(Ordering::SeqCst),
            self.agent_y.load(Ordering::SeqCst),
        )
    }

    pub fn notice(&self, text: impl Into<String>) {
        let text = text.into();
        log::warn!("{text}");
        let mut ui = self.ui.lock();
        if !ui.notices.contains(&text) {
            ui.notices.push(text);
        }
    }
}
