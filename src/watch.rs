//! Watches the real mouse and keyboard.
//!
//! * Your input always wins: if the cursor moves while the agent is not
//!   moving it, the agent pauses ("You're in control").
//! * Pressing Escape twice stops the session.
//! * The global hotkey opens the bar, or stops a running session.

use crate::shared::{Shared, Status};
use device_query::{DeviceQuery, DeviceState, Keycode};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(12);
const DOUBLE_ESC: Duration = Duration::from_millis(600);
/// Movement beyond this many points from where the agent left the cursor
/// counts as the user taking over.
const TAKEOVER_DISTANCE: i32 = 8;
/// Live calls: pointer travel (points, within a second) that counts as the user taking over.
const LIVE_TAKEOVER_TRAVEL: i32 = 60;
/// After our own input, how long the pointer may still be moving because of it.
const SETTLE: Duration = Duration::from_millis(120);

#[derive(Debug, Clone, PartialEq)]
pub struct Hotkey {
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Keycode,
}

impl Hotkey {
    pub fn parse(s: &str) -> Option<Hotkey> {
        let mut hk = Hotkey {
            cmd: false,
            ctrl: false,
            alt: false,
            shift: false,
            key: Keycode::Space,
        };
        let mut key = None;
        for part in s.split('+').map(|p| p.trim().to_lowercase()) {
            match part.as_str() {
                "cmd" | "command" | "meta" | "super" | "win" => hk.cmd = true,
                "ctrl" | "control" => hk.ctrl = true,
                "alt" | "option" | "opt" => hk.alt = true,
                "shift" => hk.shift = true,
                other => key = keycode_from(other),
            }
        }
        hk.key = key?;
        Some(hk)
    }

    fn pressed(&self, keys: &[Keycode]) -> bool {
        let has = |k: &[Keycode]| k.iter().any(|x| keys.contains(x));
        let cmd = has(&[Keycode::Command, Keycode::RCommand, Keycode::LMeta, Keycode::RMeta]);
        let ctrl = has(&[Keycode::LControl, Keycode::RControl]);
        let alt = has(&[Keycode::LAlt, Keycode::RAlt, Keycode::LOption, Keycode::ROption]);
        let shift = has(&[Keycode::LShift, Keycode::RShift]);
        cmd == self.cmd
            && ctrl == self.ctrl
            && alt == self.alt
            && shift == self.shift
            && keys.contains(&self.key)
    }
}

fn keycode_from(name: &str) -> Option<Keycode> {
    let k = match name {
        "space" => Keycode::Space,
        "enter" | "return" => Keycode::Enter,
        "esc" | "escape" => Keycode::Escape,
        "tab" => Keycode::Tab,
        "f1" => Keycode::F1,
        "f2" => Keycode::F2,
        "f3" => Keycode::F3,
        "f4" => Keycode::F4,
        "f5" => Keycode::F5,
        "f6" => Keycode::F6,
        "f7" => Keycode::F7,
        "f8" => Keycode::F8,
        "f9" => Keycode::F9,
        "f10" => Keycode::F10,
        "f11" => Keycode::F11,
        "f12" => Keycode::F12,
        s if s.len() == 1 => {
            let c = s.chars().next()?.to_ascii_uppercase();
            if c.is_ascii_digit() {
                format!("Key{c}").parse().ok()?
            } else {
                c.to_string().parse().ok()?
            }
        }
        _ => return None,
    };
    Some(k)
}

pub fn start(shared: Arc<Shared>) {
    std::thread::Builder::new()
        .name("input-watch".into())
        .spawn(move || run(shared))
        .expect("spawn input watcher");
}

fn run(shared: Arc<Shared>) {
    // Permission granted after launch takes effect without a restart: keep checking.
    let mut told = false;
    let dev = loop {
        if let Some(dev) = DeviceState::checked_new() {
            if told {
                log::info!("input watcher: Accessibility granted, hotkey and double-Esc are on");
            }
            break dev;
        }
        if !told {
            told = true;
            shared.notice(
                "Accessibility permission is missing: takeover detection, double-Esc and the hotkey \
                 are off until it is on. Enable it in System Settings → Privacy & Security → Accessibility.",
            );
        }
        std::thread::sleep(Duration::from_secs(2));
    };
    let mut last_keys: Vec<Keycode> = Vec::new();
    let mut last_esc: Option<Instant> = None;
    let mut last_mouse = dev.get_mouse().coords;
    let mut hotkey_down = false;
    let mut last_override: Option<Instant> = None;
    // the user's pointer travel in the current second (live-call takeover)
    let mut travel = 0i32;
    let mut travel_since = Instant::now();

    let mut last_busy: Option<Instant> = None;
    let mut last_seq = shared.agent_input_seq.load(Ordering::SeqCst);
    loop {
        std::thread::sleep(POLL);
        let hotkey = Hotkey::parse(&shared.config.read().behavior.hotkey);
        let keys = dev.get_keys();
        let mouse = dev.get_mouse();
        let busy = shared.agent_busy.load(Ordering::SeqCst);
        let running = shared.running.load(Ordering::SeqCst);

        // --- Escape twice → stop -------------------------------------
        let esc_now = keys.contains(&Keycode::Escape) && !last_keys.contains(&Keycode::Escape);
        if esc_now && !busy {
            match last_esc {
                Some(t) if t.elapsed() < DOUBLE_ESC => {
                    if running {
                        log::info!("double Escape: stopping");
                        shared.request_stop();
                    }
                    last_esc = None;
                }
                _ => last_esc = Some(Instant::now()),
            }
        }

        // --- Hotkey --------------------------------------------------
        if let Some(hk) = &hotkey {
            let down = hk.pressed(&keys);
            if down && !hotkey_down {
                if running {
                    shared.request_stop();
                } else {
                    shared.ui.lock().hotkey_fired = true;
                    shared.repaint();
                }
            }
            hotkey_down = down;
        }

        // --- Takeover ------------------------------------------------
        let moved = mouse.coords != last_mouse;
        let user_click = mouse.button_pressed.iter().skip(1).any(|b| *b);
        let demo = shared.demo.load(Ordering::SeqCst);
        if !running {
            shared.agent_acted.store(false, Ordering::SeqCst);
        }
        let acted = running && shared.agent_acted.load(Ordering::SeqCst);
        // Our own input lands a little after it is posted (a fast click is
        // posted at once and the cursor arrives a few ms later): until it
        // has settled, wherever the pointer goes is ours.
        let seq = shared.agent_input_seq.load(Ordering::SeqCst);
        if busy || seq != last_seq {
            last_busy = Some(Instant::now());
            last_seq = seq;
        }
        let settling = last_busy.is_some_and(|t| t.elapsed() < SETTLE);
        // Until the agent has used the mouse/keyboard in this task, the
        // pointer is the user's (they just clicked Send): not a takeover.
        // (The demo moves its own cursor: leave it alone.)
        if running && !acted && !demo {
            shared.set_agent_pos(mouse.coords.0, mouse.coords.1);
        }
        // In a live call the user is at the computer and talking to the
        // model: their mouse is theirs to use between its actions (they say
        // "stop" to stop it), so moving it is not a takeover.
        let live = shared.live.load(Ordering::SeqCst);
        if running && acted && !busy && !settling && !demo && !live && !shared.takeover.load(Ordering::SeqCst) {
            let status = shared.status();
            let yielding = matches!(status, Status::Paused | Status::Review(_));
            let (ax, ay) = shared.agent_pos();
            let far = (mouse.coords.0 - ax).abs() > TAKEOVER_DISTANCE
                || (mouse.coords.1 - ay).abs() > TAKEOVER_DISTANCE;
            if !yielding && ((moved && far) || (user_click && far)) {
                log::info!("user took over at {:?}", mouse.coords);
                shared.takeover.store(true, Ordering::SeqCst);
                shared.set_status(Status::Paused);
            }
        }
        // In a live call, the user's own mouse or keys after the agent acted
        // cut the model's current step short (the model is told and waits).
        if running && acted && live && !busy && !settling && !demo {
            let (ax, ay) = shared.agent_pos();
            let far = (mouse.coords.0 - ax).abs() > TAKEOVER_DISTANCE || (mouse.coords.1 - ay).abs() > TAKEOVER_DISTANCE;
            // a nudge of the trackpad is not a takeover: real use moves the pointer a fair way
            if travel_since.elapsed() > Duration::from_secs(1) {
                travel = 0;
                travel_since = Instant::now();
            }
            if moved {
                travel += (mouse.coords.0 - last_mouse.0).abs() + (mouse.coords.1 - last_mouse.1).abs();
            }
            let new_key = keys.iter().any(|k| !last_keys.contains(k) && !is_modifier(k) && *k != Keycode::Escape);
            // typing into Open Skydive itself is how the user steers, not a takeover
            let typed_elsewhere = new_key && crate::apps::front().is_none_or(|f| !crate::apps::same_app(&f, "Open Skydive"));
            if ((moved && far && travel > LIVE_TAKEOVER_TRAVEL) || (user_click && far) || typed_elsewhere)
                && last_override.is_none_or(|t: Instant| t.elapsed() > Duration::from_secs(1))
            {
                log::info!("live: user input at {:?}: overriding the model", mouse.coords);
                last_override = Some(Instant::now());
                shared.live_override.store(true, Ordering::SeqCst);
                shared.set_agent_pos(mouse.coords.0, mouse.coords.1);
            }
        }
        if settling {
            // Our own motion: keep the reference point in sync.
            shared.set_agent_pos(mouse.coords.0, mouse.coords.1);
        }
        last_mouse = mouse.coords;
        last_keys = keys;
    }
}

fn is_modifier(k: &Keycode) -> bool {
    use Keycode::*;
    matches!(k, LControl | RControl | LShift | RShift | LAlt | RAlt | Command | RCommand | LOption | ROption | LMeta | RMeta | CapsLock)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hotkeys() {
        let hk = Hotkey::parse("cmd+shift+space").unwrap();
        assert!(hk.cmd && hk.shift && !hk.ctrl && !hk.alt);
        assert_eq!(hk.key, Keycode::Space);
        let hk = Hotkey::parse("ctrl+alt+k").unwrap();
        assert_eq!(hk.key, Keycode::K);
        assert!(Hotkey::parse("cmd+shift").is_none());
    }

    #[test]
    fn hotkey_requires_exact_modifiers() {
        let hk = Hotkey::parse("cmd+shift+space").unwrap();
        assert!(hk.pressed(&[Keycode::Command, Keycode::LShift, Keycode::Space]));
        assert!(!hk.pressed(&[Keycode::Command, Keycode::Space]));
        assert!(!hk.pressed(&[
            Keycode::Command,
            Keycode::LShift,
            Keycode::LControl,
            Keycode::Space
        ]));
    }
}
