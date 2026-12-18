//! Live sessions with a model on your own hardware: DeepSeek-V4.1 served by
//! llama-server behind `skylive` (see `skyfast/server/skylive.py`), usually on
//! another Mac reached through an SSH tunnel.
//!
//! There is no speech-to-speech model here, so this side does what a
//! realtime API does on its servers:
//! * the microphone goes through on-device speech recognition, with a small
//!   energy detector deciding when a phrase starts and ends;
//! * replies are spoken with the system voice, sentence by sentence;
//! * the conversation is one growing context on the server. Screens, words
//!   and tool results are appended to it as they come, and a reply can be cut
//!   short to let new input in: the user talking (barge-in), or a new screen
//!   while the model is still thinking. The cut-off part stays in the context
//!   and the model picks up from there, so it thinks while it watches.
//!
//! The link to the server can be slow (a home uplink), so frames are shrunk
//! to [`FRAME_WIDTH`] and only what is new is ever sent: the server keeps the
//! history, frames included.

use super::{Input, Output};
use crate::config::RealtimeConfig;
use crate::llm::{ToolCall, ToolSpec};
use anyhow::{Context, Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, select, tick};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

pub const DEFAULT_MODEL: &str = "deepseek-v4.1-flash-1017";
pub const DEFAULT_URL: &str = "http://127.0.0.1:18081";

/// Frames go out at most this wide. On a 1.5 Mbit/s uplink an 800 px JPEG at
/// quality 50 (about 25 KB) takes under 0.2 s, and clicks still land on
/// small controls (measured on the README screenshots; 512 px missed some).
const FRAME_WIDTH: u32 = 800;
const FRAME_QUALITY: u8 = 50;


/// Speech detection: a phrase starts after this much loud audio and ends
/// after this much quiet.
const SPEECH_START: Duration = Duration::from_millis(120);
const SPEECH_END: Duration = Duration::from_millis(700);
/// Audio kept from before the start was detected, so the first word is whole.
const PRE_ROLL: Duration = Duration::from_millis(300);

/// Open a session on the server and stream on a background thread, like
/// [`super::connect`] does for the WebSocket providers.
pub fn connect(cfg: &RealtimeConfig, system: &str, tools: &[ToolSpec]) -> Result<(Sender<Input>, Receiver<Output>)> {
    let base = cfg.url.clone().unwrap_or_else(|| DEFAULT_URL.to_string());
    let addr = host_port(&base)?;
    // A tick session: the model answers each tick with one command line (see `parse_line`),
    // under skylive's own prompt; the app's system prompt and tool list are for the other
    // providers.
    let _ = (system, tools);
    // Pick up the last session if it closed recently, so a follow-up after Stop (or after
    // restarting the app) keeps the model's memory of the task.
    let last = last_session();
    let created = post_json(&addr, "/tick_session", &json!({"resume": last.as_ref().map(|(id, _)| id)}))
        .with_context(|| format!("could not reach the local model server at {base} (is the SSH tunnel up?)"))?;
    let id = created["id"].as_str().ok_or_else(|| anyhow!("the server did not open a session: {created}"))?.to_string();
    let goal = match last {
        Some((old, goal)) if old == id => goal,
        _ => String::new(),
    };
    log::info!("local: tick session {id} on {base}{}", if goal.is_empty() { "" } else { " (resumed)" });

    let (in_tx, in_rx) = crossbeam_channel::unbounded::<Input>();
    let (out_tx, out_rx) = crossbeam_channel::unbounded::<Output>();
    let language = cfg.language.clone();
    // A neural voice server (Caramel-2, see skyfast/server/caramel_tts.py) if configured, else the system voice.
    let mouth = match cfg.tts_url.as_deref() {
        Some(url) => {
            let voice = cfg.voice.clone().unwrap_or_else(|| "caramel-2-female".into());
            Some(Mouth::new(host_port(url)?, voice, out_tx.clone())?)
        }
        None => None,
    };
    std::thread::Builder::new().name("realtime-local".into()).spawn(move || {
        let _ = out_tx.send(Output::Ready);
        let mut s = Local::new(addr.clone(), id.clone(), out_tx.clone(), language.as_deref(), mouth);
        s.carry_goal = !goal.is_empty();
        s.goal = goal;
        s.run(&in_rx);
        // the server keeps the session: the next call within RESUME_WITHIN picks it up
        remember_session(&id, &s.goal);
        log::info!("local: session {id} closed after {} ticks ({} cut short)", s.ticks, s.cuts);
        let _ = out_tx.send(Output::Closed);
    })?;
    Ok((in_tx, out_rx))
}

/// A session closed less than this long ago is picked up again by the next call.
const RESUME_WITHIN: Duration = Duration::from_secs(30 * 60);

fn resume_file() -> std::path::PathBuf {
    crate::config::Config::dir().join("live_session.json")
}

/// The last session's id and goal, if it closed within `RESUME_WITHIN`.
fn last_session() -> Option<(String, String)> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(resume_file()).ok()?).ok()?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    if now.saturating_sub(v["closed"].as_u64()?) >= RESUME_WITHIN.as_secs() {
        return None;
    }
    Some((v["id"].as_str()?.to_string(), v["goal"].as_str().unwrap_or("").to_string()))
}

fn remember_session(id: &str, goal: &str) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let v = json!({"id": id, "goal": goal, "closed": now});
    if let Err(e) = std::fs::write(resume_file(), v.to_string()) {
        log::warn!("local: could not save the session for resuming: {e}");
    }
}

/// Start the next call on a fresh session (New session in the app).
pub fn forget_session() {
    let _ = std::fs::remove_file(resume_file());
}

fn host_port(url: &str) -> Result<String> {
    let rest = url.strip_prefix("http://").ok_or_else(|| anyhow!("the local model URL must start with http:// ({url})"))?;
    let hp = rest.split('/').next().unwrap_or(rest);
    // Frames, speech and tool results go out unencrypted: meant for loopback, with an SSH
    // tunnel (or another encrypted link) carrying them to the model host.
    let host = hp.rsplit_once(':').map_or(hp, |(h, _)| h);
    if !matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| {
            log::warn!("local: {host} is not this Mac; screenshots and speech go to it unencrypted. Use an SSH tunnel to 127.0.0.1 unless the link itself is encrypted.")
        });
    }
    Ok(if hp.contains(':') { hp.to_string() } else { format!("{hp}:80") })
}

// ---------------------------------------------------------------------------
// HTTP, by hand: a turn's stream must be cut from another thread at once,
// which a socket shutdown does.

fn open(addr: &str) -> Result<TcpStream> {
    let sock = addr.to_socket_addrs()?.next().ok_or_else(|| anyhow!("no address for {addr}"))?;
    let s = TcpStream::connect_timeout(&sock, Duration::from_secs(5))?;
    s.set_nodelay(true)?;
    Ok(s)
}

fn request(s: &mut TcpStream, addr: &str, method: &str, path: &str, body: &[u8]) -> Result<()> {
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes())?;
    s.write_all(body)?;
    Ok(())
}

/// Read a response's status line and headers; returns (status, chunked).
fn read_head(r: &mut impl BufRead) -> Result<(u16, bool, Option<usize>)> {
    let mut line = String::new();
    r.read_line(&mut line)?;
    let status: u16 = line.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or_else(|| anyhow!("bad status line {line:?}"))?;
    let (mut chunked, mut len) = (false, None);
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        let l = line.to_ascii_lowercase();
        if l.starts_with("transfer-encoding:") && l.contains("chunked") {
            chunked = true;
        } else if let Some(v) = l.strip_prefix("content-length:") {
            len = v.trim().parse().ok();
        }
    }
    Ok((status, chunked, len))
}

fn post_json(addr: &str, path: &str, body: &Value) -> Result<Value> {
    let mut s = open(addr)?;
    s.set_read_timeout(Some(Duration::from_secs(20)))?;
    request(&mut s, addr, "POST", path, body.to_string().as_bytes())?;
    let mut r = BufReader::new(s);
    let (status, _, len) = read_head(&mut r)?;
    let mut buf = Vec::new();
    match len {
        Some(n) => {
            buf.resize(n, 0);
            r.read_exact(&mut buf)?;
        }
        None => {
            r.read_to_end(&mut buf)?;
        }
    }
    if status != 200 {
        bail!("HTTP {status}: {}", String::from_utf8_lossy(&buf));
    }
    Ok(serde_json::from_slice(&buf)?)
}

// ---------------------------------------------------------------------------
// Speech in: phrase detection and on-device recognition.

#[cfg(target_os = "macos")]
use crate::voice::system::{Recognizer, Stream};

#[derive(Default)]
struct Ears {
    #[cfg(target_os = "macos")]
    rec: Option<Recognizer>,
    #[cfg(target_os = "macos")]
    stream: Option<Stream>,
    /// Recent audio from before a phrase started.
    pre: std::collections::VecDeque<f32>,
    rate: u32,
    loud_for: Duration,
    quiet_for: Duration,
    /// Slowly adapting background level.
    floor: f32,
    in_phrase: bool,
    /// The phrase ended; waiting for the recogniser's final text.
    finishing: Option<Instant>,
    last_partial: String,
}

/// What the ears noticed in a block of audio.
enum Heard {
    Nothing,
    /// Words are coming in (the user is talking).
    Partial(String),
    /// A finished phrase.
    Phrase(String),
}

impl Ears {
    fn new(language: Option<&str>) -> Self {
        let mut e = Self { floor: 0.003, ..Default::default() };
        #[cfg(target_os = "macos")]
        {
            match crate::voice::system::authorize().and_then(|_| Recognizer::new(language)) {
                Ok(r) => e.rec = Some(r),
                Err(err) => log::warn!("local: no speech recognition ({err:#}); typed text still works"),
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = language;
        e
    }

    fn hear(&mut self, samples: &[f32], rate: u32) -> Heard {
        if samples.is_empty() {
            return self.poll();
        }
        self.rate = rate;
        let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
        let dur = Duration::from_secs_f32(samples.len() as f32 / rate.max(1) as f32);
        let loud = rms > (self.floor * 4.0).max(0.012);
        if !self.in_phrase {
            // Track the background only while nobody talks.
            self.floor = 0.995 * self.floor + 0.005 * rms.min(0.05);
            self.pre.extend(samples.iter().copied());
            let keep = (PRE_ROLL.as_secs_f32() * rate as f32) as usize;
            while self.pre.len() > keep {
                self.pre.pop_front();
            }
            self.loud_for = if loud { self.loud_for + dur } else { Duration::ZERO };
            if self.loud_for >= SPEECH_START && self.finishing.is_none() {
                self.begin(rate);
            }
            return self.poll();
        }
        self.feed(samples);
        self.quiet_for = if loud { Duration::ZERO } else { self.quiet_for + dur };
        if self.quiet_for >= SPEECH_END {
            self.end();
        }
        self.poll()
    }

    fn begin(&mut self, rate: u32) {
        self.in_phrase = true;
        self.quiet_for = Duration::ZERO;
        self.last_partial.clear();
        #[cfg(target_os = "macos")]
        if let Some(rec) = &self.rec {
            match Stream::start(rec, rate) {
                Ok(s) => {
                    let pre: Vec<f32> = self.pre.drain(..).collect();
                    s.append(&pre);
                    self.stream = Some(s);
                }
                Err(e) => log::warn!("local: speech recognition: {e:#}"),
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = rate;
    }

    fn feed(&mut self, samples: &[f32]) {
        #[cfg(target_os = "macos")]
        if let Some(s) = &self.stream {
            s.append(samples);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = samples;
    }

    fn end(&mut self) {
        self.in_phrase = false;
        self.loud_for = Duration::ZERO;
        self.finishing = Some(Instant::now());
        #[cfg(target_os = "macos")]
        if let Some(s) = &mut self.stream {
            s.end();
        }
    }

    fn poll(&mut self) -> Heard {
        #[cfg(target_os = "macos")]
        {
            let Some(s) = &self.stream else {
                self.finishing = None;
                return Heard::Nothing;
            };
            if let Some(waited) = self.finishing {
                let fin = s.try_final();
                // The recogniser can be slow to finalise: after a second the
                // partial text is good enough.
                if fin.is_some() || waited.elapsed() > Duration::from_secs(1) {
                    let text = match fin {
                        Some(Ok(t)) => t,
                        _ => s.partial(),
                    };
                    self.stream = None;
                    self.finishing = None;
                    return if text.trim().is_empty() { Heard::Nothing } else { Heard::Phrase(text) };
                }
                return Heard::Nothing;
            }
            let p = s.partial();
            if !p.is_empty() && p != self.last_partial {
                self.last_partial = p.clone();
                return Heard::Partial(p);
            }
        }
        Heard::Nothing
    }
}

// ---------------------------------------------------------------------------
// The tick loop.
//
// The model sees the call as a run of ticks. A tick is one short request: a one-line state
// header (time, network round trip, the last action that landed and its result, an action
// still running, what the user said or typed since the last tick) plus a screenshot when the
// screen changed. The model answers with one command line. Ticks follow each other at once
// while the model thinks or acts, about every TICK_GAP while it waits on something that just
// happened, every HEARTBEAT while it waits on nothing, and at once on new words, a landed
// action or a changed screen. The server keeps the ticks as one growing prompt, so only the
// new tick is prefilled.

/// Between ticks while the model waits right after an action (pages loading).
const TICK_GAP: Duration = Duration::from_millis(700);
/// Between ticks while the model waits and nothing has happened lately.
const HEARTBEAT: Duration = Duration::from_secs(4);
/// Partial speech is passed on at most this often.
const PARTIAL_EVERY: Duration = Duration::from_millis(300);
/// The share of a thumbnail's pixels that must change for the screen to count as changed.
const SCREEN_CHANGED: f32 = 0.015;
/// After an action landed, any change at all (a calculator's digits are well under 1.5% of
/// the screen) is worth showing, so the model sees its result.
const SCREEN_TOUCHED: f32 = 0.001;
/// A running action gets a tick (with pending=...) once it has run this long.
const PENDING_TICK_AFTER: Duration = Duration::from_millis(1500);
/// A runaway guard: ticks for one request before the loop stops by itself (and says so).
/// Long shopping flows ran past 80 (WAITs are ticks too).
const MAX_TICKS_PER_REQUEST: u32 = 300;
/// While working, the loop is never quiet longer than this.
const STALL_AFTER: Duration = Duration::from_secs(10);
/// A call whose result has not come back in this long is given up on.
const CALL_GIVE_UP: Duration = Duration::from_secs(60);
/// No tick answer in this long: the server or the tunnel is stuck.
const TICK_TIMEOUT: Duration = Duration::from_secs(150);
/// Actions remembered for the header.
const ACTION_RING: usize = 8;

struct Frame {
    b64: String,
    thumb: Vec<u8>,
}

/// An action the model asked for, in the order asked.
struct Action {
    line: String,
    /// Seconds since the call began, when it was sent to the agent.
    at: f32,
    id: String,
    /// The agent's result once it ran.
    result: Option<String>,
}

struct InFlight {
    sock: TcpStream,
    rx: Receiver<Result<(Value, f32)>>,
    n: u64,
}

struct Local {
    addr: String,
    sid: String,
    out: Sender<Output>,
    /// Speech recognition, set up when the first microphone audio arrives
    /// (typed sessions never touch the microphone or the Speech permission).
    ears: Option<Ears>,
    language: Option<String>,
    voice: crate::speech::Settings,
    /// Streams replies from a neural voice server; `None` speaks with the system voice.
    mouth: Option<Mouth>,
    start: Instant,
    /// A request is being worked on: ticks run.
    task: bool,
    ticks_this_request: u32,
    /// Finished phrases and typed text since the last tick.
    heard: Vec<String>,
    /// The request being worked on, in the user's words (every header carries it, so it
    /// survives the server folding old ticks away).
    goal: String,
    /// The model's latest plan (from a planning tick, or a THINK).
    plan: String,
    /// The next tick may reason before it answers (a new request, or after a failure).
    want_think: bool,
    last_think_tick: u64,
    /// Named controls on screen with their positions, sent with the next screenshot.
    elements: Option<String>,
    /// Words of a phrase still being spoken.
    partial: String,
    last_partial_tick: Instant,
    frame: Option<Frame>,
    sent_thumb: Option<Vec<u8>>,
    /// How much the newest frame differs from the last one sent (share of thumbnail pixels).
    screen_diff: f32,
    /// An action landed since the last frame was sent.
    landed_since_frame: bool,
    /// The next tick must carry a frame (takeover).
    force_frame: bool,
    inflight: Option<InFlight>,
    n_tick: u64,
    /// A tick that was cut short: the server forgets it with the next one.
    drop_tick: Option<u64>,
    next_tick: Option<Instant>,
    last_tick_at: Instant,
    actions: std::collections::VecDeque<Action>,
    /// Calls handed to the agent whose results haven't come back.
    outstanding: HashMap<String, Instant>,
    /// Calls given up on (takeover): their late results are dropped.
    abandoned: HashSet<String>,
    rtt_ms: u32,
    /// The user took the mouse or keyboard: say so in the next tick, then stop.
    user_override: bool,
    stop_after_tick: bool,
    /// WAITs in a row.
    waits: u32,
    /// THINKs in a row, and the last one.
    thinks: u32,
    last_think: String,
    /// The thumbnail when the last action was sent, and that action's point if it was a click.
    action_thumb: Option<Vec<u8>>,
    last_action: Option<String>,
    /// Notes for the model in the next header (a stall, a click that did nothing).
    notes: Vec<String>,
    /// Follow-ups the loop runs by itself: a find for a refused click (call id -> click name,
    /// label), and the click it then makes.
    auto_finds: std::collections::HashMap<String, (&'static str, String)>,
    /// Command lines known not to work here (refused, or no effect): the server re-draws
    /// rather than return one, and they are not run again.
    avoid: Vec<String>,
    n_cmds: u32,
    ticks: u32,
    cuts: u32,
    /// Failed ticks in a row, and when the next try may go.
    fails: u32,
    retry_at: Instant,
    /// A resumed session: the first words are a follow-up to `goal`.
    carry_goal: bool,
}

impl Local {
    fn new(addr: String, sid: String, out: Sender<Output>, language: Option<&str>, mouth: Option<Mouth>) -> Self {
        let now = Instant::now();
        Self {
            addr,
            sid,
            out,
            ears: None,
            language: language.map(str::to_string),
            voice: crate::speech::Settings::default(),
            mouth,
            start: now,
            task: false,
            ticks_this_request: 0,
            heard: Vec::new(),
            goal: String::new(),
            plan: String::new(),
            want_think: false,
            last_think_tick: 0,
            elements: None,
            partial: String::new(),
            last_partial_tick: now,
            frame: None,
            sent_thumb: None,
            screen_diff: 0.0,
            landed_since_frame: false,
            force_frame: false,
            inflight: None,
            n_tick: 0,
            drop_tick: None,
            next_tick: None,
            last_tick_at: now,
            actions: std::collections::VecDeque::new(),
            outstanding: HashMap::new(),
            abandoned: HashSet::new(),
            rtt_ms: 0,
            user_override: false,
            stop_after_tick: false,
            waits: 0,
            thinks: 0,
            last_think: String::new(),
            action_thumb: None,
            last_action: None,
            notes: Vec::new(),
            avoid: Vec::new(),
            auto_finds: std::collections::HashMap::new(),
            n_cmds: 0,
            ticks: 0,
            cuts: 0,
            fails: 0,
            retry_at: now,
            carry_goal: false,
        }
    }

    fn secs(&self) -> f32 {
        self.start.elapsed().as_secs_f32()
    }

    fn run(&mut self, input: &Receiver<Input>) {
        let ticker = tick(Duration::from_millis(30));
        loop {
            let tick_rx = self.inflight.as_ref().map(|t| t.rx.clone()).unwrap_or_else(crossbeam_channel::never);
            select! {
                recv(input) -> msg => match msg {
                    Ok(Input::Close) | Err(_) => {
                        self.cut_tick();
                        self.silence();
                        return;
                    }
                    Ok(i) => self.input(i),
                },
                recv(tick_rx) -> r => {
                    if let Ok(r) = r {
                        self.tick_done(r);
                    }
                }
                recv(ticker) -> _ => {
                    if let Some(Heard::Phrase(p)) = self.ears.as_mut().map(Ears::poll) {
                        self.phrase(p);
                    }
                }
            }
            self.schedule();
        }
    }

    fn input(&mut self, i: Input) {
        match i {
            Input::Audio(samples, rate) => {
                let heard = self.ears.get_or_insert_with(|| Ears::new(self.language.as_deref())).hear(&samples, rate);
                match heard {
                    Heard::Partial(p) => {
                        if crate::speech::is_echo(&p) {
                            return;
                        }
                        if crate::speech::is_speaking() || crate::speech::live_audible() {
                            self.silence();
                        }
                        let _ = self.out.send(Output::UserTranscript { text: p.clone(), done: false });
                        self.partial = p;
                        self.task_on();
                        if self.last_partial_tick.elapsed() >= PARTIAL_EVERY {
                            self.next_tick = Some(Instant::now());
                        }
                    }
                    Heard::Phrase(p) => self.phrase(p),
                    Heard::Nothing => {}
                }
            }
            Input::Frame(jpeg) => match shrink(&jpeg) {
                Ok((small, thumb)) => {
                    self.screen_diff = self.sent_thumb.as_ref().map_or(1.0, |s| thumb_diff(s, &thumb));
                    self.frame = Some(Frame { b64: super::b64(&small), thumb });
                }
                Err(e) => log::warn!("local: frame: {e:#}"),
            },
            Input::Text(t) => self.words(t),
            Input::Note(n) => self.heard.push(format!("(note: {n})")),
            Input::ToolResult { call_id, output, .. } => {
                if self.abandoned.remove(&call_id) || self.outstanding.remove(&call_id).is_none() {
                    return;
                }
                if let Some((name, label)) = self.auto_finds.remove(&call_id) {
                    self.found(name, &label, &output);
                    return;
                }
                if let Some(a) = self.actions.iter_mut().find(|a| a.id == call_id) {
                    a.result = Some(clip(&for_model(&output), 140));
                    if output.starts_with("refused") || output.starts_with("not clicked") {
                        let line = a.line.clone();
                        self.avoid_line(line);
                    }
                }
                // the label is right but the point was far off: look the label up on the
                // whole screen and click it there
                if output.starts_with("not clicked") && output.contains("nothing named that is near")
                    && let Some(a) = self.actions.iter().find(|a| a.id == call_id)
                    && let Some(Cmd::Call(name @ ("click" | "double_click"), args)) = parse_line(&a.line)
                    && let Some(label) = args["target"].as_str().filter(|l| !l.is_empty())
                {
                    let label = label.to_string();
                    self.n_cmds += 1;
                    let id = format!("{}-{}-find", self.sid, self.n_cmds);
                    log::info!("local: {name} {label:?} was far off; finding it on screen");
                    self.auto_finds.insert(id.clone(), (name, label.clone()));
                    self.outstanding.insert(id.clone(), Instant::now());
                    let _ = self.out.send(Output::ToolCall(ToolCall { id, name: "find".into(), args: json!({"target": label}) }));
                    let _ = self.out.send(Output::CallsEnd);
                    return;
                }
                self.landed_since_frame = true;
                if self.task {
                    // a moment for the screen to show the result
                    self.next_tick = Some(Instant::now() + Duration::from_millis(150));
                }
            }
            Input::Override => self.take_over(),
            Input::Elements(e) => self.elements = Some(e),
            Input::Close => {}
        }
    }

    fn phrase(&mut self, p: String) {
        let p = crate::speech::strip_echo_prefix(&p);
        if p.trim().is_empty() || crate::speech::is_echo(&p) {
            return;
        }
        log::info!("local: heard {p:?}");
        let _ = self.out.send(Output::UserTranscript { text: p.clone(), done: true });
        self.words(p);
    }

    /// New words from the user: the tick being computed is out of date.
    fn words(&mut self, t: String) {
        self.cut_tick();
        self.silence();
        // a new request starts a new goal; words during a task (or the first words on a
        // resumed session: a follow-up) add to it
        if self.task || std::mem::take(&mut self.carry_goal) {
            self.goal = clip(&format!("{} / then: {t}", self.goal), 400);
        } else {
            self.goal = clip(&t, 400);
            self.plan.clear();
        }
        self.want_think = true;
        self.heard.push(t);
        self.partial.clear();
        self.avoid.clear();
        self.task_on();
        self.next_tick = Some(Instant::now());
    }

    fn task_on(&mut self) {
        self.task = true;
        self.ticks_this_request = 0;
    }

    fn silence(&mut self) {
        crate::speech::stop();
        if let Some(m) = &self.mouth {
            m.stop();
        }
        let _ = self.out.send(Output::Interrupted);
    }

    fn cut_tick(&mut self) {
        if let Some(t) = self.inflight.take() {
            let _ = t.sock.shutdown(Shutdown::Both);
            self.drop_tick = Some(t.n);
            self.cuts += 1;
        }
    }

    /// The user took the mouse or keyboard: cancel what is in flight and queued, tell the
    /// model once (with a fresh screen), then stop until they ask again.
    fn take_over(&mut self) {
        // between tasks the user's mouse is just theirs: nothing to cancel
        if !self.task && self.inflight.is_none() && self.outstanding.is_empty() {
            return;
        }
        log::info!("local: user took over");
        self.cut_tick();
        let ids: Vec<String> = self.outstanding.drain().map(|(id, _)| id).collect();
        if !ids.is_empty() {
            super::note_cancelled(ids.clone());
            for a in self.actions.iter_mut().filter(|a| ids.contains(&a.id)) {
                a.result = Some("cancelled: the user took over".into());
            }
            self.abandoned.extend(ids);
        }
        if self.task {
            self.user_override = true;
            self.force_frame = true;
            self.next_tick = Some(Instant::now());
        }
    }

    fn schedule(&mut self) {
        if self.inflight.is_some() {
            return;
        }
        let now = Instant::now();
        if now < self.retry_at {
            return;
        }
        // the first tick waits (briefly) for the first screenshot, so the model looks before it guesses
        if self.task && (self.frame.is_none() || self.elements.is_none()) && self.start.elapsed() < Duration::from_millis(1500) {
            return;
        }
        if self.task {
            self.expire_lost_calls();
        }
        let now = Instant::now();
        let user_waiting = !self.heard.is_empty();
        let oldest_call = self.outstanding.values().min().copied();
        let due = if self.user_override {
            true
        } else if !self.task {
            false
        } else if let Some(oldest) = oldest_call {
            // an action is running: look again only if it takes long, or the user said
            // something (a follow-up must never wait on a call that may not come back)
            user_waiting
                || (oldest.elapsed() > PENDING_TICK_AFTER && self.last_tick_at.elapsed() > PENDING_TICK_AFTER)
        } else {
            self.next_tick.is_some_and(|t| now >= t)
                || (self.frame_worth_sending() && self.last_tick_at.elapsed() >= Duration::from_millis(300))
        };
        // Watchdog: while working, the loop never goes quiet. Whatever left it without a
        // next tick, look again.
        let stalled = self.task && !due && self.last_tick_at.elapsed() >= STALL_AFTER;
        if stalled {
            log::warn!(
                "local: no tick for {:.0}s while working (next_tick {:?}, {} calls out); looking again",
                self.last_tick_at.elapsed().as_secs_f32(),
                self.next_tick.map(|t| t.saturating_duration_since(now)),
                self.outstanding.len()
            );
            self.force_frame = true;
        }
        if due || stalled {
            self.send_tick();
        }
    }

    /// Calls whose results never came back: give up on them, so the loop and the
    /// model stop waiting on them.
    fn expire_lost_calls(&mut self) {
        let lost: Vec<String> =
            self.outstanding.iter().filter(|(_, at)| at.elapsed() > CALL_GIVE_UP).map(|(id, _)| id.clone()).collect();
        for id in lost {
            self.outstanding.remove(&id);
            self.auto_finds.remove(&id);
            self.abandoned.insert(id.clone());
            let line = self.actions.iter_mut().find(|a| a.id == id).map(|a| {
                a.result = Some(format!("no result after {}s; it may not have run", CALL_GIVE_UP.as_secs()));
                a.line.clone()
            });
            log::warn!("local: call {id} ({}) gave no result in {}s; not waiting for it", line.as_deref().unwrap_or("find"), CALL_GIVE_UP.as_secs());
            self.notes.push(format!(
                "{} gave no result; look at the screen and carry on",
                line.unwrap_or_else(|| "an automatic FIND".into())
            ));
            self.force_frame = true;
            self.next_tick = Some(Instant::now());
        }
    }

    /// A tick could not be sent or got no answer. Retry with backoff; from the second
    /// failure in a row, tell the user (once, then every tenth try), so a dead tunnel or
    /// a stuck server never looks like the model just stopped.
    fn tick_failed(&mut self, why: String) {
        self.fails += 1;
        let wait = Duration::from_secs(u64::from(self.fails.min(10)));
        log::warn!("local: tick failed ({} in a row, retrying in {}s): {why}", self.fails, wait.as_secs());
        if self.fails == 2 || self.fails % 10 == 0 {
            let _ = self.out.send(Output::Notice(format!(
                "Can't reach the local model ({}); retrying. If this keeps up, check the SSH tunnel to the model host and that llama-server and skylive are running.",
                clip(&why, 160)
            )));
        }
        self.retry_at = Instant::now() + wait;
        self.next_tick = Some(self.retry_at);
    }

    /// Whether the newest frame should go with the next tick.
    fn frame_worth_sending(&self) -> bool {
        self.frame.is_some()
            && (self.force_frame
                || self.sent_thumb.is_none()
                || self.screen_diff > SCREEN_CHANGED
                || (self.landed_since_frame && self.screen_diff > SCREEN_TOUCHED))
    }

    fn header(&self, screen_new: bool) -> String {
        let landed = self
            .actions
            .iter()
            .rev()
            .find_map(|a| a.result.as_ref().map(|r| format!("({} @{:.1}s: {r})", a.line, a.at)))
            .unwrap_or_else(|| "none".into());
        let pending = self
            .actions
            .iter()
            .find(|a| self.outstanding.contains_key(&a.id))
            .map(|a| format!("({} @{:.1}s)", a.line, a.at))
            .unwrap_or_else(|| "none".into());
        let mut user = self.heard.join(" ");
        if !self.partial.is_empty() {
            user = format!("{user} {}…", self.partial).trim().to_string();
        }
        format!(
            "[t={:.1}s rtt={}ms goal=\"{}\" plan=\"{}\" landed={landed} pending={pending} user=\"{}\" screen={}]{}{}",
            self.secs(),
            self.rtt_ms,
            self.goal.replace('"', "'"),
            self.plan.replace('"', "'"),
            user.replace('"', "'"),
            if screen_new { "new" } else { "same" },
            if self.user_override { " [USER_OVERRIDE]" } else { "" },
            self.notes.iter().map(|n| format!(" [note: {n}]")).collect::<String>()
        )
    }

    fn send_tick(&mut self) {
        if self.ticks_this_request >= MAX_TICKS_PER_REQUEST {
            log::warn!("local: {MAX_TICKS_PER_REQUEST} ticks without new words; stopping");
            let _ = self.out.send(Output::Notice(format!(
                "Stopped after {MAX_TICKS_PER_REQUEST} steps on this request without finishing. Type \"continue\" to keep going, or say what to change."
            )));
            self.end_task();
            return;
        }
        let attach = self.frame_worth_sending();
        let header = self.header(attach);
        self.n_tick += 1;
        let mut body = json!({"header": header, "n": self.n_tick});
        if let Some(d) = self.drop_tick.take() {
            body["drop"] = json!(d);
        }
        if !self.avoid.is_empty() {
            body["avoid"] = json!(self.avoid);
        }
        // think first on a new request, and after something went wrong (not every tick)
        if !self.notes.is_empty() && self.n_tick.saturating_sub(self.last_think_tick) >= 3 {
            self.want_think = true;
        }
        if std::mem::take(&mut self.want_think) {
            body["think"] = json!(true);
            self.last_think_tick = self.n_tick;
        }
        if attach && let Some(f) = &self.frame {
            body["jpeg"] = json!(f.b64);
            if let Some(e) = &self.elements {
                body["elements"] = json!(e);
            }
            self.sent_thumb = Some(f.thumb.clone());
            self.screen_diff = 0.0;
            self.landed_since_frame = false;
            self.force_frame = false;
        }
        log::debug!("local: tick {} {header}", self.n_tick);
        match start_tick(&self.addr, &self.sid, &body) {
            Ok((sock, rx)) => self.inflight = Some(InFlight { sock, rx, n: self.n_tick }),
            Err(e) => {
                self.tick_failed(format!("{e:#}"));
                return;
            }
        }
        self.heard.clear();
        self.notes.clear();
        self.last_partial_tick = Instant::now();
        self.last_tick_at = Instant::now();
        self.next_tick = None;
        self.ticks_this_request += 1;
        self.ticks += 1;
        if self.user_override {
            self.user_override = false;
            self.stop_after_tick = true;
        }
    }

    fn tick_done(&mut self, r: Result<(Value, f32)>) {
        let n = self.inflight.take().map(|t| t.n);
        let (v, wall) = match r {
            Ok(x) => x,
            Err(e) => {
                // the server may still hold that tick unanswered: it forgets it with the next one
                self.drop_tick = n;
                self.tick_failed(format!("{e:#}"));
                return;
            }
        };
        if std::mem::take(&mut self.fails) >= 2 {
            let _ = self.out.send(Output::Notice("The local model answers again; carrying on.".into()));
        }
        let server = v["seconds"].as_f64().unwrap_or(0.0) as f32;
        self.rtt_ms = ((wall - server).max(0.0) * 1000.0) as u32;
        let line = v["line"].as_str().unwrap_or("WAIT").to_string();
        if let Some(plan) = v["plan"].as_str().filter(|p| !p.is_empty()) {
            self.plan = clip(plan, 240);
            log::info!("local: plan: {}", self.plan);
        }
        log::info!(
            "local: tick {:.2}s (server {server:.2}s, prompt {} in {} ms{}) -> {line}",
            wall,
            v["timings"]["prompt_n"],
            v["timings"]["prompt_ms"].as_f64().unwrap_or(0.0).round(),
            if v["compacted"].as_bool() == Some(true) { ", compacted" } else { "" }
        );
        if std::mem::take(&mut self.stop_after_tick) {
            // after a takeover the model only acknowledges; the user drives now
            log::info!("local: paused after the user took over");
            let _ = self.out.send(Output::Notice("Paused: you took the mouse or keyboard. Type or say what to do next.".into()));
            self.end_task();
            return;
        }
        self.command(&line);
    }

    /// One command line from the model.
    fn command(&mut self, line: &str) {
        let now = Instant::now();
        match parse_line(line) {
            Some(Cmd::Call(name, ref args)) if human_check(name, args) => {
                log::warn!("local: left a human check to the user: {}", line.trim());
                self.notes.push("that is a human check (CAPTCHA): SPEAK asking the user to complete it, then WAIT".into());
                self.next_tick = Some(now);
            }
            Some(Cmd::Call(_, _)) if self.avoid.iter().any(|a| a == line.trim()) => {
                // the server should have re-drawn; never run a known dud
                self.notes.push(format!("{} is known not to work here; do something else", line.trim()));
                self.next_tick = Some(now);
            }
            Some(Cmd::Call(name, args)) => {
                self.waits = 0;
                self.thinks = 0;
                let thumb = self.frame.as_ref().map(|f| f.thumb.clone());
                // the same action again (a click, a scroll, a key), and nothing on screen
                // changed since the last time
                let same = self.last_action.as_deref() == Some(line.trim());
                if same && name != "type_text" && self.unchanged_since_action(thumb.as_deref()) {
                    let hint = match name {
                        "scroll" => "scroll somewhere else (the middle of the page), or use KEY cmd+f to find text",
                        _ => "FIND the element by its label, try a different spot, or use KEY",
                    };
                    self.notes.push(format!("{} had no visible effect last time; {hint}", line.trim()));
                    self.avoid_line(line.trim().to_string());
                }
                self.last_action = Some(line.trim().to_string());
                self.action_thumb = thumb;
                self.n_cmds += 1;
                // unique across sessions: the app's cancelled-call list outlives a session
                let id = format!("{}-{}", self.sid, self.n_cmds);
                self.actions.push_back(Action { line: line.trim().to_string(), at: self.secs(), id: id.clone(), result: None });
                while self.actions.len() > ACTION_RING {
                    self.actions.pop_front();
                }
                self.outstanding.insert(id.clone(), Instant::now());
                let _ = self.out.send(Output::ToolCall(ToolCall { id, name: name.into(), args }));
                let _ = self.out.send(Output::CallsEnd);
            }
            Some(Cmd::Speak(words)) => {
                self.waits = 0;
                let _ = self.out.send(Output::ModelTranscript { text: words.clone(), done: true });
                speak(&self.mouth, &self.voice, &words);
                self.next_tick = Some(now);
            }
            Some(Cmd::Think(note)) => {
                self.waits = 0;
                self.thinks += 1;
                log::info!("local: thinking: {note}");
                if note == self.last_think || self.thinks >= 3 {
                    // thinking in circles: look again and act
                    self.avoid_line(line.trim().to_string());
                    self.force_frame = true;
                    self.notes.push("you are repeating yourself in THINK; look at the screenshot and act now with one command".into());
                    self.thinks = 0;
                }
                self.plan = clip(&note, 240);
                self.last_think = note;
                self.next_tick = Some(now);
            }
            Some(Cmd::Wait) => {
                self.waits += 1;
                if self.waits >= 2 {
                    // a stall: look again with a fresh screenshot, and say if the last action did nothing
                    self.waits = 0;
                    self.force_frame = true;
                    let thumb = self.frame.as_ref().map(|f| f.thumb.clone());
                    if self.action_thumb.is_some() && self.unchanged_since_action(thumb.as_deref()) {
                        self.notes.push("screen unchanged after previous action; try a different target or strategy".into());
                    }
                    self.next_tick = Some(now + TICK_GAP);
                } else {
                    let recent = self.actions.back().is_some_and(|a| self.secs() - a.at < 3.0);
                    self.next_tick = Some(now + if recent { TICK_GAP } else { HEARTBEAT });
                }
            }
            Some(Cmd::Done(summary)) => {
                if !summary.is_empty() {
                    let _ = self.out.send(Output::ModelTranscript { text: summary, done: true });
                }
                self.end_task();
            }
            None => {
                log::info!("local: not a command: {:?}", line.trim());
                self.next_tick = Some(now + TICK_GAP);
            }
        }
    }

    /// The result of an automatic find: click the element where it really is.
    fn found(&mut self, name: &'static str, label: &str, output: &str) {
        let at = find_point(output);
        let ad = output.contains("Sponsored") || output.contains("Ad -") || output.contains(" ad ");
        let Some((x, y)) = at.filter(|_| !ad) else {
            self.notes.push(if ad {
                format!("“{label}” on screen is an ad; pick a result that is not sponsored")
            } else {
                format!("FIND could not see “{label}”; scroll, or use its exact text on screen")
            });
            if self.task {
                self.next_tick = Some(Instant::now());
            }
            return;
        };
        let line = format!("{} {x:.0} {y:.0} \"{label}\"", if name == "click" { "CLICK" } else { "DOUBLE_CLICK" });
        log::info!("local: found {label:?} at ({x:.0}, {y:.0}); clicking it");
        self.n_cmds += 1;
        let id = format!("{}-{}", self.sid, self.n_cmds);
        self.actions.push_back(Action { line, at: self.secs(), id: id.clone(), result: None });
        while self.actions.len() > ACTION_RING {
            self.actions.pop_front();
        }
        self.outstanding.insert(id.clone(), Instant::now());
        let _ = self.out.send(Output::ToolCall(ToolCall { id, name: name.into(), args: json!({"x": x, "y": y, "target": label}) }));
        let _ = self.out.send(Output::CallsEnd);
    }

    fn avoid_line(&mut self, line: String) {
        if !self.avoid.contains(&line) {
            self.avoid.push(line);
            if self.avoid.len() > 6 {
                self.avoid.remove(0);
            }
        }
    }

    /// Whether the screen looks the same as when the last action was sent.
    fn unchanged_since_action(&self, now: Option<&[u8]>) -> bool {
        match (self.action_thumb.as_deref(), now) {
            (Some(a), Some(b)) => thumb_diff(a, b) <= SCREEN_TOUCHED,
            _ => false,
        }
    }

    fn end_task(&mut self) {
        self.task = false;
        self.next_tick = None;
        let _ = self.out.send(Output::TurnComplete);
    }
}

/// Send one tick; the reply comes on the channel as (reply, seconds on the wire and server).
/// The socket is returned so the tick can be cut short from the session loop.
fn start_tick(addr: &str, sid: &str, body: &Value) -> Result<(TcpStream, Receiver<Result<(Value, f32)>>)> {
    let t0 = Instant::now();
    let mut sock = open(addr)?;
    request(&mut sock, addr, "POST", &format!("/tick_session/{sid}/tick"), body.to_string().as_bytes())?;
    let reader = sock.try_clone()?;
    // a stuck server or a half-dead tunnel must end in an error, not a silent wait
    reader.set_read_timeout(Some(TICK_TIMEOUT))?;
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::Builder::new().name("local-tick".into()).spawn(move || {
        let r = (|| -> Result<(Value, f32)> {
            let mut r = BufReader::new(reader);
            let (status, _, len) = read_head(&mut r)?;
            let mut buf = vec![0u8; len.unwrap_or(0)];
            r.read_exact(&mut buf)?;
            if status != 200 {
                bail!("HTTP {status}: {}", String::from_utf8_lossy(&buf));
            }
            Ok((serde_json::from_slice(&buf)?, t0.elapsed().as_secs_f32()))
        })();
        let _ = tx.send(r);
    })?;
    Ok((sock, rx))
}

/// The share of thumbnail pixels whose brightness moved by more than a little.
/// (128x80 grey: a calculator's new digits move a few dozen of its 10,240 pixels.)
fn thumb_diff(a: &[u8], b: &[u8]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 1.0;
    }
    let changed = a.iter().zip(b).filter(|(x, y)| x.abs_diff(**y) > 16).count();
    changed as f32 / a.len() as f32
}

fn clip(s: &str, max: usize) -> String {
    let s = s.replace('\n', " ");
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s,
    }
}

#[derive(Debug, PartialEq)]
enum Cmd {
    Call(&'static str, Value),
    Speak(String),
    Think(String),
    Wait,
    Done(String),
}

/// Parse one line of the command language (`skylive.py` TICK_PROMPT). Coordinates are
/// 0-1000 of the frame, which is the live call's coordinate space.
fn parse_line(line: &str) -> Option<Cmd> {
    // "THINK ...</think>KEY return": the model closed its thought and went on to act
    if let Some((_, after)) = line.split_once("</think>")
        && let Some(cmd) = parse_line(after)
    {
        return Some(cmd);
    }
    let line = line.trim().trim_start_matches(['-', '*', '`']).trim();
    let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let rest = rest.trim();
    let nums = |rest: &str, n: usize| -> Option<(Vec<f64>, String)> {
        let mut it = rest.splitn(n + 1, char::is_whitespace);
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            v.push(it.next()?.trim_end_matches(',').parse().ok()?);
        }
        Some((v, it.next().unwrap_or("").trim().to_string()))
    };
    let point = |rest: &str| -> Option<Value> {
        let (v, label) = nums(rest, 2)?;
        let label = label.trim_matches(['"', '\'', '\u{201c}', '\u{201d}']);
        Some(json!({"x": v[0], "y": v[1], "target": label}))
    };
    match verb.to_ascii_uppercase().as_str() {
        "CLICK" => point(rest).map(|a| Cmd::Call("click", a)),
        "DOUBLE_CLICK" => point(rest).map(|a| Cmd::Call("double_click", a)),
        "DRAG" => nums(rest, 4).map(|(v, _)| Cmd::Call("drag", json!({"x1": v[0], "y1": v[1], "x2": v[2], "y2": v[3]}))),
        "TYPE" if !rest.is_empty() => Some(Cmd::Call("type_text", json!({"text": rest}))),
        "KEY" if !rest.is_empty() => Some(Cmd::Call("key", json!({"combo": rest.to_ascii_lowercase()}))),
        "SCROLL" => {
            // SCROLL dy [x y]: at x y when given (a side panel, a list), else the middle
            let mut it = rest.split_whitespace();
            let dy: i64 = it.next()?.parse().ok()?;
            let x: f64 = it.next().and_then(|v| v.parse().ok()).unwrap_or(500.0);
            let y: f64 = it.next().and_then(|v| v.parse().ok()).unwrap_or(500.0);
            Some(Cmd::Call("scroll", json!({"x": x, "y": y, "dy": dy})))
        }
        "FIND" if !rest.is_empty() => {
            Some(Cmd::Call("find", json!({"target": rest.trim_matches(['"', '\'', '\u{201c}', '\u{201d}'])})))
        }
        "OPEN_APP" if !rest.is_empty() => Some(Cmd::Call("open_app", json!({"name": rest.trim_matches('"')}))),
        "OPEN_URL" if !rest.is_empty() => Some(Cmd::Call("open_url", json!({"url": rest.trim_matches('"')}))),
        "SPEAK" if !rest.is_empty() => Some(Cmd::Speak(rest.to_string())),
        "THINK" => Some(Cmd::Think(rest.to_string())),
        "WAIT" => Some(Cmd::Wait),
        "DONE" => Some(Cmd::Done(rest.to_string())),
        _ => None,
    }
}

/// The executor's result, said plainly for the model. "Your point was on X, so clicked Y
/// instead" is a success (the label put the click on Y), but the model read the first half
/// as a miss and retried; it gets "ok; clicked Y".
fn for_model(output: &str) -> String {
    let out = output.replace(" (pressed without moving the pointer)", "");
    match out.split_once(", so clicked ") {
        Some((_, rest)) => format!("ok; clicked {}", rest.trim_end_matches(" instead").trim_end_matches(" instead.")),
        None => out,
    }
}

/// A click on a human check (CAPTCHA). Sites put these in front of automated clicks; the
/// user passes them, not the agent.
fn human_check(name: &str, args: &Value) -> bool {
    const CHECKS: &[&str] = &["i am human", "i'm human", "not a robot", "verify you are human", "captcha", "are you a robot", "press and hold"];
    matches!(name, "click" | "double_click")
        && CHECKS.iter().any(|c| args["target"].as_str().unwrap_or("").to_lowercase().contains(c))
}

/// The point in a find result: "... at x=457, y=425 (read from the screen) ...".
fn find_point(output: &str) -> Option<(f64, f64)> {
    let rest = &output[output.find("at x=")? + 5..];
    let (x, rest) = rest.split_once(", y=")?;
    let y: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    Some((x.trim().parse().ok()?, y.parse().ok()?))
}

fn speak(mouth: &Option<Mouth>, voice: &crate::speech::Settings, text: &str) {
    match mouth {
        Some(m) => m.say(text),
        None => crate::speech::queue(text, voice),
    }
}

// ---------------------------------------------------------------------------
// Speech out through a streaming voice server: sentences are spoken in order,
// each streamed as raw 48 kHz PCM16 into the call's player as it is made, so
// the first sound comes about 0.2 s after a sentence is complete.

const VOICE_RATE: u32 = 48_000;

struct Mouth {
    tx: Sender<(u64, String)>,
    /// Bumped to drop everything queued or playing (barge-in).
    epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
    current: std::sync::Arc<parking_lot::Mutex<Option<TcpStream>>>,
}

impl Mouth {
    fn new(addr: String, voice: String, out: Sender<Output>) -> Result<Self> {
        use std::sync::atomic::Ordering;
        let (tx, rx) = crossbeam_channel::unbounded::<(u64, String)>();
        let epoch = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let current = std::sync::Arc::new(parking_lot::Mutex::new(None::<TcpStream>));
        let (ep, cur) = (epoch.clone(), current.clone());
        std::thread::Builder::new().name("local-voice".into()).spawn(move || {
            for (e, text) in rx {
                if e != ep.load(Ordering::SeqCst) {
                    continue;
                }
                if let Err(err) = stream_voice(&addr, &voice, &text, e, &ep, &cur, &out) {
                    // Not running (or failed): say it with the system voice rather than not at all.
                    log::warn!("local: voice server at {addr}: {err:#}; using the system voice");
                    if ep.load(Ordering::SeqCst) == e {
                        crate::speech::queue(&text, &crate::speech::Settings::default());
                    }
                }
            }
        })?;
        Ok(Self { tx, epoch, current })
    }

    fn say(&self, text: &str) {
        let text = crate::speech::speakable(text);
        if !text.trim().is_empty() {
            let _ = self.tx.send((self.epoch.load(std::sync::atomic::Ordering::SeqCst), text.trim().to_string()));
        }
    }

    fn stop(&self) {
        self.epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(s) = self.current.lock().take() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}

fn stream_voice(
    addr: &str,
    voice: &str,
    text: &str,
    e: u64,
    epoch: &std::sync::atomic::AtomicU64,
    current: &parking_lot::Mutex<Option<TcpStream>>,
    out: &Sender<Output>,
) -> Result<()> {
    use std::sync::atomic::Ordering;
    let mut sock = open(addr)?;
    let body = json!({"input": text, "voice": voice}).to_string();
    request(&mut sock, addr, "POST", "/v1/audio/stream", body.as_bytes())?;
    *current.lock() = Some(sock.try_clone()?);
    let mut r = BufReader::new(sock);
    let (status, chunked, _) = read_head(&mut r)?;
    if status != 200 || !chunked {
        bail!("HTTP {status}");
    }
    let mut carry: Option<u8> = None;
    let mut line = String::new();
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            break;
        }
        let size = usize::from_str_radix(line.trim(), 16).map_err(|_| anyhow!("bad chunk size {line:?}"))?;
        if size == 0 {
            break;
        }
        let mut buf = vec![0u8; size + 2];
        r.read_exact(&mut buf)?;
        if epoch.load(Ordering::SeqCst) != e {
            break;
        }
        let pcm = pcm16_le(carry.take().into_iter().chain(buf[..size].iter().copied()), &mut carry);
        if !pcm.is_empty() {
            let _ = out.send(Output::Audio(pcm, VOICE_RATE));
        }
    }
    current.lock().take();
    Ok(())
}

/// Little-endian PCM16 from bytes; an odd last byte is kept for the next chunk.
fn pcm16_le(bytes: impl Iterator<Item = u8>, carry: &mut Option<u8>) -> Vec<i16> {
    let mut out = Vec::new();
    let mut lo: Option<u8> = None;
    for b in bytes {
        match lo.take() {
            None => lo = Some(b),
            Some(l) => out.push(i16::from_le_bytes([l, b])),
        }
    }
    *carry = lo;
    out
}

/// Shrink a screen frame for the uplink, and make a small grey thumbnail of it for
/// change detection.
fn shrink(jpeg: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let img = image::load_from_memory(jpeg)?;
    let thumb = img.resize_exact(128, 80, image::imageops::FilterType::Triangle).to_luma8().into_raw();
    let img = if img.width() > FRAME_WIDTH {
        let h = (img.height() as u64 * FRAME_WIDTH as u64 / img.width() as u64) as u32;
        img.resize_exact(FRAME_WIDTH, h.max(1), image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, FRAME_QUALITY).encode_image(&img.to_rgb8())?;
    Ok((out, thumb))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_port_parsing() {
        assert_eq!(host_port("http://127.0.0.1:18081").unwrap(), "127.0.0.1:18081");
        assert_eq!(host_port("http://studio.local/").unwrap(), "studio.local:80");
        assert!(host_port("https://x").is_err());
    }

    #[test]
    fn pcm16_keeps_odd_bytes_for_the_next_chunk() {
        let mut carry = None;
        let a = pcm16_le([0x01u8, 0x00, 0xff].into_iter(), &mut carry);
        assert_eq!(a, vec![1]);
        assert_eq!(carry, Some(0xff));
        let b = pcm16_le(carry.take().into_iter().chain([0x7fu8]), &mut carry);
        assert_eq!(b, vec![0x7fff]);
        assert_eq!(carry, None);
    }

    #[test]
    fn command_lines_parse() {
        assert_eq!(parse_line("CLICK 512 62 address bar"),
            Some(Cmd::Call("click", json!({"x": 512.0, "y": 62.0, "target": "address bar"}))));
        assert_eq!(parse_line("double_click 236 318"),
            Some(Cmd::Call("double_click", json!({"x": 236.0, "y": 318.0, "target": ""}))));
        assert_eq!(parse_line("TYPE apple.com"), Some(Cmd::Call("type_text", json!({"text": "apple.com"}))));
        assert_eq!(parse_line("KEY Cmd+L"), Some(Cmd::Call("key", json!({"combo": "cmd+l"}))));
        assert_eq!(parse_line("SCROLL -5"), Some(Cmd::Call("scroll", json!({"x": 500.0, "y": 500.0, "dy": -5}))));
        assert_eq!(parse_line("SCROLL 3 120 640"), Some(Cmd::Call("scroll", json!({"x": 120.0, "y": 640.0, "dy": 3}))));
        assert_eq!(parse_line("SPEAK On it."), Some(Cmd::Speak("On it.".into())));
        assert_eq!(parse_line("WAIT"), Some(Cmd::Wait));
        assert_eq!(parse_line("CLICK 330 900 \"Use computer\""),
            Some(Cmd::Call("click", json!({"x": 330.0, "y": 900.0, "target": "Use computer"}))));
        assert_eq!(parse_line("DRAG 10 20 300 400"),
            Some(Cmd::Call("drag", json!({"x1": 10.0, "y1": 20.0, "x2": 300.0, "y2": 400.0}))));
        assert_eq!(parse_line("OPEN_APP Safari"), Some(Cmd::Call("open_app", json!({"name": "Safari"}))));
        assert_eq!(parse_line("OPEN_URL https://apple.com"), Some(Cmd::Call("open_url", json!({"url": "https://apple.com"}))));
        assert_eq!(parse_line("FIND \"Search Wikipedia\""), Some(Cmd::Call("find", json!({"target": "Search Wikipedia"}))));
        assert_eq!(parse_line("THINK address bar, then type"), Some(Cmd::Think("address bar, then type".into())));
        assert_eq!(parse_line("DONE Opened it."), Some(Cmd::Done("Opened it.".into())));
        assert_eq!(parse_line("CLICK here"), None);
        assert_eq!(parse_line("Sure, I'll click it."), None);
    }

    #[test]
    fn small_changes_register_after_an_action() {
        // a calculator's display: a 60x40 pt patch of a 1512x982 pt screen changes
        let jpeg = |patch: bool| {
            let mut img = image::RgbImage::from_pixel(1512, 982, image::Rgb([235, 235, 235]));
            if patch {
                for y in 300..340 {
                    for x in 900..960 {
                        img.put_pixel(x, y, image::Rgb([20, 20, 20]));
                    }
                }
            }
            let mut out = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80).encode_image(&img).unwrap();
            out
        };
        let (_, a) = shrink(&jpeg(false)).unwrap();
        let (_, b) = shrink(&jpeg(true)).unwrap();
        let d = thumb_diff(&a, &b);
        assert!(d > SCREEN_TOUCHED, "a small change must register after an action: {d}");
        assert!(d < SCREEN_CHANGED, "but not count as a changed screen on its own: {d}");
    }

    fn screen(shade: u8) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(1512, 982, image::Rgb([shade, shade, shade]));
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80).encode_image(&img).unwrap();
        out
    }

    /// A session loop with no server: what it decides, without ticking.
    fn offline() -> (Local, Receiver<Output>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        (Local::new("127.0.0.1:9".into(), "s1".into(), tx, None, None), rx)
    }

    #[test]
    fn a_repeated_click_that_did_nothing_gets_a_note() {
        let (mut l, rx) = offline();
        l.input(Input::Frame(screen(200)));
        l.command("CLICK 340 300 \"first cell\"");
        let first = rx.try_iter().find_map(|o| if let Output::ToolCall(c) = o { Some(c) } else { None }).unwrap();
        assert_eq!(first.id, "s1-1");
        l.input(Input::ToolResult { call_id: first.id, name: "click".into(), output: "ok".into() });
        l.input(Input::Frame(screen(200))); // nothing changed
        l.command("CLICK 340 300 \"first cell\"");
        assert!(l.notes.iter().any(|n| n.contains("no visible effect")), "{:?}", l.notes);
        // and a third time it is not run at all
        let before = rx.try_iter().filter(|o| matches!(o, Output::ToolCall(_))).count();
        l.command("CLICK 340 300 \"first cell\"");
        assert_eq!(rx.try_iter().filter(|o| matches!(o, Output::ToolCall(_))).count(), 0, "a known dud ran ({before} before)");
        // a click elsewhere is not flagged
        let (mut l, _rx) = offline();
        l.input(Input::Frame(screen(200)));
        l.command("CLICK 340 300 \"a\"");
        l.command("CLICK 500 300 \"b\"");
        assert!(l.notes.is_empty());
        // nor is a repeated scroll that moved the page, but one that did not is
        let (mut l, _rx) = offline();
        l.input(Input::Frame(screen(200)));
        l.command("SCROLL -3 60 400");
        l.input(Input::Frame(screen(120)));
        l.command("SCROLL -3 60 400");
        assert!(l.notes.is_empty(), "{:?}", l.notes);
        l.command("SCROLL -3 60 400");
        assert!(l.notes.iter().any(|n| n.contains("scroll somewhere else")), "{:?}", l.notes);
    }

    #[test]
    fn corrected_clicks_read_as_successes() {
        assert_eq!(
            for_model("ok; your point was on text box “shell”, so clicked button “4” at its centre (436, 543) instead (pressed without moving the pointer)"),
            "ok; clicked button “4” at its centre (436, 543)"
        );
        assert_eq!(for_model("ok"), "ok");
    }

    #[test]
    fn thinking_in_circles_is_stopped() {
        let (mut l, _rx) = offline();
        l.command("THINK click the 4 button");
        assert!(l.notes.is_empty());
        l.command("THINK click the 4 button");
        assert!(l.force_frame && l.notes.iter().any(|n| n.contains("repeating yourself")));
        assert!(l.avoid.contains(&"THINK click the 4 button".to_string()));
    }

    #[test]
    fn find_results_give_their_point() {
        assert_eq!(
            find_point("“I am human” is checkbox “I am human” at x=457, y=425 (read from the screen). Click there"),
            Some((457.0, 425.0))
        );
        assert_eq!(find_point("nothing named “x” was found"), None);
        assert_eq!(parse_line("THINK the field shows the text; press return.</think>KEY return"),
            Some(Cmd::Call("key", json!({"combo": "return"}))));
    }

    #[test]
    fn a_far_off_click_is_found_and_clicked_where_it_is() {
        let (mut l, rx) = offline();
        l.command("CLICK 500 700 \"Belkin Cable\"");
        let first = rx.try_iter().find_map(|o| if let Output::ToolCall(c) = o { Some(c) } else { None }).unwrap();
        l.input(Input::ToolResult { call_id: first.id, name: "click".into(),
            output: "not clicked: at that point is link “Deals”, not “Belkin Cable”, and nothing named that is near it.".into() });
        let find = rx.try_iter().find_map(|o| if let Output::ToolCall(c) = o { Some(c) } else { None }).unwrap();
        assert_eq!(find.name, "find");
        l.input(Input::ToolResult { call_id: find.id, name: "find".into(),
            output: "“Belkin Cable” is link “Belkin Cable 3ft” at x=310, y=642 (read from the screen).".into() });
        let click = rx.try_iter().find_map(|o| if let Output::ToolCall(c) = o { Some(c) } else { None }).unwrap();
        assert_eq!((click.name.as_str(), click.args["x"].as_f64(), click.args["y"].as_f64()), ("click", Some(310.0), Some(642.0)));
        // an ad found that way is not clicked
        let (mut l, rx) = offline();
        l.command("CLICK 500 700 \"Cable\"");
        let c = rx.try_iter().find_map(|o| if let Output::ToolCall(c) = o { Some(c) } else { None }).unwrap();
        l.input(Input::ToolResult { call_id: c.id, name: "click".into(), output: "not clicked: nothing named that is near it".into() });
        let f = rx.try_iter().find_map(|o| if let Output::ToolCall(c) = o { Some(c) } else { None }).unwrap();
        l.input(Input::ToolResult { call_id: f.id, name: "find".into(), output: "“Cable” is link “Sponsored Ad - Cable” at x=1, y=2".into() });
        assert!(!rx.try_iter().any(|o| matches!(o, Output::ToolCall(_))));
        assert!(l.notes.iter().any(|n| n.contains("is an ad")));
    }

    #[test]
    fn human_checks_are_left_to_the_user() {
        let (mut l, rx) = offline();
        l.command("CLICK 297 262 \"I am human\"");
        assert!(!rx.try_iter().any(|o| matches!(o, Output::ToolCall(_))));
        assert!(l.notes.iter().any(|n| n.contains("CAPTCHA")));
    }

    /// Working, with a screen: the next `schedule` may send a tick. The offline server
    /// refuses it, so `fails` counts the ticks that were tried.
    fn working() -> (Local, Receiver<Output>) {
        let (mut l, rx) = offline();
        l.input(Input::Frame(screen(200)));
        l.elements = Some(String::new());
        l.task = true;
        l.last_tick_at = Instant::now();
        (l, rx)
    }

    #[test]
    fn a_follow_up_is_not_stuck_behind_a_lost_call() {
        let (mut l, _rx) = working();
        // an automatic FIND whose result never came: it has no action in the ring
        l.outstanding.insert("s1-9-find".into(), Instant::now());
        l.schedule();
        assert_eq!(l.fails, 0, "the call just went out: no tick yet");
        l.words("is it possible you're missing something?".into());
        l.schedule();
        assert_eq!(l.fails, 1, "the follow-up goes to the model at once");
    }

    #[test]
    fn a_call_that_never_answers_is_given_up() {
        let (mut l, _rx) = working();
        l.outstanding.insert("s1-1".into(), Instant::now() - CALL_GIVE_UP - Duration::from_secs(1));
        l.actions.push_back(Action { line: "CLICK 412 842 \"Buy\"".into(), at: 0.0, id: "s1-1".into(), result: None });
        l.schedule();
        assert!(l.outstanding.is_empty());
        assert_eq!(l.fails, 1, "the loop looked again");
        assert!(l.notes.iter().any(|n| n.contains("gave no result")), "{:?}", l.notes);
        // its late result is dropped
        l.input(Input::ToolResult { call_id: "s1-1".into(), name: "click".into(), output: "ok".into() });
        assert!(l.actions[0].result.as_deref().is_some_and(|r| r.starts_with("no result")));
    }

    #[test]
    fn a_quiet_loop_looks_again() {
        let (mut l, _rx) = working();
        // the model saw this screen and nothing is due (as after a lost wake-up)
        l.sent_thumb = l.frame.as_ref().map(|f| f.thumb.clone());
        l.screen_diff = 0.0;
        l.schedule();
        assert_eq!(l.fails, 0, "nothing due yet");
        l.last_tick_at = Instant::now() - STALL_AFTER;
        l.schedule();
        assert_eq!(l.fails, 1, "the watchdog sent a tick");
    }

    #[test]
    fn stops_are_never_silent() {
        let (mut l, rx) = working();
        l.tick_failed("connection refused".into());
        assert!(rx.try_iter().all(|o| !matches!(o, Output::Notice(_))), "one blip is not reported");
        l.tick_failed("connection refused".into());
        assert!(rx.try_iter().any(|o| matches!(o, Output::Notice(n) if n.contains("Can't reach"))));
        l.retry_at = Instant::now();
        l.ticks_this_request = MAX_TICKS_PER_REQUEST;
        l.send_tick();
        let out: Vec<Output> = rx.try_iter().collect();
        assert!(out.iter().any(|o| matches!(o, Output::Notice(n) if n.contains("Stopped after"))), "{out:?}");
        assert!(!l.task);
    }

    #[test]
    fn two_waits_force_a_fresh_screen_and_a_note() {
        let (mut l, _rx) = offline();
        l.task = true;
        l.input(Input::Frame(screen(200)));
        l.sent_thumb = l.frame.as_ref().map(|f| f.thumb.clone());
        l.command("KEY return");
        l.command("WAIT");
        assert!(!l.force_frame);
        l.command("WAIT");
        assert!(l.force_frame && l.frame_worth_sending());
        assert!(l.notes.iter().any(|n| n.contains("screen unchanged after previous action")), "{:?}", l.notes);
    }

    #[test]
    fn the_first_tick_waits_for_the_first_screenshot() {
        let (mut l, rx) = offline();
        l.words("open safari".into());
        l.schedule();
        assert!(l.inflight.is_none(), "ticked before any screenshot arrived");
        assert!(!rx.try_iter().any(|o| matches!(o, Output::Error(_))));
    }

    #[test]
    fn shrink_caps_width() {
        let img = image::RgbImage::from_pixel(1600, 1000, image::Rgb([200, 100, 50]));
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90).encode_image(&img).unwrap();
        let (small, thumb) = shrink(&jpeg).unwrap();
        assert_eq!(thumb.len(), 128 * 80);
        let small = image::load_from_memory(&small).unwrap();
        assert_eq!((small.width(), small.height()), (800, 500));
    }
}

/// Probes against the real servers (local model through skylive, Caramel voice).
#[cfg(test)]
mod probe {
    use super::*;

    #[test]
    #[ignore = "talks to the local model server"]
    fn local_ttfa_probe() {
        let jpeg = std::fs::read(std::env::var("PROBE_FRAME").expect("PROBE_FRAME")).expect("frame");
        let ask = std::env::var("PROBE_ASK").unwrap_or_else(|_| "Click the Use computer button.".into());
        for round in 0..4 {
            let cfg = RealtimeConfig { url: Some(DEFAULT_URL.into()), ..Default::default() };
            let (tx, rx) = connect(&cfg, "", &[]).expect("connect");
            let t0 = Instant::now();
            let _ = tx.send(Input::Frame(jpeg.clone()));
            let _ = tx.send(Input::Text(ask.clone()));
            let mut got = None;
            while got.is_none() && t0.elapsed() < Duration::from_secs(20) {
                if let Ok(Output::ToolCall(c)) = rx.recv_timeout(Duration::from_millis(20)) {
                    got = Some((t0.elapsed(), c));
                }
            }
            let _ = tx.send(Input::Close);
            let (dt, c) = got.expect("no action");
            println!("TTFA r{round} {:.2}s {} {}", dt.as_secs_f32(), c.name, c.args);
        }
    }

    /// Caramel out loud: the reply's audio goes to the call's speaker player, as in a
    /// live call, and is played on this Mac's output device.
    /// `cargo test --release local_speaker_probe -- --ignored --nocapture`
    #[test]
    #[ignore = "plays audio out loud; needs the local model and voice servers"]
    fn local_speaker_probe() {
        let player = crate::realtime::player::Player::new().expect("audio output");
        let cfg = RealtimeConfig {
            url: Some(DEFAULT_URL.into()),
            tts_url: Some("http://127.0.0.1:18090".into()),
            voice: Some("caramel-2-female".into()),
            ..Default::default()
        };
        let (tx, rx) = connect(&cfg, "", &[]).expect("connect");
        let t0 = Instant::now();
        let _ = tx.send(Input::Text("Say: Hi, this is Caramel, talking through Open Skydive.".into()));
        let (mut sent, mut first, mut played_from) = (0usize, None, None::<Instant>);
        let mut done = false;
        while t0.elapsed() < Duration::from_secs(40) {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Output::Audio(pcm, rate)) => {
                    first.get_or_insert(t0.elapsed());
                    played_from.get_or_insert(Instant::now());
                    sent += pcm.len();
                    player.play(&pcm, rate);
                }
                Ok(Output::ModelTranscript { text, done: true }) => println!("said: {text}"),
                Ok(Output::TurnComplete) => done = true,
                _ => {}
            }
            // finished: the words are done, audio came, and the speaker has drained
            if done && sent > 0 && !player.is_playing() && played_from.is_some_and(|p| p.elapsed() > Duration::from_secs(1)) {
                break;
            }
        }
        let _ = tx.send(Input::Close);
        let audio_s = sent as f32 / VOICE_RATE as f32;
        let wall = played_from.map(|p| p.elapsed().as_secs_f32()).unwrap_or(0.0);
        println!("SPEAKER first audio {:?}, {audio_s:.1}s of audio sent, speaker busy for {wall:.1}s", first);
        assert!(audio_s > 1.0, "no audio came");
        // the player consumed it in about real time: it really went to the device
        assert!(wall >= audio_s * 0.8, "audio was not played out ({wall:.1}s for {audio_s:.1}s)");
    }

    /// The ears: phrase detection plus on-device recognition on a recorded phrase.
    /// `PROBE_WAV=speech.wav cargo test --release local_ears_probe -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a recording and Speech Recognition permission"]
    fn local_ears_probe() {
        let mut r = hound::WavReader::open(std::env::var("PROBE_WAV").expect("PROBE_WAV")).expect("wav");
        let spec = r.spec();
        let scale = (1i64 << (spec.bits_per_sample - 1)) as f32;
        let samples: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Int => r.samples::<i32>().map(|v| v.unwrap() as f32 / scale).collect(),
            hound::SampleFormat::Float => r.samples::<f32>().map(|v| v.unwrap()).collect(),
        };
        let rate = spec.sample_rate;
        let mut ears = Ears::new(Some("en-US"));
        let block = (rate / 50) as usize; // 20 ms, like the microphone tap
        let silence = vec![0.0f32; (rate * 3) as usize];
        let t0 = Instant::now();
        let mut heard = None;
        for chunk in samples.chunks(block).chain(silence.chunks(block)) {
            if let Heard::Phrase(p) = ears.hear(chunk, rate) {
                heard = Some(p);
            }
            std::thread::sleep(Duration::from_millis(20)); // real time, as the recogniser expects
        }
        while heard.is_none() && t0.elapsed() < Duration::from_secs(30) {
            if let Heard::Phrase(p) = ears.hear(&[], rate) {
                heard = Some(p);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        println!("HEARD {heard:?}");
        assert!(heard.is_some_and(|h| h.to_lowercase().contains("design")), "nothing recognised");
    }

    /// Spoken replies stream from the voice server into the call as audio.
    /// `cargo test --release local_voice_probe -- --ignored --nocapture`
    #[test]
    #[ignore = "talks to the local model and voice servers"]
    fn local_voice_probe() {
        let cfg = RealtimeConfig {
            url: Some(DEFAULT_URL.into()),
            tts_url: Some("http://127.0.0.1:18090".into()),
            voice: Some("caramel-2-female".into()),
            ..Default::default()
        };
        let (tx, rx) = connect(&cfg, "You are a friendly assistant. Answer in two short sentences.", &[]).expect("connect");
        let t0 = Instant::now();
        let _ = tx.send(Input::Text("Say hello and tell me one fun fact about Lisbon.".into()));
        let (mut samples, mut first_audio, mut done_at) = (0usize, None, None);
        while t0.elapsed() < Duration::from_secs(40) {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Output::Audio(pcm, rate)) => {
                    assert_eq!(rate, VOICE_RATE);
                    first_audio.get_or_insert(t0.elapsed());
                    samples += pcm.len();
                }
                Ok(Output::ModelTranscript { text, done: true }) => println!("said: {text}"),
                Ok(Output::TurnComplete) => {
                    done_at.get_or_insert(t0.elapsed());
                }
                Ok(Output::Error(e)) => panic!("{e}"),
                _ => {
                    // the words are done and the audio has stopped coming
                    if done_at.is_some_and(|d| t0.elapsed() > d + Duration::from_secs(8)) {
                        break;
                    }
                }
            }
        }
        let _ = tx.send(Input::Close);
        println!("first audio after {:?}, {:.1}s of audio", first_audio, samples as f32 / VOICE_RATE as f32);
        assert!(samples as f32 / VOICE_RATE as f32 > 2.0, "expected spoken audio");
    }
}
