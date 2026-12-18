//! A stronger model to consult when the live model is stuck.
//!
//! Realtime speech models are fast but weak planners: after a click that
//! missed they tend to try the same thing again, or say a task is done when
//! it isn't. At those moments the call asks a chat model (`[advisor]` in the
//! config, else the main `[model]`) to look at the screen and say what to do
//! next, and hands its answer to the live model with the tool result.

use crate::config::{Config, ModelConfig};
use crate::llm::{self, ChatModel, Message, Part, Request};
use anyhow::Result;
use base64::Engine;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Why the advisor is consulted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// The live model asked (the `think` tool).
    Asked(String),
    /// A click was refused: the point was on something else.
    Refused(String),
    /// Clicks on one spot kept changing nothing.
    Stuck,
    /// `done` was held: the last step may not have worked.
    Unsure(String),
}

impl Trouble {
    fn describe(&self) -> String {
        match self {
            Trouble::Asked(q) => format!("The assistant asks: {q}"),
            Trouble::Refused(why) => format!("Its last click was refused: {why}"),
            Trouble::Stuck => "Its last clicks on one spot changed nothing on the screen.".into(),
            Trouble::Unsure(why) => format!("It wanted to say the task is finished, but {why}."),
        }
    }
}

/// The last few steps of the call, for context.
#[derive(Debug, Default)]
pub struct Steps(VecDeque<String>);

impl Steps {
    const KEEP: usize = 8;

    pub fn push(&mut self, name: &str, args: &str, result: &str) {
        let line = format!("{name} {} -> {}", clip(args, 160), clip(result, 200));
        self.0.push_back(line);
        while self.0.len() > Self::KEEP {
            self.0.pop_front();
        }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The newest `n` steps, oldest first, on one line each.
    fn recent(&self, n: usize) -> String {
        let skip = self.0.len().saturating_sub(n);
        self.0.iter().skip(skip).map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n")
    }
}

/// Consulting takes seconds, so it is rationed per request: enough to get
/// unstuck, not a second agent running the task.
#[derive(Debug, Default)]
pub struct Budget(u32);

impl Budget {
    pub const PER_REQUEST: u32 = 2;

    /// Whether to consult now; counts the consultation.
    pub fn take(&mut self, trouble: &Trouble) -> bool {
        // The live model asking itself gets one more than the automatic
        // consultations, so they can't lock it out.
        let limit = if matches!(trouble, Trouble::Asked(_)) { Self::PER_REQUEST + 1 } else { Self::PER_REQUEST };
        if self.0 >= limit {
            return false;
        }
        self.0 += 1;
        true
    }

    /// A new request from the user.
    pub fn reset(&mut self) {
        self.0 = 0;
    }
}

const SYSTEM: &str = "You advise a voice assistant that is operating a Mac for a user, right now. \
It sees the same screen you see in the image and acts with click (by the element's visible \
label), type_text, key, open_app, open_url and scroll. It is fast but gets stuck: your job is to \
look carefully and tell it exactly what to do next.\n\
Reply with at most three short numbered steps, then stop. Name every element by its exact \
visible label in quotes (\"Send\", \"Search mail\"), and prefer keyboard shortcuts when they are \
surer. If the task already looks finished on screen, reply only: Finished: <what shows it>. If \
the wanted element isn't visible, say how to reveal it (scroll, open a menu, a shortcut). \
Never invent labels you can't see. Never give coordinates or numbers for positions (the \
assistant uses a different scale): say where in words, e.g. \"the 'more' link at the end of the \
first line of the post\". No preamble.";

/// The prompt for one consultation.
pub fn ask(request: &str, trouble: &Trouble, steps: &Steps) -> String {
    let mut s = String::new();
    s.push_str("The user asked: ");
    s.push_str(if request.trim().is_empty() { "(not known)" } else { request.trim() });
    s.push_str("\n\nWhat it did so far (oldest first):\n");
    if steps.0.is_empty() {
        s.push_str("(nothing yet)\n");
    }
    for l in &steps.0 {
        s.push_str("- ");
        s.push_str(l);
        s.push('\n');
    }
    s.push('\n');
    s.push_str(&trouble.describe());
    s.push_str("\n\nThe image is the screen right now. What should it do next?");
    s
}

/// Remove "(456, 401)"-style points: they are in the advisor's image
/// pixels, which the live model would read as its own 0-1000 scale.
fn without_points(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('(') {
        let (before, from) = rest.split_at(i);
        let close = from.find(')');
        let inner = close.map(|c| &from[1..c]).unwrap_or("");
        let nums: Vec<&str> = inner.split(',').map(str::trim).collect();
        let point = nums.len() == 2 && nums.iter().all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit() || c == '.'));
        out.push_str(before.trim_end_matches(|c: char| c == ' ' || c.is_alphabetic() && false));
        match (point, close) {
            (true, Some(c)) => {
                // Also drop a dangling "at about" / "around" before it.
                for tail in [" at about", " at around", " around", " at", " about"] {
                    if out.ends_with(tail) {
                        out.truncate(out.len() - tail.len());
                        break;
                    }
                }
                rest = &from[c + 1..];
            }
            _ => {
                out.push('(');
                rest = &from[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// What the live model gets: the advice, clearly marked, kept short.
pub fn hand_over(advice: &str) -> String {
    let a = without_points(advice);
    let a = a.trim();
    if a.is_empty() {
        return String::new();
    }
    format!(" ADVISOR (a stronger model looked at the screen): {} Follow this.", clip(&a.replace('\n', " "), 600))
}

/// The configured advisor: `[advisor]`, else the main model when it can see.
pub fn model_config(cfg: &Config) -> Option<ModelConfig> {
    match &cfg.advisor {
        Some(a) => Some(a.clone()),
        None if cfg.model.vision => Some(cfg.model.clone()),
        None => None,
    }
}

pub struct Advisor {
    model: Box<dyn ChatModel>,
    pub name: String,
}

impl Advisor {
    pub fn new(cfg: &Config) -> Option<Self> {
        let m = model_config(cfg)?;
        match llm::build(&m) {
            Ok(model) => Some(Self { model, name: m.name }),
            Err(e) => {
                log::warn!("advisor: can't use {}: {e:#}", m.name);
                None
            }
        }
    }

    /// Ask for the next steps, given the screen as a JPEG.
    pub fn advise(&self, prompt: &str, jpeg: Option<&[u8]>) -> Result<String> {
        let mut parts = vec![Part::Text(prompt.to_string())];
        if let Some(j) = jpeg {
            parts.push(Part::Image(base64::engine::general_purpose::STANDARD.encode(j)));
        }
        let messages = [Message::User(parts)];
        let req = Request { system: SYSTEM, messages: &messages, tools: &[] };
        let text = self.model.complete_text(&req)?;
        Ok(strip_thinking(&text))
    }
}

/// What a live call keeps for consulting: the advisor, the request, the
/// steps since, and how many consultations are left.
pub struct Desk {
    advisor: Option<Advisor>,
    budget: Budget,
    steps: Steps,
    request: String,
    asked_at: Option<Instant>,
}

impl Desk {
    /// Speech arrives in pieces: a piece this soon after the last one
    /// continues the same request.
    const PIECES: Duration = Duration::from_secs(15);

    pub fn new(advisor: Option<Advisor>) -> Self {
        Self { advisor, budget: Budget::default(), steps: Steps::default(), request: String::new(), asked_at: None }
    }

    pub fn name(&self) -> Option<&str> {
        self.advisor.as_ref().map(|a| a.name.as_str())
    }

    /// The user said or typed something.
    /// What the user is asking for now (pieces of speech joined).
    pub fn request(&self) -> &str {
        &self.request
    }

    pub fn user(&mut self, said: &str) {
        let said = said.trim();
        if self.asked_at.is_some_and(|t| t.elapsed() < Self::PIECES) && !self.request.is_empty() {
            self.request.push(' ');
            self.request.push_str(said);
        } else {
            self.request = said.to_string();
            self.budget.reset();
            self.steps.clear();
        }
        self.asked_at = Some(Instant::now());
    }

    pub fn step(&mut self, name: &str, args: &str, result: &str) {
        self.steps.push(name, args, result);
    }

    /// What the model forgot when its oldest turns were dropped: the
    /// request and the last few steps. None when no request is known.
    pub fn memo(&self) -> Option<String> {
        let request = self.request.trim();
        if request.is_empty() {
            return None;
        }
        let mut s = format!(
            "Your memory of the start of this call was cut to make room. The user's request is: \"{}\".",
            clip(request, 400)
        );
        if !self.steps.is_empty() {
            s.push_str(" Your latest steps, oldest first:\n");
            s.push_str(&self.steps.recent(4));
        }
        s.push_str("\nKeep working on that request unless the user has since asked for something else.");
        Some(s)
    }

    /// What to tell a model that lost the whole conversation in the middle
    /// of a request. None when nothing was under way.
    pub fn resume(&self) -> Option<String> {
        let request = self.request.trim();
        if request.is_empty() || self.steps.is_empty() {
            return None;
        }
        Some(format!(
            "The connection was reset and you lost this conversation. The user had asked: \"{}\". \
             Steps already done, oldest first:\n{}\nLook at the screen and carry on from where it stands; \
             don't redo finished steps. If it's already done, say so in a few words.",
            clip(request, 400),
            self.steps.recent(6)
        ))
    }

    /// Ask the advisor, if there is one and the budget allows. Returns the
    /// text to add to the tool result (empty when not consulted).
    pub fn consult(&mut self, trouble: Trouble, jpeg: Option<&[u8]>) -> String {
        let Some(a) = &self.advisor else { return String::new() };
        if !self.budget.take(&trouble) {
            log::info!("advisor: budget spent for this request, not consulted for {trouble:?}");
            return String::new();
        }
        let prompt = ask(&self.request, &trouble, &self.steps);
        let t = Instant::now();
        match a.advise(&prompt, jpeg) {
            Ok(advice) => {
                log::info!("advisor ({}) for {trouble:?} in {:?}: {}", a.name, t.elapsed(), clip(&advice, 300));
                hand_over(&advice)
            }
            Err(e) => {
                log::warn!("advisor ({}) failed in {:?}: {e:#}", a.name, t.elapsed());
                String::new()
            }
        }
    }
}

/// Some models put their reasoning in `<think>` tags in the text.
fn strip_thinking(s: &str) -> String {
    match s.rfind("</think>") {
        Some(i) => s[i + "</think>".len()..].trim().to_string(),
        None => s.trim().to_string(),
    }
}

fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trimmed_or_reset_model_gets_the_request_back() {
        let mut d = Desk::new(None);
        assert!(d.memo().is_none(), "no request yet");
        d.user("apply to the data analyst job on LinkedIn");
        assert!(d.resume().is_none(), "nothing under way yet");
        let m = d.memo().unwrap();
        assert!(m.contains("apply to the data analyst job on LinkedIn"), "{m}");
        for i in 0..6 {
            d.step("click", &format!("{{\"x\":{i}}}"), "clicked");
        }
        let m = d.memo().unwrap();
        assert_eq!(m.matches("- click").count(), 4, "only the latest steps: {m}");
        assert!(m.contains("\"x\":5") && !m.contains("\"x\":1"), "{m}");
        let r = d.resume().unwrap();
        assert!(r.contains("apply to the data analyst job") && r.contains("don't redo"), "{r}");
    }

    #[test]
    fn the_prompt_carries_the_request_the_steps_and_the_trouble() {
        let mut steps = Steps::default();
        steps.push("click", r#"{"target":"Polish"}"#, "ok; clicked button “Polish”");
        steps.push("click", r#"{"target":"Polish"}"#, "ok; but the screen barely changed");
        let p = ask("polish my draft", &Trouble::Stuck, &steps);
        assert!(p.contains("The user asked: polish my draft"));
        assert!(p.contains("click {\"target\":\"Polish\"} -> ok; clicked button “Polish”"));
        assert!(p.contains("changed nothing"));
        for _ in 0..20 {
            steps.push("key", "{}", "ok");
        }
        assert_eq!(steps.0.len(), Steps::KEEP, "only the last few steps");
    }

    #[test]
    fn consulting_is_rationed_per_request() {
        let mut b = Budget::default();
        assert!(b.take(&Trouble::Stuck));
        assert!(b.take(&Trouble::Refused("x".into())));
        assert!(!b.take(&Trouble::Unsure("y".into())), "two automatic consults per request");
        assert!(b.take(&Trouble::Asked("how?".into())), "the model asking still gets one");
        assert!(!b.take(&Trouble::Asked("and now?".into())));
        b.reset();
        assert!(b.take(&Trouble::Stuck));
    }

    #[test]
    fn advice_carries_no_pixel_points() {
        // From a real call: the live model clicked (456, 401) on its 0-1000 scale.
        let h = hand_over("1. Click the \"more\" link at the end of the line — it sits at about (456, 401), not lower.\n2. Or around (455, 402).");
        assert!(!h.contains("456") && !h.contains("402"), "{h}");
        assert!(h.contains("at the end of the line — it sits, not lower."), "{h}");
        assert!(hand_over("Press (cmd+enter) to send").contains("(cmd+enter)"));
    }

    #[test]
    fn advice_is_marked_and_short() {
        assert_eq!(hand_over("  "), "");
        let h = hand_over("1. Click \"Send\".\n2. Done.");
        assert!(h.starts_with(" ADVISOR"));
        assert!(h.contains("1. Click \"Send\". 2. Done."));
        assert!(hand_over(&"x".repeat(2000)).chars().count() < 700);
        assert_eq!(strip_thinking("<think>hmm</think>\n1. Click \"Send\""), "1. Click \"Send\"");
    }

    #[test]
    fn pieces_of_one_request_stay_together() {
        let mut d = Desk::new(None);
        d.user("write to Dana");
        d.step("compose_email", "{}", "ok");
        d.user("and say hi");
        assert_eq!(d.request, "write to Dana and say hi");
        assert_eq!(d.steps.0.len(), 1, "same request: steps kept");
        d.asked_at = Some(Instant::now() - Duration::from_secs(60));
        d.user("open YouTube");
        assert_eq!(d.request, "open YouTube");
        assert!(d.steps.0.is_empty());
        assert_eq!(d.consult(Trouble::Stuck, None), "", "no advisor: nothing added");
    }

    #[test]
    fn falls_back_to_the_main_model_only_when_it_can_see() {
        let mut cfg = Config::default();
        cfg.model.vision = true;
        assert_eq!(model_config(&cfg).map(|m| m.name), Some(cfg.model.name.clone()));
        cfg.model.vision = false;
        assert!(model_config(&cfg).is_none());
        let mut a = cfg.model.clone();
        a.name = "claude-opus-5-5".into();
        cfg.advisor = Some(a);
        assert_eq!(model_config(&cfg).map(|m| m.name), Some("claude-opus-5-5".into()));
    }

    /// Ask the configured advisor about a real screenshot:
    /// PROBE_FRAME=shot.jpg PROBE_ASK="polish my draft" cargo test --release advisor_probe -- --ignored --nocapture
    #[test]
    #[ignore = "talks to the configured model"]
    fn advisor_probe() {
        let cfg = Config::load().expect("config");
        let frame = std::fs::read(std::env::var("PROBE_FRAME").expect("PROBE_FRAME=shot.jpg")).expect("frame");
        let request = std::env::var("PROBE_ASK").unwrap_or_else(|_| "polish my draft".into());
        let mut desk = Desk::new(Some(Advisor::new(&cfg).expect("an advisor model")));
        println!("advisor: {}", desk.name().unwrap_or("?"));
        desk.user(&request);
        desk.step("click", r#"{"x":620,"y":700,"target":"Polish"}"#, "ok; clicked, but what is there couldn't be confirmed; but the screen barely changed in 2.5 seconds");
        desk.step("click", r#"{"x":622,"y":702,"target":"Polish"}"#, "ok; but the screen barely changed in 2.5 seconds");
        let t = std::time::Instant::now();
        let out = desk.consult(Trouble::Stuck, Some(&frame));
        println!("in {:?}:{out}", t.elapsed());
        assert!(!out.is_empty(), "the advisor answered");
    }
}
