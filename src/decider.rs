//! An optional fast decision model (TypeSafe's Jev) for the choices the
//! name rules can't make:
//!
//! - which element a click means when the model's point and the name it
//!   gives disagree (or none of them: click where it aimed);
//! - where the target is on the screenshot, when nothing there can be read
//!   (icons, canvases, unnamed buttons);
//! - whether the screen shows the task done, before an unconfirmed `done`.
//!
//! Jev answers typed questions with calibrated probabilities in about a
//! tenth of a second. Its answers are used only when it is sure; otherwise
//! the rules stand. Off unless `[decider]` is in the config with a key.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use crate::ax::{Check, Element};
use crate::config::DeciderConfig;

/// The most elements offered in one question.
pub const MAX_OPTIONS: usize = 12;
/// How sure Jev must be that the target is on the screenshot to use its box.
pub const SEEN: f64 = 0.7;
/// How sure it must be of the box itself.
pub const BOX_SURE: f64 = 0.5;
/// A box this big (fraction of the screenshot, either way) is not a control.
pub const BOX_MAX: f64 = 0.4;
/// A `done` passes at this probability that the screen shows it done...
pub const DONE_YES: f64 = 0.8;
/// ...and is held back at this or below.
pub const DONE_NO: f64 = 0.3;

/// What the decider picked among the offered elements.
#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    /// Click where the model aimed: none of the elements is the target.
    Aim,
    /// This one of the offered elements.
    Element(usize),
}

/// What to do with the click.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Pick(Pick),
    /// Found on the screenshot: (left, top, right, bottom) as fractions of
    /// its width and height.
    Found((f64, f64, f64, f64)),
}

/// Everything one response said.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    pub pick: Option<(Pick, f64)>,
    /// Probability the target is on the screenshot.
    pub visible: Option<f64>,
    /// Its box and how sure.
    pub found: Option<((f64, f64, f64, f64), f64)>,
}

/// The elements to offer: named controls near the aim and the ones named
/// like the target, nearest first, without copies, off-display ones, or
/// hidden skip links (unless the target names one).
pub fn options(all: Vec<Element>, aim: (f64, f64), target: &str, display: (f64, f64)) -> Vec<Element> {
    let helpers_ok = crate::ax::hidden_helper(target);
    let d = |e: &Element| if e.contains(aim) { 0.0 } else { (e.center().0 - aim.0).hypot(e.center().1 - aim.1) };
    let mut out: Vec<Element> = Vec::new();
    for e in all {
        if !crate::ax::on_display(&e, display) || (!helpers_ok && crate::ax::hidden_helper(&e.label)) || out.contains(&e) {
            continue;
        }
        out.push(e);
    }
    out.sort_by(|a, b| d(a).total_cmp(&d(b)));
    out.truncate(MAX_OPTIONS);
    out
}

/// Whether a check is one the decider should settle: the click would go
/// somewhere other than the aim, or onto something not named like the
/// target, or nothing there could be read.
pub fn unsure(check: &Check, aim: (f64, f64)) -> bool {
    match check {
        Check::Hit(_) => false,
        Check::Moved { to, .. } => !to.contains(aim),
        Check::Wrong { .. } | Check::Unknown => true,
    }
}

/// The check a decision makes. `display` maps screenshot fractions to
/// screen points (the screenshot is the whole main display).
pub fn as_check(
    d: &Decision,
    options: &[Element],
    aim: (f64, f64),
    under: Option<Element>,
    target: &str,
    display: (f64, f64),
) -> Check {
    let e = match d {
        // Click where the model aimed, unconfirmed.
        Decision::Pick(Pick::Aim) => return Check::Unknown,
        Decision::Pick(Pick::Element(i)) => options[*i].clone(),
        Decision::Found((l, t, r, b)) => Element {
            role: "AXFound".into(),
            label: target.to_string(),
            frame: (l * display.0, t * display.1, (r - l) * display.0, (b - t) * display.1),
        },
    };
    if e.contains(aim) { Check::Hit(e) } else { Check::Moved { to: e, from: under } }
}

/// How an element reads in a question: kind, name, place, distance.
fn describe(e: &Element, aim: (f64, f64)) -> String {
    let (cx, cy) = e.center();
    let d = if e.contains(aim) { 0.0 } else { (cx - aim.0).hypot(cy - aim.1) };
    let kind = e.role.trim_start_matches("AX");
    let name = if e.label.is_empty() { "(no name)".to_string() } else { format!("\u{201c}{}\u{201d}", e.label) };
    if d == 0.0 {
        format!("{kind} {name} at ({cx:.0}, {cy:.0}), right under the aimed point")
    } else {
        format!("{kind} {name} at ({cx:.0}, {cy:.0}), {d:.0} pt from the aimed point")
    }
}

/// A new reference for an image in a request.
fn image_ref() -> String {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("screen-{n:x}")
}

/// TypeSafe refuses image questions (400 "Images are experimental")
/// without this header.
pub const IMAGES_HEADER: &str = "TypeSafe-Danger-Zone-Images";

fn asset(jpeg: &[u8]) -> Value {
    json!({"type": "image", "format": "jpg", "data_base64": base64::engine::general_purpose::STANDARD.encode(jpeg)})
}

/// The request for one click: a Choice over the elements (keys `e0`..,
/// plus `aim` for "none of them") when there are any, and with a
/// screenshot, whether the target is on it and its box.
pub fn body(
    model: &str,
    request: &str,
    target: &str,
    aim: (f64, f64),
    under: Option<&Element>,
    options: &[Element],
    screen: Option<(&str, &[u8])>,
) -> Value {
    let mut state = json!({
        "user_request": request,
        "click_target": target,
        "aimed_point": [aim.0.round(), aim.1.round()],
        "under_aimed_point": under.map(|e| describe(e, aim)).unwrap_or_else(|| "nothing known".into()),
        "note": "Screen points, origin top-left. A computer-use agent aimed a click at the point \
                 and named its target. Skip links and keyboard helpers are not visible on screen. \
                 Close, delete and leave buttons are often many with the same name: only the one \
                 right where the agent aimed is meant.",
    });
    let mut questions = serde_json::Map::new();
    if !options.is_empty() {
        let mut criteria = serde_json::Map::new();
        criteria.insert(
            "aim".into(),
            json!("None of the listed elements is what the click is for: click exactly the aimed point."),
        );
        for (i, e) in options.iter().take(MAX_OPTIONS).enumerate() {
            criteria.insert(format!("e{i}"), json!(describe(e, aim)));
        }
        questions.insert(
            "target".into(),
            json!({
                "type": "choice",
                "instructions": "Which element is the one the agent means to click, given the user's request \
                                 and the name it gave? Prefer the element under or nearest the aimed point \
                                 when it fits the name and the request.",
                "criteria": criteria,
            }),
        );
    }
    let mut assets = serde_json::Map::new();
    if let Some((r, jpeg)) = screen {
        state["screen"] = json!(r);
        assets.insert(r.to_string(), asset(jpeg));
        questions.insert(
            "visible".into(),
            json!({
                "type": "noul",
                "instructions": format!("Is the control the agent means by \u{201c}{target}\u{201d} visible on the screenshot `screen`?"),
            }),
        );
        questions.insert(
            "where".into(),
            json!({
                "type": "box",
                "instructions": format!(
                    "The control the agent means to click, named \u{201c}{target}\u{201d}, in `screen`: \
                     the clickable thing itself (button, icon, link, field), not a heading or the page."
                ),
            }),
        );
    }
    let mut b = json!({"model": model, "state": state, "questions": questions});
    if !assets.is_empty() {
        b["assets"] = Value::Object(assets);
    }
    b
}

/// Read every answer a click request got.
pub fn parse(v: &Value, options: usize) -> Answer {
    let Some(a) = v.get("answers") else { return Answer::default() };
    let pick = a.get("target").and_then(|t| {
        let choice = t.get("choice")?.as_str()?;
        let conf = t.get("confidence")?.as_f64()?;
        let pick = match choice {
            "aim" => Pick::Aim,
            k => {
                let i: usize = k.strip_prefix('e')?.parse().ok()?;
                if i >= options.min(MAX_OPTIONS) {
                    return None;
                }
                Pick::Element(i)
            }
        };
        Some((pick, conf))
    });
    let visible = a.get("visible").and_then(|n| n.get("noul")?.as_f64());
    let found = a.get("where").and_then(|w| {
        let b = w.get("box")?;
        let edge = |k: &str| b.get(k).and_then(|x| x.as_f64());
        let r = (edge("left")?, edge("top")?, edge("right")?, edge("bottom")?);
        Some((r, w.get("confidence")?.as_f64()?))
    });
    Answer { pick, visible, found }
}

/// One decision from the answers: a sure pick of an element first, then a
/// sure box on the screenshot (a sane one: inside it, control-sized), then
/// a sure "where it aimed". None: keep the rules' answer.
pub fn combine(a: &Answer, min_confidence: f64) -> Option<Decision> {
    if let Some((Pick::Element(i), c)) = &a.pick
        && *c >= min_confidence
    {
        return Some(Decision::Pick(Pick::Element(*i)));
    }
    if let (Some(seen), Some(((l, t, r, b), c))) = (a.visible, a.found)
        && seen >= SEEN
        && c >= BOX_SURE
        && (0.0..=1.0).contains(&l)
        && (0.0..=1.0).contains(&t)
        && r > l
        && b > t
        && r <= 1.0
        && b <= 1.0
        && r - l <= BOX_MAX
        && b - t <= BOX_MAX
    {
        return Some(Decision::Found((l, t, r, b)));
    }
    // "Click where it aimed" is no answer when the decider itself says the
    // target isn't on screen (live call 00:26: visible 0.1, aim 0.88, two
    // unconfirmed clicks).
    if a.visible.is_some_and(|v| v < NOT_VISIBLE) {
        return None;
    }
    match &a.pick {
        Some((Pick::Aim, c)) if *c >= min_confidence => Some(Decision::Pick(Pick::Aim)),
        _ => None,
    }
}

/// Below this the decider thinks the target isn't on screen at all.
pub const NOT_VISIBLE: f64 = 0.3;

fn client(timeout: Duration) -> &'static reqwest::blocking::Client {
    static C: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .timeout(timeout)
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .unwrap_or_default()
    })
}

/// Send a request; None (logged) on any failure.
fn ask(cfg: &DeciderConfig, body: &Value) -> Option<Value> {
    let key = cfg.api_key()?;
    let t = Instant::now();
    let url = format!("{}{}", cfg.base_url.trim_end_matches('/'), cfg.path);
    let mut req = client(Duration::from_millis(cfg.timeout_ms))
        .post(url)
        .timeout(Duration::from_millis(cfg.timeout_ms))
        .bearer_auth(key);
    if body.get("assets").is_some() {
        req = req.header(IMAGES_HEADER, "true");
    }
    let res = req
        .json(body)
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.json::<Value>());
    match res {
        Ok(v) => Some(v),
        Err(e) => {
            log::warn!("decider: no answer in {:?}: {e}", t.elapsed());
            None
        }
    }
}

/// A tiny real request to check the key and endpoint: Ok(how long it
/// took), or the error in words.
pub fn ping(cfg: &DeciderConfig) -> Result<Duration, String> {
    let key = cfg.api_key().ok_or("no key")?;
    let t = Instant::now();
    let url = format!("{}{}", cfg.base_url.trim_end_matches('/'), cfg.path);
    let body = json!({
        "model": cfg.model,
        "state": "The settings page is checking the connection.",
        "questions": {"check": {"type": "noul", "instructions": "Is this a connection check?"}},
    });
    let r = client(Duration::from_millis(cfg.timeout_ms))
        .post(url)
        .timeout(Duration::from_secs(10))
        .bearer_auth(key)
        .json(&body)
        .send()
        .map_err(|e| e.to_string())?;
    let status = r.status();
    let v: Value = r.json().map_err(|e| format!("{status}: {e}"))?;
    if !status.is_success() {
        let msg = v.get("error").map(|e| e.to_string()).unwrap_or_else(|| v.to_string());
        return Err(format!("{status}: {}", crate::redact::redact(&msg).chars().take(200).collect::<String>()));
    }
    v.get("answers").and_then(|a| a.get("check")).ok_or_else(|| "no answer in the response".to_string())?;
    Ok(t.elapsed())
}

/// A decision that would move a close, delete or leave click further than
/// a slip from where it was aimed. Such buttons come many to a name (every
/// tab has a "Close"), and from the 19:21 call's replay Jev picks the
/// nearest one 60 pt away. The rules don't move these, and neither may the
/// decider.
pub fn too_far_for(target: &str, check: &Check, aim: (f64, f64)) -> bool {
    let Check::Moved { to, .. } = check else { return false };
    if !crate::ax::risky(&crate::ax::target_words(target)) || to.contains(aim) {
        return false;
    }
    let (cx, cy) = to.center();
    (cx - aim.0).hypot(cy - aim.1) > crate::ax::RISKY_SNAP
}

/// The whole step for one unsure click: offer the elements (and the
/// screenshot when nothing at the point could be read), and turn a sure
/// answer into the check. `check` stands when there's no decider, it
/// isn't sure, or its answer would move a risky click far.
#[allow(clippy::too_many_arguments)]
pub fn settle(
    cfg: Option<&DeciderConfig>,
    request: &str,
    target: &str,
    aim: (f64, f64),
    under: Option<Element>,
    nearby: Vec<Element>,
    check: Check,
    display: (f64, f64),
    screen: impl FnOnce() -> Option<std::sync::Arc<Vec<u8>>>,
) -> Check {
    let Some(cfg) = cfg else { return check };
    if crate::ax::target_words(target).is_empty() || !unsure(&check, aim) {
        return check;
    }
    let options = options(nearby, aim, target, display);
    // Nothing at the point could be read: let it look at the screen too.
    let shot = if matches!(check, Check::Unknown) { screen() } else { None };
    if options.is_empty() && shot.is_none() {
        return check;
    }
    let Some(d) = choose(cfg, request, target, aim, under.as_ref(), &options, shot.as_deref().map(|j| j.as_slice())) else {
        return check;
    };
    let decided = as_check(&d, &options, aim, under, target, display);
    if too_far_for(target, &decided, aim) {
        log::info!("decider: not moving {target:?} that far: keeping the rules' answer");
        return check;
    }
    if aim_overrides(&check, &decided) {
        log::info!("decider: \"where it aimed\" is on another named control: keeping the rules' answer {check:?}");
        return check;
    }
    decided
}

/// The rules refused the click (the point is on another named control),
/// and the decider would click there anyway. From the end-to-end run: the
/// point was on Gmail's "More labels", the rules refused, Jev said "click
/// where it aimed", and "More labels" was clicked. A decider may move a
/// refused click onto the right element, never let it through as aimed.
///
/// The same holds when the rules moved the click onto the element named
/// like the target and the aim was on another named control. From a live
/// call: "View job" aimed on LinkedIn's top bar ("Messaging"), the rules
/// moved it onto the "View job" text 140 pt lower, Jev said "where it
/// aimed" (0.87), and the click hit the top bar. As in freefall, a raw
/// point only wins near nothing that is known; an unnamed spot (an icon
/// with no label) can still be clicked as aimed.
pub fn aim_overrides(rules: &Check, decided: &Check) -> bool {
    if !matches!(decided, Check::Unknown) {
        return false;
    }
    match rules {
        Check::Wrong { .. } => true,
        Check::Moved { from: Some(f), .. } => crate::ax::actionable(&f.role) && !f.label.trim().is_empty(),
        _ => false,
    }
}

/// Side of the zoomed-in look at a found box (pixels of the screenshot;
/// TypeSafe wants 256 or more).
pub const ZOOM: u32 = 320;

/// The square to zoom into around a box's centre: (x, y, side) in pixels,
/// kept inside the image.
pub fn zoom_rect(b: (f64, f64, f64, f64), w: u32, h: u32) -> (u32, u32, u32) {
    let side = ZOOM.min(w).min(h);
    let (cx, cy) = ((b.0 + b.2) / 2.0 * w as f64, (b.1 + b.3) / 2.0 * h as f64);
    let x = (cx - side as f64 / 2.0).round().clamp(0.0, (w - side) as f64) as u32;
    let y = (cy - side as f64 / 2.0).round().clamp(0.0, (h - side) as f64) as u32;
    (x, y, side)
}

/// A box in the zoomed square back to fractions of the whole image.
pub fn unzoom(b: (f64, f64, f64, f64), (x, y, side): (u32, u32, u32), w: u32, h: u32) -> (f64, f64, f64, f64) {
    let fx = |v: f64| (x as f64 + v * side as f64) / w as f64;
    let fy = |v: f64| (y as f64 + v * side as f64) / h as f64;
    (fx(b.0), fy(b.1), fx(b.2), fy(b.3))
}

/// Boxes come in steps of a hundredth of the image (15 pt on a laptop):
/// a small icon's box can miss it. Look again at a 320 px square around the
/// first box and take the finer one when Jev is sure of it.
fn refine(cfg: &DeciderConfig, target: &str, first: (f64, f64, f64, f64), jpeg: &[u8]) -> Option<(f64, f64, f64, f64)> {
    let img = image::load_from_memory(jpeg).ok()?.to_rgb8();
    let (w, h) = img.dimensions();
    let r = zoom_rect(first, w, h);
    let crop = image::imageops::crop_imm(&img, r.0, r.1, r.2, r.2).to_image();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90).encode_image(&crop).ok()?;
    let id = image_ref();
    let v = ask(cfg, &body(&cfg.model, "", target, (0.0, 0.0), None, &[], Some((id.as_str(), &out))))?;
    let a = parse(&v, 0);
    // The whole square may be the icon now: allow a big box, not the page.
    let (Some(seen), Some(((l, t, rr, b), c))) = (a.visible, a.found) else { return None };
    let shape = 0.0 <= l && l < rr && rr <= 1.0 && 0.0 <= t && t < b && b <= 1.0 && rr - l <= 0.9;
    let fine = unzoom((l, t, rr, b), r, w, h);
    let sane = seen >= SEEN && shape && zoom_agrees(first, fine, c, w, h);
    log::info!("decider: zoomed look at {target:?}: {a:?}{}", if sane { "" } else { ": not used" });
    sane.then_some(fine)
}

/// Jev is less sure of boxes on a zoomed square (0.38-0.48 on the
/// bookmark icon, all within 3 px). A zoomed box is used when sure, or
/// fairly sure and near the first look's box (it only sharpens it).
pub fn zoom_agrees(first: (f64, f64, f64, f64), fine: (f64, f64, f64, f64), conf: f64, w: u32, h: u32) -> bool {
    let c = |b: (f64, f64, f64, f64)| ((b.0 + b.2) / 2.0 * w as f64, (b.1 + b.3) / 2.0 * h as f64);
    let (a, z) = (c(first), c(fine));
    conf >= BOX_SURE || (conf >= ZOOM_SURE && (a.0 - z.0).hypot(a.1 - z.1) <= ZOOM_AGREE_PX)
}

/// How sure a zoomed box must be when it agrees with the first look.
pub const ZOOM_SURE: f64 = 0.3;
/// How near (screenshot pixels) it must be to agree.
pub const ZOOM_AGREE_PX: f64 = 48.0;

/// Ask where a click goes. `screen`: the newest screenshot, sent only
/// when nothing at the point could be read. None when the decider isn't
/// set up, fails, is slow, or isn't sure: the caller keeps its answer.
pub fn choose(
    cfg: &DeciderConfig,
    request: &str,
    target: &str,
    aim: (f64, f64),
    under: Option<&Element>,
    options: &[Element],
    screen: Option<&[u8]>,
) -> Option<Decision> {
    if options.is_empty() && screen.is_none() {
        return None;
    }
    let t = Instant::now();
    let r = image_ref();
    let v = ask(cfg, &body(&cfg.model, request, target, aim, under, options, screen.map(|j| (r.as_str(), j))))?;
    let a = parse(&v, options.len());
    let mut d = combine(&a, cfg.min_confidence);
    if let (Some(Decision::Found(first)), Some(jpeg)) = (&d, screen)
        && let Some(fine) = refine(cfg, target, *first, jpeg)
    {
        d = Some(Decision::Found(fine));
    }
    log::info!("decider: {target:?}: {a:?} -> {d:?} in {:?}", t.elapsed());
    d
}

/// Below this, a heard phrase is taken as not meant for the agent.
pub const NOT_ADDRESSED: f64 = 0.2;

/// The request asking whether a heard phrase is meant for the agent, as
/// freefall's addressed_to_agent asks.
pub fn addressed_body(model: &str, heard: &str) -> Value {
    json!({
        "model": model,
        "state": {"heard": heard},
        "questions": {
            "addressed": {
                "type": "noul",
                "instructions": "The microphone of a computer assistant heard `heard`. Is it a request, \
                                 question or instruction addressed to the assistant, as opposed to \
                                 background talk, a phone call, a TV, or the user talking to someone else?",
                "criteria": {
                    "true": "It is meant for the assistant.",
                    "false": "It is talk not meant for the assistant."
                }
            }
        }
    })
}

/// How likely `heard` is meant for the agent; None without a decider.
pub fn addressed(cfg: &DeciderConfig, heard: &str) -> Option<f64> {
    let t = Instant::now();
    let v = ask(cfg, &addressed_body(&cfg.model, heard))?;
    let p = v.get("answers")?.get("addressed")?.get("noul")?.as_f64()?;
    log::info!("decider: addressed {heard:?}: {p:.2} in {:?}", t.elapsed());
    Some(p)
}

/// The request asking whether the screenshot shows the task done.
/// With `before` (the screen just before the agent's last action), the
/// question compares the two: a small change (a line rewritten, a label
/// flipped, a log line added) is easy to miss on one screenshot and easy
/// to see side by side. Freefall's step_done asks the same way.
pub fn done_body(model: &str, request: &str, summary: &str, r: &str, jpeg: &[u8], before: Option<(&str, &[u8])>) -> Value {
    let mut state = json!({
        "user_request": request,
        "agent_says": summary,
        "screen": r,
    });
    let mut assets = json!({ r: asset(jpeg) });
    let instructions = match before {
        Some((b, img)) => {
            state["before"] = json!(b);
            assets[b] = asset(img);
            format!(
                "`{b}` is the screen just before the agent's last action and `{r}` is the screen now. \
                 Comparing them, has what the user asked for really happened (for example: the button \
                 shows it was pressed, text was changed as asked, the message shows as sent, the page \
                 that was asked for is open)? Look closely for small changes."
            )
        }
        None => "Does the screenshot `screen` show that what the user asked for has really \
                 happened (for example: the button shows it was pressed, the message shows \
                 as sent, the page that was asked for is open)?"
            .replace("`screen`", &format!("`{r}`")),
    };
    json!({
        "model": model,
        "state": state,
        "assets": assets,
        "questions": {
            "done": {
                "type": "noul",
                "instructions": instructions,
                "criteria": {
                    "true": "The screen shows the result the user asked for.",
                    "false": "The screen doesn't show it: not done yet, done wrong, or still loading."
                }
            }
        }
    })
}

/// Probability that the screen shows the task done. None without a decider
/// or an answer.
pub fn finished(cfg: &DeciderConfig, request: &str, summary: &str, jpeg: &[u8], before: Option<&[u8]>) -> Option<f64> {
    let t = Instant::now();
    let r = image_ref();
    let b = format!("{r}-before");
    let v = ask(cfg, &done_body(&cfg.model, request, summary, &r, jpeg, before.map(|img| (b.as_str(), img))))?;
    let p = v.get("answers")?.get("done")?.get("noul")?.as_f64()?;
    log::info!("decider: done {summary:?}: {p:.2} in {:?} (before and after: {})", t.elapsed(), before.is_some());
    Some(p)
}

/// What to do with a `done` from the probability the screen shows it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DoneCall {
    /// The screen shows it: let it through without holding.
    Pass,
    /// The screen doesn't: hold it back.
    Hold,
    /// Not sure: the rules decide.
    Rules,
}

pub fn done_call(p: Option<f64>) -> DoneCall {
    match p {
        Some(p) if p >= DONE_YES => DoneCall::Pass,
        Some(p) if p <= DONE_NO => DoneCall::Hold,
        _ => DoneCall::Rules,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_blind_aim_when_the_target_is_not_seen() {
        let a = Answer { pick: Some((Pick::Aim, 0.88)), visible: Some(0.1), found: None };
        assert_eq!(combine(&a, 0.7), None);
        let a = Answer { pick: Some((Pick::Aim, 0.88)), visible: Some(0.9), found: None };
        assert_eq!(combine(&a, 0.7), Some(Decision::Pick(Pick::Aim)));
        let a = Answer { pick: Some((Pick::Aim, 0.88)), visible: None, found: None };
        assert_eq!(combine(&a, 0.7), Some(Decision::Pick(Pick::Aim)));
    }

    use super::*;

    fn el(role: &str, label: &str, x: f64, y: f64, w: f64, h: f64) -> Element {
        Element { role: role.into(), label: label.into(), frame: (x, y, w, h) }
    }

    #[test]
    fn the_question_lists_every_element_and_none() {
        let field = el("AXTextField", "I'm looking for…", 213.0, 128.0, 280.0, 34.0);
        let skip = el("AXButton", "Skip to search", 164.0, 127.0, 140.0, 32.0);
        let b = body("jev-latest", "search for data analyst jobs", "Search", (373.0, 143.0), Some(&field), &[field.clone(), skip], None);
        assert_eq!(b["model"], "jev-latest");
        assert_eq!(b["state"]["click_target"], "Search");
        assert_eq!(b["state"]["user_request"], "search for data analyst jobs");
        let c = b["questions"]["target"]["criteria"].as_object().unwrap();
        assert_eq!(c.len(), 3);
        assert!(c["e0"].as_str().unwrap().contains("right under the aimed point"));
        assert!(c["e1"].as_str().unwrap().contains("Skip to search"));
        assert_eq!(b["questions"]["target"]["type"], "choice");
        // No screenshot: no image questions, no assets.
        assert!(b["questions"].get("where").is_none());
        assert!(b.get("assets").is_none());
    }

    #[test]
    fn a_screenshot_adds_where_and_whether() {
        let b = body("jev", "like the post", "Like", (447.0, 443.0), None, &[], Some(("screen-1", b"\xff\xd8jpeg")));
        assert!(b["questions"].get("target").is_none(), "no elements: no choice");
        assert_eq!(b["questions"]["visible"]["type"], "noul");
        assert_eq!(b["questions"]["where"]["type"], "box");
        assert!(b["questions"]["where"]["instructions"].as_str().unwrap().contains("`screen`"));
        assert_eq!(b["state"]["screen"], "screen-1");
        let a = &b["assets"]["screen-1"];
        assert_eq!(a["format"], "jpg");
        assert_eq!(a["data_base64"], "/9hqcGVn");
    }

    #[test]
    fn at_most_twelve_elements_are_offered() {
        let many: Vec<_> = (0..20).map(|i| el("AXButton", &format!("b{i}"), i as f64 * 50.0, 0.0, 40.0, 20.0)).collect();
        let b = body("jev", "", "x", (0.0, 0.0), None, &many, None);
        assert_eq!(b["questions"]["target"]["criteria"].as_object().unwrap().len(), MAX_OPTIONS + 1);
    }

    #[test]
    fn answers_are_read_and_checked() {
        let ok = json!({"answers": {"target": {"type": "choice", "choice": "e1", "confidence": 0.91, "probabilities": {}}}});
        assert_eq!(parse(&ok, 3).pick, Some((Pick::Element(1), 0.91)));
        let aim = json!({"answers": {"target": {"choice": "aim", "confidence": 0.8}}});
        assert_eq!(parse(&aim, 3).pick, Some((Pick::Aim, 0.8)));
        // A key that wasn't offered, or no answer, is no pick.
        let bad = json!({"answers": {"target": {"choice": "e7", "confidence": 0.99}}});
        assert_eq!(parse(&bad, 3).pick, None);
        assert_eq!(parse(&json!({"error": "unauthorized"}), 3), Answer::default());
        let seen = json!({"answers": {
            "visible": {"type": "noul", "noul": 0.93},
            "where": {"type": "box", "box": {"top": 0.5, "bottom": 0.54, "left": 0.3, "right": 0.36}, "confidence": 0.7}
        }});
        let a = parse(&seen, 0);
        assert_eq!(a.visible, Some(0.93));
        assert_eq!(a.found, Some(((0.3, 0.5, 0.36, 0.54), 0.7)));
    }

    #[test]
    fn sure_answers_win_and_unsure_ones_are_dropped() {
        let bx = Some(((0.3, 0.5, 0.36, 0.54), 0.7));
        // A sure pick comes first.
        let a = Answer { pick: Some((Pick::Element(2), 0.9)), visible: Some(0.95), found: bx };
        assert_eq!(combine(&a, 0.7), Some(Decision::Pick(Pick::Element(2))));
        // Then a sure box.
        let a = Answer { pick: Some((Pick::Element(2), 0.5)), visible: Some(0.95), found: bx };
        assert_eq!(combine(&a, 0.7), Some(Decision::Found((0.3, 0.5, 0.36, 0.54))));
        // Not seen, or an unsure box, or a page-sized box: no box.
        assert_eq!(combine(&Answer { pick: None, visible: Some(0.4), found: bx }, 0.7), None);
        assert_eq!(combine(&Answer { pick: None, visible: Some(0.9), found: Some(((0.3, 0.5, 0.36, 0.54), 0.2)) }, 0.7), None);
        assert_eq!(combine(&Answer { pick: None, visible: Some(0.9), found: Some(((0.0, 0.0, 0.9, 0.9), 0.9)) }, 0.7), None);
        // A sure "where it aimed" last.
        let a = Answer { pick: Some((Pick::Aim, 0.8)), visible: None, found: None };
        assert_eq!(combine(&a, 0.7), Some(Decision::Pick(Pick::Aim)));
    }

    #[test]
    fn options_are_nearest_first_without_hidden_links() {
        let field = el("AXTextField", "I'm looking for…", 213.0, 128.0, 280.0, 34.0);
        let skip = el("AXButton", "Skip to search", 164.0, 127.0, 140.0, 32.0);
        let far = el("AXLink", "Jobs", 900.0, 130.0, 40.0, 40.0);
        let away = el("AXLink", "Other display", 3000.0, 130.0, 40.0, 40.0);
        let o = options(vec![far.clone(), skip.clone(), field.clone(), field.clone(), away], (373.0, 143.0), "Search", (1470.0, 956.0));
        assert_eq!(o, vec![field, far]);
        let o = options(vec![skip.clone()], (373.0, 143.0), "Skip to search", (1470.0, 956.0));
        assert_eq!(o, vec![skip]);
    }

    #[test]
    fn only_unsure_clicks_are_asked_about() {
        let close = el("AXButton", "Close", 1354.0, 39.0, 26.0, 26.0);
        assert!(!unsure(&Check::Hit(close.clone()), (1360.0, 50.0)));
        assert!(unsure(&Check::Moved { to: close.clone(), from: None }, (1427.0, 72.0)));
        assert!(!unsure(&Check::Moved { to: close.clone(), from: None }, (1360.0, 50.0)));
        assert!(unsure(&Check::Unknown, (0.0, 0.0)));
        assert!(unsure(&Check::Wrong { under: close.clone() }, (1360.0, 50.0)));
    }

    #[test]
    fn decisions_turn_back_into_checks() {
        let close = el("AXButton", "Close", 1354.0, 39.0, 26.0, 26.0);
        let d = (1470.0, 956.0);
        let aim = Decision::Pick(Pick::Aim);
        assert_eq!(as_check(&aim, std::slice::from_ref(&close), (1427.0, 72.0), None, "Close", d), Check::Unknown);
        let first = Decision::Pick(Pick::Element(0));
        assert_eq!(as_check(&first, std::slice::from_ref(&close), (1360.0, 50.0), None, "Close", d), Check::Hit(close.clone()));
        assert!(matches!(as_check(&first, &[close], (1427.0, 72.0), None, "Close", d), Check::Moved { .. }));
        // A box on the screenshot becomes screen points on the display.
        let found = Decision::Found((0.3, 0.5, 0.36, 0.54));
        match as_check(&found, &[], (100.0, 100.0), None, "Like", d) {
            Check::Moved { to, .. } => {
                assert_eq!(to.label, "Like");
                let (cx, cy) = to.center();
                assert!((cx - 0.33 * 1470.0).abs() < 0.5 && (cy - 0.52 * 956.0).abs() < 0.5, "{cx}, {cy}");
            }
            other => panic!("{other:?}"),
        }
        // The aim already inside the box: a hit.
        assert!(matches!(as_check(&found, &[], (0.33 * 1470.0, 0.52 * 956.0), None, "Like", d), Check::Hit(_)));
    }

    /// The one replayed miss Jev got wrong: "Close" aimed 60 pt from a tab's
    /// close button, and it picked that button. Not taken.
    #[test]
    fn a_risky_click_is_not_moved_far_even_by_the_decider() {
        let close = el("AXButton", "Close", 1354.0, 39.0, 26.0, 26.0);
        let moved = Check::Moved { to: close.clone(), from: None };
        assert!(too_far_for("Close", &moved, (1427.0, 72.0)));
        assert!(!too_far_for("Close", &moved, (1384.0, 56.0)), "a slip is fine");
        assert!(!too_far_for("Polish", &Check::Moved { to: close.clone(), from: None }, (1427.0, 72.0)));
        assert!(!too_far_for("Close", &Check::Hit(close), (1360.0, 50.0)));
        // Without a decider, settle keeps the rules' answer.
        assert_eq!(settle(None, "", "Close", (1427.0, 72.0), None, vec![], Check::Unknown, (1470.0, 956.0), || None), Check::Unknown);
    }

    #[test]
    fn a_fairly_sure_zoomed_box_near_the_first_is_used() {
        let first = (0.11, 0.38, 0.14, 0.42);
        // The bookmark's zoomed box, unzoomed: 32 px from the first, 0.47 sure.
        let fine = unzoom((0.56, 0.49, 0.65, 0.54), zoom_rect(first, 1280, 832), 1280, 832);
        assert!(zoom_agrees(first, fine, 0.47, 1280, 832));
        assert!(!zoom_agrees(first, fine, 0.2, 1280, 832), "too unsure");
        // Far from the first look: only when sure.
        let far = (0.5, 0.5, 0.52, 0.52);
        assert!(!zoom_agrees(first, far, 0.47, 1280, 832));
        assert!(zoom_agrees(first, far, 0.6, 1280, 832));
    }

    #[test]
    fn a_zoomed_box_maps_back_to_the_whole_screen() {
        // The bookmark's first box on the 1280x832 frame.
        let r = zoom_rect((0.11, 0.38, 0.14, 0.41), 1280, 832);
        assert_eq!(r.2, ZOOM);
        assert!(r.0 <= 160 && r.0 + r.2 >= 180 && r.1 <= 316 && r.1 + r.2 >= 341, "{r:?}");
        // A box in the middle of the square is where the square is.
        let b = unzoom((0.45, 0.45, 0.55, 0.55), r, 1280, 832);
        let c = ((b.0 + b.2) / 2.0 * 1280.0, (b.1 + b.3) / 2.0 * 832.0);
        assert!((c.0 - (r.0 + r.2 / 2) as f64).abs() < 1.0 && (c.1 - (r.1 + r.2 / 2) as f64).abs() < 1.0, "{c:?}");
        // Near an edge the square stays inside the image.
        let e = zoom_rect((0.98, 0.97, 1.0, 1.0), 1280, 832);
        assert_eq!((e.0 + e.2, e.1 + e.2), (1280, 832));
    }

    #[test]
    fn where_it_aimed_never_undoes_a_refusal() {
        let labels = el("AXButton", "More labels", 100.0, 390.0, 60.0, 24.0);
        let heart = el("AXFound", "Like", 60.0, 370.0, 30.0, 30.0);
        let wrong = Check::Wrong { under: labels };
        assert!(aim_overrides(&wrong, &Check::Unknown));
        // Moving it onto the right thing is fine.
        assert!(!aim_overrides(&wrong, &Check::Moved { to: heart, from: None }));
        // An unknown spot clicked as aimed is fine too.
        assert!(!aim_overrides(&Check::Unknown, &Check::Unknown));
    }

    #[test]
    fn where_it_aimed_never_beats_the_named_target_when_the_aim_is_on_another_control() {
        // The live call: aimed on "Messaging", "View job" found 140 pt lower.
        let messaging = el("AXButton", "Messaging, 0 new notifications", 880.0, 120.0, 60.0, 40.0);
        let view_job = el("AXStaticText", "View job", 860.0, 274.0, 58.0, 17.0);
        let moved = Check::Moved { to: view_job.clone(), from: Some(messaging) };
        assert!(aim_overrides(&moved, &Check::Unknown));
        // Jev picking an element is still allowed.
        assert!(!aim_overrides(&moved, &Check::Hit(view_job.clone())));
        // Aimed at an unnamed icon, with a same-named text elsewhere: Jev may keep the aim.
        let icon = el("AXImage", "", 60.0, 370.0, 30.0, 30.0);
        let unnamed = Check::Moved { to: view_job.clone(), from: Some(icon) };
        assert!(!aim_overrides(&unnamed, &Check::Unknown));
        let nothing = Check::Moved { to: view_job, from: None };
        assert!(!aim_overrides(&nothing, &Check::Unknown));
    }

    #[test]
    fn heard_talk_is_asked_about_without_a_screen() {
        let b = addressed_body("jev", "yeah I'll call you back");
        assert_eq!(b["questions"]["addressed"]["type"], "noul");
        assert_eq!(b["state"]["heard"], "yeah I'll call you back");
        assert!(b.get("assets").is_none());
        let cfg = DeciderConfig { api_key_env: "OPEN_SKYDIVE_TEST_NO_SUCH_KEY".into(), ..Default::default() };
        assert_eq!(addressed(&cfg, "hi"), None);
    }

    #[test]
    fn done_is_passed_held_or_left_to_the_rules() {
        assert_eq!(done_call(Some(0.9)), DoneCall::Pass);
        assert_eq!(done_call(Some(0.1)), DoneCall::Hold);
        assert_eq!(done_call(Some(0.5)), DoneCall::Rules);
        assert_eq!(done_call(None), DoneCall::Rules);
        let b = done_body("jev", "like his latest post", "Liked the post", "screen-2", b"jpg", None);
        assert_eq!(b["questions"]["done"]["type"], "noul");
        assert_eq!(b["state"]["agent_says"], "Liked the post");
        assert!(b["assets"].get("screen-2").is_some());
        assert!(b["questions"]["done"]["instructions"].as_str().unwrap().contains("`screen-2`"));
        // With the screen before the last action, both go and are compared.
        let b = done_body("jev", "polish the text", "Polished it", "screen-3", b"after", Some(("screen-3-before", b"before")));
        assert!(b["assets"].get("screen-3").is_some() && b["assets"].get("screen-3-before").is_some());
        assert_eq!(b["state"]["before"], "screen-3-before");
        let q = b["questions"]["done"]["instructions"].as_str().unwrap();
        assert!(q.contains("`screen-3-before`") && q.contains("`screen-3`") && q.contains("small changes"), "{q}");
    }

    #[test]
    fn without_a_key_nothing_is_asked() {
        let cfg = DeciderConfig { api_key_env: "OPEN_SKYDIVE_TEST_NO_SUCH_KEY".into(), ..Default::default() };
        let e = el("AXButton", "Close", 0.0, 0.0, 10.0, 10.0);
        assert_eq!(choose(&cfg, "", "Close", (0.0, 0.0), None, &[e], Some(b"jpg")), None);
        assert_eq!(finished(&cfg, "", "done", b"jpg", None), None);
    }

    /// Real calls against Jev with the clicks that went wrong in real
    /// sessions. Needs TYPESAFE_API_KEY (or set JEV_BASE_URL, JEV_MODEL and
    /// JEV_KEY_ENV for OpenRouter; images only go through TypeSafe's API).
    /// `cargo test --release jev_probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn jev_probe() {
        let mut cfg = DeciderConfig { min_confidence: 0.0, ..Default::default() };
        if let Ok(u) = std::env::var("JEV_BASE_URL") {
            cfg.base_url = u;
        }
        if let Ok(m) = std::env::var("JEV_MODEL") {
            cfg.model = m;
        }
        if let Ok(k) = std::env::var("JEV_KEY_ENV") {
            cfg.api_key_env = k;
        }
        let strip = el("AXGroup", "", 86.0, 32.0, 1384.0, 41.0);
        let field = el("AXTextField", "I'm looking for…", 213.0, 128.0, 280.0, 34.0);
        let polish = el("AXButton", "Polish", 455.0, 873.0, 60.0, 26.0);
        let describe_box = el("AXTextField", "Describe your changes", 200.0, 873.0, 250.0, 26.0);
        // (request, target, aim, under, options, the right answer)
        type Case<'a> = (&'a str, &'a str, (f64, f64), Option<Element>, Vec<Element>, Pick);
        let cases: Vec<Case> = vec![
            (
                "search linkedin for data analyst jobs",
                "Search",
                (373.0, 143.0),
                Some(field.clone()),
                vec![field.clone(), el("AXButton", "Skip to search", 164.0, 127.0, 140.0, 32.0)],
                Pick::Element(0),
            ),
            (
                "close this popup",
                "Close",
                (1427.0, 72.0),
                Some(strip.clone()),
                vec![el("AXButton", "Close", 1354.0, 39.0, 26.0, 26.0), el("AXRadioButton", "Feed | LinkedIn", 1062.0, 32.0, 175.0, 41.0)],
                Pick::Aim,
            ),
            (
                "polish my draft",
                "Click on Polish button",
                (448.0, 885.0),
                Some(describe_box.clone()),
                vec![describe_box, polish],
                Pick::Element(1),
            ),
            (
                "go to the LinkedIn tab",
                "Feed | LinkedIn",
                (1142.0, 53.0),
                Some(strip),
                vec![
                    el("AXRadioButton", "Feed | LinkedIn", 1062.0, 32.0, 175.0, 41.0),
                    el("AXStaticText", "Feed | LinkedIn", 1075.0, 84.0, 232.0, 20.0),
                ],
                Pick::Element(0),
            ),
        ];
        let mut right = 0;
        for (req, target, aim, under, opts, want) in &cases {
            let t = Instant::now();
            let got = choose(&cfg, req, target, *aim, under.as_ref(), opts, None);
            println!("{target:?}: got {got:?}, want {want:?}, {:?}", t.elapsed());
            right += (got == Some(Decision::Pick(want.clone()))) as usize;
        }
        println!("jev_probe: {right}/{} right", cases.len());
    }

    /// Which heard phrases Jev takes as meant for the agent, with the key
    /// from the user's config: PROBE_PHRASES="a|b|c"
    /// `cargo test --release jev_addressed_probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn jev_addressed_probe() {
        let cfg = crate::config::Config::load().expect("config").decider.expect("[decider]");
        let phrases = std::env::var("PROBE_PHRASES").expect("PROBE_PHRASES");
        for p in phrases.split('|') {
            let a = addressed(&cfg, p);
            let keep = a.is_none_or(|v| v >= NOT_ADDRESSED);
            println!("ADDRESSED {a:?} {} {p:?}", if keep { "kept " } else { "DROP " });
        }
    }

    /// The done check on real screenshots, with and without the one before:
    /// PROBE_AFTER=<jpeg> [PROBE_BEFORE=<jpeg>] PROBE_REQUEST=… PROBE_SUMMARY=…
    /// `cargo test --release jev_done_probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn jev_done_probe() {
        let cfg = DeciderConfig::default();
        let _ = env_logger::builder().is_test(true).filter_module("open_skydive", log::LevelFilter::Info).try_init();
        let after = std::fs::read(std::env::var("PROBE_AFTER").expect("PROBE_AFTER")).expect("after");
        let before = std::env::var("PROBE_BEFORE").ok().map(|p| std::fs::read(p).expect("before"));
        let request = std::env::var("PROBE_REQUEST").unwrap_or_default();
        let summary = std::env::var("PROBE_SUMMARY").unwrap_or_default();
        let one = finished(&cfg, &request, &summary, &after, None);
        println!("DONE one screen: {one:?} -> {:?}", done_call(one));
        if let Some(b) = &before {
            let two = finished(&cfg, &request, &summary, &after, Some(b));
            println!("DONE before+after: {two:?} -> {:?}", done_call(two));
        }
    }

    /// Jev's box on a real screenshot: PROBE_FRAME=<jpeg> PROBE_TARGET=Like
    /// [PROBE_SPOT=x,y as fractions, to score it]
    /// `cargo test --release jev_box_probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn jev_box_probe() {
        let cfg = DeciderConfig { min_confidence: 0.0, ..Default::default() };
        let _ = env_logger::builder().is_test(true).filter_module("open_skydive", log::LevelFilter::Info).try_init();
        let jpeg = std::fs::read(std::env::var("PROBE_FRAME").expect("PROBE_FRAME")).expect("frame");
        let target = std::env::var("PROBE_TARGET").unwrap_or_else(|_| "Like".into());
        let t = Instant::now();
        // The agent's path: first box, then the zoomed look.
        let d = choose(&cfg, "", &target, (0.0, 0.0), None, &[], Some(&jpeg));
        println!("{target:?}: {d:?} in {:?}", t.elapsed());
        if let (Ok(spot), Some(Decision::Found((l, tp, rt, b)))) = (std::env::var("PROBE_SPOT"), d) {
            let mut it = spot.split(',').map(|s| s.trim().parse::<f64>().unwrap());
            let (x, y) = (it.next().unwrap(), it.next().unwrap());
            let (cx, cy) = ((l + rt) / 2.0, (tp + b) / 2.0);
            println!(
                "spot {} the box; centre {:.0} px from it",
                if (l..=rt).contains(&x) && (tp..=b).contains(&y) { "inside" } else { "outside" },
                ((cx - x) * 1280.0).hypot((cy - y) * 832.0)
            );
        }
    }

}
