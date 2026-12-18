//! Real-time safeguards: every action is checked just before it runs.
//!
//! * `Block`: never executed (destructive shell commands and the like); the
//!   model is told why.
//! * `Review`: Open Skydive pauses for a few seconds with a visible countdown so
//!   you can cancel (sending messages, permanent deletion, purchases).
//! * `Allow`: runs immediately.

use crate::tools::{Action, Planned};

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Allow,
    Review(String),
    Block(String),
}

const BLOCKED_TEXT: &[(&str, &str)] = &[
    ("rm -rf /", "deletes the whole disk"),
    ("rm -rf ~", "deletes your home folder"),
    ("rm -rf $home", "deletes your home folder"),
    ("rm -rf /*", "deletes the whole disk"),
    ("mkfs", "formats a disk"),
    ("dd if=", "overwrites a disk"),
    (":(){ :|:& };:", "fork bomb"),
    ("diskutil erase", "erases a disk"),
    ("format c:", "formats a disk"),
    ("del /s /q c:\\", "deletes the system drive"),
    ("chmod -r 777 /", "breaks system permissions"),
    ("curl | sh", "runs a downloaded script"),
    ("| bash", "pipes into a shell"),
    ("| sh", "pipes into a shell"),
];

const REVIEW_TEXT: &[(&str, &str)] = &[
    ("rm -rf", "Permanently delete files"),
    ("rm -r", "Permanently delete files"),
    ("sudo ", "Run a command as administrator"),
    ("git push --force", "Force-push over remote history"),
    ("git push -f", "Force-push over remote history"),
    ("drop table", "Delete a database table"),
    ("drop database", "Delete a database"),
    ("truncate table", "Delete all rows in a table"),
    ("shutdown", "Shut down the computer"),
];

/// Shortcuts that permanently delete or empty the trash.
const REVIEW_KEYS: &[(&str, &str)] = &[
    ("cmd+shift+backspace", "Empty the Trash"),
    ("cmd+shift+delete", "Empty the Trash"),
    ("cmd+alt+backspace", "Delete permanently"),
    ("cmd+option+backspace", "Delete permanently"),
    ("shift+delete", "Delete permanently"),
];

/// `pat` occurs and is followed by the end of the text, whitespace or a
/// shell separator, so `rm -rf /` matches but `rm -rf /tmp/x` does not.
fn contains_bounded(hay: &str, pat: &str) -> bool {
    hay.match_indices(pat).any(|(i, m)| {
        hay[i + m.len()..]
            .chars()
            .next()
            .is_none_or(|c| c.is_whitespace() || "*;&|\n".contains(c))
    })
}

/// Words in a click's target that make the click irreversible: it sends,
/// publishes, deletes, pays or cancels something. Adapted from freefall's
/// offline risk check, narrowed to what can't be undone (opening a reply
/// box, signing in or removing a filter isn't). Whole words only, so
/// "postcard" or "payload" don't count.
const RISKY_CLICK_WORDS: &[&str] = &[
    "send", "submit", "post", "publish", "tweet", "delete", "erase", "trash", "permanently", "buy", "purchase",
    "pay", "payment", "checkout", "transfer", "unsubscribe", "uninstall",
];
/// Two-word phrases with the same weight.
const RISKY_CLICK_PHRASES: &[&str] = &[
    "place order", "place your order", "order now", "empty trash", "cancel subscription", "cancel membership",
    "cancel plan", "cancel account", "cancel order", "delete account", "close account", "check out",
];

/// Field names that hold secrets or money details: typing into one is
/// reviewed first, whatever the model said. From freefall's SENSITIVE_FIELD.
const SENSITIVE_FIELD_WORDS: &[&str] = &[
    "password", "passwd", "passcode", "pin", "cvv", "cvc", "csc", "ssn", "otp", "2fa", "iban", "swift",
];
const SENSITIVE_FIELD_PHRASES: &[&str] = &[
    "security code", "card number", "credit card", "debit card", "expiry", "expiration", "social security",
    "one-time", "one time code", "verification code", "authentication code", "routing number", "account number",
    "sort code", "tax id", "secret", "recovery phrase", "seed phrase", "private key",
];

/// Why typing into the focused field needs a review: a password field, or
/// one named like card numbers, codes or account details. None otherwise.
pub fn sensitive_field(label: &str, secure: bool) -> Option<String> {
    if secure {
        return Some("Type into a password field".into());
    }
    let lower = label.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let hit = words.iter().any(|w| SENSITIVE_FIELD_WORDS.contains(w))
        || SENSITIVE_FIELD_PHRASES.iter().any(|p| lower.contains(p));
    hit.then(|| format!("Type into \u{201c}{}\u{201d}", label.trim()))
}

/// Whether clicking something named `target` can't be undone.
pub fn risky_click(target: &str) -> bool {
    let words: Vec<String> = target
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    if words.iter().any(|w| RISKY_CLICK_WORDS.contains(&w.as_str())) {
        return true;
    }
    let joined = format!(" {} ", words.join(" "));
    RISKY_CLICK_PHRASES.iter().any(|p| joined.contains(&format!(" {p} ")))
}

pub(crate) fn normalise_combo(c: &str) -> String {
    let mut parts: Vec<String> = c
        .to_lowercase()
        .split('+')
        .map(|p| match p.trim() {
            "command" | "meta" | "super" => "cmd".to_string(),
            "option" | "opt" => "alt".to_string(),
            "control" => "ctrl".to_string(),
            other => other.to_string(),
        })
        .collect();
    let key = parts.pop().unwrap_or_default();
    parts.sort();
    parts.push(key);
    parts.join("+")
}

pub fn check(p: &Planned) -> Verdict {
    match &p.action {
        Action::Type { text } => {
            let lower = text.to_lowercase();
            for (pat, why) in BLOCKED_TEXT {
                if contains_bounded(&lower, pat) {
                    return Verdict::Block(format!("Blocked: typing this {why}."));
                }
            }
            for (pat, why) in REVIEW_TEXT {
                if lower.contains(pat) {
                    return Verdict::Review((*why).to_string());
                }
            }
        }
        Action::Key { combo } => {
            let n = normalise_combo(combo);
            for (pat, why) in REVIEW_KEYS {
                if normalise_combo(pat) == n {
                    return Verdict::Review((*why).to_string());
                }
            }
        }
        Action::Click { target: Some(t), .. } if !p.sensitive && risky_click(t) => {
            // The model didn't flag it, but the name says it can't be undone.
            log::info!("guard: \u{201c}{t}\u{201d} sends, deletes or pays: review first");
            return Verdict::Review(format!("Click \u{201c}{t}\u{201d}"));
        }
        Action::OpenUrl { url, .. } => {
            let l = url.trim().to_lowercase();
            if l.starts_with("file:") || l.starts_with("javascript:") {
                return Verdict::Block("Blocked: only web URLs can be opened.".into());
            }
        }
        _ => {}
    }
    if p.sensitive {
        return Verdict::Review(
            p.reason
                .clone()
                .filter(|r| !r.trim().is_empty())
                .unwrap_or_else(|| p.action.describe()),
        );
    }
    Verdict::Allow
}

#[cfg(test)]
mod tests {
    #[test]
    fn typing_into_secret_fields_is_reviewed() {
        assert_eq!(sensitive_field("", true).as_deref(), Some("Type into a password field"));
        for label in ["Password", "Card number", "CVV", "Security code (3 digits)", "Enter the one-time code", "PIN", "Routing number"] {
            assert!(sensitive_field(label, false).is_some(), "{label}");
        }
        for label in ["Search", "Message", "Subject", "First name", "Spinner speed", "Pinned notes", "Opinion"] {
            assert_eq!(sensitive_field(label, false), None, "{label}");
        }
    }

    use super::*;

    fn planned(action: Action, sensitive: bool) -> Planned {
        Planned { action, sensitive, reason: None }
    }

    #[test]
    fn blocks_disk_wipes() {
        let v = check(&planned(Action::Type { text: "sudo rm -rf / --no-preserve-root".into() }, false));
        assert!(matches!(v, Verdict::Block(_)));
    }

    #[test]
    fn does_not_block_subpaths() {
        let v = check(&planned(Action::Type { text: "rm -rf /tmp/build".into() }, false));
        assert!(matches!(v, Verdict::Review(_)), "{v:?}");
        let v = check(&planned(Action::Type { text: "ls | shuf".into() }, false));
        assert_eq!(v, Verdict::Allow);
    }

    #[test]
    fn reviews_deletes_and_sensitive_actions() {
        assert!(matches!(
            check(&planned(Action::Type { text: "rm -rf build".into() }, false)),
            Verdict::Review(_)
        ));
        assert!(matches!(
            check(&planned(Action::Key { combo: "Shift+Cmd+Backspace".into() }, false)),
            Verdict::Review(_)
        ));
        assert!(matches!(
            check(&planned(Action::Click { at: Some((1.0, 1.0)), button: "left".into(), clicks: 1, target: None }, true)),
            Verdict::Review(_)
        ));
    }

    fn click(target: &str) -> Action {
        Action::Click { at: Some((1.0, 1.0)), button: "left".into(), clicks: 1, target: Some(target.into()) }
    }

    #[test]
    fn clicks_that_cannot_be_undone_are_reviewed() {
        for t in ["Send", "Post", "Delete conversation", "Buy now", "Place order", "Proceed to checkout", "Pay $12.99", "Move to Trash", "Unsubscribe", "Cancel subscription", "Submit application"] {
            assert!(risky_click(t), "{t}");
            assert!(matches!(check(&planned(click(t), false)), Verdict::Review(_)), "{t}");
        }
    }

    #[test]
    fn ordinary_clicks_are_not_reviewed() {
        for t in ["Like", "Reply", "Sign in", "Remove filter", "View job", "Postcard designs", "Payload", "Comment", "Search", "Close", "Cancel", "Sent", "Message"] {
            assert!(!risky_click(t), "{t}");
            assert_eq!(check(&planned(click(t), false)), Verdict::Allow, "{t}");
        }
    }

    #[test]
    fn allows_ordinary_actions() {
        assert_eq!(check(&planned(Action::Type { text: "hello world".into() }, false)), Verdict::Allow);
        assert_eq!(check(&planned(Action::Key { combo: "cmd+c".into() }, false)), Verdict::Allow);
    }
}
