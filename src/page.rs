//! Asking the browser where a control is. A short read-only script runs in
//! the visible tab (Chrome-family browsers and Safari, once the user turns
//! on "Allow JavaScript from Apple Events" in the browser) and returns the
//! boxes of the controls whose text has every word of the target. That is
//! exact and fast (tens of milliseconds) where the Accessibility tree is
//! slow or thin; Accessibility and the image check stay as the fallback.

use crate::ax::{self, Element};
use serde::Deserialize;

/// Browsers whose AppleScript can run JavaScript in a tab, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// `execute front window's active tab javascript …`
    Chromium,
    /// `do JavaScript … in front document`
    Safari,
}

/// Which way `app` runs page scripts, if it can.
pub fn family(app: &str) -> Option<Family> {
    match app {
        "Google Chrome" | "Google Chrome Beta" | "Google Chrome Dev" | "Google Chrome Canary" | "Chromium"
        | "Brave Browser" | "Brave Browser Beta" | "Microsoft Edge" | "Microsoft Edge Beta" | "Vivaldi" => {
            Some(Family::Chromium)
        }
        "Safari" | "Safari Technology Preview" => Some(Family::Safari),
        _ => None,
    }
}

/// What the page script sends back.
#[derive(Debug, Deserialize)]
pub struct Reply {
    /// The viewport (innerWidth, innerHeight) in CSS pixels.
    pub vw: f64,
    pub vh: f64,
    /// The window (outerWidth, outerHeight, screenX, screenY).
    pub ow: f64,
    pub oh: f64,
    pub sx: f64,
    pub sy: f64,
    pub hits: Vec<Hit>,
}

/// A control the script found, in CSS pixels from the viewport's corner.
#[derive(Debug, Deserialize)]
pub struct Hit {
    pub name: String,
    pub tag: String,
    #[serde(default)]
    pub role: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// Nothing else is drawn over its middle.
    pub top: bool,
}

/// The script. `TARGET` is replaced with the target as a JSON string. It
/// only reads the page.
const SCRIPT: &str = r#"(() => {
const T = TARGET;
const norm = s => (s || '').toLowerCase().replace(/[^\p{L}\p{N}]+/gu, ' ').trim();
const words = norm(T).split(' ').filter(Boolean);
const sel = 'a,button,input,select,textarea,summary,label,[role=button],[role=link],[role=tab],[role=menuitem],' +
  '[role=checkbox],[role=radio],[role=option],[role=switch],[role=combobox],[role=textbox],[role=searchbox],' +
  '[contenteditable=true],[onclick]';
const hits = [];
for (const e of document.querySelectorAll(sel)) {
  const r = e.getBoundingClientRect();
  if (r.width < 2 || r.height < 2 || r.bottom <= 0 || r.right <= 0 || r.top >= innerHeight || r.left >= innerWidth) continue;
  const st = getComputedStyle(e);
  if (st.visibility === 'hidden' || st.display === 'none' || Number(st.opacity) === 0) continue;
  const lab = e.labels && e.labels[0] ? e.labels[0].innerText : '';
  const name = (e.getAttribute('aria-label') || lab || e.innerText || (e.type === 'password' ? '' : e.value) ||
    e.placeholder || e.title || e.getAttribute('alt') || '').trim().slice(0, 200);
  const have = norm(name).split(' ');
  if (!words.length || !words.every(w => have.includes(w))) continue;
  const cx = Math.min(Math.max(r.left + r.width / 2, 0), innerWidth - 1);
  const cy = Math.min(Math.max(r.top + r.height / 2, 0), innerHeight - 1);
  const t = document.elementFromPoint(cx, cy);
  const top = !!t && (t === e || e.contains(t) || t.contains(e));
  hits.push({name: name.slice(0, 80), tag: e.tagName.toLowerCase(), role: e.getAttribute('role') || '',
    x: r.left, y: r.top, w: r.width, h: r.height, top});
  if (hits.length >= 40) break;
}
return JSON.stringify({vw: innerWidth, vh: innerHeight, ow: outerWidth, oh: outerHeight, sx: screenX, sy: screenY, hits});
})()"#;

/// The script for `target`.
pub fn script(target: &str) -> String {
    let t = serde_json::to_string(target).unwrap_or_else(|_| "\"\"".into());
    SCRIPT.replacen("TARGET", &t, 1)
}

/// The Accessibility role a page element would have.
fn role_for(tag: &str, role: &str) -> &'static str {
    match (role, tag) {
        ("link", _) | ("", "a") => "AXLink",
        ("checkbox" | "switch", _) => "AXCheckBox",
        ("radio" | "tab", _) => "AXRadioButton",
        ("menuitem" | "option", _) => "AXMenuItem",
        ("combobox", _) | ("", "select") => "AXPopUpButton",
        ("textbox" | "searchbox", _) | ("", "input" | "textarea") => "AXTextField",
        _ => "AXButton",
    }
}

/// Where the viewport's corner is on screen and how many screen points one
/// CSS pixel is. `web_area` is the page's frame from Accessibility, when it
/// could be read; without it the window's own numbers are used, and only
/// at 100% zoom, where they can be trusted.
pub fn viewport(r: &Reply, web_area: Option<(f64, f64, f64, f64)>) -> Option<(f64, f64, f64)> {
    if r.vw < 1.0 || r.vh < 1.0 {
        return None;
    }
    if let Some((x, y, w, h)) = web_area {
        let scale = w / r.vw;
        // The web area and the viewport should agree on shape.
        if scale > 0.2 && scale < 5.0 && ((h / r.vh) - scale).abs() < 0.05 * scale {
            return Some((x, y, scale));
        }
    }
    let side = r.ow - r.vw;
    let chrome = r.oh - r.vh;
    // Zoomed pages (or a side panel) make these numbers lie.
    if !(0.0..=24.0).contains(&side) || !(0.0..=200.0).contains(&chrome) {
        return None;
    }
    Some((r.sx + side / 2.0, r.sy + chrome, 1.0))
}

/// The hits as on-screen elements. Covered ones (under a dialog or a
/// banner) are dropped: a click there would land on what covers them.
pub fn elements(r: &Reply, origin: (f64, f64, f64)) -> Vec<Element> {
    let (ox, oy, s) = origin;
    r.hits
        .iter()
        .filter(|h| h.top)
        .map(|h| Element {
            role: role_for(&h.tag, &h.role).to_string(),
            label: h.name.clone(),
            frame: (ox + h.x * s, oy + h.y * s, h.w * s, h.h * s),
        })
        .collect()
}

/// The one control `target` names among `els`, if just one does: the only
/// one labelled exactly so, or the only one at all.
pub fn pick(target: &str, els: &[Element]) -> Option<Element> {
    let (exact, mut named) = ax::best_named(target, els);
    (named.len() == 1 && (exact || els.len() == 1)).then(|| named.remove(0))
}

/// Ask the browser in front for the control named `target`.
pub fn find(app: &str, target: &str) -> Option<Element> {
    let fam = family(app)?;
    if ax::target_words(target).is_empty() {
        return None;
    }
    let t0 = std::time::Instant::now();
    let out = match mac::run(app, fam, &script(target)) {
        Ok(out) => out,
        Err(e) => {
            mac::note_failure(app, &e);
            return None;
        }
    };
    let reply: Reply = match serde_json::from_str(out.trim()) {
        Ok(r) => r,
        Err(e) => {
            log::info!("page: {app} sent back something unreadable ({e})");
            return None;
        }
    };
    let Some(origin) = viewport(&reply, ax::web_area()) else {
        log::info!("page: can't place {app}'s page on screen (zoomed or a side panel); using Accessibility");
        return None;
    };
    let els = elements(&reply, origin);
    let found = pick(target, &els);
    let ms = t0.elapsed().as_millis();
    match &found {
        Some(e) => log::info!(
            "page: {target:?} is {:?} at ({:.0},{:.0}) in {app}, read from the page in {ms} ms",
            e.label,
            e.center().0,
            e.center().1
        ),
        None => log::info!(
            "page: {} control(s) in {app} have the words of {target:?}, not one clear match ({ms} ms); using Accessibility",
            els.len()
        ),
    }
    found
}

#[cfg(target_os = "macos")]
mod mac {
    use super::Family;
    use std::collections::HashMap;
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// Apps that refused, and until when not to ask them again.
    static RESTING: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
    const WAIT: Duration = Duration::from_millis(1500);

    pub fn run(app: &str, fam: Family, js: &str) -> anyhow::Result<String> {
        if app.contains(['"', '\\']) {
            anyhow::bail!("odd app name");
        }
        if let Some(until) = RESTING.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).get(app)
            && Instant::now() < *until
        {
            anyhow::bail!("resting");
        }
        // The script comes in as an argument, so it needs no quoting here.
        let body = match fam {
            Family::Chromium => {
                format!("tell application \"{app}\" to execute front window's active tab javascript (item 1 of argv)")
            }
            Family::Safari => format!("tell application \"{app}\" to do JavaScript (item 1 of argv) in front document"),
        };
        let mut child = Command::new("/usr/bin/osascript")
            .args(["-e", "on run argv", "-e", &body, "-e", "end run", js])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = child.try_wait()? {
                let mut out = String::new();
                let mut err = String::new();
                if let Some(mut o) = child.stdout.take() {
                    o.read_to_string(&mut out)?;
                }
                if let Some(mut e) = child.stderr.take() {
                    e.read_to_string(&mut err)?;
                }
                if !status.success() {
                    anyhow::bail!("{}", err.trim());
                }
                return Ok(out);
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!("no answer in {} ms", WAIT.as_millis());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Log why the page couldn't be read, once, and leave the app alone for
    /// a while when asking again would fail the same way.
    pub fn note_failure(app: &str, e: &anyhow::Error) {
        let msg = e.to_string();
        if msg == "resting" {
            return;
        }
        let (why, rest) = if msg.contains("JavaScript") && (msg.contains("turned off") || msg.contains("Apple Events")) {
            (
                "turn on \"Allow JavaScript from Apple Events\" (Chrome: View > Developer; Safari: Develop menu)",
                Duration::from_secs(120),
            )
        } else if msg.contains("-1743") || msg.contains("Not authorized") {
            (
                "Open Skydive isn't allowed to control it (System Settings > Privacy & Security > Automation)",
                Duration::from_secs(600),
            )
        } else {
            ("", Duration::from_secs(5))
        };
        if why.is_empty() {
            log::info!("page: couldn't read {app}'s page: {}", crate::tools::ellipsize(&msg, 160));
        } else {
            log::info!("page: can't read {app}'s page: {why}; using Accessibility");
        }
        RESTING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(HashMap::new)
            .insert(app.to_string(), Instant::now() + rest);
    }
}

#[cfg(not(target_os = "macos"))]
mod mac {
    use super::Family;

    pub fn run(_: &str, _: Family, _: &str) -> anyhow::Result<String> {
        anyhow::bail!("pages are read only on macOS")
    }

    pub fn note_failure(_: &str, _: &anyhow::Error) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(name: &str, tag: &str, x: f64, y: f64, top: bool) -> Hit {
        Hit { name: name.into(), tag: tag.into(), role: String::new(), x, y, w: 100.0, h: 30.0, top }
    }

    fn reply(hits: Vec<Hit>) -> Reply {
        Reply { vw: 1200.0, vh: 700.0, ow: 1200.0, oh: 787.0, sx: 100.0, sy: 40.0, hits }
    }

    #[test]
    fn only_browsers_that_run_page_scripts() {
        assert_eq!(family("Google Chrome"), Some(Family::Chromium));
        assert_eq!(family("Brave Browser"), Some(Family::Chromium));
        assert_eq!(family("Safari"), Some(Family::Safari));
        assert_eq!(family("Firefox"), None);
        assert_eq!(family("Code"), None);
    }

    #[test]
    fn the_target_goes_into_the_script_as_a_string() {
        let s = script("Say \"hi\" </script> \\");
        assert!(s.contains(r#"const T = "Say \"hi\" </script> \\";"#), "{s}");
        assert!(!s.contains("TARGET"));
    }

    #[test]
    fn the_page_is_placed_by_its_web_area_even_when_zoomed() {
        let r = reply(vec![]);
        // At 125% zoom: 1200 CSS px across 1500 points.
        assert_eq!(viewport(&r, Some((0.0, 119.0, 1500.0, 875.0))), Some((0.0, 119.0, 1.25)));
        // No web area: the window's own numbers, at 100%.
        assert_eq!(viewport(&r, None), Some((100.0, 127.0, 1.0)));
        // A web area that doesn't match the viewport's shape is ignored.
        assert_eq!(viewport(&r, Some((0.0, 0.0, 1500.0, 300.0))), Some((100.0, 127.0, 1.0)));
        // Zoomed and no web area: can't tell.
        let z = Reply { vw: 960.0, ..reply(vec![]) };
        assert_eq!(viewport(&z, None), None);
    }

    #[test]
    fn hits_become_screen_elements_and_covered_ones_go() {
        let r = reply(vec![hit("Apply", "button", 10.0, 20.0, true), hit("Apply", "a", 10.0, 500.0, false)]);
        let els = elements(&r, (0.0, 100.0, 2.0));
        assert_eq!(els.len(), 1);
        assert_eq!(els[0].role, "AXButton");
        assert_eq!(els[0].frame, (20.0, 140.0, 200.0, 60.0));
        assert_eq!(els[0].center(), (120.0, 170.0));
        // Seen in headless Chrome: "Save" under a modal is the only match.
        let r = reply(vec![hit("Save", "button", 600.0, 300.0, false)]);
        assert!(elements(&r, (0.0, 0.0, 1.0)).is_empty());
    }

    #[test]
    fn one_clear_match_or_none() {
        let r = reply(vec![hit("Apply", "button", 0.0, 0.0, true), hit("Apply to similar jobs", "a", 0.0, 50.0, true)]);
        let els = elements(&r, (0.0, 0.0, 1.0));
        assert_eq!(pick("Apply", &els).map(|e| e.label), Some("Apply".into()));
        // From a live call: the only control was "APPLY FOR THIS ROLE".
        let r = reply(vec![hit("APPLY FOR THIS ROLE", "button", 0.0, 0.0, true)]);
        assert!(pick("Apply", &elements(&r, (0.0, 0.0, 1.0))).is_some());
        // Two buttons with the same name: not picked by name alone.
        let r = reply(vec![hit("Easy Apply", "button", 0.0, 0.0, true), hit("Easy Apply", "button", 0.0, 300.0, true)]);
        assert!(pick("Easy Apply", &elements(&r, (0.0, 0.0, 1.0))).is_none());
        // Several partial matches: none.
        let r = reply(vec![hit("Apply now", "a", 0.0, 0.0, true), hit("Apply later", "a", 0.0, 300.0, true)]);
        assert!(pick("Apply", &elements(&r, (0.0, 0.0, 1.0))).is_none());
    }

    #[test]
    fn the_reply_parses() {
        let j = r#"{"vw":1200,"vh":700,"ow":1200,"oh":787,"sx":0,"sy":25,"hits":[{"name":"Sign in","tag":"a","role":"","x":1,"y":2,"w":3,"h":4,"top":true}]}"#;
        let r: Reply = serde_json::from_str(j).unwrap();
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.hits[0].name, "Sign in");
    }
}
