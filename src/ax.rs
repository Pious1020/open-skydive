//! What is on screen at a point, from the macOS Accessibility API: the
//! button, link or field there, its label and its frame. Used to check a
//! click before and after it happens ("is that really the Polish button?")
//! instead of trusting that any change on screen meant it worked.
//!
//! The matching logic is plain Rust and tested everywhere; the lookups are
//! macOS only and return nothing elsewhere.

/// One element of another app's interface.
#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    /// AXButton, AXLink, AXTextField, ...
    pub role: String,
    /// Its visible name: title, description, or placeholder.
    pub label: String,
    /// Screen points, top-left origin: x, y, width, height.
    pub frame: (f64, f64, f64, f64),
}

impl Element {
    pub fn center(&self) -> (f64, f64) {
        (self.frame.0 + self.frame.2 / 2.0, self.frame.1 + self.frame.3 / 2.0)
    }

    pub fn contains(&self, p: (f64, f64)) -> bool {
        p.0 >= self.frame.0
            && p.0 <= self.frame.0 + self.frame.2
            && p.1 >= self.frame.1
            && p.1 <= self.frame.1 + self.frame.3
    }

    /// "button “Polish”", for the model.
    pub fn describe(&self) -> String {
        let kind = match self.role.trim_start_matches("AX") {
            "StaticText" => "text",
            "TextField" | "TextArea" => "text box",
            "PopUpButton" => "menu button",
            "MenuItem" => "menu item",
            "CheckBox" => "checkbox",
            "RadioButton" => "option",
            "Button" => "button",
            "Link" => "link",
            "Image" => "image",
            "Tab" => "tab",
            "Cell" | "Row" => "row",
            // Located on the screenshot by the decider model.
            "Found" => "spot found on the screenshot as",
            _ => "element",
        };
        if self.label.is_empty() {
            format!("an unlabelled {kind}")
        } else {
            format!("{kind} \u{201c}{}\u{201d}", self.label)
        }
    }
}

/// Roles a click is meant for. A hit on text inside a button is a hit on
/// the button.
const ACTIONABLE: &[&str] = &[
    "AXButton", "AXLink", "AXMenuItem", "AXMenuBarItem", "AXMenuButton", "AXCheckBox", "AXRadioButton",
    "AXPopUpButton", "AXComboBox", "AXTextField", "AXTextArea", "AXTab", "AXDisclosureTriangle",
    "AXIncrementor", "AXSlider", "AXCell", "AXRow", "AXSearchField", "AXSwitch", "AXToggle",
];

pub fn actionable(role: &str) -> bool {
    ACTIONABLE.contains(&role)
}

/// Roles whose click is a plain press, safe to do through AXPress. Not
/// fields (they need the caret where the click is), cells, rows, sliders
/// or combo boxes (where the click lands matters).
const PRESSABLE: &[&str] = &[
    "AXButton", "AXLink", "AXMenuItem", "AXMenuBarItem", "AXMenuButton", "AXCheckBox", "AXRadioButton",
    "AXPopUpButton", "AXTab", "AXDisclosureTriangle", "AXSwitch", "AXToggle",
];

pub fn pressable(role: &str) -> bool {
    PRESSABLE.contains(&role)
}

/// Whether two frames are the same element's (a point or two apart).
pub fn same_frame(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    (a.0 - b.0).abs() <= 2.0 && (a.1 - b.1).abs() <= 2.0 && (a.2 - b.2).abs() <= 2.0 && (a.3 - b.3).abs() <= 2.0
}

/// Something a click can be meant for: a control, or a small piece of text
/// or image (a label, an icon). Not a page, window or section, whose name
/// (a page title) says nothing about where the click went.
fn clickable(e: &Element) -> bool {
    actionable(&e.role) || (matches!(e.role.as_str(), "AXStaticText" | "AXImage") && e.frame.2 * e.frame.3 <= 400.0 * 120.0)
}

/// Words that describe the kind of thing, not which one.
const FILLER: &[&str] = &[
    "a", "an", "the", "on", "click", "clicking", "press", "tap", "select", "open", "button", "link", "icon",
    "tab", "menu", "item", "field", "box", "text", "option", "checkbox", "to", "of", "in", "at", "for", "my",
    "it", "this", "that", "and", "then", "into", "inside", "top", "bottom", "left", "right", "new",
];

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

/// The words that name the target: "Click the Polish button" → ["polish"].
pub fn target_words(target: &str) -> Vec<String> {
    words(target).into_iter().filter(|w| !FILLER.contains(&w.as_str())).collect()
}

/// How well an element's label names the target. A control's label is
/// often a short name and then a description ("see more, visually reveals
/// content which is already detected by screen readers"): its name is the
/// part before the first comma or semicolon.
pub fn label_score(role: &str, label: &str, target: &[String]) -> u32 {
    let s = score(label, target);
    if s > 0 || !actionable(role) {
        return s;
    }
    match label.split([',', ';', '(']).next() {
        Some(name) if name.len() < label.len() => score(name, target),
        _ => 0,
    }
}

/// How well a label names the target: 0 = not at all, higher is better.
pub fn score(label: &str, target: &[String]) -> u32 {
    if target.is_empty() {
        return 0;
    }
    let lw = words(label);
    if lw.is_empty() {
        return 0;
    }
    let has = |t: &String| {
        lw.iter().any(|w| {
            w == t || (t.len() >= 4 && w.starts_with(t.as_str())) || (w.len() >= 4 && t.starts_with(w.as_str()))
        })
    };
    let found = target.iter().filter(|t| has(t)).count();
    if found < target.len() {
        // Most of a long name ("Send email now") is still a match.
        if target.len() >= 3 && found * 3 >= target.len() * 2 {
            return 1;
        }
        return 0;
    }
    // Every target word is there; a label that is just those words wins.
    // A sentence that mentions the word is text, not the control.
    let extra = lw.len().saturating_sub(target.len()) as u32;
    if extra > 4 {
        return 0;
    }
    EXACT - extra
}

/// The score of a label that is exactly the target's words.
const EXACT: u32 = 10;

/// What to do about a click aimed at `p` and meant for `target`, given the
/// element under `p` and labelled elements near it.
#[derive(Debug, Clone, PartialEq)]
pub enum Check {
    /// Nothing to go on (no target named, or no accessibility info here).
    Unknown,
    /// The element under the point is the target.
    Hit(Element),
    /// The point is off; the target is nearby: click its centre instead.
    Moved { to: Element, from: Option<Element> },
    /// Under the point is something else, and nothing near it is named
    /// like the target.
    Wrong { under: Element },
}

/// How far from the aimed point a same-named element may be to move the
/// click there (screen points). Further away is likely a different one.
pub const SNAP: f64 = 160.0;

/// For a click that closes, deletes or leaves something, how far a slip
/// may be fixed. Many such buttons share one name (every tab has a
/// "Close"), and moving onto the wrong one can't be undone.
pub const RISKY_SNAP: f64 = 24.0;

/// Links that only show on keyboard focus ("Skip to main content"): in the
/// accessibility tree, at a place on screen, but not visible there.
pub fn hidden_helper(label: &str) -> bool {
    let l = label.trim().to_lowercase();
    ["skip to ", "skip navigation", "jump to ", "keyboard shortcuts"].iter().any(|p| l.starts_with(p))
}

/// Target words that close, delete or leave something.
pub fn risky(tw: &[String]) -> bool {
    const RISKY: &[&str] =
        &["close", "delete", "remove", "discard", "trash", "quit", "unfollow", "unsubscribe", "leave", "logout", "signout"];
    tw.iter().any(|w| RISKY.contains(&w.as_str())) || (tw.iter().any(|w| w == "sign") && tw.iter().any(|w| w == "out"))
}

/// Target words that only say "the box you type into" ("Search", "search
/// bar"): any text field under the point is that.
fn names_a_field(tw: &[String]) -> bool {
    const FIELD: &[&str] = &["search", "searchbar", "searchbox", "query", "find", "url", "address", "bar", "input", "type", "here"];
    tw.iter().all(|w| FIELD.contains(&w.as_str()))
}

pub fn decide(p: (f64, f64), target: &str, under: Option<Element>, nearby: &[Element]) -> Check {
    let tw = target_words(target);
    if tw.is_empty() {
        return match under {
            Some(e) if !e.label.is_empty() => Check::Hit(e),
            _ => Check::Unknown,
        };
    }
    if let Some(e) = &under
        && clickable(e)
        && label_score(&e.role, &e.label, &tw) > 0
    {
        return Check::Hit(e.clone());
    }
    if let Some(e) = &under
        && takes_text(&e.role)
        && names_a_field(&tw)
    {
        return Check::Hit(e.clone());
    }
    let helpers_ok = hidden_helper(target);
    let snap = if risky(&tw) { RISKY_SNAP } else { SNAP };
    let dist = |e: &Element| {
        if e.contains(p) {
            return 0.0;
        }
        let c = e.center();
        (c.0 - p.0).hypot(c.1 - p.1)
    };
    let scored: Vec<_> = nearby
        .iter()
        .filter(|e| clickable(e) && e.frame.2 >= 4.0 && e.frame.3 >= 4.0)
        // Hidden copies sit off screen (negative or far-out positions).
        .filter(|e| e.frame.0 + e.frame.2 > 0.0 && e.frame.1 + e.frame.3 > 0.0 && e.frame.0 < 20000.0 && e.frame.1 < 20000.0)
        .filter(|e| helpers_ok || !hidden_helper(&e.label))
        .map(|e| (label_score(&e.role, &e.label, &tw), dist(e), e))
        .filter(|(s, _, _)| *s > 0)
        .collect();
    // Close to the aim: the model was a little off. Best name, then nearest.
    let near = scored
        .iter()
        .filter(|(_, d, _)| *d <= snap)
        .max_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));
    // Anywhere in the window: the model's pointing can be hundreds of
    // points off while the name it gives is right. Only to the one element
    // named exactly that: "Show more" far from an aim at "more" is another.
    let anywhere = || {
        if snap < SNAP {
            return None;
        }
        let mut exact = scored.iter().filter(|(s, _, _)| *s == EXACT);
        match (exact.next(), exact.next()) {
            (Some(e), None) => Some(e),
            _ => None,
        }
    };
    if let Some((_, _, e)) = near.or_else(anywhere) {
        return Check::Moved { to: (*e).clone(), from: under };
    }
    match under {
        // An unlabelled or plain-text spot says little: the model may be
        // aiming at an icon the accessibility tree doesn't name.
        Some(e) if actionable(&e.role) && !e.label.is_empty() => Check::Wrong { under: e },
        _ => Check::Unknown,
    }
}

/// Whether an element's centre is on the main display (`size` in points,
/// origin top-left). Only that display is captured and controlled, so an
/// element named like the target but on another display is not the one
/// the model saw.
/// Every control in `elements` whose label matches `target` best, one per
/// control (a link and the text inside it count once), and whether that
/// best match is exact. Several means same-named controls ("View job" on
/// each job card): which one is meant needs the task or the model's aim.
pub fn best_named(target: &str, elements: &[Element]) -> (bool, Vec<Element>) {
    let tw = target_words(target);
    if tw.is_empty() {
        return (false, Vec::new());
    }
    let helpers_ok = hidden_helper(target);
    let scored: Vec<(u32, &Element)> = elements
        .iter()
        .filter(|e| clickable(e) && e.frame.2 >= 4.0 && e.frame.3 >= 4.0)
        .filter(|e| e.frame.0 + e.frame.2 > 0.0 && e.frame.1 + e.frame.3 > 0.0 && e.frame.0 < 20000.0 && e.frame.1 < 20000.0)
        .filter(|e| helpers_ok || !hidden_helper(&e.label))
        .map(|e| (label_score(&e.role, &e.label, &tw), e))
        .filter(|(s, _)| *s > 0)
        .collect();
    let Some(best) = scored.iter().map(|(s, _)| *s).max() else { return (false, Vec::new()) };
    let mut top: Vec<&Element> = scored.into_iter().filter(|(s, _)| *s == best).map(|(_, e)| e).collect();
    // Largest first, so a link is kept and the text inside it dropped.
    top.sort_by(|a, b| (b.frame.2 * b.frame.3).total_cmp(&(a.frame.2 * a.frame.3)));
    let mut kept: Vec<Element> = Vec::new();
    for e in top {
        if !kept.iter().any(|k| k.contains(e.center())) {
            kept.push(e.clone());
        }
    }
    // "the Share button", "the Search field": among same-named controls,
    // the kind the user named, if any is that kind.
    if kept.len() > 1
        && let Some(roles) = role_hint(target)
    {
        let only: Vec<Element> = kept.iter().filter(|e| roles.contains(&e.role.as_str())).cloned().collect();
        if !only.is_empty() {
            kept = only;
        }
    }
    // Reading order: rows (within 8 pt) top to bottom, then left to right.
    kept.sort_by(|a, b| {
        let row = |e: &Element| (e.frame.1 / 8.0).round() as i64;
        row(a).cmp(&row(b)).then(a.frame.0.total_cmp(&b.frame.0))
    });
    (best == EXACT, kept)
}

/// The kinds of control a target's own words name ("button", "link",
/// "field", "tab"…), from freefall's ROLE_WORDS.
pub fn role_hint(target: &str) -> Option<&'static [&'static str]> {
    const TEXT: &[&str] = &["AXTextField", "AXTextArea", "AXSearchField", "AXComboBox"];
    const BUTTON: &[&str] = &["AXButton", "AXMenuButton", "AXPopUpButton"];
    target.split(|c: char| !c.is_alphanumeric()).find_map(|w| match w.to_lowercase().as_str() {
        "field" | "box" | "input" | "textbox" | "searchbox" | "bar" => Some(TEXT),
        "button" => Some(BUTTON),
        "link" => Some(&["AXLink"][..]),
        "checkbox" => Some(&["AXCheckBox"][..]),
        "tab" => Some(&["AXTab", "AXRadioButton"][..]),
        "menu" => Some(&["AXMenuItem", "AXMenuButton", "AXPopUpButton", "AXMenuBarItem"][..]),
        _ => None,
    })
}

/// Same-named controls minus those covered by something else (an open
/// dialog, sheet or menu over the page: "Send" in the dialog, not the one
/// behind it), when at least one is on top; else all of them. From
/// freefall's layers, which put what is on top first.
pub fn uncovered(named: Vec<Element>, on_top: impl Fn(&Element) -> bool) -> Vec<Element> {
    if named.len() < 2 {
        return named;
    }
    let top: Vec<Element> = named.iter().filter(|e| on_top(e)).cloned().collect();
    if top.is_empty() { named } else { top }
}

/// Whether `e`'s label has every word of `target` ("APPLY FOR THIS ROLE"
/// for "Apply"), not just some of them.
pub fn names_all(e: &Element, target: &str) -> bool {
    label_score(&e.role, &e.label, &target_words(target)) > 1
}

/// Whether `label` itself carries the ordinal word in `target` ("Last name
/// (optional)" for "Last name"): then that control is meant, not a position.
pub fn label_says_ordinal(label: &str, target: &str) -> bool {
    let Some(word) = target.split_whitespace().find(|w| ordinal(&format!("{w} zebra")).is_some()) else { return false };
    let word = word.to_lowercase();
    label.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| w == word)
}

/// "second View job", "the 3rd Reply", "last Like": the position asked
/// for (1-based, -1 for last) and the label without it. From freefall's
/// live/resolve.py.
pub fn ordinal(target: &str) -> Option<(i32, String)> {
    const ORDINALS: &[(&str, i32)] = &[
        ("first", 1), ("1st", 1), ("second", 2), ("2nd", 2), ("third", 3), ("3rd", 3), ("fourth", 4), ("4th", 4),
        ("fifth", 5), ("5th", 5), ("sixth", 6), ("6th", 6), ("seventh", 7), ("7th", 7), ("eighth", 8), ("8th", 8),
        ("ninth", 9), ("9th", 9), ("tenth", 10), ("10th", 10), ("last", -1),
    ];
    let words: Vec<&str> = target.split_whitespace().collect();
    let (i, n) = words.iter().enumerate().find_map(|(i, w)| {
        let w = w.to_lowercase();
        ORDINALS.iter().find(|(o, _)| *o == w).map(|(_, n)| (i, *n))
    })?;
    let rest: Vec<&str> = words
        .iter()
        .enumerate()
        .filter(|(j, w)| *j != i && !(*j + 1 == i && w.eq_ignore_ascii_case("the")) && !w.eq_ignore_ascii_case("one"))
        .map(|(_, w)| *w)
        .collect();
    let label = rest.join(" ");
    (!target_words(&label).is_empty()).then_some((n, label))
}

pub fn on_display(e: &Element, size: (f64, f64)) -> bool {
    let (x, y) = e.center();
    (0.0..size.0).contains(&x) && (0.0..size.1).contains(&y)
}

/// Where typed text went, judged from the focused element afterwards.
#[derive(Debug, Clone, PartialEq)]
pub enum Typed {
    /// No way to tell (no accessibility info, or a password field).
    Unknown,
    /// The focused field now holds the text.
    Landed(Element),
    /// A field has focus but doesn't hold the text.
    Missing(Element),
    /// Nothing that takes text had focus: the keys went to the page or app.
    NoField(Option<Element>),
}

/// Roles that take typed text.
fn takes_text(role: &str) -> bool {
    matches!(role, "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSearchField")
}

/// `focused`: the focused element after typing, its text value, and
/// whether it is a password field.
pub fn typed(focused: Option<(Element, Option<String>, bool)>, text: &str) -> Typed {
    let Some((e, value, secure)) = focused else { return Typed::Unknown };
    if !takes_text(&e.role) {
        return Typed::NoField(Some(e));
    }
    if secure {
        return Typed::Unknown;
    }
    let Some(value) = value else { return Typed::Unknown };
    // Compare words, not bytes: fields reflow spaces and line breaks, and
    // some (autocomplete, formatting) change the end. The last few words
    // typed must be there.
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let (v, t) = (norm(&value), norm(text));
    if t.is_empty() {
        return Typed::Landed(e);
    }
    let tail: Vec<&str> = t.split(' ').collect();
    let tail = tail[tail.len().saturating_sub(4)..].join(" ");
    if v.contains(&t) || v.contains(&tail) {
        Typed::Landed(e)
    } else {
        Typed::Missing(e)
    }
}

#[cfg(target_os = "macos")]
pub use mac::{
    board_labels, controls_near, element_at, focused, labelled_near, named_on_screen, on_top, press, screen_key, trusted,
    web_area,
};


/// Two named things on screen to check the model's aim against: short,
/// unique labels, on the display, not the target itself; the nearest to
/// the aim first, the second at least 150 pt from the first so they pin
/// both axes.
pub fn pick_landmarks(found: &[Element], aim: (f64, f64), target: &str, display: (f64, f64)) -> Vec<Element> {
    let tw = target_words(target);
    let ok = |e: &&Element| {
        let words = words(&e.label);
        !words.is_empty()
            && words.len() <= 4
            && e.label.chars().count() <= 32
            && e.frame.2 >= 8.0
            && e.frame.3 >= 8.0
            && on_display(e, display)
            && !hidden_helper(&e.label)
            && (tw.is_empty() || score(&e.label, &tw) == 0)
            && found.iter().filter(|o| o.label.eq_ignore_ascii_case(&e.label)).count() == 1
    };
    let mut c: Vec<&Element> = found.iter().filter(ok).collect();
    let d = |e: &Element, p: (f64, f64)| {
        let m = e.center();
        (m.0 - p.0).hypot(m.1 - p.1)
    };
    c.sort_by(|a, b| d(a, aim).total_cmp(&d(b, aim)));
    let Some(first) = c.first().copied() else { return Vec::new() };
    let second = c.iter().skip(1).find(|e| d(e, first.center()) >= 150.0).copied();
    std::iter::once(first).chain(second).cloned().collect()
}

/// The chess square a click target names ("c7", "Pawn at e7", "g8
/// knight"): (file, rank), counted from 0.
pub fn square_in(target: &str) -> Option<(usize, usize)> {
    target.split(|c: char| !c.is_alphanumeric()).find_map(|w| {
        let mut c = w.chars();
        let file = "abcdefgh".find(c.next()?.to_ascii_lowercase())?;
        let rank = c.next()?.to_digit(10)? as usize;
        (c.next().is_none() && (1..=8).contains(&rank)).then_some((file, rank - 1))
    })
}

/// Where a square is on a board whose edge labels (files a-h, ranks 1-8)
/// are among `labels`: the file label's x and the rank label's y. Works
/// whichever side the board is seen from. None unless all 16 labels are
/// there, each edge in a line, evenly spaced, and spaced alike both ways.
pub fn board_point(labels: &[Element], (file, rank): (usize, usize)) -> Option<(f64, f64)> {
    let files = board_edge(labels, "abcdefgh", true)?;
    let ranks = board_edge(labels, "12345678", false)?;
    let (a, b) = (((files[7] - files[0]) / 7.0).abs(), ((ranks[7] - ranks[0]) / 7.0).abs());
    if (a - b).abs() > 0.2 * a.max(b) {
        return None;
    }
    Some((*files.get(file)?, *ranks.get(rank)?))
}

/// One edge's label centres in symbol order: positions along the edge (x
/// for files, y for ranks), all on one line, evenly spaced.
fn board_edge(labels: &[Element], symbols: &str, files: bool) -> Option<[f64; 8]> {
    let syms: Vec<char> = symbols.chars().collect();
    let of = |ch: char| {
        labels.iter().filter(move |e| {
            let mut l = e.label.trim().chars();
            l.next().is_some_and(|c| c.to_ascii_lowercase() == ch) && l.next().is_none()
        })
    };
    // (along the edge, across it)
    let pos = |e: &Element| {
        let (x, y) = e.center();
        if files { (x, y) } else { (y, x) }
    };
    'first: for start in of(syms[0]) {
        let line = pos(start).1;
        let mut out = [0.0; 8];
        for (i, &ch) in syms.iter().enumerate() {
            let best = of(ch)
                .map(pos)
                .filter(|p| (p.1 - line).abs() <= 12.0)
                .min_by(|p, q| (p.1 - line).abs().total_cmp(&(q.1 - line).abs()));
            match best {
                Some(p) => out[i] = p.0,
                None => continue 'first,
            }
        }
        let step = (out[7] - out[0]) / 7.0;
        if step.abs() >= 12.0 && out.windows(2).all(|w| (w[1] - w[0] - step).abs() <= 0.2 * step.abs()) {
            return Some(out);
        }
    }
    None
}

#[cfg(not(target_os = "macos"))]
pub fn element_at(_: f64, _: f64) -> Option<Element> {
    None
}
#[cfg(not(target_os = "macos"))]
pub fn controls_near(_: (f64, f64), _: f64) -> Vec<Element> {
    Vec::new()
}

#[cfg(not(target_os = "macos"))]
pub fn labelled_near(_: (f64, f64), _: f64, _: &str) -> Vec<Element> {
    Vec::new()
}
#[cfg(not(target_os = "macos"))]
pub fn focused() -> Option<(Element, Option<String>, bool)> {
    None
}
#[cfg(not(target_os = "macos"))]
pub fn trusted() -> bool {
    false
}
#[cfg(not(target_os = "macos"))]
pub fn press(e: &Element) -> Result<(), &'static str> {
    if !pressable(&e.role) {
        return Err("not a button or link");
    }
    Err("not supported on this platform")
}
#[cfg(not(target_os = "macos"))]
pub fn on_top(_: &Element) -> bool {
    true
}
#[cfg(not(target_os = "macos"))]
pub fn named_on_screen(_: Option<(f64, f64)>) -> Vec<Element> {
    Vec::new()
}
#[cfg(not(target_os = "macos"))]
pub fn board_labels() -> Vec<Element> {
    Vec::new()
}
#[cfg(not(target_os = "macos"))]
pub fn screen_key(_: Option<(f64, f64)>) -> Option<String> {
    None
}
#[cfg(not(target_os = "macos"))]
pub fn web_area() -> Option<(f64, f64, f64, f64)> {
    None
}

#[cfg(target_os = "macos")]
mod mac {
    use super::{Element, actionable, label_score, target_words};
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::time::{Duration, Instant};

    type CFTypeRef = *const c_void;

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct CGSize {
        w: f64,
        h: f64,
    }

    const UTF8: u32 = 0x0800_0100;
    const AX_POINT: u32 = 1;
    const AX_SIZE: u32 = 2;

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXUIElementCreateSystemWide() -> CFTypeRef;
        fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
        fn AXUIElementCopyElementAtPosition(e: CFTypeRef, x: f32, y: f32, out: *mut CFTypeRef) -> i32;
        fn AXUIElementCopyAttributeValue(e: CFTypeRef, attr: CFTypeRef, out: *mut CFTypeRef) -> i32;
        fn AXUIElementSetAttributeValue(e: CFTypeRef, attr: CFTypeRef, v: CFTypeRef) -> i32;
        fn AXUIElementGetPid(e: CFTypeRef, pid: *mut i32) -> i32;
        fn AXUIElementSetMessagingTimeout(e: CFTypeRef, secs: f32) -> i32;
        fn AXUIElementPerformAction(e: CFTypeRef, action: CFTypeRef) -> i32;
        fn AXUIElementCopyActionNames(e: CFTypeRef, out: *mut CFTypeRef) -> i32;
        fn AXValueGetValue(v: CFTypeRef, kind: u32, out: *mut c_void) -> bool;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFBooleanTrue: CFTypeRef;
        fn CFRelease(r: CFTypeRef);
        fn CFRetain(r: CFTypeRef) -> CFTypeRef;
        fn CFGetTypeID(r: CFTypeRef) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFArrayGetTypeID() -> usize;
        fn CFStringCreateWithCString(alloc: CFTypeRef, s: *const c_char, enc: u32) -> CFTypeRef;
        fn CFStringGetCString(s: CFTypeRef, buf: *mut c_char, len: isize, enc: u32) -> bool;
        fn CFArrayGetCount(a: CFTypeRef) -> isize;
        fn CFArrayGetValueAtIndex(a: CFTypeRef, i: isize) -> CFTypeRef;
    }

    /// An owned Core Foundation reference, released on drop.
    struct Owned(CFTypeRef);
    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) }
            }
        }
    }

    fn retained(r: CFTypeRef) -> Owned {
        Owned(unsafe { CFRetain(r) })
    }

    fn cfstr(s: &str) -> Owned {
        let c = CString::new(s).unwrap_or_default();
        Owned(unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) })
    }

    fn string_of(r: CFTypeRef) -> Option<String> {
        if r.is_null() || unsafe { CFGetTypeID(r) != CFStringGetTypeID() } {
            return None;
        }
        let mut buf = vec![0 as c_char; 2048];
        if !unsafe { CFStringGetCString(r, buf.as_mut_ptr(), buf.len() as isize, UTF8) } {
            return None;
        }
        Some(unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned())
    }

    fn attr(e: CFTypeRef, name: &str) -> Option<Owned> {
        let key = cfstr(name);
        let mut out: CFTypeRef = std::ptr::null();
        let err = unsafe { AXUIElementCopyAttributeValue(e, key.0, &mut out) };
        (err == 0 && !out.is_null()).then_some(Owned(out))
    }

    fn attr_string(e: CFTypeRef, name: &str) -> Option<String> {
        attr(e, name)
            .and_then(|v| string_of(v.0))
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|s| !s.is_empty())
    }

    fn children(e: CFTypeRef) -> Vec<Owned> {
        let Some(kids) = attr(e, "AXChildren") else { return Vec::new() };
        if unsafe { CFGetTypeID(kids.0) != CFArrayGetTypeID() } {
            return Vec::new();
        }
        let n = unsafe { CFArrayGetCount(kids.0) }.min(500);
        (0..n)
            .map(|i| unsafe { CFArrayGetValueAtIndex(kids.0, i) })
            .filter(|k| !k.is_null())
            .map(retained)
            .collect()
    }

    fn frame(e: CFTypeRef) -> Option<(f64, f64, f64, f64)> {
        let pos = attr(e, "AXPosition")?;
        let size = attr(e, "AXSize")?;
        let mut p = CGPoint::default();
        let mut s = CGSize::default();
        let ok = unsafe {
            AXValueGetValue(pos.0, AX_POINT, &mut p as *mut CGPoint as *mut c_void)
                && AXValueGetValue(size.0, AX_SIZE, &mut s as *mut CGSize as *mut c_void)
        };
        ok.then_some((p.x, p.y, s.w, s.h))
    }

    fn label(e: CFTypeRef, role: &str) -> String {
        // A field's value is what was typed, not its name.
        let value = if matches!(role, "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSearchField") {
            "AXPlaceholderValue"
        } else {
            "AXValue"
        };
        for n in ["AXTitle", "AXDescription", value, "AXHelp"] {
            if let Some(s) = attr_string(e, n) {
                return crate::tools::ellipsize(&s, 80);
            }
        }
        // A web button often names itself only through its text inside.
        if actionable(role) {
            for k in children(e).iter().take(4) {
                for a in ["AXValue", "AXTitle", "AXDescription"] {
                    if let Some(s) = attr_string(k.0, a) {
                        return crate::tools::ellipsize(&s, 80);
                    }
                }
            }
        }
        String::new()
    }

    fn element(e: CFTypeRef) -> Option<Element> {
        let role = attr_string(e, "AXRole").unwrap_or_default();
        let frame = frame(e)?;
        Some(Element { label: label(e, &role), role, frame })
    }

    /// Chromium browsers (Chrome, Brave, Arc, Comet, Edge) build the tree
    /// of a web page only when an assistive app asks for it. Returns
    /// whether this is the first time we asked this app.
    fn wake(pid: i32) -> bool {
        use std::collections::HashSet;
        use std::sync::Mutex;
        static WOKEN: Mutex<Option<HashSet<i32>>> = Mutex::new(None);
        let mut w = WOKEN.lock().unwrap_or_else(|e| e.into_inner());
        if !w.get_or_insert_with(HashSet::new).insert(pid) {
            return false;
        }
        let app = Owned(unsafe { AXUIElementCreateApplication(pid) });
        let key = cfstr("AXManualAccessibility");
        unsafe { AXUIElementSetAttributeValue(app.0, key.0, kCFBooleanTrue) };
        true
    }

    pub fn trusted() -> bool {
        unsafe { AXIsProcessTrusted() }
    }

    /// The element with keyboard focus: itself, its text, and whether it
    /// is a password field.
    pub fn focused() -> Option<(Element, Option<String>, bool)> {
        let sys = Owned(unsafe { AXUIElementCreateSystemWide() });
        unsafe { AXUIElementSetMessagingTimeout(sys.0, 0.25) };
        let app = attr(sys.0, "AXFocusedApplication")?;
        let mut pid = 0;
        if unsafe { AXUIElementGetPid(app.0, &mut pid) } == 0 && pid > 0 && wake(pid) {
            std::thread::sleep(Duration::from_millis(150));
        }
        let f = attr(app.0, "AXFocusedUIElement")?;
        let e = element(f.0).or_else(|| {
            let role = attr_string(f.0, "AXRole").unwrap_or_default();
            Some(Element { label: label(f.0, &role), role, frame: (0.0, 0.0, 0.0, 0.0) })
        })?;
        let secure = attr_string(f.0, "AXSubrole").as_deref() == Some("AXSecureTextField");
        // The raw value, whitespace kept for the caller to normalise.
        let value = attr(f.0, "AXValue").and_then(|v| string_of(v.0));
        Some((e, value, secure))
    }

    fn raw_at(x: f64, y: f64) -> Option<Owned> {
        let sys = Owned(unsafe { AXUIElementCreateSystemWide() });
        unsafe { AXUIElementSetMessagingTimeout(sys.0, 0.25) };
        let mut out: CFTypeRef = std::ptr::null();
        let err = unsafe { AXUIElementCopyElementAtPosition(sys.0, x as f32, y as f32, &mut out) };
        (err == 0 && !out.is_null()).then_some(Owned(out))
    }

    /// The deepest element at the point, waking a browser's page tree the
    /// first time.
    fn hit(x: f64, y: f64) -> Option<Owned> {
        let h = raw_at(x, y)?;
        let mut pid = 0;
        if unsafe { AXUIElementGetPid(h.0, &mut pid) } == 0 && pid > 0 && wake(pid) {
            // The page's tree is built on request: look again.
            std::thread::sleep(Duration::from_millis(150));
            return raw_at(x, y).or(Some(h));
        }
        Some(h)
    }

    fn actions(e: CFTypeRef) -> Vec<String> {
        let mut out: CFTypeRef = std::ptr::null();
        if unsafe { AXUIElementCopyActionNames(e, &mut out) } != 0 || out.is_null() {
            return Vec::new();
        }
        let list = Owned(out);
        if unsafe { CFGetTypeID(list.0) != CFArrayGetTypeID() } {
            return Vec::new();
        }
        let n = unsafe { CFArrayGetCount(list.0) }.min(32);
        (0..n).filter_map(|i| string_of(unsafe { CFArrayGetValueAtIndex(list.0, i) })).collect()
    }

    /// Press `target` (an element a click check confirmed) through
    /// Accessibility, without moving the pointer. Looks it up again at its
    /// centre and presses only the element with the same role and frame.
    pub fn press(target: &Element) -> Result<(), &'static str> {
        if !super::pressable(&target.role) {
            return Err("not a button or link");
        }
        let (cx, cy) = target.center();
        let h = hit(cx, cy).ok_or("nothing there")?;
        let mut cur = retained(h.0);
        for _ in 0..5 {
            let role = attr_string(cur.0, "AXRole").unwrap_or_default();
            if role == target.role {
                if !frame(cur.0).is_some_and(|f| super::same_frame(f, target.frame)) {
                    return Err("a different element is there now");
                }
                if !actions(cur.0).iter().any(|a| a == "AXPress") {
                    return Err("it has no press action");
                }
                let name = cfstr("AXPress");
                return match unsafe { AXUIElementPerformAction(cur.0, name.0) } {
                    0 => Ok(()),
                    _ => Err("the press was refused"),
                };
            }
            match attr(cur.0, "AXParent") {
                Some(p) => cur = p,
                None => break,
            }
        }
        Err("the element wasn't found again")
    }

    /// Whether `target` is what a click at its centre would reach, not
    /// covered by an open dialog, menu or popover. True when nothing can be
    /// read there (no reason to drop it).
    pub fn on_top(target: &Element) -> bool {
        let (cx, cy) = target.center();
        let Some(h) = hit(cx, cy) else { return true };
        let mut cur = retained(h.0);
        for _ in 0..6 {
            if attr_string(cur.0, "AXRole").as_deref() == Some(target.role.as_str())
                && frame(cur.0).is_some_and(|f| super::same_frame(f, target.frame))
            {
                return true;
            }
            match attr(cur.0, "AXParent") {
                Some(p) => cur = p,
                None => break,
            }
        }
        false
    }

    /// The clickable thing at (x, y) in screen points: the button, link or
    /// field containing the deepest element there, or that element.
    pub fn element_at(x: f64, y: f64) -> Option<Element> {
        let h = hit(x, y)?;
        let deepest = element(h.0);
        let mut cur = retained(h.0);
        for _ in 0..5 {
            let role = attr_string(cur.0, "AXRole").unwrap_or_default();
            if actionable(&role) {
                return element(cur.0);
            }
            match attr(cur.0, "AXParent") {
                Some(p) => cur = p,
                None => break,
            }
        }
        deepest
    }

    /// Elements within `radius` of `p` whose label names `target`, in the
    /// window under `p`. Bounded in time and size: a huge page is cut short
    /// rather than holding up the click.
    /// Every named control within `radius` of `p` in the window there.
    pub fn controls_near(p: (f64, f64), radius: f64) -> Vec<Element> {
        let win = hit(p.0, p.1).and_then(|h| attr(h.0, "AXWindow").or_else(|| attr(h.0, "AXTopLevelUIElement")));
        win.as_ref().map(|w| search(w, p, radius, &[], 300)).unwrap_or_default()
    }

    pub fn labelled_near(p: (f64, f64), radius: f64, target: &str) -> Vec<Element> {
        let tw = target_words(target);
        if tw.is_empty() {
            return Vec::new();
        }
        let win = hit(p.0, p.1).and_then(|h| attr(h.0, "AXWindow").or_else(|| attr(h.0, "AXTopLevelUIElement")));
        let mut out = win.as_ref().map(|w| search(w, p, radius, &tw, 400)).unwrap_or_default();
        // Nothing by that name around the aim: look through the whole front
        // window (where the model's point may not even be).
        if out.is_empty()
            && let Some(front) = front_window()
        {
            out = search(&front, p, f64::INFINITY, &tw, 700);
        }
        out
    }

    /// Labelled texts and controls in the front window (for aim checks).
    pub fn named_on_screen(at: Option<(f64, f64)>) -> Vec<Element> {
        scan(window_at(at), 300, |_| true)
    }

    /// One-character texts (a-h, 1-8): a board's edge labels, if any.
    pub fn board_labels() -> Vec<Element> {
        scan(front_window(), 120, |l| {
            let mut c = l.chars();
            c.next().is_some_and(|c| "abcdefgh12345678".contains(c.to_ascii_lowercase())) && c.next().is_none()
        })
    }

    /// Labelled controls and texts in the front window whose label passes
    /// `keep`, at most `cap` of them, within 400 ms.
    fn scan(win: Option<Owned>, cap: usize, keep: impl Fn(&str) -> bool) -> Vec<Element> {
        let Some(win) = win else { return Vec::new() };
        let deadline = Instant::now() + Duration::from_millis(400);
        let mut out = Vec::new();
        let mut stack = vec![retained(win.0)];
        let mut seen = 0;
        while let Some(e) = stack.pop() {
            seen += 1;
            if seen > 6000 || Instant::now() > deadline || out.len() > cap {
                break;
            }
            let role = attr_string(e.0, "AXRole").unwrap_or_default();
            if (actionable(&role) || role == "AXStaticText")
                && let Some(frame) = frame(e.0)
            {
                let l = label(e.0, &role);
                let l = l.trim();
                if !l.is_empty() && keep(l) {
                    out.push(Element { role, label: l.to_string(), frame });
                }
            }
            stack.extend(children(e.0));
        }
        out
    }

    /// Which screen this is: the front app and its window's title. The
    /// model's aim, once checked, holds until this changes.
    /// The window under `at` (screen points), or the front app's.
    fn window_at(at: Option<(f64, f64)>) -> Option<Owned> {
        if let Some(p) = at
            && let Some(w) = hit(p.0, p.1).and_then(|h| attr(h.0, "AXWindow").or_else(|| attr(h.0, "AXTopLevelUIElement")))
        {
            return Some(w);
        }
        front_window()
    }

    /// "App | window title" of the window under `at` (a click's point), else
    /// the front app's: what was in front (VS Code) is not always what is
    /// being clicked (Chrome beside it).
    pub fn screen_key(at: Option<(f64, f64)>) -> Option<String> {
        if let Some(w) = at.and_then(|p| window_at(Some(p))) {
            let app = attr(w.0, "AXParent");
            let name = app.and_then(|a| attr_string(a.0, "AXTitle")).unwrap_or_default();
            let title = attr_string(w.0, "AXTitle").unwrap_or_default();
            return Some(format!("{name} | {title}"));
        }
        let sys = Owned(unsafe { AXUIElementCreateSystemWide() });
        let app = attr(sys.0, "AXFocusedApplication")?;
        let name = attr_string(app.0, "AXTitle").unwrap_or_default();
        let win = attr(app.0, "AXFocusedWindow").or_else(|| attr(app.0, "AXMainWindow"));
        let title = win.and_then(|w| attr_string(w.0, "AXTitle")).unwrap_or_default();
        Some(format!("{name} | {title}"))
    }

    /// The frame of the web page in the front window (its AXWebArea), in
    /// screen points: where a browser's viewport is.
    pub fn web_area() -> Option<(f64, f64, f64, f64)> {
        let win = front_window()?;
        let deadline = Instant::now() + Duration::from_millis(250);
        // Breadth first: the page sits a few levels down, under the toolbar.
        let mut queue = std::collections::VecDeque::from([retained(win.0)]);
        let mut seen = 0;
        while let Some(e) = queue.pop_front() {
            seen += 1;
            if seen > 1500 || Instant::now() > deadline {
                return None;
            }
            if attr_string(e.0, "AXRole").as_deref() == Some("AXWebArea") {
                return frame(e.0).filter(|f| f.2 > 50.0 && f.3 > 50.0);
            }
            queue.extend(children(e.0));
        }
        None
    }

    fn front_window() -> Option<Owned> {
        let sys = Owned(unsafe { AXUIElementCreateSystemWide() });
        let app = attr(sys.0, "AXFocusedApplication")?;
        let mut pid = 0;
        if unsafe { AXUIElementGetPid(app.0, &mut pid) } == 0 && pid > 0 && wake(pid) {
            std::thread::sleep(Duration::from_millis(150));
        }
        attr(app.0, "AXFocusedWindow").or_else(|| attr(app.0, "AXMainWindow"))
    }

    fn search(win: &Owned, p: (f64, f64), radius: f64, tw: &[String], ms: u64) -> Vec<Element> {
        let target = tw.join(" ");
        let deadline = Instant::now() + Duration::from_millis(ms);
        let mut out = Vec::new();
        let mut stack = vec![retained(win.0)];
        let mut seen = 0;
        while let Some(e) = stack.pop() {
            seen += 1;
            if seen > 8000 || Instant::now() > deadline {
                log::info!("ax: search for {target:?} cut short after {seen} elements");
                break;
            }
            let fr = frame(e.0);
            // A branch whose box is far from the point holds nothing near it.
            if let Some((x, y, w, h)) = fr
                && w > 1.0
                && h > 1.0
            {
                let dx = (x - p.0).max(p.0 - (x + w)).max(0.0);
                let dy = (y - p.1).max(p.1 - (y + h)).max(0.0);
                if dx.hypot(dy) > radius {
                    continue;
                }
            }
            let role = attr_string(e.0, "AXRole").unwrap_or_default();
            if (actionable(&role) || role == "AXStaticText" || role == "AXImage")
                && let Some(frame) = fr
            {
                let l = label(e.0, &role);
                // No target words: every named control (for the decider).
                let keep = if tw.is_empty() { actionable(&role) && !l.is_empty() } else { label_score(&role, &l, tw) > 0 };
                if keep {
                    out.push(Element { role, label: l, frame });
                }
            }
            stack.extend(children(e.0));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn same_named_controls_are_all_found_once_each() {
        let el = |role: &str, label: &str, frame| Element { role: role.into(), label: label.into(), frame };
        let cards = [
            el("AXLink", "View job", (860.0, 270.0, 70.0, 24.0)),
            el("AXStaticText", "View job", (866.0, 274.0, 58.0, 17.0)),
            el("AXLink", "View job", (860.0, 520.0, 70.0, 24.0)),
            el("AXButton", "Messaging, 0 new notifications", (878.0, 119.0, 80.0, 52.0)),
            el("AXLink", "View jobs in Phoenix", (40.0, 700.0, 160.0, 20.0)),
        ];
        let (exact, named) = best_named("View job", &cards);
        assert!(exact);
        assert_eq!(named.len(), 2, "{named:?}");
        assert_eq!(named[0].frame.1, 270.0);
        assert_eq!(named[1].frame.1, 520.0);
        let (exact, named) = best_named("Messaging", &cards);
        assert!(named.len() == 1 && named[0].role == "AXButton", "{exact} {named:?}");
        assert!(best_named("Quantum", &cards).1.is_empty());
    }

    #[test]
    fn ordinals_pick_by_reading_order() {
        assert_eq!(ordinal("second View job"), Some((2, "View job".into())));
        assert_eq!(ordinal("the 3rd Reply"), Some((3, "Reply".into())));
        assert_eq!(ordinal("last Like"), Some((-1, "Like".into())));
        assert_eq!(ordinal("Reply on the first one"), Some((1, "Reply on".into())));
        assert_eq!(ordinal("View job"), None);
        assert!(label_says_ordinal("Last name (optional)", "Last name"));
        assert!(label_says_ordinal("First name", "first name"));
        assert!(!label_says_ordinal("View job", "second View job"));
        assert!(!label_says_ordinal("Reply", "Reply"));
        assert_eq!(ordinal("first"), None);
        let el = |x: f64, y: f64| Element { role: "AXButton".into(), label: "Reply".into(), frame: (x, y, 50.0, 20.0) };
        // Same row a few points apart reads left to right.
        let (_, named) = best_named("Reply", &[el(300.0, 403.0), el(100.0, 400.0), el(100.0, 200.0)]);
        let xs: Vec<(f64, f64)> = named.iter().map(|e| (e.frame.0, e.frame.1)).collect();
        assert_eq!(xs, [(100.0, 200.0), (100.0, 400.0), (300.0, 403.0)]);
    }

    #[test]
    fn role_words_tell_same_named_controls_apart() {
        let el = |role: &str, y: f64| Element { role: role.into(), label: "Share".into(), frame: (100.0, y, 60.0, 20.0) };
        let page = [el("AXLink", 100.0), el("AXButton", 300.0)];
        let (_, named) = best_named("the Share button", &page);
        assert_eq!(named.len(), 1);
        assert_eq!(named[0].role, "AXButton");
        let (_, named) = best_named("Share link", &page);
        assert_eq!(named[0].role, "AXLink");
        // No control of the named kind: keep them all.
        assert_eq!(best_named("Share tab", &page).1.len(), 2);
        assert_eq!(best_named("Share", &page).1.len(), 2);
        assert_eq!(role_hint("Inbox"), None);
    }

    #[test]
    fn controls_under_a_dialog_give_way() {
        let apply = Element { role: "AXButton".into(), label: "APPLY FOR THIS ROLE".into(), frame: (0.0, 0.0, 9.0, 9.0) };
        assert!(names_all(&apply, "Apply"));
        assert!(!names_all(&apply, "Apply now please"));
        let el = |y: f64| Element { role: "AXButton".into(), label: "Send".into(), frame: (100.0, y, 60.0, 20.0) };
        let (behind, dialog) = (el(100.0), el(300.0));
        let kept = uncovered(vec![behind.clone(), dialog.clone()], |e| e.frame.1 == 300.0);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0], dialog);
        // Nothing can be told: keep them all.
        assert_eq!(uncovered(vec![behind.clone(), dialog.clone()], |_| false).len(), 2);
        assert_eq!(uncovered(vec![behind.clone()], |_| false), [behind]);
    }

    use super::*;


    #[test]
    fn only_plain_presses_go_through_accessibility() {
        for r in ["AXButton", "AXLink", "AXCheckBox", "AXTab", "AXMenuItem"] {
            assert!(pressable(r), "{r}");
        }
        // Where the click lands matters for these: keep the pointer.
        for r in ["AXTextField", "AXTextArea", "AXSearchField", "AXCell", "AXRow", "AXSlider", "AXComboBox", "AXFound", ""] {
            assert!(!pressable(r), "{r}");
        }
        assert!(same_frame((10.0, 10.0, 80.0, 24.0), (11.0, 9.0, 80.0, 25.0)));
        assert!(!same_frame((10.0, 10.0, 80.0, 24.0), (10.0, 40.0, 80.0, 24.0)));
    }

    fn el(role: &str, label: &str, x: f64, y: f64, w: f64, h: f64) -> Element {
        Element { role: role.into(), label: label.into(), frame: (x, y, w, h) }
    }

    #[test]
    fn target_names() {
        assert_eq!(target_words("Click the Polish button"), vec!["polish"]);
        assert_eq!(target_words("Compose"), vec!["compose"]);
        assert!(score("Polish", &target_words("Polish button")) > score("Polish and refine draft", &target_words("Polish")));
        assert!(score("Polish", &target_words("Click on Polish button")) > 0);
        assert_eq!(score("Describe your changes", &target_words("Polish button")), 0);
        // Found on the real screen: a sentence that mentions it.
        assert_eq!(score("If so, the new build will open Compose and click Polish without looping.", &target_words("Polish")), 0);
        assert!(score("Send (⌘Enter)", &target_words("Send button")) > 0);
    }

    /// The miss from the log: aimed at Polish, landed in the "Describe
    /// your changes" box beside it, reported "ok", and the model moved on.
    #[test]
    fn a_near_miss_moves_onto_the_named_button() {
        let polish = el("AXButton", "Polish", 455.0, 873.0, 60.0, 26.0);
        let field = el("AXTextField", "Describe your changes", 200.0, 873.0, 250.0, 26.0);
        let c = decide((448.0, 885.0), "Click on Polish button", Some(field.clone()), std::slice::from_ref(&polish));
        assert_eq!(c, Check::Moved { to: polish.clone(), from: Some(field) });
        let c = decide((480.0, 885.0), "Polish", Some(polish.clone()), std::slice::from_ref(&polish));
        assert_eq!(c, Check::Hit(polish));
    }

    /// From the 19:21 call: aimed at LinkedIn's search box ("I'm looking
    /// for…") for "Search", and the click was moved onto the hidden
    /// "Skip to search" link beside it.
    #[test]
    fn a_search_box_under_the_point_is_the_search() {
        let field = el("AXTextField", "I'm looking for…", 213.0, 128.0, 280.0, 34.0);
        let skip = el("AXButton", "Skip to search", 164.0, 127.0, 140.0, 32.0);
        let c = decide((373.0, 143.0), "Search", Some(field.clone()), &[skip.clone(), field.clone()]);
        assert_eq!(c, Check::Hit(field.clone()));
        assert_eq!(decide((373.0, 143.0), "search box", Some(field.clone()), std::slice::from_ref(&skip)), Check::Hit(field));
        // A skip link only shows on keyboard focus: never a place to move to.
        let blank = el("AXGroup", "", 0.0, 100.0, 1400.0, 80.0);
        assert_eq!(decide((373.0, 143.0), "Search", Some(blank), std::slice::from_ref(&skip)), Check::Unknown);
        // Unless that is what was asked for.
        assert!(matches!(decide((373.0, 143.0), "Skip to search", None, std::slice::from_ref(&skip)), Check::Moved { .. }));
    }

    /// From the 19:21 call: "Close" aimed 60 pt right of a Chrome tab's
    /// close button was moved onto it, twice, closing tabs. A small slip
    /// is still fixed; a big one isn't, for a click that closes or deletes.
    #[test]
    fn a_close_far_from_the_aim_is_not_taken() {
        let strip = el("AXGroup", "", 86.0, 32.0, 1384.0, 41.0);
        let close = el("AXButton", "Close", 1354.0, 39.0, 26.0, 26.0);
        assert_eq!(decide((1427.0, 72.0), "Close", Some(strip.clone()), std::slice::from_ref(&close)), Check::Unknown);
        assert_eq!(decide((1427.0, 72.0), "Delete", Some(strip.clone()), &[el("AXButton", "Delete", 1354.0, 39.0, 26.0, 26.0)]), Check::Unknown);
        let c = decide((1384.0, 56.0), "Close", Some(strip.clone()), std::slice::from_ref(&close));
        assert_eq!(c, Check::Moved { to: close, from: Some(strip) });
    }

    /// From the 19:22 aim check: hidden skip links were the landmarks, the
    /// model couldn't see them, and the next click went 250 pt off.
    #[test]
    fn hidden_links_are_not_landmarks() {
        let found = [
            el("AXLink", "Skip to main content", 211.0, 134.0, 140.0, 32.0),
            el("AXButton", "Keyboard shortcuts", 348.0, 134.0, 140.0, 32.0),
            el("AXLink", "Home", 600.0, 130.0, 40.0, 40.0),
            el("AXLink", "Jobs", 900.0, 130.0, 40.0, 40.0),
        ];
        let marks = pick_landmarks(&found, (447.0, 443.0), "Like", (1470.0, 956.0));
        let names: Vec<_> = marks.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(names, ["Home", "Jobs"]);
    }

    #[test]
    fn a_different_button_is_wrong() {
        let discard = el("AXButton", "Discard draft", 900.0, 880.0, 30.0, 30.0);
        let c = decide((910.0, 890.0), "Send", Some(discard.clone()), &[]);
        assert_eq!(c, Check::Wrong { under: discard });
    }

    #[test]
    fn no_information_is_not_a_verdict() {
        assert_eq!(decide((1.0, 1.0), "", None, &[]), Check::Unknown);
        assert_eq!(decide((1.0, 1.0), "Polish", None, &[]), Check::Unknown);
        let blank = el("AXGroup", "", 0.0, 0.0, 900.0, 900.0);
        assert_eq!(decide((1.0, 1.0), "Polish", Some(blank), &[]), Check::Unknown);
        // Found on the real screen: the page title named the target.
        let page = el("AXWebArea", "Polish fixture", 0.0, 119.0, 1470.0, 754.0);
        assert_eq!(decide((720.0, 450.0), "Polish", Some(page), &[]), Check::Unknown);
    }

    /// From the real model: asked to click Polish at (340, 494), it aimed
    /// at (722, 644), but named it right.
    #[test]
    fn a_far_miss_is_found_by_name() {
        let polish = el("AXButton", "Polish", 314.0, 479.0, 53.0, 30.0);
        let tab = el("AXRadioButton", "Polish fixture", 1268.0, 32.0, 126.0, 41.0);
        let c = decide((722.0, 644.0), "Polish", None, &[tab.clone(), polish.clone()]);
        assert_eq!(c, Check::Moved { to: polish, from: None });
        // A namesake near the aim beats a better name far away.
        let c = decide((1300.0, 50.0), "Polish", None, &[tab.clone(), el("AXButton", "Polish", 314.0, 479.0, 53.0, 30.0)]);
        assert_eq!(c, Check::Moved { to: tab, from: None });
    }

    #[test]
    fn only_the_main_display_counts() {
        let main = (1470.0, 956.0);
        assert!(on_display(&el("AXButton", "Polish", 314.0, 479.0, 53.0, 30.0), main));
        // A window on a second display to the right, and one above.
        assert!(!on_display(&el("AXButton", "Polish", 1800.0, 300.0, 53.0, 30.0), main));
        assert!(!on_display(&el("AXButton", "Polish", 300.0, -700.0, 53.0, 30.0), main));
        // Mostly on the main display, its edge past it: still reachable.
        assert!(on_display(&el("AXButton", "Polish", 1440.0, 300.0, 53.0, 30.0), main));
    }

    #[test]
    fn board_squares_are_found_by_their_name() {
        // bench/chess.html: 72 pt squares named "e2 white pawn", "e4".
        let sq = |name: &str, f: f64, r: f64| el("AXButton", name, 40.0 + 72.0 * f, 80.0 + 72.0 * (8.0 - r), 72.0, 72.0);
        let squares = vec![sq("e1 white king", 4.0, 1.0), sq("e2 white pawn", 4.0, 2.0), sq("e3", 4.0, 3.0), sq("e4", 4.0, 4.0), sq("d2 white pawn", 3.0, 2.0)];
        // Aim two squares off: the named square still wins over the one under the point.
        let under = Some(squares[3].clone());
        assert_eq!(decide((364.0, 404.0), "e2", under.clone(), &squares), Check::Moved { to: squares[1].clone(), from: under });
        assert_eq!(decide((364.0, 404.0), "e4", Some(squares[3].clone()), &squares), Check::Hit(squares[3].clone()));
        assert_eq!(decide((300.0, 300.0), "white pawn on e2", None, &squares), Check::Moved { to: squares[1].clone(), from: None });
    }

    #[test]
    fn a_common_word_far_away_is_another_element() {
        // LinkedIn: aim on the post's "…more"; other "more" buttons far below.
        let text = el("AXStaticText", "Staff Engineer, Payments, Core", 400.0, 560.0, 300.0, 20.0);
        let show = el("AXButton", "Show more", 1000.0, 745.0, 110.0, 28.0);
        let comments = el("AXButton", "See 4 more comments", 450.0, 805.0, 130.0, 24.0);
        let c = decide((561.0, 579.0), "more", Some(text.clone()), &[show.clone(), comments]);
        assert_eq!(c, Check::Unknown, "two far elements named like it: click where aimed, not 500 pt away");
        // One unique name far away is still found (the model's aim can be far off).
        assert_eq!(decide((561.0, 579.0), "Show more", Some(text.clone()), std::slice::from_ref(&show)), Check::Moved { to: show, from: Some(text) });
    }

    #[test]
    fn a_control_is_named_by_the_start_of_a_long_label() {
        let more = el("AXButton", "see more, visually reveals content which is already detected by screen readers", 690.0, 568.0, 40.0, 20.0);
        let text = el("AXStaticText", "Staff Engineer, Payments, Core", 400.0, 560.0, 285.0, 20.0);
        assert_eq!(decide((680.0, 579.0), "more", Some(text.clone()), std::slice::from_ref(&more)), Check::Moved { to: more, from: Some(text) });
        // Plain text with a long sentence still isn't a control.
        let para = el("AXStaticText", "see more, of the best rapid games played this week on the site", 0.0, 0.0, 400.0, 20.0);
        assert_eq!(label_score(&para.role, &para.label, &target_words("more")), 0);
    }

    /// Edge labels as chess.html draws them: files under the board, ranks
    /// to its left, each label spanning its 72 px square.
    fn chess_labels(black: bool) -> Vec<Element> {
        let mut v = Vec::new();
        for i in 0..8 {
            let file = if black { 7 - i } else { i };
            let rank = if black { i } else { 7 - i };
            let col = 40.0 + 72.0 * i as f64;
            let row = 80.0 + 72.0 * i as f64;
            v.push(el("AXStaticText", &"abcdefgh"[file..file + 1], col, 660.0, 72.0, 18.0));
            v.push(el("AXStaticText", &(rank + 1).to_string(), 16.0, row, 10.0, 72.0));
        }
        v
    }

    #[test]
    fn board_squares_come_from_the_edge_labels() {
        // In the probe, Gemini Live put 2 of 15 clicks on the right square of
        // a board seen from black's side, and named the right square in all of
        // them: the labels say where each square is, whichever way it faces.
        assert_eq!(square_in("c7"), Some((2, 6)));
        assert_eq!(square_in("Pawn at e7"), Some((4, 6)));
        assert_eq!(square_in("g8 knight"), Some((6, 7)));
        assert_eq!(square_in("Send"), None);
        assert_eq!(square_in("e10"), None);
        let white = chess_labels(false);
        assert_eq!(board_point(&white, (4, 1)), Some((364.0, 548.0)), "e2 from white's side");
        let black = chess_labels(true);
        assert_eq!(board_point(&black, (2, 6)), Some((436.0, 548.0)), "c7 from black's side");
        assert_eq!(board_point(&black, (0, 0)), Some((580.0, 116.0)), "a1 top right");
        // Labels drawn inside the squares, in a corner (as lichess does):
        // the point is still inside the right square.
        let inside: Vec<Element> = white
            .iter()
            .map(|e| {
                let mut e = e.clone();
                if e.label.chars().all(|c| c.is_ascii_digit()) {
                    e.frame = (600.0, e.frame.1 + 2.0, 12.0, 14.0);
                } else {
                    e.frame = (e.frame.0 + 58.0, 638.0, 10.0, 14.0);
                }
                e
            })
            .collect();
        let (x, y) = board_point(&inside, (4, 1)).unwrap();
        assert!((328.0..400.0).contains(&x) && (512.0..584.0).contains(&y), "inside e2: {x},{y}");
        // Not a board: a few stray letters, or labels out of line.
        let few: Vec<Element> = white.iter().filter(|e| !matches!(e.label.as_str(), "h" | "8")).cloned().collect();
        assert_eq!(board_point(&few, (4, 1)), None);
        let mut crooked = white.clone();
        crooked.iter_mut().find(|e| e.label == "d").unwrap().frame.0 += 50.0;
        assert_eq!(board_point(&crooked, (4, 1)), None);
        // Extra single letters elsewhere on the page don't confuse it.
        let mut noisy = black.clone();
        noisy.push(el("AXStaticText", "c", 900.0, 300.0, 8.0, 14.0));
        noisy.push(el("AXStaticText", "6", 700.0, 40.0, 8.0, 14.0));
        assert_eq!(board_point(&noisy, (2, 5)), Some((436.0, 476.0)), "c6 from black's side");
    }

    #[test]
    fn landmarks_are_short_unique_and_spread() {
        let display = (1470.0, 956.0);
        let found = vec![
            el("AXStaticText", "Chess benchmark", 40.0, 18.0, 230.0, 32.0),
            el("AXStaticText", "Moves", 660.0, 170.0, 60.0, 20.0),
            el("AXStaticText", "Your move (white)", 660.0, 80.0, 190.0, 26.0),
            el("AXStaticText", "clicks: 0  moves: 0  wasted clicks: 0 and a lot more words here", 660.0, 120.0, 400.0, 16.0),
            el("AXButton", "Play", 300.0, 20.0, 50.0, 20.0),
            el("AXButton", "Play", 300.0, 700.0, 50.0, 20.0),
            el("AXButton", "e4", 328.0, 296.0, 72.0, 72.0),
            el("AXStaticText", "Far away", 3000.0, 20.0, 50.0, 20.0),
        ];
        let l = pick_landmarks(&found, (680.0, 100.0), "e4", display);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].label, "Your move (white)", "nearest first");
        assert!(l[1].label == "Chess benchmark", "far enough from the first to pin both axes: {:?}", l[1]);
        // Not the target, not duplicated names, not long text, not off screen.
        let l = pick_landmarks(&found, (330.0, 300.0), "e4", display);
        assert!(l.iter().all(|e| e.label != "e4" && e.label != "Play" && !e.label.starts_with("clicks") && e.label != "Far away"));
        assert!(pick_landmarks(&[], (0.0, 0.0), "x", display).is_empty());
    }

    #[test]
    fn off_screen_copies_are_ignored() {
        let hidden = el("AXButton", "Polish", -9999.0, -9999.0, 53.0, 30.0);
        assert_eq!(decide((300.0, 300.0), "Polish", None, &[hidden]), Check::Unknown);
    }

    #[test]
    fn typing_is_checked_against_the_focused_field() {
        let field = el("AXTextField", "Describe your changes", 40.0, 478.0, 268.0, 32.0);
        let page = el("AXWebArea", "Polish fixture", 0.0, 119.0, 1470.0, 754.0);
        assert_eq!(typed(Some((field.clone(), Some("make it friendlier".into()), false)), "make it friendlier"), Typed::Landed(field.clone()));
        // Typed into the middle of existing text, with a line break.
        assert_eq!(typed(Some((field.clone(), Some("Hi Dana,\nsee you  soon".into()), false)), "see you soon"), Typed::Landed(field.clone()));
        // The field kept its old text: the keys went elsewhere.
        assert_eq!(typed(Some((field.clone(), Some("".into()), false)), "make it friendlier"), Typed::Missing(field.clone()));
        // Nothing that takes text had focus.
        assert_eq!(typed(Some((page.clone(), None, false)), "hello"), Typed::NoField(Some(page)));
        // Passwords can't be read back.
        assert_eq!(typed(Some((field.clone(), Some("••••".into()), true)), "secret"), Typed::Unknown);
        assert_eq!(typed(None, "hello"), Typed::Unknown);
    }

    #[test]
    fn the_closest_of_two_is_chosen() {
        let a = el("AXButton", "Reply", 100.0, 100.0, 40.0, 20.0);
        let b = el("AXButton", "Reply", 200.0, 100.0, 40.0, 20.0);
        let c = decide((205.0, 140.0), "Reply", None, &[a, b.clone()]);
        assert_eq!(c, Check::Moved { to: b, from: None });
    }
}
