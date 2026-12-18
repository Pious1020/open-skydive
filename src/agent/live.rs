//! Live sessions with a realtime model: the screen streams to the model as
//! video and the microphone as audio, continuously, while the model talks
//! and acts. Tool calls run through the same executor (and the same review
//! and safety checks) as the turn-based agent. Audio and frames stay in
//! memory and are never stored.

use super::{After, Agent};
use crate::config::{CoordinateSpace, RealtimeProvider};
use crate::control::Controller;
use crate::realtime::player::Player;
use crate::realtime::{self, Input, Output};
use crate::shared::{Caption, FeedKind, Status};
use crossbeam_channel::{select, tick};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// How a live call ended.
enum CallEnd {
    /// The user hung up (turned the microphone off) or the app is closing.
    HungUp,
    /// It could not start, or it dropped: the reason, for the user.
    Failed(String),
}
impl Agent {
    pub(super) fn live(&mut self) {
        self.hangup = false;
        let end = self.call();
        self.hangup = false;
        self.shared.stop.store(false, Ordering::SeqCst);
        if let CallEnd::Failed(why) = end {
            // Don't leave the microphone on with the call gone: phrases would
            // quietly go to the turn-based agent and its other voice.
            log::info!("live: call ended on its own: {why}");
            let mut ui = self.shared.ui.lock();
            ui.notices.retain(|n| !n.starts_with("The live call"));
            ui.notices.push(format!("The live call ended: {why}. The microphone is off; click it to call again."));
            ui.mic_off = true;
            drop(ui);
            self.shared.repaint();
        }
    }

    /// Stop (the chat's stop button, Escape, the hotkey) during a call:
    /// silence the model now and drop the rest of its turn, words and
    /// actions. The call stays open.
    fn halt(&self, player: Option<&Player>, turn_open: bool, halted: &mut bool) {
        self.shared.stop.store(false, Ordering::SeqCst);
        if let Some(p) = player {
            p.flush();
        }
        crate::speech::set_live_playing(false);
        if turn_open && !*halted {
            *halted = true;
            log::info!("live: stopped by the user");
            self.shared.push_feed(FeedKind::System, "Stopped.");
        }
        if !matches!(self.shared.status(), Status::Review(_) | Status::Paused) {
            self.shared.set_status(Status::Listening);
        }
    }

    fn call(&mut self) -> CallEnd {
        let cfg = self.cfg();
        let mut rt = cfg.realtime.clone();
        if rt.language.as_deref().is_none_or(|l| l.trim().is_empty()) {
            rt.language = Some(cfg.voice.language.clone().filter(|l| !l.trim().is_empty()).unwrap_or_else(|| "en-US".into()));
        }
        if !crate::capture::LiveFeed::screen_access(true) {
            self.shared.push_feed(
                FeedKind::Error,
                "Open Skydive can't see your screen yet. Turn it on in System Settings → Privacy & \
                 Security → Screen Recording, then reopen Open Skydive.",
            );
            return CallEnd::Failed("Screen Recording is off for Open Skydive".into());
        }
        if self.ctl.is_none() {
            match Controller::new(self.shared.clone()) {
                Ok(c) => self.ctl = Some(c),
                Err(e) => {
                    self.shared
                        .push_feed(FeedKind::Error, format!("{e:#}. Grant Accessibility permission and try again."));
                    return CallEnd::Failed("Accessibility is off for Open Skydive".into());
                }
            }
        }

        // The model sees the frames we send: point in their space.
        self.feed.set_active(true);
        let first = self.feed.wait_newer_than(Instant::now() - Duration::from_secs(1), Duration::from_secs(3));
        let Some(first) = first else {
            self.shared.push_feed(FeedKind::Error, "No screen frames for the live session.");
            self.feed.set_active(false);
            return CallEnd::Failed("no screen frames arrived".into());
        };
        self.frame_size = (first.width, first.height);
        self.coord_space = match rt.provider {
            RealtimeProvider::Gemini => CoordinateSpace::Normalized1000,
            RealtimeProvider::OpenAi => CoordinateSpace::Image,
            // DeepSeek-V4.1 points on a 0-1000 grid (measured: clicks land
            // on 0-1000 coordinates of the frame).
            RealtimeProvider::Local => CoordinateSpace::Normalized1000,
        };
        self.sync_extensions(&cfg);
        let screen = self.ctl.as_ref().map(|c| c.screen_size()).unwrap_or((1440, 900));
        let (system, specs) = setup(&cfg, screen, self.frame_size, self.coord_space);

        self.shared.set_status(Status::Thinking);
        let (tx, rx) = match realtime::connect(&rt, &system, &specs) {
            Ok(c) => c,
            Err(e) => {
                log::warn!("live: could not connect: {e:#}");
                self.shared.push_feed(FeedKind::Error, format!("Live session: {e:#}"));
                self.feed.set_active(false);
                self.shared.set_status(Status::Idle);
                return CallEnd::Failed(drop_reason(&format!("{e:#}")));
            }
        };
        // The local tick model gets the named controls on screen with each screenshot
        // (scanned off this loop), so it picks elements rather than guessing pixels.
        let tick_model = rt.provider == RealtimeProvider::Local;
        let scan = tick_model.then(|| element_scanner(tx.clone(), screen));
        let player = match Player::new() {
            Ok(p) => Some(p),
            Err(e) => {
                self.shared.push_feed(FeedKind::Error, format!("Speaker: {e:#}"));
                None
            }
        };
        let (mic_tx, mic_rx) = crossbeam_channel::bounded::<(Vec<f32>, u32)>(256);
        *self.shared.mic_tap.lock() = Some(mic_tx);
        self.shared.live.store(true, Ordering::SeqCst);
        self.shared.running.store(true, Ordering::SeqCst);
        self.shared.agent_acted.store(false, Ordering::SeqCst);
        self.shared.stop.store(false, Ordering::SeqCst);
        self.usage.begin();
        log::info!("live: session started ({:?}, {})", rt.provider, rt.model.as_deref().unwrap_or(realtime::default_model(rt.provider)));
        if self.live_typed {
            self.shared.push_feed(FeedKind::System, "Live: I can see your screen. Type to steer; Esc Esc ends it.");
        } else {
            self.shared.push_feed(FeedKind::System, "Live: I can see your screen and hear you.");
        }
        self.shared.set_status(Status::Listening);
        if let Some(t) = self.live_first.take() {
            // the screen first, so the model's first look is at it, not a guess
            if let Some(s) = &scan {
                let _ = s.try_send(());
            }
            let _ = tx.send(Input::Frame(first.jpeg.to_vec()));
            *self.shared.request.lock() = t.clone();
            self.shared.push_feed(FeedKind::User, t.clone());
            self.log("user", &t);
            let _ = tx.send(Input::Text(t));
        }

        let fps = if rt.frames_per_second > 0.0 { rt.frames_per_second } else { 1.0 };
        let frame_every = Duration::from_secs_f32(1.0 / fps.clamp(0.2, 4.0));
        let mut last_frame_at = Instant::now() - Duration::from_secs(10);
        // The capture time of the last frame sent: a still screen is not
        // sent again (each frame costs the model context).
        let mut last_captured = Instant::now() - Duration::from_secs(10);
        let mut last_frame_sent = Instant::now() - Duration::from_secs(10);
        let mut user_text = String::new();
        let mut model_text = String::new();
        let ticker = tick(Duration::from_millis(50));
        // The model is in the middle of a turn (speaking or acting).
        let mut turn_open = false;
        // The user cut the model off: drop the rest of that turn's audio
        // until the server confirms (interrupted / turn complete).
        let mut muted_since: Option<Instant> = None;
        // The agent's on-screen cursor shows while it uses the mouse, then
        // fades so it doesn't sit over the user's own pointer.
        let mut cursor_used_at: Option<Instant> = None;
        // Stop was pressed mid-turn: drop the rest of that turn.
        let mut halted = false;
        let mut hung_up = false;
        let mut last_error: Option<String> = None;
        let mut stuck = StuckClicks::default();
        let mut reclick = Reclick::default();
        let mut scrolls = ScrollRun::default();
        let mut aim = AimCheck::default();
        let mut glide = Glide::default();
        // An action in the model's current batch opened a new window or
        // page: the rest of that batch was planned blind, so it waits.
        let mut batch_jumped = false;
        // The last `done` hasn't been followed by any action: another one
        // would only repeat the summary out loud.
        let mut done_reported = false;
        let mut wrapup = Wrapup::default();
        // Why the last step may not have worked: `done` is held once while
        // this is set, so the model looks before it says it finished.
        let mut doubt = Doubt::default();
        // The screen just before the last action, for the done check.
        let mut before_last: Option<std::sync::Arc<Vec<u8>>> = None;
        // A stronger model to ask when the call gets stuck.
        // The local tick model answers in one-line commands with no `point`/`find`/`think`
        // tools, and its advisor would be the same local model: those helpers are off for it.
        let mut desk = crate::advisor::Desk::new(if tick_model { None } else { crate::advisor::Advisor::new(&cfg) });
        if let Some(name) = desk.name() {
            log::info!("live: advisor is {name}");
        }
        let _ = crate::speech::take_live_barge();

        'session: loop {
            select! {
                recv(mic_rx) -> m => {
                    if let Ok((samples, rate)) = m {
                        let _ = tx.send(Input::Audio(samples, rate));
                    }
                }
                recv(rx) -> out => match out {
                    Ok(Output::Ready) => {}
                    Ok(Output::Audio(pcm, rate)) => {
                        turn_open = true;
                        if self.shared.stop_requested() {
                        glide.stop();
                        self.halt(player.as_ref(), true, &mut halted);
                        }
                        if halted || aim.active() {
                            continue 'session;
                        }
                        if muted_since.is_some_and(|t| t.elapsed() < Duration::from_secs(4)) {
                            continue 'session;
                        }
                        muted_since = None;
                        if !wrapup.allows() {
                            continue 'session;
                        }
                        if let Some(p) = &player {
                            p.play(&pcm, rate);
                            crate::speech::set_live_playing(true);
                        }
                    }
                    Ok(Output::Interrupted) => {
                        log::info!("live: model interrupted");
                        turn_open = false;
                        batch_jumped = false;
                        halted = false;
                        muted_since = None;
                        if let Some(p) = &player {
                            p.flush();
                        }
                        self.shared.set_status(Status::Listening);
                    }
                    Ok(Output::UserTranscript { text, done }) => {
                        if !text.trim().is_empty() && glide.stop() {
                            log::info!("live: stopped scrolling: the user spoke");
                        }
                        if done {
                            user_text = text;
                        } else {
                            user_text.push_str(&text);
                        }
                        self.shared.ui.lock().live_partial = user_text.clone();
                        if done && !user_text.trim().is_empty() {
                            // A new request: whatever Stop cut off is over.
                            halted = false;
                            wrapup.user();
                            self.repeats.user_asked(&user_text);
                            doubt.user();
                            reclick = Reclick::default();
                            aim.cancel();
                            let t = std::mem::take(&mut user_text);
                            desk.user(&t);
                            *self.shared.request.lock() = desk.request().to_string();
                            self.shared.ui.lock().live_partial.clear();
                            self.shared.push_feed(FeedKind::User, t.trim().to_string());
                            self.log("user", t.trim());
                        }
                        self.shared.repaint();
                    }
                    Ok(Output::ModelTranscript { text, done }) => {
                        // (Not a sign the turn is open: transcripts can
                        // arrive after the turn is complete.)
                        if !done {
                            crate::speech::note_live_said(&text);
                        }
                        if done {
                            model_text = text;
                        } else {
                            model_text.push_str(&text);
                        }
                        if done && aim.active() {
                            // Said during an aim check: not for the user.
                            model_text.clear();
                            continue 'session;
                        }
                        if done && !model_text.trim().is_empty() {
                            let t = std::mem::take(&mut model_text);
                            let t = t.trim().to_string();
                            let heard = wrapup.allows();
                            wrapup.line();
                            if !heard {
                                log::info!("live: not repeating after the task: {}", clip(&t, 120));
                                continue 'session;
                            }
                            self.shared.push_feed(FeedKind::Assistant, t.clone());
                            self.log("assistant", &t);
                            let secs = (3.0 + t.chars().count() as f32 / 14.0).min(12.0);
                            self.shared.ui.lock().captions.push(Caption {
                                text: t,
                                created: Instant::now(),
                                ttl: Duration::from_secs_f32(secs),
                            });
                            self.shared.repaint();
                        }
                    }
                    Ok(Output::ToolCall(call)) => {
                        log::info!("live: tool call {} {}", call.name, call.args);
                        if realtime::take_cancelled(&call.id) {
                            log::info!("live: skipped {}: the model cancelled it", call.name);
                            continue 'session;
                        }
                        turn_open = true;
                        // Stop may be waiting in the other channel: honour it first.
                        if self.shared.stop_requested() {
                        glide.stop();
                        self.halt(player.as_ref(), true, &mut halted);
                        }
                        if halted {
                            let output = "cancelled: the user pressed Stop. Don't continue; wait for their next request.";
                            let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output: output.into() });
                            continue 'session;
                        }
                        self.shared.stop.store(false, Ordering::SeqCst);
                        // Each action is a fresh request from the call; the
                        // user using their own mouse earlier doesn't block it.
                        self.shared.takeover.store(false, Ordering::SeqCst);
                        self.shared.voice_paused.store(false, Ordering::SeqCst);
                        if self.shared.status() == Status::Paused {
                            self.shared.set_status(Status::Listening);
                        }
                        if matches!(call.name.as_str(), "click" | "move_mouse" | "drag" | "scroll") {
                            if cursor_used_at.is_none()
                                && let Some(c) = &self.ctl
                            {
                                // Glide from where the user's pointer is.
                                let (x, y) = c.cursor();
                                self.shared.set_agent_pos(x, y);
                            }
                            self.shared.agent_cursor_visible.store(true, Ordering::SeqCst);
                            cursor_used_at = Some(Instant::now());
                        }
                        if call.name == "find" {
                            let target = call.args.get("target").and_then(|v| v.as_str()).unwrap_or("").to_string();
                            let t = Instant::now();
                            let aim = match (call.args.get("x").and_then(|v| v.as_f64()), call.args.get("y").and_then(|v| v.as_f64())) {
                                (Some(x), Some(y)) => Some((x, y)),
                                _ => None,
                            };
                            let (output, found) = self.find_result(&target, desk.request(), aim);
                            log::info!("live: find {target:?} -> {output} in {} ms", t.elapsed().as_millis());
                            crate::timings::record(&crate::timings::Entry {
                                at: crate::timings::now(),
                                live: true,
                                tool: "find".into(),
                                target: target.clone(),
                                ms: t.elapsed().as_millis() as u64,
                                outcome: if found { "found" } else { "not found" }.into(),
                                via: None,
                            });
                            let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output });
                            continue 'session;
                        }
                        if call.name == "point" || (aim.active() && call.name == "click") {
                            let at = match (call.args.get("x").and_then(|v| v.as_f64()), call.args.get("y").and_then(|v| v.as_f64())) {
                                (Some(x), Some(y)) => Some((x, y)),
                                _ => None,
                            };
                            let output = if aim.active() {
                                aim.answer(at)
                            } else {
                                let target = call.args.get("target").and_then(|v| v.as_str()).unwrap_or("");
                                self.point_result(at, target)
                            };
                            log::info!("live: {} {} -> {}", call.name, call.args, output);
                            let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output });
                            continue 'session;
                        }
                        if aim.active() {
                            let output = "not run: an aim check is running; you'll be asked again in a moment.";
                            let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output: output.into() });
                            continue 'session;
                        }
                        if call.name == "think" {
                            let q = call.args.get("question").and_then(|v| v.as_str()).unwrap_or("what next?").to_string();
                            let jpeg = self.feed.latest().map(|f| f.jpeg);
                            let advice = desk.consult(crate::advisor::Trouble::Asked(q), jpeg.as_ref().map(|j| j.as_slice()));
                            let output = if !advice.is_empty() {
                                advice.trim_start().to_string()
                            } else if desk.name().is_none() {
                                "no advisor is set up: decide from the newest frame yourself.".to_string()
                            } else {
                                "no advice this time: decide from the newest frame yourself.".to_string()
                            };
                            let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output });
                            continue 'session;
                        }
                        let planned = crate::tools::parse(&call).ok();
                        let acts = planned.as_ref().is_some_and(|p| p.action.is_input());
                        let is_done = call.name == "done";
                        if let Some(output) = batch_gate(acts, is_done, batch_jumped, done_reported) {
                            log::info!("live: held back {} ({})", call.name, if is_done { "done already" } else { "planned blind" });
                            let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output: output.into() });
                            continue 'session;
                        }
                        if acts && glide.stop() {
                            log::info!("live: stopped scrolling: the model acted again");
                        }
                        if let Some(crate::tools::Action::Scroll { x, y, dx, dy }) = planned.as_ref().map(|p| &p.action)
                            && keeps_scrolling(&call.args)
                        {
                            let (sx, sy) = self.to_screen(*x, *y);
                            let (gx, gy) = glide_step(*dx, *dy);
                            let shared = self.shared.clone();
                            glide.start(move || {
                                let mut ctl = Controller::new(shared).ok();
                                let mut first = true;
                                move || {
                                    let Some(c) = ctl.as_mut() else { return false };
                                    // The user moved the mouse away: theirs now.
                                    let (cx, cy) = c.cursor();
                                    if !first && ((cx - sx).pow(2) + (cy - sy).pow(2)) > 40 * 40 {
                                        log::info!("live: stopped scrolling: the user moved the mouse");
                                        return false;
                                    }
                                    first = false;
                                    // Model: dy > 0 = up. enigo: positive = down.
                                    c.scroll(sx, sy, gx, -gy).is_ok()
                                }
                            });
                            log::info!("live: scrolling by itself, {gy} a step");
                            done_reported = false;
                            wrapup.action();
                            let output = "scrolling by itself now; it stops when the user speaks or you act again. \
                                          Don't call scroll again to continue (only with a new dy to change speed); \
                                          stay quiet and wait.";
                            let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output: output.into() });
                            continue 'session;
                        }
                        // A decider model looks at the screen before a doubtful
                        // done: it lets it through, holds it, or leaves it
                        // to the rule below.
                        let dcfg = if is_done && doubt.wants_look() { self.shared.config.read().decider.clone() } else { None };
                        if let Some(dcfg) = dcfg
                            && let Some(f) = self.feed.latest()
                        {
                            let summary = call.args.get("summary").and_then(|v| v.as_str()).unwrap_or("");
                            let p = crate::decider::finished(&dcfg, desk.request(), summary, &f.jpeg, before_last.as_deref().map(|v| v.as_slice()));
                            match crate::decider::done_call(p) {
                                crate::decider::DoneCall::Pass => {
                                    log::info!("live: done let through: the screen shows it");
                                    doubt.looked();
                                }
                                crate::decider::DoneCall::Hold => {
                                    log::info!("live: held back done: the screen doesn't show it");
                                    doubt.looked();
                                    crate::lessons::note(crate::lessons::Mistake::EarlyDone);
                                    let output = "not finished: the newest frame doesn't show it done (checked by \
                                                  looking at the screen). Look at it: finish or fix the task, \
                                                  then call done again. If it really is done, call done again.";
                                    let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output: output.into() });
                                    continue 'session;
                                }
                                crate::decider::DoneCall::Rules => {}
                            }
                        }
                        if is_done
                            && let Some(why) = doubt.hold_done()
                        {
                            log::info!("live: held back done ({why})");
                            crate::lessons::note(crate::lessons::Mistake::EarlyDone);
                            let jpeg = self.feed.latest().map(|f| f.jpeg);
                            let advice = desk.consult(crate::advisor::Trouble::Unsure(why.into()), jpeg.as_ref().map(|j| j.as_slice()));
                            let output = format!(
                                "not finished: {why}. Look at the newest frame and make sure the task really \
                                 happened; fix it if not. If it is done, call done again.{advice}"
                            );
                            let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output });
                            continue 'session;
                        }
                        let click_at = match planned.as_ref().map(|p| &p.action) {
                            Some(crate::tools::Action::Click { at: Some(p), .. }) => Some(*p),
                            _ => None,
                        };
                        // Opening an app, page or compose window takes a
                        // moment to show: wait for it rather than for calm.
                        let opens = matches!(
                            planned.as_ref().map(|p| &p.action),
                            Some(
                                crate::tools::Action::OpenApp { .. }
                                    | crate::tools::Action::OpenUrl { .. }
                                    | crate::tools::Action::ComposeEmail { .. }
                                    | crate::tools::Action::QuitApp { .. }
                            )
                        );
                        if let Some(output) = scrolls.check(&call.name, Instant::now()) {
                            log::info!("live: held a scroll: {} in a row", ScrollRun::MAX + 1);
                            let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output });
                            continue 'session;
                        }
                        // The same click right after one that worked would undo
                        // a toggle (lichess's game buttons, play/pause).
                        if let Some(p) = click_at {
                            let target = call.args.get("target").and_then(|v| v.as_str()).unwrap_or("");
                            if let Some(output) = reclick.check(target, p, Instant::now()) {
                                log::info!("live: held back a repeat click on {target:?}");
                                let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output });
                                continue 'session;
                            }
                        }
                        // First click on a screen that nothing can confirm: check
                        // the model's aim on that screen first.
                        if !tick_model
                            && let Some(p) = click_at
                            && let Some(target) = call.args.get("target").and_then(|v| v.as_str())
                            && let Some(marks) = self.aim_marks(p, target, aim.checked.as_deref())
                            && aim.start(&marks.0, target, marks.1)
                        {
                            log::info!("live: aim check on {:?} before clicking {target:?}", marks.0);
                            let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output: HELD_FOR_AIM.into() });
                            continue 'session;
                        }
                        // Clicking again where clicks just did nothing: refuse.
                        if let Some(p) = click_at
                            && stuck.refuses(p)
                        {
                            log::info!("live: refused a third click on a spot that did nothing ({:.0}, {:.0})", p.0, p.1);
                            if let Some(t) = call.args.get("target").and_then(|v| v.as_str()).filter(|t| !t.trim().is_empty()) {
                                crate::lessons::note(crate::lessons::Mistake::DeadClick { target: t.to_string() });
                            }
                            let jpeg = self.feed.latest().map(|f| f.jpeg);
                            let advice = desk.consult(crate::advisor::Trouble::Stuck, jpeg.as_ref().map(|j| j.as_slice()));
                            let output = format!(
                                "refused: the last two clicks here didn't change the screen, so this spot is \
                                 wrong. Look at the newest frame, find the exact element, and click a \
                                 different spot (or use a keyboard shortcut).{advice}"
                            );
                            desk.step(&call.name, &call.args.to_string(), &output);
                            let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output });
                            continue 'session;
                        }
                        let before = self.feed.latest();
                        if matches!(
                            call.name.as_str(),
                            "click" | "type_text" | "key" | "scroll" | "drag" | "move_mouse" | "compose_email" | "open_url" | "open_app"
                        ) {
                            before_last = before.as_ref().map(|f| f.jpeg.clone());
                        }
                        let acted_at = Instant::now();
                        let (result, after) = self.execute(&call);
                        log::info!("live: {} -> {}", call.name, clip(&result, 200));
                        // Typed during a review: it cancelled the action and
                        // is the user's new direction.
                        for t in std::mem::take(&mut self.pending) {
                            wrapup.user();
                            self.repeats.user_asked(&t);
                            doubt.user();
                            reclick = Reclick::default();
                            aim.cancel();
                            desk.user(&t);
                            *self.shared.request.lock() = desk.request().to_string();
                            self.shared.push_feed(FeedKind::User, t.clone());
                            self.log("user", &t);
                            let _ = tx.send(Input::Text(t));
                        }
                        if self.hangup {
                            hung_up = true;
                            break 'session;
                        }
                        let mut output = match after {
                            After::Finish => format!("{result} (finished; no need to say anything more)"),
                            _ => result,
                        };
                        // Let the model see what the action did before it
                        // acts again: wait for the screen to settle and send
                        // that frame ahead of the result.
                        if acts && output.starts_with("ok") {
                            // A click is judged by whether the screen reacts
                            // within a few seconds (pages can be slow); other
                            // input (typing, tab) barely changes the screen,
                            // so it only waits for it to settle.
                            let feed = &self.feed;
                            let seen = while_listening(|| match (&before, click_at) {
                                (Some(b), None) if opens => {
                                    let (f, changed) = feed.wait_reaction(
                                        b,
                                        acted_at,
                                        CHANGE_MIN,
                                        Duration::from_millis(4000),
                                        Duration::from_millis(1200),
                                    );
                                    f.map(|f| (f, changed))
                                }
                                (Some(b), Some(_)) => {
                                    let (f, changed) = feed.wait_reaction(
                                        b,
                                        acted_at,
                                        CHANGE_MIN,
                                        Duration::from_millis(2500),
                                        Duration::from_millis(1200),
                                    );
                                    f.map(|f| (f, changed))
                                }
                                _ => feed.wait_settled(acted_at, Duration::from_millis(1500)).map(|f| {
                                    let changed = before.as_ref().is_none_or(|b| f.difference(b) >= CHANGE_MIN);
                                    (f, changed)
                                }),
                            }, &mic_rx, &tx);
                            if let Some((f, changed)) = seen {
                                if before.as_ref().is_some_and(|b| f.difference(b) >= BIG_CHANGE) {
                                    batch_jumped = true;
                                }
                                self.frame_size = (f.width, f.height);
                                last_frame_at = f.at;
                                last_captured = f.captured;
                                last_frame_sent = Instant::now();
                                if let Some(s) = &scan {
                                    let _ = s.try_send(());
                                }
                                let _ = tx.send(Input::Frame(f.jpeg.to_vec()));
                                doubt.step(click_at.is_some(), changed);
                                if click_at.is_some() {
                                    doubt.confirmed(!output.contains("couldn't be confirmed"));
                                }
                                if let Some(p) = click_at {
                                    stuck.record(p, changed);
                                    let target = call.args.get("target").and_then(|v| v.as_str()).unwrap_or("");
                                    reclick.record(target, p, changed, Instant::now());
                                    if !changed {
                                        log::info!("live: click at ({:.0}, {:.0}) changed nothing", p.0, p.1);
                                        output.push_str(
                                            "; but the screen barely changed in 2.5 seconds. Fine if it was a \
                                             small change (a text box getting the cursor: type next; a \
                                             checkbox); otherwise the click probably missed, so check the \
                                             newest frame before trying again.",
                                        );
                                    }
                                } else if opens && !changed {
                                    output.push_str(
                                        "; nothing has appeared on screen yet (it may still be loading). Don't \
                                         open it again; look at the newest frame before the next step.",
                                    );
                                } else if changed {
                                    stuck.reset();
                                }
                            }
                        } else {
                            // Show the new screen right after acting.
                            last_frame_sent = Instant::now() - frame_every;
                        }
                        if acts {
                            done_reported = false;
                            wrapup.action();
                        }
                        if output.starts_with("not clicked") {
                            doubt.refused();
                            let jpeg = self.feed.latest().map(|f| f.jpeg);
                            let advice = desk.consult(
                                crate::advisor::Trouble::Refused(clip(&output, 200)),
                                jpeg.as_ref().map(|j| j.as_slice()),
                            );
                            output.push_str(&advice);
                        }
                        desk.step(&call.name, &call.args.to_string(), &output);
                        if is_done {
                            done_reported = true;
                            wrapup.done();
                        }
                        let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output });
                        if !matches!(self.shared.status(), Status::Review(_) | Status::Paused) {
                            self.shared.set_status(Status::Listening);
                        }
                    }
                    Ok(Output::CallsEnd) => {
                        // The next calls are planned after seeing these
                        // results (and the screens that came with them).
                        batch_jumped = false;
                    }
                    Ok(Output::Restarted) => {
                        log::info!("live: reconnected on a fresh session");
                        turn_open = false;
                        batch_jumped = false;
                        halted = false;
                        muted_since = None;
                        match desk.resume().filter(|_| !done_reported) {
                            Some(text) => {
                                log::info!("live: carrying on with the request on the fresh session");
                                self.shared.push_feed(FeedKind::System, "Live call reconnected; carrying on.");
                                let _ = tx.send(Input::Text(text));
                            }
                            None => self
                                .shared
                                .push_feed(FeedKind::System, "Live call reconnected. Say again what you need."),
                        }
                    }
                    Ok(Output::ContextTrimmed { from, to }) => {
                        match desk.memo() {
                            Some(memo) => {
                                log::info!("live: context trimmed ({from} -> {to} tokens); the request goes back with the next result");
                                let _ = tx.send(Input::Note(memo));
                            }
                            None => log::info!("live: context trimmed ({from} -> {to} tokens); no request to remind it of"),
                        }
                    }
                    Ok(Output::TurnComplete) => {
                        log::info!("live: turn complete");
                        if let Some(next) = aim.next() {
                            log::info!("live: aim check: {}", clip(&next, 120));
                            let _ = tx.send(Input::Text(next));
                        }
                        turn_open = false;
                        batch_jumped = false;
                        halted = false;
                        muted_since = None;
                        if !matches!(self.shared.status(), Status::Review(_) | Status::Paused) {
                            self.shared.set_status(Status::Listening);
                        }
                    }
                    Ok(Output::Notice(n)) => {
                        log::info!("live: notice: {n}");
                        self.shared.push_feed(FeedKind::System, n);
                    }
                    Ok(Output::Error(e)) => {
                        let e = crate::redact::redact(&e);
                        log::warn!("live: error {e}");
                        last_error = Some(e.clone());
                        self.shared.push_feed(FeedKind::Error, format!("Live session: {e}"));
                    }
                    Ok(Output::Closed) | Err(_) => break 'session,
                },
                recv(self.rx) -> cmd => match cmd {
                    Ok(super::AgentCmd::Live(false)) | Ok(super::AgentCmd::NewSession) | Err(_) => {
                        hung_up = true;
                        break 'session;
                    }
                    Ok(super::AgentCmd::Message(t)) | Ok(super::AgentCmd::Chat(t)) => {
                        halted = false;
                        wrapup.user();
                        self.repeats.user_asked(&t);
                        doubt.user();
                        reclick = Reclick::default();
                        aim.cancel();
                        desk.user(&t);
                        *self.shared.request.lock() = desk.request().to_string();
                        self.shared.push_feed(FeedKind::User, t.clone());
                        self.log("user", &t);
                        let _ = tx.send(Input::Text(t));
                    }
                    Ok(super::AgentCmd::Stop) => {
                        glide.stop();
                        self.halt(player.as_ref(), turn_open, &mut halted);
                        if self.live_typed {
                            hung_up = true;
                            break 'session;
                        }
                    }
                    Ok(super::AgentCmd::Resume) => self.shared.takeover.store(false, Ordering::SeqCst),
                    Ok(_) => {}
                },
                recv(ticker) -> _ => {
                    // The user talked over the model (heard on this Mac).
                    if crate::speech::take_live_barge() {
                        log::info!("live: user barged in, cutting the model's voice");
                        if let Some(p) = &player {
                            p.flush();
                        }
                        if turn_open {
                            muted_since = Some(Instant::now());
                        }
                        self.shared.set_status(Status::Listening);
                    }
                    crate::speech::set_live_playing(player.as_ref().is_some_and(|p| p.is_playing()));
                    if cursor_used_at.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) {
                        cursor_used_at = None;
                        self.shared.agent_cursor_visible.store(false, Ordering::SeqCst);
                        self.shared.repaint();
                    }
                    // Live video: the newest frame, at the session's rate,
                    // only when the screen changed.
                    if last_frame_sent.elapsed() >= frame_every
                        && let Some(f) = self.feed.wait_newer_than(last_frame_at, Duration::ZERO)
                        && f.at > last_frame_at
                    {
                        last_frame_at = f.at;
                        if f.captured > last_captured {
                            self.frame_size = (f.width, f.height);
                            last_captured = f.captured;
                            last_frame_sent = Instant::now();
                            if let Some(s) = &scan {
                                let _ = s.try_send(());
                            }
                            let _ = tx.send(Input::Frame(f.jpeg.to_vec()));
                        }
                    }
                    if self.shared.live_override.swap(false, Ordering::SeqCst) {
                        let _ = tx.send(Input::Override);
                    }
                    if self.shared.stop_requested() {
                        glide.stop();
                        self.halt(player.as_ref(), turn_open, &mut halted);
                        // A typed session has no microphone to hang up: Stop ends it.
                        if self.live_typed {
                            hung_up = true;
                            break 'session;
                        }
                    }
                }
            }
        }

        let _ = tx.send(Input::Close);
        if let Some(p) = &player {
            p.flush();
        }
        crate::speech::set_live_playing(false);
        *self.shared.mic_tap.lock() = None;
        self.shared.live.store(false, Ordering::SeqCst);
        self.shared.running.store(false, Ordering::SeqCst);
        self.shared.agent_cursor_visible.store(false, Ordering::SeqCst);
        self.shared.ui.lock().live_partial.clear();
        *self.shared.last_task_end.lock() = Some(Instant::now());
        self.feed.set_active(false);
        self.usage.end();
        self.shared.ui.lock().usage_hours_this_week = self.usage.hours_this_week();
        log::info!("live: session ended");
        self.shared.push_feed(FeedKind::System, "Live session ended.");
        self.shared.set_status(Status::Idle);
        if hung_up {
            CallEnd::HungUp
        } else {
            CallEnd::Failed(last_error.map_or_else(|| "the connection closed".into(), |e| drop_reason(&e)))
        }
    }
}

/// A short reason for a call that dropped, for the notice.
fn drop_reason(e: &str) -> String {
    if e.contains("high demand") || e.contains("overloaded") || e.contains("UNAVAILABLE") {
        "the model is busy right now".into()
    } else {
        clip(e, 140)
    }
}

/// How much the screen fingerprint must move to count as a reaction (a
/// blinking caret or a hover tint stays below this).
const CHANGE_MIN: f32 = 0.3;
/// A change this big is a new window, dialog or page, not a focus ring or
/// a few typed letters.
const BIG_CHANGE: f32 = 1.5;

/// Whether to hold back a tool call (and what to tell the model):
/// actions planned before a new window/page appeared, and a second `done`
/// with nothing done since the first.
fn batch_gate(acts: bool, is_done: bool, batch_jumped: bool, done_reported: bool) -> Option<&'static str> {
    if is_done && done_reported {
        return Some("already reported as done; nothing more to do. Don't repeat the summary, just listen.");
    }
    if batch_jumped && (acts || is_done) {
        return Some(
            "not run: the previous action opened a new window or page, and this step was planned before \
             you could see it. Look at the newest frame, then do the next step if it still fits.",
        );
    }
    None
}

/// The last click that changed the screen. Clicking the same element again
/// right away, without the user asking, mostly undoes it: from a real call,
/// "10+0 Rapid" on lichess clicked five times in five seconds, starting and
/// cancelling the game search each time.
/// Scrolling that goes on by itself ("keep scrolling till I tell you
/// stop"), on its own thread, until the user speaks, the model acts again,
/// the user moves the mouse, Stop is pressed, or MAX passes.
#[derive(Default)]
struct Glide(Option<(std::sync::Arc<std::sync::atomic::AtomicBool>, std::thread::JoinHandle<()>)>);

impl Glide {
    const STEP: Duration = Duration::from_millis(100);
    const MAX: Duration = Duration::from_secs(90);

    /// Start (replacing any running one). `make` runs on the new thread and
    /// returns the step, called every STEP until it returns false.
    fn start<F, S>(&mut self, make: F)
    where
        F: FnOnce() -> S + Send + 'static,
        S: FnMut() -> bool,
    {
        self.stop();
        let on = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let flag = on.clone();
        let handle = std::thread::spawn(move || {
            let mut step = make();
            let t0 = Instant::now();
            while flag.load(Ordering::SeqCst) && t0.elapsed() < Self::MAX && step() {
                std::thread::sleep(Self::STEP);
            }
        });
        self.0 = Some((on, handle));
    }

    /// Stop it; true when one was still running.
    fn stop(&mut self) -> bool {
        let Some((on, handle)) = self.0.take() else { return false };
        let was = !handle.is_finished();
        on.store(false, Ordering::SeqCst);
        let _ = handle.join();
        was
    }

    #[cfg(test)]
    fn active(&self) -> bool {
        self.0.as_ref().is_some_and(|(_, h)| !h.is_finished())
    }
}

impl Drop for Glide {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A scroll call asking to keep going by itself.
fn keeps_scrolling(args: &serde_json::Value) -> bool {
    args.get("keep").and_then(|v| v.as_bool().or_else(|| v.as_str().map(|s| s == "true"))).unwrap_or(false)
}

/// Wheel notches per glide step: what the model gave, within reason.
fn glide_step(dx: i32, dy: i32) -> (i32, i32) {
    let (dx, dy) = (dx.clamp(-15, 15), dy.clamp(-15, 15));
    if dx == 0 && dy == 0 { (0, -3) } else { (dx, dy) }
}

/// Scrolls in a row without anything else: the third within a few seconds
/// is held so the model looks first (live call 00:25: 20 scrolls of up to
/// 38 notches in a minute, down and up, past what it was looking for).
#[derive(Default)]
struct ScrollRun(Vec<Instant>);

impl ScrollRun {
    const WINDOW: Duration = Duration::from_secs(8);
    const MAX: usize = 3;

    fn check(&mut self, tool: &str, now: Instant) -> Option<String> {
        if tool != "scroll" {
            self.0.clear();
            return None;
        }
        self.0.retain(|t| now.duration_since(*t) < Self::WINDOW);
        if self.0.len() >= Self::MAX {
            self.0.clear();
            return Some(
                "held: you scrolled several times in a row without looking. Look at the newest frame first. \
                 If you are looking for something with a label, call find with that label: it searches the \
                 whole page, not just what is on screen."
                    .into(),
            );
        }
        self.0.push(now);
        None
    }
}

#[derive(Default)]
struct Reclick(Option<(String, (f64, f64), Instant)>);

impl Reclick {
    const SOON: Duration = Duration::from_millis(2500);

    fn record(&mut self, target: &str, p: (f64, f64), changed: bool, now: Instant) {
        self.0 = changed.then(|| (target.trim().to_lowercase(), p, now));
    }

    fn check(&mut self, target: &str, p: (f64, f64), now: Instant) -> Option<String> {
        let (t, q, at) = self.0.as_ref()?;
        let same = *t == target.trim().to_lowercase() && StuckClicks::near(*q, p);
        if !same || now.duration_since(*at) > Self::SOON {
            return None;
        }
        // Held once: if the model looks and still clicks, it goes ahead.
        self.0 = None;
        Some(format!(
            "not clicked: you clicked \u{201c}{target}\u{201d} a moment ago and the screen changed, so it \
             probably worked. Clicking it again may undo it (many buttons toggle). Look at the newest \
             frame: if it worked, go on; if not, click it again."
        ))
    }
}

/// Clicks that left the screen unchanged, at about the same spot. Two such
/// misses and the next click there is refused, so the model looks again
/// instead of clicking the same wrong place over and over.
#[derive(Default)]
struct StuckClicks {
    spot: Option<(f64, f64)>,
    misses: u32,
    last_miss: Option<Instant>,
}

impl StuckClicks {
    /// Model coordinates this close count as the same spot.
    const NEAR: f64 = 30.0;

    fn near(a: (f64, f64), b: (f64, f64)) -> bool {
        (a.0 - b.0).hypot(a.1 - b.1) <= Self::NEAR
    }

    /// Misses older than this are forgotten: the page has likely moved on.
    const FORGET: Duration = Duration::from_secs(20);

    fn refuses(&self, p: (f64, f64)) -> bool {
        self.misses >= 2
            && self.last_miss.is_some_and(|t| t.elapsed() < Self::FORGET)
            && self.spot.is_some_and(|s| Self::near(s, p))
    }

    fn record(&mut self, p: (f64, f64), changed: bool) {
        if changed {
            self.reset();
            return;
        }
        let fresh = self.last_miss.is_some_and(|t| t.elapsed() < Self::FORGET);
        if fresh && self.spot.is_some_and(|s| Self::near(s, p)) {
            self.misses += 1;
        } else {
            self.spot = Some(p);
            self.misses = 1;
        }
        self.last_miss = Some(Instant::now());
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Speech after a finished task. The model answers every tool result with
/// a turn of its own, so once a task is done it gets several chances to
/// say so and often takes two ("Done." "Done."). One line is enough: after
/// it, the model's speech isn't played until the user says something or it
/// acts again.
#[derive(Default)]
struct Wrapup {
    /// `done` was called and nothing has been done since.
    finished: bool,
    /// The model spoke a line since its last action.
    spoke: bool,
    /// The one line has been said: drop the model's speech.
    hush: bool,
}

impl Wrapup {
    fn allows(&self) -> bool {
        !self.hush
    }

    /// An action (click, type, open): a new step, so it may talk again.
    fn action(&mut self) {
        *self = Self::default();
    }

    /// The user spoke or typed: whatever they asked gets an answer.
    fn user(&mut self) {
        *self = Self::default();
    }

    fn done(&mut self) {
        self.finished = true;
        if self.spoke {
            self.hush = true;
        }
    }

    /// The model finished saying a line.
    fn line(&mut self) {
        self.spoke = true;
        if self.finished {
            self.hush = true;
        }
    }
}

/// Why the last step may not have worked. While set, the model's next
/// `done` is turned back once so it looks before it says it finished.
/// The second field: the last click went where nothing could be read,
/// so it may have missed even though the screen changed (only asked about
/// when a decider model can look).
#[derive(Default)]
struct Doubt(Option<&'static str>, bool);

impl Doubt {
    /// The last click was or wasn't confirmed by what is at its point.
    fn confirmed(&mut self, yes: bool) {
        self.1 = !yes;
    }

    /// Whether the next `done` is worth a look at the screen.
    fn wants_look(&self) -> bool {
        self.0.is_some() || self.1
    }

    /// The screen was looked at for this `done`: nothing left to doubt.
    fn looked(&mut self) {
        self.0 = None;
        self.1 = false;
    }

    /// An action whose effect on the screen was measured.
    fn step(&mut self, click: bool, changed: bool) {
        if click && !changed {
            self.0 = Some("the screen didn't change after your last click");
        } else if changed {
            self.0 = None;
        }
    }

    fn refused(&mut self) {
        self.0 = Some("your last click was refused, so it didn't happen");
    }

    /// The user spoke or typed: what comes next is about their new words.
    fn user(&mut self) {
        self.0 = None;
        self.1 = false;
    }

    /// The reason to hold this `done`, if any (only once).
    fn hold_done(&mut self) -> Option<&'static str> {
        self.0.take()
    }
}

/// Run `job` (a wait for the screen to react) while the microphone keeps
/// going to the model. Without this the user's voice sat in a queue for
/// the whole wait (up to 4 s after opening a page), so "stop" or "no, the
/// other one" reached the model only after the step was over.
fn while_listening<T: Send>(
    job: impl FnOnce() -> T + Send,
    mic: &crossbeam_channel::Receiver<(Vec<f32>, u32)>,
    tx: &crossbeam_channel::Sender<Input>,
) -> T {
    std::thread::scope(|s| {
        let (done_tx, done_rx) = crossbeam_channel::bounded::<T>(1);
        s.spawn(move || {
            let _ = done_tx.send(job());
        });
        loop {
            crossbeam_channel::select! {
                recv(done_rx) -> out => return out.expect("the wait ran to the end"),
                recv(mic) -> m => match m {
                    Ok((samples, rate)) => { let _ = tx.send(Input::Audio(samples, rate)); }
                    // No microphone any more: just wait for the job.
                    Err(_) => return done_rx.recv().expect("the wait ran to the end"),
                },
            }
        }
    })
}

impl super::Agent {
    /// For a click at `p` (model coordinates) meant for `target` that
    /// Accessibility can't confirm, on a screen whose aim isn't checked yet:
    /// the screen's key and two named landmarks on it (model coordinates).
    fn aim_marks(&self, p: (f64, f64), target: &str, checked: Option<&str>) -> Option<(String, Vec<Landmark>)> {
        if !crate::ax::trusted() {
            return None;
        }
        let (sx, sy) = self.to_screen(p.0, p.1);
        let at = Some((sx as f64, sy as f64));
        let key = crate::ax::screen_key(at)?;
        if checked == Some(key.as_str()) {
            return None;
        }
        if !matches!(self.check_click((sx, sy), Some(target)), crate::ax::Check::Unknown) {
            return None;
        }
        // A board square is placed from the board's labels: no aim needed.
        if self.board_click(Some(target)).is_some() {
            return None;
        }
        let (w, h) = self.ctl.as_ref().map(|c| c.screen_size()).unwrap_or((1440, 900));
        let found = crate::ax::named_on_screen(at);
        let marks = crate::ax::pick_landmarks(&found, (sx as f64, sy as f64), target, (w as f64, h as f64))
            .into_iter()
            .map(|e| {
                let (cx, cy) = e.center();
                (e.label.clone(), self.screen_to_model(cx.round() as i32, cy.round() as i32))
            })
            .collect::<Vec<_>>();
        Some((key, marks))
    }

    /// The `find` tool: where the element named `target` is, in the model's
    /// coordinates. Accessibility first (the front window), then the
    /// decider looking at the newest frame. The bool is whether it was
    /// found. As in freefall, the model clicks at a point the screen gave
    /// it instead of one it guessed.
    fn find_result(&self, target: &str, request: &str, aim: Option<(f64, f64)>) -> (String, bool) {
        if crate::ax::target_words(target).is_empty() {
            return ("give the target's label as on screen.".into(), false);
        }
        let say = |e: &crate::ax::Element, how: &str| {
            let (cx, cy) = e.center();
            let (mx, my) = self.screen_to_model(cx.round() as i32, cy.round() as i32);
            format!(
                "\u{201c}{target}\u{201d} is {} at x={mx:.0}, y={my:.0} ({how}). Click there with target \u{201c}{target}\u{201d}.",
                e.describe()
            )
        };
        if let Some(found) = self.nth_named(target, &say) {
            return found;
        }
        if let Some(found) = self.same_named(target, request, aim, &say) {
            return found;
        }
        // Right after a page opens its controls may not be there yet: look
        // again for a moment before giving up (freefall's resolver does too).
        let t = Instant::now();
        let found = poll_until(FIND_WAIT, FIND_POLL, || match self.find_named(target) {
            Err(false) => None,
            r => Some(r),
        });
        match found {
            Some(Ok(e)) => {
                if t.elapsed() > FIND_POLL {
                    log::info!("live: find {target:?} appeared after {} ms", t.elapsed().as_millis());
                }
                return (say(&e, "read from the screen"), true);
            }
            Some(Err(_)) => {
                return (
                    format!("\u{201c}{target}\u{201d} is in a window on another display, which you can't reach. Ask the user to move it to the main display."),
                    false,
                );
            }
            None => {}
        }
        let cfg = self.shared.config.read().decider.clone();
        let jpeg = self.feed.latest().map(|f| f.jpeg);
        if let (Some(cfg), Some(jpeg)) = (cfg, jpeg) {
            let display = self.display();
            let middle = (display.0 / 2.0, display.1 / 2.0);
            if let Some(d @ crate::decider::Decision::Found(_)) =
                crate::decider::choose(&cfg, request, target, middle, None, &[], Some(jpeg.as_slice()))
                && let crate::ax::Check::Moved { to, .. } | crate::ax::Check::Hit(to) =
                    crate::decider::as_check(&d, &[], middle, None, target, display)
            {
                return (say(&to, "seen on the newest frame"), true);
            }
        }
        (
            format!("nothing named \u{201c}{target}\u{201d} was found. Look at the newest frame: if it isn't there, scroll or open the page it is on; if it has no label, aim at it from the frame."),
            false,
        )
    }

    /// "second View job", "last Reply": counted in reading order among the
    /// controls with that label.
    fn nth_named(&self, target: &str, say: &dyn Fn(&crate::ax::Element, &str) -> String) -> Option<(String, bool)> {
        let (_, label) = crate::ax::ordinal(target)?;
        Some(match self.nth_named_element(target)? {
            Ok((e, i, n)) => (say(&e, &format!("number {} of {n} labelled \u{201c}{label}\u{201d}, top to bottom", i + 1)), true),
            Err(n) => (
                format!("only {n} controls are labelled \u{201c}{label}\u{201d} on screen; scroll to see more, or pick one of those."),
                false,
            ),
        })
    }

    /// Several controls share the label ("View job" on every job card): the
    /// one nearest the model's aim; else the one the decider picks for this
    /// task from exactly those; else the list, for the model to choose.
    fn same_named(
        &self,
        target: &str,
        request: &str,
        aim: Option<(f64, f64)>,
        say: &dyn Fn(&crate::ax::Element, &str) -> String,
    ) -> Option<(String, bool)> {
        if !crate::ax::trusted() {
            return None;
        }
        let display = self.display();
        let middle = (display.0 / 2.0, display.1 / 2.0);
        let here: Vec<_> = crate::ax::labelled_near(middle, 0.0, target)
            .into_iter()
            .filter(|e| crate::ax::on_display(e, display))
            .collect();
        let (_, named) = crate::ax::best_named(target, &here);
        // One on top of a covered rest (a dialog's "Send" over the page's):
        // that one, by find_named.
        let named = crate::ax::uncovered(named, crate::ax::on_top);
        let n = named.len();
        if n < 2 {
            return None;
        }
        if let Some((x, y)) = aim {
            let (sx, sy) = self.to_screen(x, y);
            let p = (sx as f64, sy as f64);
            let dist = |e: &crate::ax::Element| {
                let c = e.center();
                (c.0 - p.0).hypot(c.1 - p.1)
            };
            let e = named.iter().min_by(|a, b| dist(a).total_cmp(&dist(b)))?;
            return Some((say(e, &format!("the nearest to where you aimed, of {n} with this label")), true));
        }
        let cfg = self.shared.config.read().decider.clone();
        let jpeg = self.feed.latest().map(|f| f.jpeg);
        if let Some(cfg) = cfg
            && let Some(d) = crate::decider::choose(&cfg, request, target, middle, None, &named, jpeg.as_deref().map(Vec::as_slice))
            && let crate::ax::Check::Moved { to, .. } | crate::ax::Check::Hit(to) =
                crate::decider::as_check(&d, &named, middle, None, target, display)
        {
            return Some((say(&to, &format!("picked for this task from {n} with this label")), true));
        }
        let list: Vec<String> = named
            .iter()
            .take(6)
            .map(|e| {
                let (cx, cy) = e.center();
                let (mx, my) = self.screen_to_model(cx.round() as i32, cy.round() as i32);
                format!("x={mx:.0}, y={my:.0}")
            })
            .collect();
        Some((
            format!(
                "{n} controls are labelled \u{201c}{target}\u{201d}, at {}. Look at the newest frame, then call find again with the x, y of the one you mean.",
                list.join("; ")
            ),
            false,
        ))
    }

    /// `point` outside an aim check: where the named element really is.
    fn point_result(&self, at: Option<(f64, f64)>, target: &str) -> String {
        let Some(p) = at else { return "give x, y and target.".into() };
        let (sx, sy) = self.to_screen(p.0, p.1);
        match self.check_click((sx, sy), Some(target)) {
            crate::ax::Check::Hit(e) => format!("on target: that is {}.", e.describe()),
            crate::ax::Check::Moved { to, .. } => {
                let (cx, cy) = to.center();
                point_feedback(target, p, self.screen_to_model(cx.round() as i32, cy.round() as i32))
            }
            crate::ax::Check::Wrong { under } => format!("that point is on {}, not \u{201c}{target}\u{201d}.", under.describe()),
            crate::ax::Check::Unknown => "nothing named there could be found to check against.".into(),
        }
    }
}

/// How long `find` keeps looking for a control that isn't there yet.
const FIND_WAIT: Duration = Duration::from_millis(1200);
const FIND_POLL: Duration = Duration::from_millis(250);

/// `f` until it gives an answer or `budget` runs out, every `poll`.
fn poll_until<T>(budget: Duration, poll: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let until = Instant::now() + budget;
    loop {
        if let Some(v) = f() {
            return Some(v);
        }
        if Instant::now() + poll > until {
            return None;
        }
        std::thread::sleep(poll);
    }
}

/// A thread that scans the front window's named controls when pinged and sends them to
/// the call as one line per control: role, label, centre in 0-1000 coordinates.
fn element_scanner(tx: crossbeam_channel::Sender<Input>, screen: (i32, i32)) -> crossbeam_channel::Sender<()> {
    let (ping, pings) = crossbeam_channel::bounded::<()>(1);
    let _ = std::thread::Builder::new().name("ax-elements".into()).spawn(move || {
        while pings.recv().is_ok() {
            let els = crate::ax::named_on_screen(None);
            let web = crate::ax::web_area();
            if tx.send(Input::Elements(format_elements(&els, screen, web))).is_err() {
                break;
            }
        }
    });
    ping
}

/// Named controls as the model sees them, top to bottom, at most 60 and 1,800 characters
/// (about 500 tokens: each costs prefill on every screenshot tick). Only things one acts on,
/// and headings; the screenshot carries the rest of the text.
/// In a browser (`web` is the page's frame) only the page's controls are listed, plus the
/// address bar: the tab strip and toolbar would otherwise fill the list (forty open tabs are
/// forty entries) and the page would not appear in it at all.
fn format_elements(els: &[crate::ax::Element], screen: (i32, i32), web: Option<(f64, f64, f64, f64)>) -> String {
    let (w, h) = (screen.0.max(1) as f64, screen.1.max(1) as f64);
    let mut rows: Vec<(f64, f64, String)> = els
        .iter()
        .filter(|e| e.frame.2 > 2.0 && e.frame.3 > 2.0)
        .filter_map(|e| {
            let (cx, cy) = e.center();
            if !(0.0..=w).contains(&cx) || !(0.0..=h).contains(&cy) {
                return None;
            }
            let label: String = e.label.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(70).collect();
            if label.is_empty() {
                return None;
            }
            let role = e.role.trim_start_matches("AX").to_lowercase();
            const KEEP: &[&str] = &[
                "button", "link", "textfield", "textarea", "searchfield", "checkbox", "radiobutton", "popupbutton",
                "combobox", "menuitem", "menubutton", "tab", "heading", "slider", "switch", "disclosuretriangle",
            ];
            if !KEEP.contains(&role.as_str()) {
                return None;
            }
            if let Some((wx, wy, ww, wh)) = web {
                let in_page = cx >= wx && cx <= wx + ww && cy >= wy && cy <= wy + wh;
                let address_bar = role == "textfield" && (label.contains("smart search") || label.to_lowercase().contains("address"));
                if !in_page && !address_bar {
                    return None;
                }
            }
            Some((cy, cx, format!("{role} \"{}\" {:.0},{:.0}", label.replace('"', "'"), cx / w * 1000.0, cy / h * 1000.0)))
        })
        .collect();
    rows.sort_by(|a, b| (a.0, a.1).partial_cmp(&(b.0, b.1)).unwrap_or(std::cmp::Ordering::Equal));
    rows.dedup_by(|a, b| a.2 == b.2);
    let mut out = String::new();
    for (_, _, r) in rows.into_iter().take(60) {
        if out.len() + r.len() > 1800 {
            break;
        }
        if !out.is_empty() {
            out.push_str("; ");
        }
        out.push_str(&r);
    }
    out
}

#[cfg(test)]
mod element_list_tests {
    use super::format_elements;
    use crate::ax::Element;

    fn el(role: &str, label: &str, x: f64, y: f64) -> Element {
        Element { role: role.into(), label: label.into(), frame: (x - 10.0, y - 5.0, 20.0, 10.0) }
    }

    #[test]
    fn in_a_browser_the_page_is_listed_not_the_tabs() {
        let mut els = vec![el("AXTextField", "smart search field", 750.0, 66.0)];
        for i in 0..60 {
            els.push(el("AXRadioButton", &format!("Some open tab number {i}"), 20.0 + i as f64 * 20.0, 100.0));
        }
        els.push(el("AXTextField", "Search City or Zip Code", 300.0, 180.0));
        els.push(el("AXStaticText", "Partly cloudy", 300.0, 400.0));
        let out = format_elements(&els, (1512, 982), Some((0.0, 120.0, 1512.0, 862.0)));
        assert!(out.contains("Search City or Zip Code"), "{out}");
        assert!(out.contains("smart search field"));
        assert!(!out.contains("open tab"), "{out}");
        assert!(!out.contains("Partly cloudy"), "static text is left to the screenshot");
        // the position is in 0-1000 of the screen
        assert!(out.contains("198,183"), "{out}");
    }
}

/// What a live call starts with: the instructions and the tools.
fn setup(
    cfg: &crate::config::Config,
    screen: (i32, i32),
    frame: (u32, u32),
    space: CoordinateSpace,
) -> (String, Vec<crate::llm::ToolSpec>) {
    let mut system = super::instructions(cfg, screen, frame, space, false, true);
    system.push_str(LIVE_PROMPT);
    let active_skills = crate::skills::active(&cfg.skills);
    system.push_str(&super::extensions_prompt(&active_skills, false));
    system.push_str(&crate::lessons::prompt());
    let mut specs = crate::tools::specs();
    specs.extend(super::extension_specs(&active_skills));
    specs.push(find_spec());
    specs.push(point_spec());
    if crate::advisor::model_config(cfg).is_some() {
        system.push_str(THINK_PROMPT);
        specs.push(crate::llm::ToolSpec {
            name: "think",
            description: "Ask a stronger model what to do next. It sees the current screen, the request and your last steps, and answers with exact steps.",
            parameters: serde_json::json!({"type": "object", "properties": {
                "question": {"type": "string", "description": "What you are unsure about, e.g. 'Which button sends the reply?'"}
            }, "required": ["question"]}),
        });
    }
    (system, specs)
}

fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// The `point` tool: aim without clicking, to line up on a new screen.
fn find_spec() -> crate::llm::ToolSpec {
    crate::llm::ToolSpec {
        name: "find",
        description: "Find a control by its label and get its exact x, y, read from the screen. Use it before clicking anything with a label (a button, link, tab, field), then click at that x, y with the same target. For one of several with the same label, say which ('second View job', 'last Reply') or give x, y near it.",
        parameters: serde_json::json!({"type": "object", "properties": {
            "target": {"type": "string", "description": "The label as on screen, e.g. 'View job', 'Search', 'Send'"},
            "x": {"type": "number", "description": "Optional: roughly where you see it, to pick between controls with the same label"},
            "y": {"type": "number"}
        }, "required": ["target"]}),
    }
}

fn point_spec() -> crate::llm::ToolSpec {
    crate::llm::ToolSpec {
        name: "point",
        description: "Point at a named element without clicking, to check your aim on this screen. The result says where it really is.",
        parameters: serde_json::json!({"type": "object", "properties": {
            "x": {"type": "number"}, "y": {"type": "number"},
            "target": {"type": "string", "description": "The element's label as on screen"}
        }, "required": ["x", "y", "target"]}),
    }
}


/// A named thing on screen and where it is, in the model's coordinates.
type Landmark = (String, (f64, f64));

/// Checks the model's aim on a new screen before its first click there
/// that nothing could confirm. On a screen without accessible names (a
/// chess board, a canvas) Gemini Live's first clicks land 300-400 px off in
/// about a third of sessions, and then stay off. After it has pointed at
/// two named things on that same screen, in turns of their own, it lands
/// within a few pixels (chess probe: 91% of squares hit, every session on
/// target, against 38% without). Pointing inside the held click's own turn
/// helped far less (60%), so each check is a turn of its own.
#[derive(Default)]
struct AimCheck {
    /// The screen (app and window title) whose aim was last checked.
    checked: Option<String>,
    run: Option<AimRun>,
}

struct AimRun {
    screen: String,
    target: String,
    /// Landmarks still to point at, in the model's coordinates.
    left: std::collections::VecDeque<(String, (f64, f64))>,
    current: Option<(String, (f64, f64))>,
    started: Instant,
}

impl AimCheck {
    const MAX: Duration = Duration::from_secs(20);

    fn active(&self) -> bool {
        self.run.is_some()
    }

    /// Whether to hold an unconfirmed click on `screen` for a check first.
    fn start(&mut self, screen: &str, target: &str, marks: Vec<(String, (f64, f64))>) -> bool {
        if self.run.is_some() || marks.is_empty() || self.checked.as_deref() == Some(screen) {
            return false;
        }
        self.run = Some(AimRun {
            screen: screen.to_string(),
            target: target.to_string(),
            left: marks.into(),
            current: None,
            started: Instant::now(),
        });
        true
    }

    /// A turn ended: the text for the next step, if a check is running.
    fn next(&mut self) -> Option<String> {
        let run = self.run.as_mut()?;
        if run.started.elapsed() > Self::MAX {
            self.run = None;
            return None;
        }
        if let Some(m) = run.left.pop_front() {
            let text = aim_check(&m.0);
            run.current = Some(m);
            return Some(text);
        }
        let run = self.run.take()?;
        self.checked = Some(run.screen);
        Some(format!(
            "Aim check done (not a request from the user). Now click \u{201c}{}\u{201d} again: aim the same \
             way you just did on this screen.",
            run.target
        ))
    }

    /// The model pointed (or clicked) during a check: how far off it was.
    fn answer(&self, at: Option<(f64, f64)>) -> String {
        match (self.run.as_ref().and_then(|r| r.current.as_ref()), at) {
            (Some((name, truth)), Some(p)) => point_feedback(name, p, *truth),
            _ => "wait: an aim check is running; you'll be asked again in a moment.".into(),
        }
    }

    /// The user spoke: their words come first.
    fn cancel(&mut self) {
        self.run = None;
    }
}

/// The result of a click held for an aim check.
const HELD_FOR_AIM: &str = "not clicked yet: nothing on screen could confirm this point, so first a quick \
aim check on this screen. Wait for it, then you'll be asked again.";

/// One aim-check turn: point at a named element on this screen.
fn aim_check(name: &str) -> String {
    format!("Aim check (not a request from the user, say nothing): use point on the text \u{201c}{name}\u{201d}.")
}

/// The answer to `point`: how far off it was.
fn point_feedback(name: &str, at: (f64, f64), truth: (f64, f64)) -> String {
    let (dx, dy) = (at.0 - truth.0, at.1 - truth.1);
    if dx.abs() <= 8.0 && dy.abs() <= 8.0 {
        return format!("on target: \u{201c}{name}\u{201d} is at ({:.0}, {:.0}).", truth.0, truth.1);
    }
    format!(
        "\u{201c}{name}\u{201d} is really at ({:.0}, {:.0}); you pointed {:.0} {} and {:.0} {} of it.",
        truth.0,
        truth.1,
        dx.abs(),
        if dx > 0.0 { "right" } else { "left" },
        dy.abs(),
        if dy > 0.0 { "below" } else { "above" }
    )
}

const THINK_PROMPT: &str = " When you can't tell what to click, a step failed, or a task needs \
several steps you haven't planned, call think first instead of guessing. When a result includes \
ADVISOR advice, follow it.";

const LIVE_PROMPT: &str = "\n\nLIVE SESSION: You are in a live voice call. You see a continuous \
video of the screen (the newest frame is the current state) and hear the user directly. The user \
wants it done, not described: start acting right away, with no preamble. Stay silent while you \
work; tool results are for you, not something to report. When the whole request is finished, \
call done, and either say nothing or one line of at most five words (\"Done.\", \"It's open.\"). \
Never say the same thing twice. Speak more only to answer a question the user asked, or to ask \
when you truly cannot go on. If the user interrupts, stop and listen. After each action you get \
the new screen: check it worked before building on it (open the compose window, see it open, \
then type). If a result says the screen didn't change, the click missed: look again and pick a \
different spot, don't repeat it. To write an email use compose_email, which fills in the fields \
for you. To click anything with a label, call find with the label first and click at the x, y \
it gives (with the same target): don't guess a point for something find can locate. Aim from the \
frame yourself only for things without a label, or when find says it found nothing. The call \
stays open after a task. Speak English unless the user clearly speaks to you \
in another language.";

#[cfg(test)]
mod tests {
    use super::StuckClicks;

    #[test]
    fn blind_steps_and_repeated_done_are_held() {
        use super::batch_gate;
        // Compose opened a new window: the typing planned with it waits.
        assert!(batch_gate(true, false, true, false).is_some());
        assert!(batch_gate(false, true, true, false).is_some());
        // Talking or reading a skill isn't an action.
        assert!(batch_gate(false, false, true, false).is_none());
        // A normal step goes ahead.
        assert!(batch_gate(true, false, false, false).is_none());
        // done twice in a row: the second is dropped.
        assert!(batch_gate(false, true, false, true).is_some());
        assert!(batch_gate(true, false, false, true).is_none());
    }

    /// Timelines the live model produced (live_probe): which lines the
    /// user hears.
    #[test]
    fn one_line_after_a_finished_task() {
        use super::Wrapup;
        // compose_email, done, "Done.", "Done.": the second isn't played.
        let mut w = Wrapup::default();
        w.action();
        w.done();
        assert!(w.allows());
        w.line();
        assert!(!w.allows(), "the repeat is dropped");
        // wait, "I've drafted the email.", done, "I have successfully
        // drafted the email.": the line before done was the summary.
        let mut w = Wrapup::default();
        w.action();
        w.line();
        assert!(w.allows(), "talking between steps isn't cut");
        w.done();
        assert!(!w.allows());
        // The user asks something: the answer is heard.
        w.user();
        assert!(w.allows());
        // A new action after the task: it may speak again.
        w.done();
        w.line();
        w.action();
        assert!(w.allows());
    }

    #[test]
    fn a_call_can_think_when_there_is_an_advisor() {
        use crate::config::{Config, CoordinateSpace};
        let mut cfg = Config::default();
        cfg.model.vision = false;
        let (system, specs) = super::setup(&cfg, (1470, 956), (1280, 832), CoordinateSpace::Normalized1000);
        assert!(!specs.iter().any(|s| s.name == "think"), "no advisor: no think tool");
        assert!(!system.contains("call think"));
        cfg.model.vision = true;
        let (system, specs) = super::setup(&cfg, (1470, 956), (1280, 832), CoordinateSpace::Normalized1000);
        assert!(specs.iter().any(|s| s.name == "think"));
        assert!(system.contains("call think first instead of guessing"));
        assert!(system.contains("ADVISOR"));
    }

    #[test]
    fn a_fourth_scroll_in_a_row_waits_for_a_look() {
        use super::ScrollRun;
        use std::time::{Duration, Instant};
        let mut run = ScrollRun::default();
        let t = Instant::now();
        assert!(run.check("scroll", t).is_none());
        assert!(run.check("scroll", t + Duration::from_secs(1)).is_none());
        assert!(run.check("scroll", t + Duration::from_secs(2)).is_none());
        assert!(run.check("scroll", t + Duration::from_secs(3)).is_some());
        // Anything else in between starts over; so does a pause.
        assert!(run.check("scroll", t + Duration::from_secs(4)).is_none());
        assert!(run.check("find", t + Duration::from_secs(5)).is_none());
        for i in 6..9 {
            assert!(run.check("scroll", t + Duration::from_secs(i)).is_none());
        }
        assert!(run.check("scroll", t + Duration::from_secs(30)).is_none());
    }

    #[test]
    fn find_looks_again_for_a_moment() {
        use super::poll_until;
        use std::time::{Duration, Instant};
        let mut calls = 0;
        let got = poll_until(Duration::from_millis(200), Duration::from_millis(10), || {
            calls += 1;
            (calls == 3).then_some("Send")
        });
        assert_eq!((got, calls), (Some("Send"), 3));
        let t = Instant::now();
        assert_eq!(poll_until(Duration::from_millis(60), Duration::from_millis(20), || None::<()>), None);
        assert!(t.elapsed() < Duration::from_millis(200));
    }

    #[test]
    fn a_call_finds_labelled_things_instead_of_guessing() {
        use crate::config::{Config, CoordinateSpace};
        let (system, specs) = super::setup(&Config::default(), (1470, 956), (1280, 832), CoordinateSpace::Normalized1000);
        let find = specs.iter().find(|s| s.name == "find").expect("find tool");
        assert_eq!(find.parameters["required"][0], "target");
        assert!(system.contains("call find with the label first"));
    }

    #[test]
    fn live_prompt_gives_each_rule_once() {
        use crate::config::{Config, CoordinateSpace};
        let cfg = Config::default();
        let (live, _) = super::setup(&cfg, (1470, 956), (1280, 832), CoordinateSpace::Normalized1000);
        let chat = crate::agent::instructions(&cfg, (1470, 956), (1280, 832), CoordinateSpace::Image, false, false);
        // The call says how to finish (one line of at most five words, out
        // loud); the chat rules about a summary and answering with say
        // contradicted it, and checking each step was said twice.
        assert!(live.contains("one line of at most five words"));
        assert!(!live.contains("one-sentence summary"), "two rules for what to say when done");
        assert!(!live.contains("answer with say"), "in a call answers are spoken");
        assert!(!live.contains("Verify results in the next frames"), "said again in LIVE SESSION");
        for rule in ["one-sentence summary", "answer with say", "Verify results in the next frames"] {
            assert!(chat.contains(rule), "chat keeps: {rule}");
        }
    }

    #[test]
    fn live_prompt_does_not_ask_to_narrate() {
        use crate::config::{Config, CoordinateSpace};
        let cfg = Config::default();
        let (live, _) = super::setup(&cfg, (1470, 956), (1280, 832), CoordinateSpace::Normalized1000);
        let chat = crate::agent::instructions(&cfg, (1470, 956), (1280, 832), CoordinateSpace::Image, false, false);
        assert!(!live.contains("Begin each turn"), "a call must not announce each step");
        assert!(!live.contains("say briefly what you did"));
        assert!(live.contains("Don't narrate"));
        assert!(chat.contains("Begin each turn"), "chat keeps its status line");
        for p in [&live, &chat] {
            assert!(!p.contains("   "), "stray spaces in the prompt");
        }
    }

    #[test]
    fn done_is_held_once_after_a_doubtful_click() {
        use super::Doubt;
        // A click that changed nothing, then done: held once, then allowed.
        let mut d = Doubt::default();
        d.step(true, false);
        assert!(d.hold_done().is_some());
        assert!(d.hold_done().is_none(), "the model looked and insists");
        // A refused click is doubtful too.
        d.refused();
        assert!(d.hold_done().is_some());
        // Something that worked afterwards clears it.
        d.step(true, false);
        d.step(false, true);
        assert!(d.hold_done().is_none());
        // Typing that barely changes the screen keeps the doubt.
        d.step(true, false);
        d.step(false, false);
        assert!(d.hold_done().is_some());
    }

    /// From the 19:22 call: "Like" clicked where nothing could be read, the
    /// screen changed, and "Liked the post" went through unchecked. Now
    /// that done is worth a look (when a decider can look), once.
    #[test]
    fn an_unconfirmed_click_makes_done_worth_a_look() {
        use super::Doubt;
        let mut d = Doubt::default();
        d.step(true, true);
        d.confirmed(false);
        assert!(d.wants_look());
        // Without a decider the old rule alone: no hold for a changed screen.
        assert!(d.hold_done().is_none());
        d.looked();
        assert!(!d.wants_look(), "looked once: the next done goes through");
        // A confirmed click afterwards clears it; so does the user speaking.
        d.confirmed(false);
        d.confirmed(true);
        assert!(!d.wants_look());
        d.confirmed(false);
        d.user();
        assert!(!d.wants_look());
    }

    #[test]
    fn a_new_request_clears_doubt_about_the_old_one() {
        use super::Doubt;
        let mut d = Doubt::default();
        d.step(true, false);
        // The user moved on ("never mind, open YouTube"): the next done is
        // about that, not the old click.
        d.user();
        assert!(d.hold_done().is_none());
    }

    #[test]
    fn the_microphone_keeps_flowing_during_a_wait() {
        use std::time::{Duration, Instant};
        let (mic_tx, mic_rx) = crossbeam_channel::unbounded::<(Vec<f32>, u32)>();
        let (tx, rx) = crossbeam_channel::unbounded::<crate::realtime::Input>();
        let t0 = Instant::now();
        // The user speaks 50 ms into a 400 ms wait.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let _ = mic_tx.send((vec![0.1; 800], 16_000));
        });
        let got = std::thread::spawn(move || rx.recv_timeout(Duration::from_secs(2)).ok().map(|_| t0.elapsed()));
        let out = super::while_listening(|| { std::thread::sleep(Duration::from_millis(400)); 7 }, &mic_rx, &tx);
        assert_eq!(out, 7);
        let at = got.join().unwrap().expect("the audio reached the model");
        assert!(at < Duration::from_millis(250), "the voice waited for the step: arrived at {at:?}");
    }

    #[test]
    fn keep_scrolling_goes_on_until_stopped() {
        // "Keep scrolling till I tell you stop": in a real call it scrolled
        // once per request and the user had to ask again and again.
        use super::{Glide, keeps_scrolling};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU32, Ordering};
        assert!(keeps_scrolling(&serde_json::json!({"x": 500, "y": 500, "dy": -5, "keep": true})));
        assert!(!keeps_scrolling(&serde_json::json!({"x": 500, "y": 500, "dy": -5})));
        let steps = Arc::new(AtomicU32::new(0));
        let mut g = Glide::default();
        let s = steps.clone();
        g.start(move || {
            move || {
                s.fetch_add(1, Ordering::SeqCst);
                true
            }
        });
        std::thread::sleep(Glide::STEP * 5);
        assert!(g.active());
        assert!(g.stop(), "it was running");
        let after = steps.load(Ordering::SeqCst);
        assert!(after >= 3, "it kept going by itself: {after} steps");
        std::thread::sleep(Glide::STEP * 3);
        assert_eq!(steps.load(Ordering::SeqCst), after, "nothing after stop");
        assert!(!g.stop(), "stopping twice is harmless");
        // A step that fails (the user took the mouse) ends it.
        g.start(|| || false);
        std::thread::sleep(Glide::STEP * 2);
        assert!(!g.active());
    }

    #[test]
    fn a_click_that_worked_is_not_repeated_right_away() {
        use super::Reclick;
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut r = Reclick::default();
        r.record("10+0 Rapid", (341.0, 603.0), true, t0);
        let ms = |m| t0 + Duration::from_millis(m);
        assert!(r.check("10+0 Rapid", (341.0, 603.0), ms(1000)).is_some(), "the toggle would undo it");
        assert!(r.check("10+0 Rapid", (341.0, 603.0), ms(1500)).is_none(), "held once; insisting goes ahead");
        // A confirm a few seconds later (Resign, then its confirm) goes ahead.
        r.record("Resign", (777.0, 521.0), true, t0);
        assert!(r.check("Resign", (777.0, 521.0), ms(3000)).is_none());
        // Another element, or a click that changed nothing, isn't held.
        r.record("10+0 Rapid", (341.0, 603.0), true, t0);
        assert!(r.check("5+0 Blitz", (520.0, 603.0), ms(800)).is_none());
        r.record("10+0 Rapid", (341.0, 603.0), false, t0);
        assert!(r.check("10+0 Rapid", (341.0, 603.0), ms(800)).is_none());
    }

    #[test]
    fn a_new_screen_gets_one_aim_check() {
        use super::AimCheck;
        let mut a = AimCheck::default();
        let marks = vec![("Moves".to_string(), (538.0, 214.0)), ("Chess benchmark".to_string(), (119.0, 40.0))];
        assert!(a.start("Chrome | Chess benchmark", "e2", marks.clone()));
        assert!(a.active());
        assert!(!a.start("Chrome | Chess benchmark", "e2", marks.clone()), "one at a time");
        let t = a.next().unwrap();
        assert!(t.contains("point") && t.contains("“Moves”"), "{t}");
        let f = a.answer(Some((560.0, 214.0)));
        assert!(f.contains("really at (538, 214)") && f.contains("22 right"), "{f}");
        assert!(a.next().unwrap().contains("“Chess benchmark”"));
        assert!(a.answer(Some((121.0, 41.0))).starts_with("on target"));
        let again = a.next().unwrap();
        assert!(again.contains("click “e2” again"), "{again}");
        assert!(!a.active());
        assert!(a.next().is_none());
        // The same screen isn't checked again; a new one is.
        assert!(!a.start("Chrome | Chess benchmark", "e4", marks.clone()));
        assert!(a.start("Chrome | lichess.org", "e4", marks.clone()));
        a.cancel();
        assert!(!a.active());
        assert!(!a.start("Chrome | Chess benchmark", "e4", vec![]), "no landmarks, no check");
    }

    #[test]
    fn two_dead_clicks_then_refused() {
        let mut s = StuckClicks::default();
        assert!(!s.refuses((98.0, 268.0)));
        s.record((98.0, 268.0), false);
        assert!(!s.refuses((100.0, 268.0)));
        s.record((100.0, 268.0), false);
        // The loop from the log: the same sidebar item again.
        assert!(s.refuses((114.0, 271.0)));
        // Somewhere else is fine.
        assert!(!s.refuses((60.0, 193.0)));
    }

    #[test]
    fn old_misses_are_forgotten() {
        let mut s = StuckClicks::default();
        s.record((98.0, 268.0), false);
        s.record((98.0, 268.0), false);
        assert!(s.refuses((98.0, 268.0)));
        s.last_miss = Some(std::time::Instant::now() - StuckClicks::FORGET);
        assert!(!s.refuses((98.0, 268.0)), "the page has moved on since");
        s.record((98.0, 268.0), false);
        assert!(!s.refuses((98.0, 268.0)), "a stale miss starts a new count");
    }

    #[test]
    fn a_click_that_works_clears_it() {
        let mut s = StuckClicks::default();
        s.record((98.0, 268.0), false);
        s.record((98.0, 268.0), true);
        assert!(!s.refuses((98.0, 268.0)));
        s.record((98.0, 268.0), false);
        s.record((300.0, 500.0), false);
        assert!(!s.refuses((98.0, 268.0)), "a miss elsewhere starts a new count");
        s.reset();
        assert!(!s.refuses((300.0, 500.0)));
    }
}

/// Talks to the real realtime model with the app's real setup and a typed
/// request, answering every action with "ok" (nothing is clicked or typed).
/// Measures what the user hears and waits for: words spoken before the
/// first action, time to it, and repeated actions.
/// `cargo test --release live_probe -- --ignored --nocapture`
#[cfg(test)]
mod live_probe {
    use super::*;
    use std::collections::HashMap;

    struct Run {
        words_before_action: usize,
        words_total: usize,
        first_action: Option<f32>,
        calls: Vec<String>,
        repeats: usize,
        said: String,
        lines: usize,
        trace: Vec<String>,
    }

    fn words(s: &str) -> usize {
        s.split_whitespace().count()
    }

    fn blank_frame(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([245, 245, 245]));
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    fn run(cfg: &crate::config::Config, request: &str) -> Run {
        let (system, specs) = setup(cfg, (1470, 956), (1280, 832), CoordinateSpace::Normalized1000);
        let (tx, rx) = realtime::connect(&cfg.realtime, &system, &specs).expect("connect");
        let _ = tx.send(Input::Frame(blank_frame(1280, 832)));
        let t0 = Instant::now();
        let _ = tx.send(Input::Text(request.into()));
        let mut r = Run { words_before_action: 0, words_total: 0, first_action: None, calls: vec![], repeats: 0, said: String::new(), lines: 0, trace: vec![] };
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut finished_at: Option<Instant> = None;
        let mut wrapup = Wrapup::default();
        let deadline = t0 + Duration::from_secs(40);
        loop {
            if Instant::now() > deadline || finished_at.is_some_and(|t| t.elapsed() > Duration::from_secs(4)) {
                break;
            }
            let Ok(out) = rx.recv_timeout(Duration::from_millis(200)) else { continue };
            let at = t0.elapsed().as_secs_f32();
            match &out {
                Output::ModelTranscript { text, done: true } => r.trace.push(format!("{at:.1} said-end {text:?}")),
                Output::ToolCall(c) => r.trace.push(format!("{at:.1} call {} {}", c.name, clip(&c.args.to_string(), 100))),
                Output::CallsEnd => r.trace.push(format!("{at:.1} calls-end")),
                Output::TurnComplete => r.trace.push(format!("{at:.1} turn-complete")),
                _ => {}
            }
            match out {
                Output::ModelTranscript { text, done } => {
                    if !wrapup.allows() {
                        if done {
                            wrapup.line();
                            r.said.push_str(&format!(" [not played: {}]", text.trim()));
                        }
                        continue;
                    }
                    if !done {
                        let n = words(&text);
                        r.words_total += n;
                        if r.first_action.is_none() {
                            r.words_before_action += n;
                        }
                        r.said.push_str(&text);
                    } else {
                        if !text.trim().is_empty() {
                            r.lines += 1;
                            wrapup.line();
                        }
                        r.said.push_str(" | ");
                    }
                }
                Output::ToolCall(call) => {
                    let is_action = !matches!(call.name.as_str(), "use_skill" | "done" | "say" | "ask_user" | "wait" | "remember");
                    if is_action {
                        wrapup.action();
                    } else if call.name == "done" {
                        wrapup.done();
                    }
                    if is_action && r.first_action.is_none() {
                        r.first_action = Some(t0.elapsed().as_secs_f32());
                    }
                    // Opening or composing the same thing twice is a repeat
                    // even with reworded arguments.
                    let key = match call.name.as_str() {
                        "compose_email" | "open_app" | "open_url" => call.name.clone(),
                        _ => format!("{} {}", call.name, call.args),
                    };
                    let n = seen.entry(key).or_default();
                    *n += 1;
                    if *n > 1 {
                        r.repeats += 1;
                    }
                    r.calls.push(call.name.clone());
                    let output = match call.name.as_str() {
                        "done" => {
                            finished_at = Some(Instant::now());
                            "done (finished; no need to say anything more)".to_string()
                        }
                        "use_skill" => crate::skills::use_skill(&cfg.skills, &call.args).unwrap_or_else(|e| format!("error: {e}")),
                        _ => "ok".to_string(),
                    };
                    let _ = tx.send(Input::ToolResult { call_id: call.id, name: call.name, output });
                }
                Output::Error(e) => panic!("realtime error: {e}"),
                Output::Closed => break,
                _ => {}
            }
        }
        let _ = tx.send(Input::Close);
        r
    }

    /// Where the model clicks for "click X" on a saved screenshot, and
    /// what it names as the target. Prints screen points for `--ax-at`.
    /// PROBE_FRAME=shot.jpg PROBE_ASK="Click the Polish button." cargo test --release click_probe -- --ignored --nocapture
    #[test]
    #[ignore = "talks to the live model; needs the realtime key"]
    fn click_probe() {
        let cfg = crate::config::Config::load().expect("config");
        let jpeg = std::fs::read(std::env::var("PROBE_FRAME").expect("PROBE_FRAME")).expect("frame");
        let ask = std::env::var("PROBE_ASK").unwrap_or_else(|_| "Click the Polish button.".into());
        let screen = (1470, 956);
        let rounds: usize = std::env::var("PROBE_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
        for round in 0..rounds {
            let (system, specs) = setup(&cfg, screen, (1280, 832), CoordinateSpace::Normalized1000);
            let (tx, rx) = realtime::connect(&cfg.realtime, &system, &specs).expect("connect");
            let _ = tx.send(Input::Frame(jpeg.clone()));
            let _ = tx.send(Input::Text(ask.clone()));
            let deadline = Instant::now() + Duration::from_secs(25);
            let mut got = None;
            while got.is_none() && Instant::now() < deadline {
                let Ok(out) = rx.recv_timeout(Duration::from_millis(200)) else { continue };
                if let Output::ToolCall(call) = out {
                    if call.name == "click" {
                        got = Some(call.args.clone());
                    }
                    let _ = tx.send(Input::ToolResult { call_id: call.id, name: call.name, output: "ok".into() });
                }
            }
            let _ = tx.send(Input::Close);
            match got {
                Some(a) => {
                    let x = a.get("x").and_then(|v| v.as_f64()).unwrap_or(-1.0);
                    let y = a.get("y").and_then(|v| v.as_f64()).unwrap_or(-1.0);
                    let sx = (x / 1000.0 * screen.0 as f64).round();
                    let sy = (y / 1000.0 * screen.1 as f64).round();
                    println!("CLICK r{round} screen=({sx}, {sy}) target={:?} args={a}", a.get("target").and_then(|t| t.as_str()).unwrap_or(""));
                }
                None => println!("CLICK r{round} none"),
            }
        }
    }

    /// How far the model's clicks land on a chess board screenshot
    /// (bench/chess.html: board at (40, 80), 72 px squares, frame 1280x832).
    /// PROBE_LANDMARKS="Moves@689,178;…" first asks for named texts at known
    /// frame points (on PROBE_LANDMARK_FRAME if set, else the board) and
    /// prints how far off each was.
    /// PROBE_SQUARES="e2 g1 b8"; PROBE_ASK="Click the square {t}." One
    /// session asks for each square in turn, like a game, waiting for each
    /// turn to end. A click is scored against the square its target names.
    #[test]
    #[ignore = "talks to the live model; needs the realtime key"]
    fn aim_probe() {
        let cfg = crate::config::Config::load().expect("config");
        let jpeg = std::fs::read(std::env::var("PROBE_FRAME").expect("PROBE_FRAME")).expect("frame");
        let ask = std::env::var("PROBE_ASK").unwrap_or_else(|_| "Click the square {t}.".into());
        let squares: Vec<String> = std::env::var("PROBE_SQUARES").expect("PROBE_SQUARES").split_whitespace().map(String::from).collect();
        // PROBE_SIDE=black: the board as chess.html?black=1 draws it, from
        // black's side (a1 top right).
        let black = std::env::var("PROBE_SIDE").is_ok_and(|v| v == "black");
        let centre = |sq: &str| -> Option<(f64, f64)> {
            let mut c = sq.trim().chars();
            let f = "abcdefgh".find(c.next()?.to_ascii_lowercase())? as f64;
            let r = c.next()?.to_digit(10)? as f64;
            let (col, row) = if black { (7.0 - f, r - 1.0) } else { (f, 8.0 - r) };
            (c.next().is_none() && (1.0..=8.0).contains(&r)).then_some((40.0 + 72.0 * col + 36.0, 80.0 + 72.0 * row + 36.0))
        };
        let frame = (1280.0, 832.0);
        let image = std::env::var("PROBE_SPACE").is_ok_and(|v| v == "image");
        let space = if image { CoordinateSpace::Image } else { CoordinateSpace::Normalized1000 };
        let scale = if image { (1.0, 1.0) } else { (frame.0 / 1000.0, frame.1 / 1000.0) };
        let ground = std::env::var("PROBE_GROUND").unwrap_or_default();
        let marks: Vec<(String, f64, f64)> = std::env::var("PROBE_GROUND_MARKS")
            .unwrap_or_default()
            .split(';')
            .filter_map(|t| {
                let (name, rest) = t.split_once('@')?;
                let (x, y) = rest.split_once(',')?;
                Some((name.trim().to_string(), x.trim().parse().ok()?, y.trim().parse().ok()?))
            })
            .collect();
        // Landmarks in the model's coordinates.
        let marks_model: Vec<(String, (f64, f64))> = marks.iter().map(|(n, x, y)| (n.clone(), (x / scale.0, y / scale.1))).collect();
        let (system, specs) = setup(&cfg, (1470, 956), (1280, 832), space);
        let ground = ground == "aim";
        let (tx, rx) = realtime::connect(&cfg.realtime, &system, &specs).expect("connect");
        let landmark_frame = std::env::var("PROBE_LANDMARK_FRAME").ok().map(|p| std::fs::read(p).expect("landmark frame"));
        let _ = tx.send(Input::Frame(landmark_frame.clone().unwrap_or_else(|| jpeg.clone())));
        // Landmarks: named things on the page with known centres, asked
        // first, to see whether the aim error on them matches the board's.
        let landmarks: Vec<(String, f64, f64)> = std::env::var("PROBE_LANDMARKS")
            .unwrap_or_default()
            .split(';')
            .filter_map(|t| {
                let (name, rest) = t.split_once('@')?;
                let (x, y) = rest.split_once(',')?;
                Some((name.trim().to_string(), x.trim().parse().ok()?, y.trim().parse().ok()?))
            })
            .collect();
        for (name, lx, ly) in &landmarks {
            let _ = tx.send(Input::Text(format!("Click the text \u{201c}{name}\u{201d}.")));
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut got = None;
            while Instant::now() < deadline {
                let Ok(out) = rx.recv_timeout(Duration::from_millis(200)) else { continue };
                match out {
                    Output::ToolCall(call) => {
                        if call.name == "click" && got.is_none() {
                            got = Some(call.args.clone());
                        }
                        let _ = tx.send(Input::ToolResult { call_id: call.id, name: call.name, output: "ok".into() });
                    }
                    Output::TurnComplete if got.is_some() => break,
                    _ => {}
                }
            }
            match got.and_then(|a| Some((a.get("x")?.as_f64()?, a.get("y")?.as_f64()?))) {
                Some((x, y)) => println!("LANDMARK {name:?} off ({:+.0},{:+.0})", x * scale.0 - lx, y * scale.1 - ly),
                None => println!("LANDMARK {name:?} no point"),
            }
        }
        if landmark_frame.is_some() {
            let _ = tx.send(Input::Frame(jpeg.clone()));
        }
        // How long the frame sits before the first question, and how many
        // copies are sent (a live call streams one per second).
        let delay: u64 = std::env::var("PROBE_DELAY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        let copies: u32 = std::env::var("PROBE_COPIES").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
        for _ in 1..copies {
            std::thread::sleep(Duration::from_millis(1000));
            let _ = tx.send(Input::Frame(jpeg.clone()));
        }
        std::thread::sleep(Duration::from_millis(delay));
        let (mut hits, mut clicks, mut wrong_square, mut nopoint) = (0, 0, 0, 0);
        let mut errs = Vec::new();
        // One turn: send `text`, answer tool calls with `answer`, return the
        // calls once the turn is complete.
        let turn = |text: String, answer: &mut dyn FnMut(&crate::llm::ToolCall) -> String| -> Vec<crate::llm::ToolCall> {
            let _ = tx.send(Input::Text(text));
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut calls = Vec::new();
            while Instant::now() < deadline {
                let Ok(out) = rx.recv_timeout(Duration::from_millis(200)) else { continue };
                match out {
                    Output::ToolCall(call) => {
                        let output = answer(&call);
                        let _ = tx.send(Input::ToolResult { call_id: call.id.clone(), name: call.name.clone(), output });
                        calls.push(call);
                    }
                    Output::TurnComplete if !calls.is_empty() => break,
                    _ => {}
                }
            }
            calls
        };
        // PROBE_GROUND=aim: the call's own aim check (AimCheck) on the
        // first click, with PROBE_GROUND_MARKS as the screen's landmarks.
        let mut again = None;
        if ground {
            let mut aim = AimCheck::default();
            let first = ask.replace("{t}", &squares[0]);
            let mut held = false;
            turn(first, &mut |c| {
                if c.name == "click" && !held && aim.start("probe", &squares[0], marks_model.clone()) {
                    held = true;
                    return HELD_FOR_AIM.into();
                }
                "ok".into()
            });
            while let Some(next) = aim.next() {
                if !aim.active() {
                    again = Some(next);
                    break;
                }
                turn(next, &mut |c| {
                    let at = match (c.args.get("x").and_then(|v| v.as_f64()), c.args.get("y").and_then(|v| v.as_f64())) {
                        (Some(x), Some(y)) => Some((x, y)),
                        _ => None,
                    };
                    let out = aim.answer(at);
                    println!("POINT {}", out);
                    out
                });
            }
        }
        for sq in &squares {
            let _ = tx.send(Input::Text(again.take().unwrap_or_else(|| ask.replace("{t}", sq))));
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut seen = Vec::new();
            while Instant::now() < deadline {
                let Ok(out) = rx.recv_timeout(Duration::from_millis(200)) else { continue };
                match out {
                    Output::ToolCall(call) => {
                        if call.name == "click" {
                            seen.push(call.args.clone());
                        }
                        let _ = tx.send(Input::ToolResult { call_id: call.id, name: call.name, output: "ok".into() });
                    }
                    Output::TurnComplete if !seen.is_empty() => break,
                    _ => {}
                }
            }
            if seen.is_empty() {
                println!("AIM {sq:3} no click");
            }
            for a in seen {
                clicks += 1;
                let target = a.get("target").and_then(|t| t.as_str()).unwrap_or("").to_string();
                let named = target.split(|c: char| !c.is_alphanumeric()).find_map(|w| centre(w).map(|c| (w.to_lowercase(), c)));
                if named.as_ref().is_none_or(|(w, _)| w != &sq.to_lowercase()) {
                    wrong_square += 1;
                }
                let truth = named.map(|n| n.1).or_else(|| centre(sq)).unwrap();
                match (a.get("x").and_then(|v| v.as_f64()), a.get("y").and_then(|v| v.as_f64())) {
                    (Some(x), Some(y)) => {
                        let (fx, fy) = (x * scale.0, y * scale.1);
                        let (dx, dy) = (fx - truth.0, fy - truth.1);
                        let hit = dx.abs() <= 36.0 && dy.abs() <= 36.0;
                        hits += hit as u32;
                        errs.push(dx.hypot(dy));
                        println!("AIM {sq:3} {} at ({fx:.0},{fy:.0}) off ({dx:+.0},{dy:+.0}) target={target:?}", if hit { "HIT " } else { "MISS" });
                    }
                    _ => {
                        nopoint += 1;
                        println!("AIM {sq:3} no point, target={target:?}");
                    }
                }
            }
        }
        let _ = tx.send(Input::Close);
        errs.sort_by(|a, b| a.total_cmp(b));
        let median = errs.get(errs.len() / 2).copied().unwrap_or(f64::NAN);
        println!(
            "AIM SUMMARY asked {} clicks {clicks} hits {hits} no-point {nopoint} wrong-square {wrong_square} median error {median:.0}px",
            squares.len()
        );
    }

    #[test]
    #[ignore = "talks to the live model; needs the realtime key"]
    fn live_probe() {
        let cfg = crate::config::Config::load().expect("config");
        // PROBE_REQUESTS="first|second" replaces the default requests.
        let custom = std::env::var("PROBE_REQUESTS").unwrap_or_default();
        let requests: Vec<&str> = if custom.trim().is_empty() {
            vec![
                "Open the Calculator app.",
                "Write an email to test@example.com saying hi from Open Skydive.",
                "Open YouTube.",
            ]
        } else {
            custom.split('|').map(str::trim).filter(|q| !q.is_empty()).collect()
        };
        let rounds: usize = std::env::var("PROBE_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
        let mut red = 0;
        // One session at a time: the key's quota refuses parallel ones.
        for round in 0..rounds {
            for &q in &requests {
                let r = run(&cfg, q);
                let bad = r.words_before_action > 3 || r.lines > 1 || r.repeats > 0 || r.first_action.is_none();
                red += bad as usize;
                println!(
                    "{} r{round} {:<62} before={:>2}w lines={} total={:>3}w first={:>5} calls={:?} repeats={}\n     said: {}",
                    if bad { "RED  " } else { "green" },
                    q,
                    r.words_before_action,
                    r.lines,
                    r.words_total,
                    r.first_action.map(|t| format!("{t:.1}s")).unwrap_or("none".into()),
                    r.calls,
                    r.repeats,
                    r.said.trim(),
                );
                if bad || std::env::var("PROBE_TRACE").is_ok() {
                    for t in &r.trace {
                        println!("       {t}");
                    }
                }
            }
        }
        assert_eq!(red, 0, "{red} runs talked before acting, repeated an action, or never acted");
    }
}
