//! Running applications: which one is in front, which ones are browsers,
//! and quitting one by name (instead of cmd+q, which quits whatever is in
//! front).

use std::time::{Duration, Instant};

/// Words that mark an app as a web browser ("Brave Browser", "Google Chrome").
const BROWSER_WORDS: &[&str] = &[
    "browser", "safari", "chrome", "chromium", "brave", "firefox", "arc", "edge", "opera", "vivaldi", "orion",
    "comet", "dia", "zen", "duckduckgo", "floorp", "librewolf", "waterfox", "thorium", "sigmaos", "whale", "yandex",
    "epiphany", "konqueror", "msedge",
];

/// Whether an app name is a web browser.
pub fn is_browser(name: &str) -> bool {
    name.split(|c: char| !c.is_alphanumeric())
        .any(|w| BROWSER_WORDS.contains(&w.to_lowercase().as_str()))
}

/// The installed app `wanted` names, picked from `names` (app names
/// without ".app"): the same name, else the only one whose last words
/// are it ("chrome" → "Google Chrome", "code" → "Visual Studio Code"),
/// else the only one whose first words are it.
pub fn pick_app(names: &[String], wanted: &str) -> Option<String> {
    let w = wanted.trim().trim_end_matches(".app").to_lowercase();
    let w = ["the ", "my "].iter().fold(w, |w, a| w.strip_prefix(a).map(str::to_string).unwrap_or(w));
    if w.is_empty() {
        return None;
    }
    if let Some(n) = names.iter().find(|n| n.to_lowercase() == w) {
        return Some(n.clone());
    }
    let only = |m: Vec<&String>| (m.len() == 1).then(|| m[0].clone());
    only(names.iter().filter(|n| n.to_lowercase().ends_with(&format!(" {w}"))).collect())
        .or_else(|| only(names.iter().filter(|n| n.to_lowercase().starts_with(&format!("{w} "))).collect()))
}

/// Names of the apps in the usual Applications folders.
pub fn installed() -> Vec<String> {
    let mut dirs = vec![
        std::path::PathBuf::from("/Applications"),
        std::path::PathBuf::from("/Applications/Utilities"),
        std::path::PathBuf::from("/System/Applications"),
        std::path::PathBuf::from("/System/Applications/Utilities"),
    ];
    if let Some(h) = dirs::home_dir() {
        dirs.push(h.join("Applications"));
    }
    let mut out = Vec::new();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            if let Some(n) = e.file_name().to_str().and_then(|n| n.strip_suffix(".app")) {
                out.push(n.to_string());
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Whether the app called `front` is the one asked for as `wanted`
/// ("Brave" matches "Brave Browser"; "Safari.app" matches "Safari").
pub fn same_app(front: &str, wanted: &str) -> bool {
    let norm = |s: &str| s.trim().trim_end_matches(".app").to_lowercase();
    let (f, w) = (norm(front), norm(wanted));
    !f.is_empty() && !w.is_empty() && (f == w || f.starts_with(&format!("{w} ")) || w.starts_with(&format!("{f} ")))
}

/// The name of the app in front, if it can be told.
#[cfg(target_os = "macos")]
pub fn front() -> Option<String> {
    use objc2_app_kit::NSWorkspace;
    let ws = NSWorkspace::sharedWorkspace();
    ws.frontmostApplication()?.localizedName().map(|n| n.to_string())
}

#[cfg(not(target_os = "macos"))]
pub fn front() -> Option<String> {
    None
}

/// Not apps anyone types into.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const NOT_TARGETS: &[&str] = &[
    "Open Skydive", "loginwindow", "Dock", "Window Server", "Control Center", "Notification Center", "Spotlight",
    "SystemUIServer",
];

/// App names from `lsappinfo visibleProcessList`, front first (it writes
/// spaces as underscores).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn parse_visible(list: &str) -> Vec<String> {
    list.split("ASN:")
        .filter_map(|part| {
            let a = part.find('"')? + 1;
            let b = a + part[a..].find('"')?;
            Some(part[a..b].replace('_', " "))
        })
        .filter(|n| !n.is_empty())
        .collect()
}

/// The first app in `order` (front first) that isn't Open Skydive or part
/// of the system: the one the user was in before they typed to us.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn behind_us_in(order: &[String]) -> Option<String> {
    order.iter().find(|n| !NOT_TARGETS.iter().any(|t| same_app(n, t))).cloned()
}

/// The app the user was in before Open Skydive came to the front.
/// LaunchServices keeps this order itself, so it is always current.
#[cfg(target_os = "macos")]
pub fn behind_us() -> Option<String> {
    let out = std::process::Command::new("/usr/bin/lsappinfo").arg("visibleProcessList").output().ok()?;
    behind_us_in(&parse_visible(&String::from_utf8_lossy(&out.stdout)))
}

#[cfg(not(target_os = "macos"))]
pub fn behind_us() -> Option<String> {
    None
}

/// Ask a running app to come to the front. False if it isn't running or
/// can't be activated.
#[cfg(target_os = "macos")]
pub fn activate(name: &str) -> bool {
    use objc2_app_kit::{NSApplicationActivationOptions, NSApplicationActivationPolicy, NSWorkspace};
    let apps = NSWorkspace::sharedWorkspace().runningApplications();
    // Only apps with windows and a Dock icon ("Google Chrome Helper" and
    // background copies can't come to the front); the exact name first.
    let mut best = None;
    for i in 0..apps.count() {
        let app = apps.objectAtIndex(i);
        if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
            continue;
        }
        let Some(n) = app.localizedName().map(|n| n.to_string()) else { continue };
        if n.eq_ignore_ascii_case(name) {
            best = Some(app);
            break;
        }
        if best.is_none() && same_app(&n, name) {
            best = Some(app);
        }
    }
    best.is_some_and(|app| app.activateWithOptions(NSApplicationActivationOptions::empty()))
}

#[cfg(not(target_os = "macos"))]
pub fn activate(_: &str) -> bool {
    false
}

/// Wait up to `max` for `name` to come to the front; the app in front then.
pub fn wait_front(name: &str, max: Duration) -> Option<String> {
    let until = Instant::now() + max;
    loop {
        let f = front();
        if f.as_deref().is_some_and(|f| same_app(f, name)) || Instant::now() >= until {
            return f;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Quit a running app by name, the way its Quit menu does (it may still
/// ask to save). Returns a sentence for the model.
#[cfg(target_os = "macos")]
pub fn quit(name: &str) -> String {
    use objc2_app_kit::NSWorkspace;
    let ws = NSWorkspace::sharedWorkspace();
    let apps = ws.runningApplications();
    let mut targets = Vec::new();
    for i in 0..apps.count() {
        let app = apps.objectAtIndex(i);
        let Some(n) = app.localizedName().map(|n| n.to_string()) else { continue };
        // Never quit ourselves.
        if n.eq_ignore_ascii_case("Open Skydive") {
            continue;
        }
        if same_app(&n, name) {
            targets.push((n, app));
        }
    }
    let Some(shown) = targets.first().map(|(n, _)| n.clone()) else {
        return format!("{name} isn't running; nothing to quit.");
    };
    for (_, app) in &targets {
        app.terminate();
    }
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        if targets.iter().all(|(_, a)| a.isTerminated()) {
            return format!("{shown} quit.");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    format!("Asked {shown} to quit; it is still open (it may be asking to save). Look at the screen.")
}

#[cfg(not(target_os = "macos"))]
pub fn quit(name: &str) -> String {
    format!("Quitting {name} by name isn't supported here; use the app's own menu.")
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_go_to_the_app_behind_us() {
        let list = r#"ASN:0x0-0x392392-"Open_Skydive": ASN:0x0-0x5a05a-"Google_Chrome": ASN:0x0-0x63063-"Code": "#;
        let order = parse_visible(list);
        assert_eq!(order, ["Open Skydive", "Google Chrome", "Code"]);
        assert_eq!(behind_us_in(&order).as_deref(), Some("Google Chrome"));
        let only_system: Vec<String> = ["Open Skydive", "Dock", "loginwindow"].map(String::from).to_vec();
        assert_eq!(behind_us_in(&only_system), None);
        assert!(parse_visible("").is_empty());
    }

    use super::*;

    #[test]
    fn apps_are_picked_by_their_name_or_its_last_or_first_words() {
        let names: Vec<String> = ["Google Chrome", "Safari", "Visual Studio Code", "System Settings", "Mail", "Notes", "Microsoft Word", "Microsoft Excel"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(pick_app(&names, "chrome").as_deref(), Some("Google Chrome"));
        assert_eq!(pick_app(&names, "Safari").as_deref(), Some("Safari"));
        assert_eq!(pick_app(&names, "code").as_deref(), Some("Visual Studio Code"));
        assert_eq!(pick_app(&names, "the settings").as_deref(), Some("System Settings"));
        assert_eq!(pick_app(&names, "word").as_deref(), Some("Microsoft Word"));
        // Two apps start with "microsoft": not instant, the model decides.
        assert_eq!(pick_app(&names, "microsoft"), None);
        assert_eq!(pick_app(&names, "photoshop"), None);
        assert_eq!(pick_app(&names, ""), None);
    }

    #[test]
    fn browsers_by_name() {
        assert!(is_browser("Brave Browser"));
        assert!(is_browser("Google Chrome"));
        assert!(is_browser("Safari"));
        assert!(is_browser("Arc"));
        for b in ["DuckDuckGo", "Floorp", "LibreWolf", "Waterfox", "Thorium", "SigmaOS", "Whale", "Yandex", "Tor Browser", "Mullvad Browser"] {
            assert!(is_browser(b), "{b}");
        }
        assert!(!is_browser("Archive Utility"));
        assert!(!is_browser("Finder"));
        assert!(!is_browser("Code"));
    }

    #[test]
    fn app_names_match_loosely() {
        assert!(same_app("Brave Browser", "Brave"));
        assert!(same_app("Brave Browser", "brave browser"));
        assert!(same_app("Safari", "Safari.app"));
        assert!(same_app("Google Chrome", "google chrome"));
        assert!(!same_app("Safari", "Brave Browser"));
        assert!(!same_app("Brave Browser", "Bra"));
        assert!(!same_app("", "Safari"));
    }
}
