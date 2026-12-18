//! Spoken replies using the OS speech synthesiser (macOS `say`, Linux
//! `espeak`/`spd-say`, Windows SAPI).
//!
//! `speak` cuts off whatever is playing; `queue` appends, so a streamed chat
//! reply can start speaking at its first sentence. `is_echo` lets the voice
//! input drop phrases that are only the microphone hearing the speakers.

use crate::config::{SpeechEngine, VoiceConfig};
use parking_lot::{Condvar, Mutex};
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// How replies are spoken, taken from `[voice]`.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub api: Option<ApiTts>,
    pub voice: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ApiTts {
    pub base_url: String,
    pub model: String,
    pub key: Option<String>,
}

impl Settings {
    pub fn from(v: &VoiceConfig) -> Self {
        let voice = v.tts_voice.clone().filter(|s| !s.trim().is_empty());
        let api = (v.tts_engine == SpeechEngine::Api).then(|| ApiTts {
            base_url: v.tts_base_url.clone().unwrap_or_else(|| v.base_url.clone()),
            model: v.tts_model.clone(),
            key: v.tts_api_key(),
        });
        Self { api, voice }
    }
}

/// Audio being synthesised by a server, filled in by a background thread.
type Pending = Arc<(Mutex<Option<Result<PathBuf, String>>>, Condvar)>;

enum Item {
    Text(String, Option<String>),
    Audio(Pending),
}

struct State {
    child: Option<Child>,
    playing_file: Option<PathBuf>,
    queue: VecDeque<Item>,
    /// Everything said recently, for echo detection.
    recent: String,
    /// When the last utterance was started or seen still playing.
    last_active: Option<Instant>,
    worker: bool,
    /// Bumped by `stop`, so a worker waiting on synthesis drops stale audio.
    epoch: u64,
}

static STATE: Mutex<State> = Mutex::new(State {
    child: None,
    playing_file: None,
    queue: VecDeque::new(),
    recent: String::new(),
    last_active: None,
    worker: false,
    epoch: 0,
});

/// How long after speech ends a heard phrase may still be its echo (the
/// segmenter needs a pause before it emits a phrase).
const ECHO_TAIL: Duration = Duration::from_millis(2500);

/// Speak `text` now, cutting off anything playing or queued.
pub fn speak(text: &str, settings: &Settings) {
    stop();
    STATE.lock().recent.clear();
    queue(text, settings);
}

/// Speak `text` after whatever is already playing.
pub fn queue(text: &str, settings: &Settings) {
    let text = speakable(text);
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let item = match &settings.api {
        // Synthesise right away, in parallel with what is playing, so
        // sentences follow each other without a gap.
        Some(api) => {
            let slot: Pending = Arc::new((Mutex::new(None), Condvar::new()));
            let (s2, api, voice, t) = (slot.clone(), api.clone(), settings.voice.clone(), text.to_string());
            let _ = std::thread::Builder::new().name("tts".into()).spawn(move || {
                let r = synthesize(&api, voice.as_deref(), &t).map_err(|e| format!("{e:#}"));
                *s2.0.lock() = Some(r);
                s2.1.notify_all();
            });
            Item::Audio(slot)
        }
        None => Item::Text(text.to_string(), settings.voice.clone().or_else(best_voice)),
    };
    let mut st = STATE.lock();
    remember(&mut st.recent, text);
    st.queue.push_back(item);
    st.last_active = Some(Instant::now());
    if !st.worker {
        st.worker = true;
        let _ = std::thread::Builder::new().name("speech".into()).spawn(worker);
    }
}

/// Stop speaking and drop anything queued.
pub fn stop() {
    let mut st = STATE.lock();
    st.queue.clear();
    st.epoch += 1;
    if let Some(mut c) = st.child.take() {
        let _ = c.kill();
        let _ = c.wait();
        st.last_active = Some(Instant::now());
    }
    if let Some(f) = st.playing_file.take() {
        let _ = std::fs::remove_file(f);
    }
}

fn remember(recent: &mut String, text: &str) {
    if recent.len() > 4000 {
        recent.clear();
    }
    recent.push(' ');
    recent.push_str(text);
}

static LIVE_PLAYING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// When the live model's voice was last heard playing.
static LIVE_HEARD: Mutex<Option<Instant>> = Mutex::new(None);
/// The user talked over the live model: the session should cut its voice.
static LIVE_BARGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// How long the room may still echo the model's voice after playback ends.
const LIVE_ECHO_TAIL: Duration = Duration::from_millis(350);

/// A live session's model voice is playing (it has its own player).
pub fn set_live_playing(on: bool) {
    LIVE_PLAYING.store(on, std::sync::atomic::Ordering::SeqCst);
    if on {
        *LIVE_HEARD.lock() = Some(Instant::now());
    }
}

/// The live model's voice is playing, or stopped so recently that the
/// microphone may still pick it up. Not after the user cut it off.
pub fn live_audible() -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    if LIVE_BARGE.load(SeqCst) {
        return false;
    }
    LIVE_PLAYING.load(SeqCst) || LIVE_HEARD.lock().is_some_and(|t| t.elapsed() < LIVE_ECHO_TAIL)
}

/// The user talked over the live model: silence it now.
pub fn request_live_barge() {
    use std::sync::atomic::Ordering::SeqCst;
    LIVE_BARGE.store(true, SeqCst);
    LIVE_PLAYING.store(false, SeqCst);
    *LIVE_HEARD.lock() = None;
    note_barge_in();
}

/// Taken by the live session, which flushes the model's voice.
pub fn take_live_barge() -> bool {
    LIVE_BARGE.swap(false, std::sync::atomic::Ordering::SeqCst)
}

/// Words the live model is saying, so its echo is not mistaken for the user.
pub fn note_live_said(text: &str) {
    remember(&mut STATE.lock().recent, text);
}

/// True while something is playing or queued.
pub fn is_speaking() -> bool {
    if LIVE_PLAYING.load(std::sync::atomic::Ordering::SeqCst) {
        return true;
    }
    let st = STATE.lock();
    st.child.is_some() || !st.queue.is_empty()
}

fn worker() {
    loop {
        let next = {
            let mut st = STATE.lock();
            let busy = match st.child.as_mut() {
                Some(c) => matches!(c.try_wait(), Ok(None)),
                None => false,
            };
            if busy {
                st.last_active = Some(Instant::now());
                None
            } else {
                if st.child.take().is_some() {
                    st.last_active = Some(Instant::now());
                }
                if let Some(f) = st.playing_file.take() {
                    let _ = std::fs::remove_file(f);
                }
                st.queue.pop_front().map(|i| (i, st.epoch))
            }
        };
        if let Some((item, epoch)) = next {
            let started = match item {
                Item::Text(text, voice) => spawn(&text, voice.as_deref()).map(|c| (c, None)),
                Item::Audio(slot) => {
                    let mut ready = slot.0.lock();
                    while ready.is_none() {
                        slot.1.wait_for(&mut ready, Duration::from_millis(200));
                        if STATE.lock().epoch != epoch {
                            break;
                        }
                    }
                    match ready.take() {
                        Some(Ok(file)) if STATE.lock().epoch == epoch => {
                            play(&file).map(|c| (c, Some(file)))
                        }
                        Some(Ok(file)) => {
                            let _ = std::fs::remove_file(file);
                            Err(std::io::Error::other("stopped"))
                        }
                        Some(Err(e)) => Err(std::io::Error::other(e)),
                        None => Err(std::io::Error::other("stopped")),
                    }
                }
            };
            match started {
                Ok((c, file)) => {
                    let mut st = STATE.lock();
                    if st.epoch == epoch {
                        st.child = Some(c);
                        st.playing_file = file;
                        st.last_active = Some(Instant::now());
                    } else {
                        let mut c = c;
                        let _ = c.kill();
                        let _ = c.wait();
                        if let Some(f) = file {
                            let _ = std::fs::remove_file(f);
                        }
                    }
                }
                Err(e) if e.to_string() == "stopped" => {}
                Err(e) => log::warn!("text-to-speech: {e}"),
            }
        }
        let idle = {
            let mut st = STATE.lock();
            let idle = st.child.is_none() && st.queue.is_empty();
            if idle {
                st.worker = false;
            }
            idle
        };
        if idle {
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// Fetch speech audio from an OpenAI-compatible `/audio/speech` server.
fn synthesize(api: &ApiTts, voice: Option<&str>, text: &str) -> anyhow::Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    static HTTP: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    let http = HTTP.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30))
            .tcp_nodelay(true)
            .build()
            .unwrap_or_default()
    });
    let format = if cfg!(target_os = "macos") { "mp3" } else { "wav" };
    let url = format!("{}/audio/speech", api.base_url.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": api.model,
        "input": text,
        "voice": voice.unwrap_or("alloy"),
        "response_format": format,
    });
    let mut req = http.post(&url).json(&body);
    if let Some(k) = &api.key {
        req = req.bearer_auth(k);
    }
    let resp = req.send()?;
    let status = resp.status();
    if !status.is_success() {
        let msg = resp.text().unwrap_or_default();
        anyhow::bail!("speech server {status}: {}", crate::redact::redact(&msg).chars().take(200).collect::<String>());
    }
    let bytes = resp.bytes()?;
    let path = std::env::temp_dir().join(format!(
        "open-skydive-tts-{}-{}.{format}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, &bytes)?;
    Ok(path)
}

fn play(file: &std::path::Path) -> std::io::Result<Child> {
    let quiet = |c: &mut Command| {
        c.stdout(Stdio::null()).stderr(Stdio::null());
    };
    if cfg!(target_os = "macos") {
        let mut c = Command::new("afplay");
        c.arg(file);
        quiet(&mut c);
        return c.spawn();
    }
    if cfg!(target_os = "windows") {
        let p = file.display().to_string().replace('\'', "''");
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", &format!("(New-Object Media.SoundPlayer '{p}').PlaySync()")]);
        quiet(&mut c);
        return c.spawn();
    }
    for player in ["paplay", "aplay", "pw-play"] {
        let mut c = Command::new(player);
        c.arg(file);
        quiet(&mut c);
        if let Ok(child) = c.spawn() {
            return Ok(child);
        }
    }
    Err(std::io::Error::other("no audio player found (paplay, aplay or pw-play)"))
}

/// The most natural installed system voice: a Premium or Enhanced English
/// voice if there is one, otherwise the system default (which can be a Siri
/// voice, chosen in System Settings → Accessibility → Spoken Content).
fn best_voice() -> Option<String> {
    static BEST: OnceLock<Option<String>> = OnceLock::new();
    BEST.get_or_init(|| {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let out = Command::new("say").args(["-v", "?"]).output().ok()?;
        let list = String::from_utf8_lossy(&out.stdout);
        let pick = pick_voice(&list);
        log::info!("speech voice: {}", pick.as_deref().unwrap_or("system default"));
        pick
    })
    .clone()
}

fn pick_voice(list: &str) -> Option<String> {
    let mut best: Option<(u32, String)> = None;
    for line in list.lines() {
        let left = line.split('#').next().unwrap_or("").trim_end();
        let Some(locale) = left.split_whitespace().last() else { continue };
        let name = left[..left.len() - locale.len()].trim();
        if !locale.starts_with("en") || name.is_empty() {
            continue;
        }
        let quality = if name.contains("(Premium)") {
            20
        } else if name.contains("(Enhanced)") {
            10
        } else {
            continue;
        };
        let score = quality + if locale == "en_US" { 2 } else { 0 };
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, name.to_string()));
        }
    }
    best.map(|(_, n)| n)
}

static BARGED: Mutex<Option<Instant>> = Mutex::new(None);

/// Words that mean "you, stop talking" even inside an echo.
const BARGE_WORDS: &[&str] = &[
    "stop", "wait", "pause", "hold", "hang", "cancel", "enough", "quiet", "shut", "no", "nope",
    "sorry", "actually", "excuse", "hey", "listen",
];

/// The user talked over the agent: the words that are theirs (not the
/// agent's own voice coming back through the microphone), if any.
pub fn interruption(heard: &str) -> Option<String> {
    interruption_with(heard, 2)
}

/// Like [`interruption`], needing `min_novel` new words unless one of them
/// is a stop word.
pub fn interruption_with(heard: &str, min_novel: usize) -> Option<String> {
    let said: HashSet<String> = spoken_words(&STATE.lock().recent).into_iter().collect();
    let novel: Vec<String> = spoken_words(heard).into_iter().filter(|w| !sounds_said(w, &said)).collect();
    let command = novel.iter().any(|w| BARGE_WORDS.contains(&w.as_str()));
    (command || novel.len() >= min_novel.max(1)).then(|| novel.join(" "))
}

/// Remember that the user just cut the agent off.
pub fn note_barge_in() {
    *BARGED.lock() = Some(Instant::now());
}

pub fn barged_in_within(d: Duration) -> bool {
    BARGED.lock().is_some_and(|t| t.elapsed() < d)
}

/// After a barge-in the phrase starts with the tail of the agent's own
/// voice: drop leading words it said.
pub fn strip_echo_prefix(heard: &str) -> String {
    let said: HashSet<String> = words(&STATE.lock().recent).into_iter().collect();
    let parts: Vec<&str> = heard.split_whitespace().collect();
    let clean = |w: &str| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'').to_lowercase();
    let start = parts
        .iter()
        .position(|w| {
            let c = clean(w);
            !c.is_empty() && (!said.contains(&c) || BARGE_WORDS.contains(&c.as_str()))
        })
        .unwrap_or(parts.len());
    parts[start..].join(" ")
}

/// Whether a phrase the microphone heard is just the agent's own voice.
pub fn is_echo(heard: &str) -> bool {
    let st = STATE.lock();
    let active = st.child.is_some()
        || !st.queue.is_empty()
        || st.last_active.is_some_and(|t| t.elapsed() < ECHO_TAIL);
    if !active || st.recent.is_empty() {
        return false;
    }
    echo_of(heard, &st.recent)
}

/// Words as heard aloud: contractions spelled out ("i've" -> "i have"), so
/// a recogniser that hears the model's "I've" as "have" still matches.
fn spoken_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in words(s) {
        let w = w.replace('\u{2019}', "'");
        let Some((head, tail)) = w.split_once('\'') else {
            out.push(w);
            continue;
        };
        let (head, extra) = match tail {
            "ve" => (head, Some("have")),
            "re" => (head, Some("are")),
            "ll" => (head, Some("will")),
            "m" => (head, Some("am")),
            "d" => (head, Some("would")),
            "s" => (head, Some("is")),
            "t" if head.ends_with('n') => (&head[..head.len() - 1], Some("not")),
            _ => (head, None),
        };
        if !head.is_empty() {
            out.push(head.to_string());
        }
        out.extend(extra.map(String::from));
    }
    out
}

/// A heard word that is the model's own word, allowing for the recogniser
/// mangling endings ("submit" for "submitted", "polishing" for "polish").
fn sounds_said(w: &str, said: &HashSet<String>) -> bool {
    if said.contains(w) {
        return true;
    }
    let stem = |s: &str| s.chars().take(5).collect::<String>();
    w.chars().count() >= 4 && said.iter().any(|s| s.chars().count() >= 4 && {
        let (a, b) = (stem(w), stem(s));
        let n = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
        n >= 4 && (n == a.chars().count().min(b.chars().count()) || n >= 5)
    })
}

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

/// Most of the heard words appear in what was said.
fn echo_of(heard: &str, said: &str) -> bool {
    let heard = words(heard);
    if heard.is_empty() {
        return false;
    }
    let said: HashSet<String> = words(said).into_iter().collect();
    let hits = heard.iter().filter(|w| said.contains(*w)).count();
    // One- or two-word commands ("stop", "wait") need every word said by the
    // agent to count as echo; longer phrases need most of them.
    if heard.len() <= 2 {
        hits == heard.len()
    } else {
        hits as f32 / heard.len() as f32 >= 0.6
    }
}

/// Text fit to read aloud: markdown marks, code blocks, links and tables
/// removed. Prefix-stable, so it can be applied to a growing stream.
pub fn speakable(md: &str) -> String {
    let mut out = String::new();
    let mut in_code = false;
    for line in md.split_inclusive('\n') {
        let t = line.trim_start();
        if t.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        let t = t.trim_start_matches('#').trim_start_matches('>').trim_start();
        let t = t
            .strip_prefix("- ")
            .or_else(|| t.strip_prefix("* "))
            .or_else(|| t.strip_prefix("+ "))
            .unwrap_or(t);
        if t.starts_with('|') {
            // Table rows: read the cells, skip the --- separator.
            if t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\n')) {
                continue;
            }
        }
        let mut chars = t.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '*' | '_' | '`' | '#' | '~' => {}
                '|' => out.push_str(", "),
                '[' => {
                    // [label](url) → label
                    let mut label = String::new();
                    for d in chars.by_ref() {
                        if d == ']' {
                            break;
                        }
                        label.push(d);
                    }
                    out.push_str(&label);
                    if chars.peek() == Some(&'(') {
                        for d in chars.by_ref() {
                            if d == ')' {
                                break;
                            }
                        }
                    }
                }
                _ => out.push(c),
            }
        }
    }
    out
}

/// Split off complete sentences from `text[from..]`. Returns the byte index
/// up to which text was consumed.
pub fn sentence_end(text: &str, from: usize) -> Option<usize> {
    let rest = text.get(from..)?;
    let mut end = None;
    let bytes = rest.as_bytes();
    for (i, c) in rest.char_indices() {
        let boundary = match c {
            '\n' => true,
            '.' | '!' | '?' | ':' | ';' => bytes.get(i + 1).is_some_and(|b| *b == b' ' || *b == b'\n'),
            _ => false,
        };
        if boundary {
            end = Some(from + i + c.len_utf8());
            // Speak in reasonable pieces: stop at the first boundary past
            // ~40 characters so speech starts quickly.
            if i >= 40 {
                break;
            }
        }
    }
    end
}

#[cfg(target_os = "macos")]
fn spawn(text: &str, voice: Option<&str>) -> std::io::Result<Child> {
    let mut cmd = Command::new("say");
    if let Some(v) = voice {
        cmd.args(["-v", v]);
    }
    cmd.arg("--").arg(text).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
}

#[cfg(target_os = "linux")]
fn spawn(text: &str, voice: Option<&str>) -> std::io::Result<Child> {
    let mut cmd = Command::new("espeak");
    if let Some(v) = voice {
        cmd.args(["-v", v]);
    }
    cmd.arg(text)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .or_else(|_| {
            Command::new("spd-say")
                .arg("--wait")
                .arg(text)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        })
}

#[cfg(target_os = "windows")]
fn spawn(text: &str, _voice: Option<&str>) -> std::io::Result<Child> {
    let escaped = text.replace('\'', "''");
    Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!(
                "Add-Type -AssemblyName System.Speech; \
                 (New-Object System.Speech.Synthesis.SpeechSynthesizer).Speak('{escaped}')"
            ),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn spawn(_text: &str, _voice: Option<&str>) -> std::io::Result<Child> {
    Err(std::io::Error::other("no speech synthesiser on this platform"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_voice_misheard_is_still_echo() {
        // From a real call: the model said this, the microphone heard
        // "action have submit", and the model cut itself off.
        let said: HashSet<String> =
            spoken_words("I've submitted the request to polish the email text.").into_iter().collect();
        let novel: Vec<String> =
            spoken_words("action have submit").into_iter().filter(|w| !sounds_said(w, &said)).collect();
        assert_eq!(novel, vec!["action".to_string()], "one stray word is not the user talking");
        // The user really talking over it still counts.
        let novel = spoken_words("no click the blue button instead")
            .into_iter()
            .filter(|w| !sounds_said(w, &said))
            .count();
        assert!(novel >= 3);
        assert_eq!(spoken_words("don't it's"), vec!["do", "not", "it", "is"]);
    }

    #[test]
    fn strips_markdown() {
        let md = "# Title\n\nThis is **bold** and `code`, see [docs](https://x.y).\n\n```rust\nfn main() {}\n```\n- one\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let s = speakable(md);
        assert!(s.contains("Title"));
        assert!(s.contains("This is bold and code, see docs."));
        assert!(!s.contains("fn main"));
        assert!(!s.contains("https"));
        assert!(!s.contains('*'));
        assert!(s.contains("one"));
        assert!(!s.contains("---"));
    }

    #[test]
    fn echo_detection() {
        let said = "You're looking at a Rust project open in Visual Studio Code.";
        assert!(echo_of("looking at a rust project", said));
        assert!(!echo_of("stop", said));
        assert!(!echo_of("open safari and search for flights", said));
        assert!(echo_of("visual studio code", said));
    }

    #[test]
    fn picks_premium_voice() {
        let list = "Albert              en_US    # Hello! My name is Albert.\n\
                    Samantha (Enhanced) en_US    # Hello! My name is Samantha.\n\
                    Zoe (Premium)       en_US    # Hello! My name is Zoe.\n\
                    Amélie (Premium)    fr_CA    # Bonjour!\n";
        assert_eq!(pick_voice(list).as_deref(), Some("Zoe (Premium)"));
        assert_eq!(pick_voice("Albert   en_US    # Hi\n"), None);
    }

    #[test]
    fn sentences() {
        let t = "Hi. This is a longer sentence that goes on for a while. And more";
        let e = sentence_end(t, 0).unwrap();
        assert_eq!(&t[..e], "Hi. This is a longer sentence that goes on for a while.");
        assert_eq!(sentence_end(t, e), None);
        assert_eq!(sentence_end("version 1.2 is", 0), None);
    }
}
