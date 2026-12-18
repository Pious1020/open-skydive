//! The Settings page of the chat window: everything in `config.toml`, edited
//! as a draft and applied with Save. API keys are never shown; a new key can
//! be pasted and is written to a private key file (`0600`) that the config
//! points to with `api_key_file`.

use super::theme::{body, Palette};
use super::{host_of, open_path, pill, section, segmented};
use crate::config::{
    parse_hex_color, to_hex_color, CoordinateSpace, Config, McpServerConfig, ModelConfig, MouseSpeed, Provider,
    RealtimeProvider, SpeechEngine, SpeedTier, ToolProtocol,
};
use crate::mcp::{self, ServerStatus};
use crate::shared::Shared;
use crate::skills;
use egui::{vec2, Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, Stroke, Ui};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const COLUMN: f32 = 680.0;
const LABEL_W: f32 = 150.0;

#[derive(Default)]
enum Test {
    #[default]
    Idle,
    Running,
    Ok(usize),
    Failed(String),
}

pub struct SettingsPage {
    draft: Config,
    /// The config the draft started from (to tell edits from outside changes).
    baseline: String,
    status: Option<(String, bool)>,
    /// "Paste a new key" fields: main, fastest, eyes.
    new_key: [String; 3],
    tests: [Arc<parking_lot::Mutex<Test>>; 3],
    /// Installed skills, re-read every couple of seconds.
    skills: Vec<skills::Skill>,
    skills_read: Option<Instant>,
    new_skill: Option<NewSkill>,
    skill_import: String,
    confirm_delete: Option<PathBuf>,
    mcp_form: McpForm,
    /// "Paste a new key" for the realtime provider.
    rt_key: String,
    /// "Paste a new key" for the decider, and its connection check.
    jev_key: String,
    jev_test: Arc<parking_lot::Mutex<Option<Result<String, String>>>>,
    /// Lid-closed mode: whether system sleep is off (read from pmset), and
    /// the result of the last switch (runs off the UI thread: macOS asks
    /// for a password).
    lid: Arc<parking_lot::Mutex<LidState>>,
}

#[derive(Default)]
struct LidState {
    on: Option<bool>,
    busy: bool,
    error: Option<String>,
}

#[derive(Default)]
struct NewSkill {
    name: String,
    description: String,
    instructions: String,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum McpKind {
    #[default]
    Command,
    Url,
}

#[derive(Default)]
struct McpForm {
    custom_open: bool,
    kind: McpKind,
    name: String,
    command_line: String,
    env: String,
    url: String,
    headers: String,
    json_open: bool,
    json: String,
}

fn snapshot(c: &Config) -> String {
    format!("{c:?}")
}

impl SettingsPage {
    pub fn new(shared: &Shared) -> Self {
        let draft = shared.config.read().clone();
        Self {
            baseline: snapshot(&draft),
            draft,
            status: None,
            new_key: Default::default(),
            tests: Default::default(),
            skills: Vec::new(),
            skills_read: None,
            new_skill: None,
            skill_import: String::new(),
            confirm_delete: None,
            mcp_form: McpForm::default(),
            rt_key: String::new(),
            jev_key: String::new(),
            jev_test: Default::default(),
            lid: Arc::new(parking_lot::Mutex::new(LidState { on: Some(crate::awake::lid_mode()), ..Default::default() })),
        }
    }

    fn dirty(&self) -> bool {
        snapshot(&self.draft) != self.baseline
    }

    /// Draw the page. Returns true when the user closes it.
    pub fn ui(&mut self, ui: &mut Ui, pal: &Palette, shared: &Shared) -> bool {
        // Changes made elsewhere (model picker, bar settings) flow in while
        // there are no unsaved edits here.
        let live = shared.config.read().clone();
        let live_s = snapshot(&live);
        if live_s != self.baseline && !self.dirty() {
            self.draft = live;
            self.baseline = live_s;
        }

        let mut close = false;
        let avail = ui.available_rect_before_wrap();
        let footer_h = 64.0;
        let body_rect = egui::Rect::from_min_max(avail.min, egui::pos2(avail.max.x, avail.max.y - footer_h));
        let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(body_rect));
        egui::ScrollArea::vertical()
            .id_salt("osk-settings-scroll")
            .auto_shrink([false, false])
            .show(&mut bui, |ui| {
                column(ui, |ui| {
                    ui.add_space(18.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Settings").size(24.0).color(pal.text).variation("wght", 600.0));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if pill(ui, pal, "Done", false).on_hover_text("Close settings  ⌘,").clicked() {
                                close = true;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    self.model_section(ui, pal);
                    self.voice_section(ui, pal);
                    self.live_section(ui, pal);
                    self.decider_section(ui, pal);
                    self.behavior_section(ui, pal);
                    self.overlay_section(ui, pal);
                    self.skills_section(ui, pal);
                    self.mcp_section(ui, pal, shared);
                    self.usage_section(ui, pal, shared);
                    ui.add_space(24.0);
                });
            });

        // Footer with Save / Revert, always visible.
        let frect = egui::Rect::from_min_max(egui::pos2(avail.min.x, avail.max.y - footer_h), avail.max);
        ui.painter().hline(frect.x_range(), frect.top(), Stroke::new(1.0, pal.surface_stroke.gamma_multiply(0.6)));
        let mut fui = ui.new_child(egui::UiBuilder::new().max_rect(frect.shrink2(vec2(0.0, 14.0))));
        column(&mut fui, |ui| {
            ui.horizontal(|ui| {
                let dirty = self.dirty();
                let save = ui.add_enabled(
                    dirty,
                    egui::Button::new(RichText::new("Save").size(13.5).color(if dirty { pal.on_primary } else { pal.muted }))
                        .fill(if dirty { pal.primary } else { pal.raised })
                        .corner_radius(CornerRadius::same(16))
                        .min_size(vec2(72.0, 30.0)),
                );
                if save.clicked() {
                    self.save(shared);
                }
                if ui
                    .add_enabled(
                        dirty,
                        egui::Button::new(RichText::new("Revert").size(13.5).color(pal.text))
                            .fill(pal.raised)
                            .stroke(Stroke::new(1.0, pal.surface_stroke))
                            .corner_radius(CornerRadius::same(16))
                            .min_size(vec2(72.0, 30.0)),
                    )
                    .clicked()
                {
                    self.draft = shared.config.read().clone();
                    self.baseline = snapshot(&self.draft);
                    self.status = Some(("Changes discarded.".into(), true));
                }
                match &self.status {
                    Some((msg, ok)) => {
                        ui.label(RichText::new(msg).size(12.5).color(if *ok { pal.muted } else { pal.danger }));
                    }
                    None if dirty => {
                        ui.label(RichText::new("Unsaved changes").size(12.5).color(pal.warn));
                    }
                    None => {}
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if pill(ui, pal, "Transcripts", false).clicked() {
                        open_path(&Config::data_dir().join("transcripts"));
                    }
                    if pill(ui, pal, "Open config file", false)
                        .on_hover_text(Config::path().display().to_string())
                        .clicked()
                    {
                        open_path(&Config::path());
                    }
                });
            });
        });
        if self.dirty() && self.status.as_ref().is_some_and(|(m, _)| m == "Saved.") {
            self.status = None;
        }
        close
    }

    fn save(&mut self, shared: &Shared) {
        if let Err(e) = validate(&self.draft) {
            self.status = Some((e, false));
            return;
        }
        match self.draft.save() {
            Ok(()) => {
                *shared.config.write() = self.draft.clone();
                mcp::Hub::global().sync(&self.draft.mcp.servers);
                self.baseline = snapshot(&self.draft);
                self.status = Some(("Saved.".into(), true));
                shared.repaint();
            }
            Err(e) => self.status = Some((format!("Couldn't save: {e:#}"), false)),
        }
    }

    // ------------------------------------------------------------------
    // Sections
    // ------------------------------------------------------------------

    fn model_section(&mut self, ui: &mut Ui, pal: &Palette) {
        section(ui, pal, "Model");
        card(ui, pal, |ui| {
            let (keys, tests) = (&mut self.new_key, &self.tests);
            let status = &mut self.status;
            model_fields(ui, pal, &mut self.draft.model, "main", &mut keys[0], &tests[0], status);
        });

        section(ui, pal, "Fastest model");
        card(ui, pal, |ui| {
            let mut on = self.draft.fastest_model.is_some();
            if ui
                .checkbox(&mut on, "Use a separate, faster model when Speed is set to Fastest")
                .changed()
            {
                self.draft.fastest_model = on.then(|| self.draft.model.clone());
            }
            if let Some(m) = self.draft.fastest_model.as_mut() {
                ui.add_space(4.0);
                model_fields(ui, pal, m, "fastest", &mut self.new_key[1], &self.tests[1], &mut self.status);
            }
        });

        section(ui, pal, "Eyes");
        card(ui, pal, |ui| {
            let mut on = self.draft.eyes.is_some();
            if ui
                .checkbox(&mut on, "Use a vision model to describe the screen (for text-only models like Hermes)")
                .changed()
            {
                self.draft.eyes = on.then(|| ModelConfig { vision: true, ..self.draft.model.clone() });
            }
            if self.draft.eyes.is_none() && !self.draft.model.vision {
                ui.label(
                    RichText::new("The main model can't see images, so it needs an eyes model to use the computer.")
                        .size(12.5)
                        .color(pal.warn),
                );
            }
            if let Some(m) = self.draft.eyes.as_mut() {
                ui.add_space(4.0);
                model_fields(ui, pal, m, "eyes", &mut self.new_key[2], &self.tests[2], &mut self.status);
            }
        });
    }

    fn voice_section(&mut self, ui: &mut Ui, pal: &Palette) {
        section(ui, pal, "Voice");
        let v = &mut self.draft.voice;
        card(ui, pal, |ui| {
            row(ui, pal, "Voice input", |ui| {
                ui.checkbox(&mut v.enabled, "Enabled");
            });
            row(ui, pal, "Speech to text", |ui| {
                segmented(
                    ui,
                    pal,
                    &mut v.engine,
                    &[
                        (SpeechEngine::System, "On this Mac", "The system recognizer, on the device. No key."),
                        (SpeechEngine::Api, "Server", "An OpenAI-compatible /audio/transcriptions server"),
                    ],
                );
            });
            row(ui, pal, "Language", |ui| {
                opt_text(ui, &mut v.language, "System language (e.g. en-US)", 220.0);
            });
            if v.engine == SpeechEngine::Api {
                row(ui, pal, "Server URL", |ui| {
                    text(ui, &mut v.base_url, "https://api.openai.com/v1", f32::INFINITY);
                });
                row(ui, pal, "Model", |ui| {
                    text(ui, &mut v.model, "whisper-1", 260.0);
                });
                row(ui, pal, "Key variable", |ui| {
                    text(ui, &mut v.api_key_env, "OPENAI_API_KEY", 260.0);
                });
                row(ui, pal, "Key file", |ui| {
                    opt_text(ui, &mut v.api_key_file, "~/.config/open-skydive/voice.key", f32::INFINITY);
                });
                row(ui, pal, "Key", |ui| {
                    ui.label(RichText::new(key_source(v.api_key.as_deref(), &v.api_key_env, v.api_key_file.as_deref())).size(12.5).color(pal.muted));
                });
            }
            row(ui, pal, "", |ui| {
                ui.checkbox(&mut v.early_start, "Start while I'm still talking");
            });
            row(ui, pal, "Pause ends phrase", |ui| {
                ui.add(egui::Slider::new(&mut v.pause_seconds, 0.2..=2.0).suffix(" s"));
            });
            row(ui, pal, "Silence level", |ui| {
                ui.add(egui::Slider::new(&mut v.silence_threshold, 0.001..=0.08).logarithmic(true))
                    .on_hover_text("Microphone level below which audio counts as silence. Raise it in a noisy room.");
            });
            row(ui, pal, "", |ui| {
                ui.checkbox(&mut v.speak_replies, "Read replies aloud");
            });
            if v.speak_replies {
                row(ui, pal, "Text to speech", |ui| {
                    segmented(
                        ui,
                        pal,
                        &mut v.tts_engine,
                        &[
                            (SpeechEngine::System, "On this Mac", "System voices, on the device. No key."),
                            (SpeechEngine::Api, "Server", "An OpenAI-compatible /audio/speech server (OpenAI, Kokoro-FastAPI, LocalAI)"),
                        ],
                    );
                });
                let api = v.tts_engine == SpeechEngine::Api;
                row(ui, pal, "Reply voice", |ui| {
                    let hint = if api { "alloy, nova, af_heart…" } else { "Best installed (e.g. Zoe (Premium))" };
                    opt_text(ui, &mut v.tts_voice, hint, 260.0);
                    if ui.button("Test").clicked() {
                        crate::speech::speak(
                            "Hi! This is how I'll sound when I talk to you.",
                            &crate::speech::Settings::from(v),
                        );
                    }
                });
                if api {
                    row(ui, pal, "Server URL", |ui| {
                        opt_text(ui, &mut v.tts_base_url, "Same as speech to text", f32::INFINITY);
                    });
                    row(ui, pal, "Model", |ui| {
                        text(ui, &mut v.tts_model, "gpt-4o-mini-tts", 260.0);
                    });
                    row(ui, pal, "Key file", |ui| {
                        opt_text(ui, &mut v.tts_api_key_file, "Same key as speech to text", f32::INFINITY);
                    });
                } else {
                    row(ui, pal, "", |ui| {
                        ui.label(
                            RichText::new(
                                "For a natural voice, add a Premium voice (System Settings → Accessibility → \
                                 Spoken Content → System voice → Manage Voices), or pick a Siri voice there.",
                            )
                            .size(12.0)
                            .color(pal.muted),
                        );
                    });
                }
            }
        });
    }

    fn decider_section(&mut self, ui: &mut Ui, pal: &Palette) {
        section(ui, pal, "Decision model (Jev)");
        let status = &mut self.status;
        let new_key = &mut self.jev_key;
        let test = self.jev_test.clone();
        let d = &mut self.draft.decider;
        card(ui, pal, |ui| {
            let mut on = d.is_some();
            row(ui, pal, "", |ui| {
                ui.checkbox(&mut on, "Settle unsure clicks and check \"done\" with TypeSafe's Jev");
            });
            if on != d.is_some() {
                *d = on.then(crate::config::DeciderConfig::default);
            }
            row(ui, pal, "", |ui| {
                ui.label(
                    RichText::new(
                        "Asked only when a click's target is unclear or a task's end isn't confirmed; \
                         about 0.1 s each. Its answer counts only when it is sure. Screenshots are sent \
                         only for clicks on things nothing on screen names.",
                    )
                    .size(12.0)
                    .color(pal.muted),
                );
            });
            let Some(c) = d.as_mut() else { return };
            row(ui, pal, "Endpoint", |ui| {
                text(ui, &mut c.base_url, "https://api.typesafe.ai", 260.0);
            });
            row(ui, pal, "Model", |ui| {
                text(ui, &mut c.model, "jev-latest", 260.0);
            });
            row(ui, pal, "Use at confidence", |ui| {
                ui.add(egui::Slider::new(&mut c.min_confidence, 0.5..=0.95));
            });
            row(ui, pal, "API key", |ui| {
                let src = key_source(c.api_key.as_deref(), &c.api_key_env, c.api_key_file.as_deref());
                ui.label(RichText::new(src).size(12.5).color(pal.muted));
            });
            row(ui, pal, "New key", |ui| {
                ui.add(egui::TextEdit::singleline(new_key).password(true).hint_text("Paste a key").desired_width(260.0));
                if ui.add_enabled(!new_key.trim().is_empty(), egui::Button::new("Save key")).clicked() {
                    match write_key_file(&c.base_url, new_key.trim()) {
                        Ok(display) => {
                            c.api_key_file = Some(display.clone());
                            *status = Some((format!("Key written to {display}. Press Save to use it."), true));
                        }
                        Err(e) => *status = Some((format!("Couldn't write the key: {e:#}"), false)),
                    }
                    new_key.clear();
                }
            });
            row(ui, pal, "", |ui| {
                if ui.button("Check connection").clicked() {
                    *test.lock() = Some(Ok("checking…".into()));
                    let cfg = c.clone();
                    let test = test.clone();
                    let ctx = ui.ctx().clone();
                    std::thread::spawn(move || {
                        let r = crate::decider::ping(&cfg).map(|t| format!("Jev answered in {} ms", t.as_millis()));
                        *test.lock() = Some(r);
                        ctx.request_repaint();
                    });
                }
                match &*test.lock() {
                    Some(Ok(m)) => {
                        ui.label(RichText::new(m).size(12.5).color(pal.muted));
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(format!("Failed: {e}")).size(12.5).color(pal.danger));
                    }
                    None => {}
                }
            });
        });
    }

    fn live_section(&mut self, ui: &mut Ui, pal: &Palette) {
        section(ui, pal, "Live (realtime voice + video)");
        let r = &mut self.draft.realtime;
        let status = &mut self.status;
        let new_key = &mut self.rt_key;
        card(ui, pal, |ui| {
            row(ui, pal, "", |ui| {
                ui.checkbox(&mut r.enabled, "Talk live: the mic streams my voice and the screen straight to the model");
            });
            row(ui, pal, "", |ui| {
                ui.label(
                    RichText::new(
                        "The model hears you and watches the screen continuously, answers in its own voice and \
                         stops when you talk over it. Needs a realtime model: Gemini Live or OpenAI Realtime. \
                         Audio and video are streamed, never stored.",
                    )
                    .size(12.0)
                    .color(pal.muted),
                );
            });
            row(ui, pal, "Provider", |ui| {
                segmented(
                    ui,
                    pal,
                    &mut r.provider,
                    &[
                        (RealtimeProvider::Gemini, "Gemini Live", "Google AI Studio key (GEMINI_API_KEY)"),
                        (RealtimeProvider::OpenAi, "OpenAI Realtime", "OpenAI key (OPENAI_API_KEY)"),
                        (RealtimeProvider::Local, "Local", "DeepSeek-V4.1 on your own Mac, through skylive"),
                    ],
                );
            });
            let (default_model, default_voice, host) = match r.provider {
                RealtimeProvider::Gemini => (
                    crate::realtime::gemini::DEFAULT_MODEL,
                    "Kore, Puck, Aoede…",
                    "https://generativelanguage.googleapis.com",
                ),
                RealtimeProvider::OpenAi => (
                    crate::realtime::openai::DEFAULT_MODEL,
                    crate::realtime::openai::DEFAULT_VOICE,
                    "https://api.openai.com",
                ),
                RealtimeProvider::Local => (
                    crate::realtime::local::DEFAULT_MODEL,
                    "system voice",
                    crate::realtime::local::DEFAULT_URL,
                ),
            };
            row(ui, pal, "Model", |ui| {
                opt_text(ui, &mut r.model, default_model, 260.0);
            });
            row(ui, pal, "Voice", |ui| {
                opt_text(ui, &mut r.voice, default_voice, 260.0);
            });
            row(ui, pal, "Frames / second", |ui| {
                ui.add(egui::Slider::new(&mut r.frames_per_second, 0.2..=2.0));
            });
            let env = r.api_key_env.clone().unwrap_or_else(|| match r.provider {
                RealtimeProvider::Gemini => "GEMINI_API_KEY".into(),
                RealtimeProvider::OpenAi => "OPENAI_API_KEY".into(),
                RealtimeProvider::Local => "LOCAL_API_KEY".into(),
            });
            row(ui, pal, "API key", |ui| {
                let src = key_source(None, &env, r.api_key_file.as_deref());
                ui.label(RichText::new(src).size(12.5).color(pal.muted));
            });
            row(ui, pal, "New key", |ui| {
                ui.add(
                    egui::TextEdit::singleline(new_key)
                        .password(true)
                        .hint_text("Paste a key")
                        .desired_width(260.0),
                );
                if ui.add_enabled(!new_key.trim().is_empty(), egui::Button::new("Save key")).clicked() {
                    match write_key_file(host, new_key.trim()) {
                        Ok(display) => {
                            r.api_key_file = Some(display.clone());
                            *status = Some((format!("Key written to {display}. Press Save to use it."), true));
                        }
                        Err(e) => *status = Some((format!("Couldn't write the key: {e:#}"), false)),
                    }
                    new_key.clear();
                }
            });
        });
    }

    fn behavior_section(&mut self, ui: &mut Ui, pal: &Palette) {
        section(ui, pal, "Behavior");
        let b = &mut self.draft.behavior;
        card(ui, pal, |ui| {
            row(ui, pal, "Speed", |ui| {
                segmented(
                    ui,
                    pal,
                    &mut b.speed,
                    &[
                        (SpeedTier::Default, "Default", "Full-detail frames and the main model"),
                        (SpeedTier::Fastest, "Fastest", "Smaller frames, one frame per turn, and the fastest model if set"),
                    ],
                );
            });
            row(ui, pal, "Mouse speed", |ui| {
                let opts: Vec<(MouseSpeed, &str, &str)> = MouseSpeed::ALL.iter().map(|s| (*s, s.label(), "")).collect();
                segmented(ui, pal, &mut b.mouse_speed, &opts);
            });
            row(ui, pal, "Review pause", |ui| {
                ui.add(egui::Slider::new(&mut b.review_seconds, 0.0..=10.0).suffix(" s"))
                    .on_hover_text("Countdown before sending, deleting or paying. 0 turns it off.");
            });
            row(ui, pal, "Max steps per task", |ui| {
                ui.add(egui::DragValue::new(&mut b.max_turns).range(1..=2000));
            });
            row(ui, pal, "Shortcut", |ui| {
                text(ui, &mut b.hotkey, "cmd+shift+space", 200.0);
                ui.label(RichText::new("opens the bar or stops · applies after restart").size(12.0).color(pal.faint));
            });
            row(ui, pal, "", |ui| {
                ui.checkbox(&mut b.open_chat_on_launch, "Open the chat window when the app starts");
            });
            row(ui, pal, "", |ui| {
                ui.checkbox(&mut b.compact, "Show as a small orb (click it to type)");
            });
            row(ui, pal, "", |ui| {
                ui.checkbox(&mut b.stay_awake, "Keep the Mac awake while it works")
                    .on_hover_text("Holds off sleep during a task or live call, and for a minute after.");
            });
            row(ui, pal, "", |ui| {
                ui.checkbox(&mut b.allow_other_apps, "Let other apps use Open Skydive (MCP)").on_hover_text(
                    "Agents such as Claude Code can give it tasks and see the screen through \
                     `open-skydive --mcp`. Only apps running as you on this Mac can connect.",
                );
            });
            row(ui, pal, "", |ui| {
                ui.checkbox(&mut b.guide_mode, "Guide mode: show each step, don't do it").on_hover_text(
                    "Circles where to click and says what to do; you do it. Nothing is clicked, typed or opened.",
                );
            });
            row(ui, pal, "", |ui| {
                ui.checkbox(&mut b.background_clicks, "Click without moving the mouse").on_hover_text(
                    "Presses a confirmed button or link through Accessibility, so your pointer stays put. \
                     Anything else is still clicked with the pointer.",
                );
            });
            row(ui, pal, "", |ui| {
                ui.checkbox(&mut b.read_pages, "Find buttons on web pages by reading the page").on_hover_text(
                    "Asks Chrome, Brave, Edge, Vivaldi or Safari where a button is: faster and exact. \
                     It only reads the visible tab. Also turn on \"Allow JavaScript from Apple Events\" \
                     in the browser (Chrome: View > Developer; Safari: Develop menu).",
                );
            });
            let lid = self.lid.clone();
            let mut st = lid.lock();
            row(ui, pal, "Lid closed", |ui| {
                let mut on = st.on.unwrap_or(false);
                let resp = ui.add_enabled(!st.busy, egui::Checkbox::new(&mut on, "Keep working with the lid closed"));
                if resp.changed() {
                    st.busy = true;
                    st.error = None;
                    let lid = lid.clone();
                    let ctx = ui.ctx().clone();
                    std::thread::spawn(move || {
                        let res = crate::awake::set_lid_mode(on);
                        let mut st = lid.lock();
                        st.busy = false;
                        st.on = Some(crate::awake::lid_mode());
                        st.error = res.err().map(|e| format!("{e:#}"));
                        ctx.request_repaint();
                    });
                }
            });
            row(ui, pal, "", |ui| {
                let note = if st.busy {
                    "Waiting for your password in the macOS dialog…".to_string()
                } else if let Some(e) = &st.error {
                    format!("Not changed: {e}")
                } else if st.on == Some(true) {
                    "On: the Mac won't sleep at all, even closed in a bag, until you turn this off. \
                     Keep it on power. If your Mac locks when the display turns off, the agent can't \
                     get past the lock screen."
                        .to_string()
                } else {
                    "Off: closing the lid puts the Mac to sleep. Turning it on asks for your admin password \
                     (it runs pmset -a disablesleep 1)."
                        .to_string()
                };
                ui.label(RichText::new(note).size(12.0).color(pal.faint));
            });
        });
    }

    fn overlay_section(&mut self, ui: &mut Ui, pal: &Palette) {
        section(ui, pal, "Overlay");
        let o = &mut self.draft.overlay;
        card(ui, pal, |ui| {
            row(ui, pal, "Colors", |ui| {
                for (name, field) in [("Background", &mut o.background), ("Text", &mut o.text), ("Accent", &mut o.accent)] {
                    let c = parse_hex_color(field).unwrap_or([0, 0, 0, 255]);
                    let mut col = Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]);
                    if egui::color_picker::color_edit_button_srgba(ui, &mut col, egui::color_picker::Alpha::OnlyBlend).changed() {
                        *field = to_hex_color(col.to_srgba_unmultiplied());
                    }
                    ui.label(RichText::new(name).size(12.5).color(pal.muted));
                    ui.add_space(6.0);
                }
            });
            row(ui, pal, "Label size", |ui| {
                ui.add(egui::Slider::new(&mut o.font_size, 10.0..=32.0).suffix(" pt"));
            });
            row(ui, pal, "Marks stay for", |ui| {
                ui.add(egui::Slider::new(&mut o.annotation_seconds, 1.0..=60.0).suffix(" s"));
            });
        });
    }

    fn skills_section(&mut self, ui: &mut Ui, pal: &Palette) {
        section(ui, pal, "Skills");
        let stale = self.skills_read.is_none_or(|t| t.elapsed() > Duration::from_secs(2));
        if stale {
            self.reload_skills();
        }
        card(ui, pal, |ui| {
            row(ui, pal, "Skills", |ui| {
                ui.checkbox(&mut self.draft.skills.enabled, "Let the agent use skills");
            });
            ui.label(
                RichText::new(
                    "Playbooks the agent loads when a task matches (a folder with a SKILL.md). Only names and \
                     descriptions go into the prompt.",
                )
                .size(12.0)
                .color(pal.faint),
            );
            if self.skills.is_empty() {
                ui.label(RichText::new("No skills installed.").size(12.5).color(pal.muted));
            }
            let mut delete: Option<PathBuf> = None;
            let mut toggles: Vec<(String, bool)> = Vec::new();
            ui.add_enabled_ui(self.draft.skills.enabled, |ui| {
                for skill in &self.skills {
                    ui.push_id(&skill.dir, |ui| {
                        ui.horizontal(|ui| {
                            let mut on = !is_disabled(&self.draft.skills.disabled, skill);
                            if ui.checkbox(&mut on, RichText::new(&skill.name).size(13.5).color(pal.text)).changed() {
                                toggles.push((skill.name.clone(), on));
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if self.confirm_delete.as_ref() == Some(&skill.dir) {
                                    if ui.button("Cancel").clicked() {
                                        self.confirm_delete = None;
                                    }
                                    let del = egui::Button::new(RichText::new("Delete").color(pal.on_primary)).fill(pal.danger);
                                    if ui.add(del).clicked() {
                                        delete = Some(skill.dir.clone());
                                    }
                                } else if ui
                                    .small_button("Delete…")
                                    .on_hover_text(skill.dir.display().to_string())
                                    .clicked()
                                {
                                    self.confirm_delete = Some(skill.dir.clone());
                                }
                            });
                        });
                        if !skill.description.is_empty() {
                            ui.horizontal(|ui| {
                                ui.add_space(24.0);
                                ui.add(
                                    egui::Label::new(RichText::new(&skill.description).size(12.0).color(pal.muted)).wrap(),
                                );
                            });
                        }
                    });
                }
            });
            for (name, on) in toggles {
                let d = &mut self.draft.skills.disabled;
                d.retain(|n| !n.eq_ignore_ascii_case(&name));
                if !on {
                    d.push(name);
                }
            }
            if let Some(dir) = delete {
                self.confirm_delete = None;
                let name = self.skills.iter().find(|s| s.dir == dir).map(|s| s.name.clone()).unwrap_or_default();
                match skills::delete(&dir) {
                    Ok(()) => {
                        self.draft.skills.disabled.retain(|n| !n.eq_ignore_ascii_case(&name));
                        self.status = Some((format!("Deleted skill {name}."), true));
                    }
                    Err(e) => self.status = Some((format!("Couldn't delete {name}: {e:#}"), false)),
                }
                self.reload_skills();
            }

            ui.separator();
            if let Some(form) = self.new_skill.as_mut() {
                let mut done = false;
                row(ui, pal, "Name", |ui| {
                    text(ui, &mut form.name, "e.g. expense-reports", 260.0);
                });
                row(ui, pal, "When to use", |ui| {
                    text(ui, &mut form.description, "Filing expense reports in Concur from receipts in Mail", f32::INFINITY);
                });
                row(ui, pal, "Instructions", |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut form.instructions)
                            .hint_text("Step-by-step instructions in Markdown: where to go, what to click, what to check…")
                            .font(body(13.0))
                            .desired_rows(7)
                            .desired_width(f32::INFINITY),
                    );
                });
                row(ui, pal, "", |ui| {
                    let ready = !form.name.trim().is_empty() && !form.description.trim().is_empty();
                    if ui.add_enabled(ready, egui::Button::new("Create skill")).clicked() {
                        match skills::create(&form.name, &form.description, &form.instructions) {
                            Ok(dir) => {
                                let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                                self.status = Some((format!("Created skill {name}."), true));
                                done = true;
                            }
                            Err(e) => self.status = Some((format!("Couldn't create the skill: {e:#}"), false)),
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        done = true;
                    }
                });
                if done {
                    self.new_skill = None;
                    self.reload_skills();
                }
            }
            row(ui, pal, "Import", |ui| {
                text(ui, &mut self.skill_import, "Path to a skill folder or a .md file", 300.0);
                if ui.add_enabled(!self.skill_import.trim().is_empty(), egui::Button::new("Import")).clicked() {
                    match skills::import(&self.skill_import) {
                        Ok(name) => {
                            self.status = Some((format!("Imported skill {name}."), true));
                            self.skill_import.clear();
                        }
                        Err(e) => self.status = Some((format!("Couldn't import: {e:#}"), false)),
                    }
                    self.reload_skills();
                }
            });
            row(ui, pal, "", |ui| {
                if self.new_skill.is_none() && ui.button("New skill").clicked() {
                    self.new_skill = Some(NewSkill::default());
                }
                if ui.button("Open skills folder").on_hover_text(skills::root().display().to_string()).clicked() {
                    open_path(&skills::root());
                }
            });
        });
    }

    fn reload_skills(&mut self) {
        self.skills = skills::list_in(&skills::root(), &[]);
        self.skills_read = Some(Instant::now());
        if self.confirm_delete.as_ref().is_some_and(|d| !self.skills.iter().any(|s| &s.dir == d)) {
            self.confirm_delete = None;
        }
    }

    fn mcp_section(&mut self, ui: &mut Ui, pal: &Palette, shared: &Shared) {
        section(ui, pal, "MCP servers");
        let live = shared.config.read().mcp.servers.clone();
        card(ui, pal, |ui| {
            ui.label(
                RichText::new(
                    "Tools from Model Context Protocol servers, offered to the agent and in chat. \
                     Changes connect when you press Save.",
                )
                .size(12.0)
                .color(pal.faint),
            );
            if self.draft.mcp.servers.is_empty() {
                ui.label(RichText::new("No servers yet. Add one from the catalog below.").size(12.5).color(pal.muted));
            }
            let mut remove: Option<usize> = None;
            let mut connecting = false;
            for (i, s) in self.draft.mcp.servers.iter_mut().enumerate() {
                ui.push_id(("mcp", i), |ui| {
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut s.enabled, RichText::new(&s.name).size(13.5).color(pal.text));
                        let saved = live.iter().any(|l| l == s);
                        let (color, label, error) = if !s.enabled {
                            (pal.faint, "Off".to_string(), false)
                        } else if !saved {
                            (pal.warn, "Save to connect".to_string(), false)
                        } else {
                            match mcp::Hub::global().status(&s.name) {
                                None => (pal.faint, "Not connected".to_string(), false),
                                Some(ServerStatus::Connecting) => {
                                    connecting = true;
                                    (pal.warn, "Connecting…".to_string(), false)
                                }
                                Some(ServerStatus::Ready { tools }) => (
                                    pal.accent,
                                    format!("Ready · {tools} tool{}", if tools == 1 { "" } else { "s" }),
                                    false,
                                ),
                                Some(ServerStatus::Error(e)) => (pal.danger, format!("Error: {e}"), true),
                            }
                        };
                        let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
                        ui.painter().circle_filled(rect.center(), 4.0, color);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Remove").clicked() {
                                remove = Some(i);
                            }
                            if error && ui.small_button("Reconnect").clicked() {
                                mcp::Hub::global().restart(&s.name);
                            }
                            ui.add(
                                egui::Label::new(RichText::new(&label).size(12.0).color(if error { pal.danger } else { pal.muted }))
                                    .truncate(),
                            )
                            .on_hover_text(label.clone());
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        ui.add(egui::Label::new(RichText::new(server_summary(s)).size(11.5).color(pal.faint)).truncate());
                    });
                });
            }
            if connecting {
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
            if let Some(i) = remove {
                let s = self.draft.mcp.servers.remove(i);
                self.status = Some((format!("Removed {}. Press Save to apply.", s.name), true));
            }
        });

        // One-click catalog.
        card(ui, pal, |ui| {
            ui.label(RichText::new("Add from catalog").size(13.5).color(pal.text));
            for p in mcp::PRESETS {
                ui.push_id(p.name, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width((ui.available_width() - 90.0).max(120.0));
                            ui.label(RichText::new(p.title).size(13.0).color(pal.text));
                            ui.add(egui::Label::new(RichText::new(p.about).size(12.0).color(pal.muted)).wrap());
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let added = self.draft.mcp.servers.iter().any(|s| s.name == p.name);
                            let label = if added { "Added" } else { "Add" };
                            if ui.add_enabled(!added, egui::Button::new(label)).clicked() {
                                self.draft.mcp.servers.push(p.config());
                                self.status = Some((format!("Added {}. Press Save to connect.", p.title), true));
                            }
                        });
                    });
                });
            }
        });

        // Custom server and JSON paste.
        card(ui, pal, |ui| {
            let f = &mut self.mcp_form;
            ui.horizontal(|ui| {
                if ui.selectable_label(f.custom_open, "Add custom server").clicked() {
                    f.custom_open = !f.custom_open;
                }
                if ui.selectable_label(f.json_open, "Paste JSON").clicked() {
                    f.json_open = !f.json_open;
                }
            });
            if f.custom_open {
                row(ui, pal, "Name", |ui| {
                    text(ui, &mut f.name, "e.g. github", 220.0);
                });
                row(ui, pal, "Type", |ui| {
                    segmented(
                        ui,
                        pal,
                        &mut f.kind,
                        &[
                            (McpKind::Command, "Command", "A local program that speaks MCP over stdio"),
                            (McpKind::Url, "URL", "A remote server (streamable HTTP)"),
                        ],
                    );
                });
                match f.kind {
                    McpKind::Command => {
                        row(ui, pal, "Command", |ui| {
                            text(ui, &mut f.command_line, "npx -y @modelcontextprotocol/server-github", f32::INFINITY);
                        });
                        row(ui, pal, "Environment", |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut f.env)
                                    .hint_text("KEY=VALUE, one per line (optional)")
                                    .font(body(13.0))
                                    .desired_rows(2)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                    }
                    McpKind::Url => {
                        row(ui, pal, "URL", |ui| {
                            text(ui, &mut f.url, "https://example.com/mcp", f32::INFINITY);
                        });
                        row(ui, pal, "Headers", |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut f.headers)
                                    .hint_text("Authorization: Bearer …, one per line (optional)")
                                    .font(body(13.0))
                                    .desired_rows(2)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                    }
                }
                let mut result: Option<Result<McpServerConfig, String>> = None;
                row(ui, pal, "", |ui| {
                    if ui.button("Add server").clicked() {
                        result = Some(custom_server(f));
                    }
                });
                match result {
                    Some(Ok(server)) if self.draft.mcp.servers.iter().any(|s| s.name == server.name) => {
                        self.status = Some((format!("A server named {} already exists.", server.name), false));
                    }
                    Some(Ok(server)) => {
                        self.status = Some((format!("Added {}. Press Save to connect.", server.name), true));
                        self.draft.mcp.servers.push(server);
                        self.mcp_form = McpForm { custom_open: true, ..Default::default() };
                    }
                    Some(Err(e)) => self.status = Some((e, false)),
                    None => {}
                }
            }
            let f = &mut self.mcp_form;
            if f.json_open {
                ui.add(
                    egui::TextEdit::multiline(&mut f.json)
                        .hint_text("{\"mcpServers\": {\"name\": {\"command\": \"npx\", \"args\": [\"-y\", \"…\"]}}}")
                        .code_editor()
                        .desired_rows(5)
                        .desired_width(f32::INFINITY),
                );
                let mut added: Option<Result<Vec<McpServerConfig>, String>> = None;
                ui.horizontal(|ui| {
                    if ui.add_enabled(!f.json.trim().is_empty(), egui::Button::new("Add servers")).clicked() {
                        added = Some(mcp::parse_json_servers(&f.json).map_err(|e| format!("JSON: {e:#}")));
                    }
                    ui.label(RichText::new("Claude Desktop / Cursor mcpServers format").size(12.0).color(pal.faint));
                });
                match added {
                    Some(Ok(list)) => {
                        let (mut new, mut updated) = (0, 0);
                        for s in list {
                            if let Some(e) = self.draft.mcp.servers.iter_mut().find(|e| e.name == s.name) {
                                *e = s;
                                updated += 1;
                            } else {
                                self.draft.mcp.servers.push(s);
                                new += 1;
                            }
                        }
                        self.mcp_form.json.clear();
                        self.status = Some((format!("Added {new}, updated {updated}. Press Save to connect."), true));
                    }
                    Some(Err(e)) => self.status = Some((e, false)),
                    None => {}
                }
            }
        });
    }

    fn usage_section(&mut self, ui: &mut Ui, pal: &Palette, shared: &Shared) {
        section(ui, pal, "Usage & privacy");
        let hours = shared.ui.lock().usage_hours_this_week;
        let d = &mut self.draft;
        card(ui, pal, |ui| {
            row(ui, pal, "Weekly limit", |ui| {
                ui.add(egui::DragValue::new(&mut d.usage.weekly_limit_hours).range(0.0..=168.0).speed(0.25).suffix(" h"));
                ui.label(
                    RichText::new(if d.usage.weekly_limit_hours > 0.0 {
                        format!("{hours:.1} h used this week")
                    } else {
                        format!("no limit · {hours:.1} h used this week")
                    })
                    .size(12.5)
                    .color(pal.muted),
                );
            });
            row(ui, pal, "Transcripts", |ui| {
                ui.checkbox(&mut d.privacy.save_transcripts, "Keep text transcripts (needed for chat history)");
                ui.checkbox(&mut d.privacy.private_mode, "Private mode: models see only the app in front")
                    .on_hover_text("Other apps' windows are blacked out in every frame sent to a model (the menu bar stays).");
            });
            row(ui, pal, "", |ui| {
                ui.label(
                    RichText::new("Screenshots, video and audio are never saved.")
                        .size(12.0)
                        .color(pal.faint),
                );
            });
            row(ui, pal, "Config file", |ui| {
                ui.add(egui::Label::new(RichText::new(Config::path().display().to_string()).size(12.0).color(pal.faint)).truncate());
            });
        });
    }
}

// ----------------------------------------------------------------------
// Model fields (main, fastest and eyes share them)
// ----------------------------------------------------------------------

fn model_fields(
    ui: &mut Ui,
    pal: &Palette,
    m: &mut ModelConfig,
    salt: &str,
    new_key: &mut String,
    test: &Arc<parking_lot::Mutex<Test>>,
    status: &mut Option<(String, bool)>,
) {
    ui.push_id(salt, |ui| {
        row(ui, pal, "API", |ui| {
            segmented(
                ui,
                pal,
                &mut m.provider,
                &[
                    (Provider::Openai, "OpenAI-compatible", "OpenAI, Ollama, vLLM, LM Studio, OpenRouter, Nebius, Groq, …"),
                    (Provider::Anthropic, "Anthropic", "Anthropic Messages API"),
                ],
            );
        });
        row(ui, pal, "Server URL", |ui| {
            text(ui, &mut m.base_url, "https://api.example.com/v1", f32::INFINITY);
        });
        row(ui, pal, "Model", |ui| {
            text(ui, &mut m.name, "model id", f32::INFINITY);
        });
        row(ui, pal, "", |ui| {
            ui.checkbox(&mut m.vision, "Can see images");
        });
        row(ui, pal, "Tool calls", |ui| {
            segmented(
                ui,
                pal,
                &mut m.tool_protocol,
                &[
                    (ToolProtocol::Native, "Native", "The server's function calling"),
                    (ToolProtocol::Hermes, "Hermes tags", "<tool_call> tags in text; works with any model"),
                ],
            );
        });
        row(ui, pal, "Coordinates", |ui| {
            segmented(
                ui,
                pal,
                &mut m.coordinate_space,
                &[
                    (CoordinateSpace::Image, "Pixels", "Pixels of the image the model was sent (GPT, Claude, Kimi)"),
                    (CoordinateSpace::Normalized1000, "0–1000 grid", "Qwen-VL, UI-TARS"),
                ],
            );
        });
        row(ui, pal, "Limits", |ui| {
            ui.label(RichText::new("max tokens").size(12.5).color(pal.muted));
            ui.add(egui::DragValue::new(&mut m.max_tokens).range(64..=65_536).speed(16));
            ui.add_space(8.0);
            ui.label(RichText::new("temperature").size(12.5).color(pal.muted));
            ui.add(egui::DragValue::new(&mut m.temperature).range(0.0..=2.0).speed(0.01).max_decimals(2));
            ui.add_space(8.0);
            ui.label(RichText::new("timeout").size(12.5).color(pal.muted));
            ui.add(egui::DragValue::new(&mut m.timeout_secs).range(5..=900).suffix(" s"));
        });

        // Keys: where the key comes from, never the key itself.
        row(ui, pal, "API key", |ui| {
            let src = key_source(m.api_key.as_deref(), &m.api_key_env, m.api_key_file.as_deref());
            ui.label(RichText::new(src).size(12.5).color(pal.muted));
        });
        row(ui, pal, "Key variable", |ui| {
            text(ui, &mut m.api_key_env, "OPENAI_API_KEY", 260.0);
        });
        row(ui, pal, "Key file", |ui| {
            opt_text(ui, &mut m.api_key_file, "~/.config/open-skydive/provider.key", f32::INFINITY);
        });
        row(ui, pal, "New key", |ui| {
            ui.add(
                egui::TextEdit::singleline(new_key)
                    .password(true)
                    .hint_text("Paste a new key")
                    .desired_width(260.0),
            );
            if ui.add_enabled(!new_key.trim().is_empty(), egui::Button::new("Save key")).clicked() {
                match write_key_file(&m.base_url, new_key.trim()) {
                    Ok(display) => {
                        m.api_key_file = Some(display.clone());
                        m.api_key = None;
                        *status = Some((format!("Key written to {display}. Press Save to use it."), true));
                    }
                    Err(e) => *status = Some((format!("Couldn't write the key: {e:#}"), false)),
                }
                new_key.clear();
            }
        });
        row(ui, pal, "", |ui| {
            let running = matches!(*test.lock(), Test::Running);
            if ui.add_enabled(!running, egui::Button::new("Test connection")).clicked() {
                *test.lock() = Test::Running;
                let cfg = m.clone();
                let slot = test.clone();
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    let r = crate::llm::list_models(&cfg);
                    *slot.lock() = match r {
                        Ok(list) => Test::Ok(list.len()),
                        Err(e) => Test::Failed(format!("{e:#}")),
                    };
                    ctx.request_repaint();
                });
            }
            match &*test.lock() {
                Test::Idle => {}
                Test::Running => {
                    ui.spinner();
                }
                Test::Ok(n) => {
                    ui.label(RichText::new(format!("Connected · {n} models")).size(12.5).color(pal.accent_text));
                }
                Test::Failed(e) => {
                    ui.add(egui::Label::new(RichText::new(e).size(12.0).color(pal.danger)).wrap());
                }
            }
        });
    });
}

/// Where a key would come from, in words. Never includes the key.
fn key_source(inline: Option<&str>, env: &str, file: Option<&str>) -> String {
    if inline.is_some_and(|k| !k.is_empty()) {
        return "Stored in the config file".into();
    }
    if !env.is_empty() && std::env::var(env).is_ok_and(|k| !k.trim().is_empty()) {
        return format!("From the {env} environment variable");
    }
    if let Some(f) = file.filter(|f| !f.trim().is_empty()) {
        let path = crate::config::expand_home(f);
        return match std::fs::read_to_string(&path) {
            Ok(k) if !k.trim().is_empty() => format!("From {f}"),
            Ok(_) => format!("{f} is empty"),
            Err(_) => format!("{f} not found"),
        };
    }
    "No key (fine for local servers)".into()
}

/// Write a key to `~/.config/open-skydive/<host>.key`, readable only by the
/// user. Returns the path as written in the config (with `~`).
fn write_key_file(base_url: &str, key: &str) -> anyhow::Result<String> {
    let host: String = host_of(base_url)
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '-' })
        .collect();
    let host = if host.trim_matches(['-', '.']).is_empty() { "provider".to_string() } else { host };
    let name = format!("{host}.key");
    let dir = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("no home folder"))?.join(".config/open-skydive");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(&name);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&path)?;
    std::io::Write::write_all(&mut f, key.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(format!("~/.config/open-skydive/{name}"))
}

// ----------------------------------------------------------------------
// Skills and MCP helpers
// ----------------------------------------------------------------------

fn is_disabled(disabled: &[String], skill: &skills::Skill) -> bool {
    let folder = skill.dir.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
    disabled.iter().any(|d| d.eq_ignore_ascii_case(&skill.name) || d.eq_ignore_ascii_case(&folder))
}

/// The server's command line or URL, for display. Values of env vars and
/// headers are never shown (they often hold keys).
fn server_summary(s: &McpServerConfig) -> String {
    let mut out = match (&s.command, &s.url) {
        (Some(cmd), _) => std::iter::once(cmd.as_str())
            .chain(s.args.iter().map(String::as_str))
            .map(|a| if a.is_empty() || a.contains(char::is_whitespace) { format!("\"{a}\"") } else { a.to_string() })
            .collect::<Vec<_>>()
            .join(" "),
        (None, Some(url)) => url.clone(),
        (None, None) => "no command or URL".into(),
    };
    let keys: Vec<&str> = s.env.keys().chain(s.headers.keys()).map(String::as_str).collect();
    if !keys.is_empty() {
        out.push_str(&format!("  ·  {}", keys.join(", ")));
    }
    out
}

/// Build a server from the "Add custom server" form.
fn custom_server(f: &McpForm) -> Result<McpServerConfig, String> {
    let name = f.name.trim();
    if name.is_empty() {
        return Err("Give the server a name.".into());
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("Server names may use letters, digits, - and _ only.".into());
    }
    let mut s = McpServerConfig { name: name.to_string(), ..Default::default() };
    match f.kind {
        McpKind::Command => {
            let mut words = split_command_line(&f.command_line)?.into_iter();
            s.command = Some(words.next().ok_or("Enter the command that starts the server.")?);
            s.args = words.collect();
            s.env = parse_pairs(&f.env, '=', "KEY=VALUE")?;
        }
        McpKind::Url => {
            let url = f.url.trim();
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err("The URL must start with http:// or https://".into());
            }
            s.url = Some(url.to_string());
            s.headers = parse_pairs(&f.headers, ':', "Name: value")?;
        }
    }
    Ok(s)
}

/// Split a command line into words like a shell: whitespace separates,
/// 'single quotes' are literal, "double quotes" allow \" and \\, and a
/// backslash outside quotes escapes the next character.
fn split_command_line(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = line.trim().chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(x) => cur.push(x),
                        None => return Err("Unclosed ' in the command.".into()),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(x @ ('"' | '\\' | '$' | '`')) => cur.push(x),
                            Some(x) => {
                                cur.push('\\');
                                cur.push(x);
                            }
                            None => return Err("Unclosed \" in the command.".into()),
                        },
                        Some(x) => cur.push(x),
                        None => return Err("Unclosed \" in the command.".into()),
                    }
                }
            }
            '\\' => {
                in_word = true;
                if let Some(x) = chars.next() {
                    cur.push(x);
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    Ok(words)
}

/// `KEY=VALUE` (or `Name: value`) lines into a map; blank lines and `#`
/// comments are skipped.
fn parse_pairs(text: &str, sep: char, form: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (k, v) = line.split_once(sep).ok_or_else(|| format!("Write each line as {form}: {line:?}"))?;
        let k = k.trim();
        if k.is_empty() {
            return Err(format!("Missing name in {line:?}"));
        }
        let v = v.trim();
        let v = v
            .strip_prefix('"')
            .and_then(|x| x.strip_suffix('"'))
            .or_else(|| v.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
            .unwrap_or(v);
        out.insert(k.to_string(), v.to_string());
    }
    Ok(out)
}

fn validate(c: &Config) -> Result<(), String> {
    let mut models = vec![("Model", &c.model)];
    if let Some(m) = &c.fastest_model {
        models.push(("Fastest model", m));
    }
    if let Some(m) = &c.eyes {
        models.push(("Eyes", m));
    }
    for (what, m) in models {
        if !(m.base_url.starts_with("http://") || m.base_url.starts_with("https://")) {
            return Err(format!("{what}: the server URL must start with http:// or https://"));
        }
        if m.name.trim().is_empty() {
            return Err(format!("{what}: enter a model name"));
        }
    }
    if c.voice.enabled && c.voice.engine == SpeechEngine::Api && !c.voice.base_url.starts_with("http") {
        return Err("Voice: the server URL must start with http:// or https://".into());
    }
    for (name, v) in [("background", &c.overlay.background), ("text", &c.overlay.text), ("accent", &c.overlay.accent)] {
        if parse_hex_color(v).is_none() {
            return Err(format!("Overlay {name} color must look like #RRGGBB or #RRGGBBAA"));
        }
    }
    if crate::watch::Hotkey::parse(&c.behavior.hotkey).is_none() {
        return Err("Shortcut: use a form like cmd+shift+space".into());
    }
    let mut names = std::collections::HashSet::new();
    for s in &c.mcp.servers {
        if s.name.trim().is_empty() {
            return Err("MCP: every server needs a name".into());
        }
        if !names.insert(s.name.as_str()) {
            return Err(format!("MCP: two servers are named {}", s.name));
        }
        match (&s.command, &s.url) {
            (Some(cmd), _) if !cmd.trim().is_empty() => {}
            (_, Some(url)) if url.starts_with("http://") || url.starts_with("https://") => {}
            (_, Some(_)) => return Err(format!("MCP {}: the URL must start with http:// or https://", s.name)),
            _ => return Err(format!("MCP {}: give a command or a URL", s.name)),
        }
    }
    Ok(())
}

// ----------------------------------------------------------------------
// Layout helpers
// ----------------------------------------------------------------------

fn column(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let avail = ui.available_width();
    let w = avail.min(COLUMN);
    let pad = ((avail - w) / 2.0).max(20.0);
    ui.horizontal_top(|ui| {
        ui.add_space(pad);
        ui.vertical(|ui| {
            ui.set_width(w.min(avail - 2.0 * pad));
            add(ui);
        });
    });
}

fn card(ui: &mut Ui, pal: &Palette, add: impl FnOnce(&mut Ui)) {
    Frame::NONE
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.surface_stroke))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            add(ui);
        });
    ui.add_space(6.0);
}

fn row(ui: &mut Ui, pal: &Palette, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(vec2(LABEL_W, 26.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_size(vec2(LABEL_W, 26.0));
            ui.label(RichText::new(label).size(13.0).color(pal.muted));
        });
        add(ui);
    });
}

fn text(ui: &mut Ui, value: &mut String, hint: &str, width: f32) {
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint.to_string())
            .font(body(13.5))
            .desired_width(width)
            .margin(Margin::symmetric(8, 5)),
    );
}

fn opt_text(ui: &mut Ui, value: &mut Option<String>, hint: &str, width: f32) {
    let mut s = value.clone().unwrap_or_default();
    text(ui, &mut s, hint, width);
    *value = (!s.trim().is_empty()).then_some(s);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_source_never_leaks_key() {
        let s = key_source(Some("sk-secret"), "X", None);
        assert!(!s.contains("sk-secret"));
        assert_eq!(key_source(None, "OPEN_SKYDIVE_TEST_UNSET_VAR", None), "No key (fine for local servers)");
    }

    #[test]
    fn validation() {
        let mut c = Config::default();
        assert!(validate(&c).is_ok());
        c.model.base_url = "localhost:1234".into();
        assert!(validate(&c).is_err());
        c.model.base_url = "http://localhost:1234/v1".into();
        c.overlay.accent = "blue".into();
        assert!(validate(&c).is_err());
        c.overlay.accent = "#3B82F6".into();
        assert!(validate(&c).is_ok());
        c.mcp.servers.push(McpServerConfig { name: "a".into(), url: Some("ftp://x".into()), ..Default::default() });
        assert!(validate(&c).is_err());
        c.mcp.servers[0].url = Some("https://x.dev/mcp".into());
        assert!(validate(&c).is_ok());
        c.mcp.servers.push(McpServerConfig { name: "a".into(), command: Some("npx".into()), ..Default::default() });
        assert!(validate(&c).is_err());
    }

    #[test]
    fn splits_command_lines() {
        let s = |l: &str| split_command_line(l).unwrap();
        assert_eq!(s("npx -y @playwright/mcp@latest"), ["npx", "-y", "@playwright/mcp@latest"]);
        assert_eq!(s("  uvx   tool  "), ["uvx", "tool"]);
        assert_eq!(s(r#"node "/Users/me/My Server/index.js" --flag='a b'"#), ["node", "/Users/me/My Server/index.js", "--flag=a b"]);
        assert_eq!(s(r#"cmd "say \"hi\"" 'it''s' a\ b"#), ["cmd", "say \"hi\"", "its", "a b"]);
        assert_eq!(s(r#"x "" y"#), ["x", "", "y"]);
        assert!(s("").is_empty());
        assert!(split_command_line("echo 'oops").is_err());
        assert!(split_command_line("echo \"oops").is_err());
    }

    #[test]
    fn custom_server_form() {
        let f = McpForm {
            name: "gh".into(),
            command_line: "npx -y @modelcontextprotocol/server-github".into(),
            env: "GITHUB_TOKEN=abc\n\n# comment\nexport OTHER=\"x y\"".into(),
            ..Default::default()
        };
        let s = custom_server(&f).unwrap();
        assert_eq!(s.command.as_deref(), Some("npx"));
        assert_eq!(s.args, ["-y", "@modelcontextprotocol/server-github"]);
        assert_eq!(s.env["GITHUB_TOKEN"], "abc");
        assert_eq!(s.env["OTHER"], "x y");
        assert!(!server_summary(&s).contains("abc"));

        let f = McpForm {
            name: "remote".into(),
            kind: McpKind::Url,
            url: "https://mcp.example.com/mcp".into(),
            headers: "Authorization: Bearer t0k:en".into(),
            ..Default::default()
        };
        let s = custom_server(&f).unwrap();
        assert_eq!(s.headers["Authorization"], "Bearer t0k:en");
        assert!(custom_server(&McpForm { name: "bad name".into(), ..Default::default() }).is_err());
        assert!(custom_server(&McpForm { name: "x".into(), env: "NOEQUALS".into(), command_line: "a".into(), ..Default::default() }).is_err());
    }
}
