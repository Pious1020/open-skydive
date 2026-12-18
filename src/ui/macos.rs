//! macOS window tweaks winit doesn't expose: the overlay must cover the
//! whole display (including the menu bar and Dock areas) at a level above
//! menus, and both windows should follow the user across Spaces and into
//! full-screen apps.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSScreen, NSStatusWindowLevel, NSWindowCollectionBehavior};

/// Above menus and the Dock, like a screen-saver-level layer. The overlay
/// ignores the mouse, so this never blocks input.
const OVERLAY_LEVEL: isize = 1000;

/// Apply the tweaks. Cheap; call periodically from the UI thread so it
/// also covers display changes. Returns true once the overlay was found.
/// Send the window with this title behind every other app's windows.
pub fn send_to_back(title: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    for w in NSApplication::sharedApplication(mtm).windows().iter() {
        if w.title().to_string() == title && w.isVisible() {
            w.orderBack(None);
        }
    }
}

pub fn pin_windows(bar_title: &str, overlay_title: &str) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    // The primary display (menu bar), where the agent's clicks and the
    // screen capture are. `mainScreen` follows the focused window and put
    // the overlay on a second monitor.
    let screen = NSScreen::screens(mtm).firstObject().or_else(|| NSScreen::mainScreen(mtm));
    let behavior = NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::FullScreenAuxiliary
        | NSWindowCollectionBehavior::Stationary
        | NSWindowCollectionBehavior::IgnoresCycle;
    let mut found = false;
    for w in app.windows().iter() {
        let title = w.title().to_string();
        if title == overlay_title {
            found = true;
            w.setLevel(OVERLAY_LEVEL);
            w.setCollectionBehavior(behavior);
            w.setIgnoresMouseEvents(true);
            if let Some(s) = &screen {
                let target = s.frame();
                let current = w.frame();
                if current != target {
                    w.setFrame_display(target, true);
                }
            }
        } else if title == bar_title {
            w.setLevel(NSStatusWindowLevel);
            w.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
        }
    }
    found
}
