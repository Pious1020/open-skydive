//! Rules for opening links, ported from freefall's open_links.py. No DNS,
//! network calls or app lookup.
//!
//! - `link_error`: what `open_url` refuses. Only http, https and mailto open:
//!   `file:`, `ssh:`, `smb:` or an app's own scheme would hand control to
//!   another program, and a page can talk the model into asking for one.
//!   Credentials in the host (`https://bank.com@evil.io`) and broken
//!   addresses are refused too.
//! - `web_link`: a bare name the user said ("github.com") becomes an https
//!   link only when its top-level domain is real, so "notes.app",
//!   "budget.csv" or "com.apple.Notes" stay names.

pub const REFUSED: &str = "refused: only http, https and mailto links open (not files or other apps' schemes)";
pub const INVALID: &str = "refused: not a valid address; check it and encode spaces as %20";

const TLDS: &str = include_str!("tlds.txt");

fn real_tld(tld: &str) -> bool {
    let tld = tld.to_ascii_lowercase();
    TLDS.lines().filter(|l| !l.starts_with('#')).flat_map(str::split_whitespace).any(|t| t == tld)
}

/// The scheme of `s`, lower-cased. `localhost:3000` and `x.com:8080/a`
/// are a host and port, not a scheme.
fn scheme_of(s: &str) -> Option<String> {
    let i = s.find(':')?;
    let head = &s[..i];
    let ok = head.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && head.bytes().all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c));
    if !ok {
        return None;
    }
    let rest = &s[i + 1..];
    let port = rest.split(['/', '?', '#']).next().unwrap_or("");
    if !rest.starts_with("//") && !port.is_empty() && port.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(head.to_ascii_lowercase())
}

/// Why `open_url` must not open `url`, or None. A bare host is read as https.
pub fn link_error(url: &str) -> Option<&'static str> {
    let u = url.trim();
    if u.is_empty() {
        return Some(INVALID);
    }
    let scheme = scheme_of(u);
    match scheme.as_deref() {
        Some("http" | "https" | "mailto") | None => {}
        Some(_) => return Some(REFUSED),
    }
    let bad_char = |c: char| c.is_whitespace() || c.is_control() || "\\\"<>`".contains(c);
    let b = u.as_bytes();
    let bad_escape = b
        .iter()
        .enumerate()
        .any(|(i, &c)| c == b'%' && !(b.get(i + 1).is_some_and(u8::is_ascii_hexdigit) && b.get(i + 2).is_some_and(u8::is_ascii_hexdigit)));
    if u.chars().any(bad_char) || bad_escape {
        return Some(INVALID);
    }
    if scheme.as_deref() == Some("mailto") {
        return mailto_error(&u[7..]);
    }
    let rest = match scheme {
        Some(_) => match u.split_once("://") {
            Some((_, r)) => r,
            None => return Some(INVALID),
        },
        None => u,
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    // user@host shows one site and opens another; % in a host hides one.
    if host.is_empty() || host.contains('@') || host.contains('%') {
        return Some(INVALID);
    }
    let (name, port) = match host.strip_prefix('[') {
        Some(v6) => match v6.split_once(']') {
            Some((_, after)) => ("[v6]", after.strip_prefix(':')),
            None => return Some(INVALID),
        },
        None => match host.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (host, None),
        },
    };
    let name_ok = name == "[v6]" || (!name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c)));
    let port_ok = port.is_none_or(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n > 0));
    if !name_ok || !port_ok {
        return Some(INVALID);
    }
    None
}

/// A mail draft: addresses and the ordinary fields only, never a mail
/// client's own options.
fn mailto_error(rest: &str) -> Option<&'static str> {
    if rest.starts_with("//") || rest.contains('#') {
        return Some(INVALID);
    }
    let (to, query) = rest.split_once('?').unwrap_or((rest, ""));
    let address = |a: &str| {
        let Some((local, domain)) = a.split_once('@') else { return false };
        !local.is_empty()
            && !local.contains(['/', ':', ';', '?', '&', '@'])
            && !domain.is_empty()
            && domain.bytes().all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
    };
    if !to.is_empty() && !to.split(',').all(|a| address(a.trim())) {
        return Some(INVALID);
    }
    let fields_ok = query.is_empty()
        || query.split('&').all(|f| {
            f.split_once('=').is_some_and(|(k, _)| ["subject", "body", "cc", "bcc"].contains(&k.to_ascii_lowercase().as_str()))
        });
    if !fields_ok {
        return Some(INVALID);
    }
    None
}

/// `name` as an https link when it is a web address the user said: an
/// explicit http(s) link, or a bare host with a real top-level domain.
pub fn web_link(name: &str) -> Option<String> {
    let name = name.trim();
    if matches!(scheme_of(name).as_deref(), Some("http" | "https")) {
        return link_error(name).is_none().then(|| name.to_string());
    }
    if scheme_of(name).is_some() {
        return None;
    }
    let host = name.split(['/', '#', '?']).next().unwrap_or("");
    let (domain, port) = host.split_once(':').unwrap_or((host, ""));
    let lower = domain.to_ascii_lowercase();
    // Bundle ids and file names, not web addresses (.md and .app are real TLDs).
    let local = (["com.", "org.", "net.", "io."].iter().any(|p| lower.starts_with(p)) && lower.matches('.').count() >= 2)
        || [
            ".app", ".exe", ".txt", ".md", ".pdf", ".docx", ".xlsx", ".csv", ".zip", ".png", ".jpg", ".py", ".sh", ".rs",
            ".pl", ".java", ".mov", ".run", ".so", ".dmg", ".pkg", ".json", ".log",
        ]
            .iter()
            .any(|s| lower.ends_with(s));
    let labels: Vec<&str> = lower.split('.').collect();
    let shaped = labels.len() >= 2
        && labels.iter().all(|l| {
            (1..=63).contains(&l.len())
                && l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                && !l.starts_with('-')
                && !l.ends_with('-')
        })
        && labels.last().is_some_and(|t| t.len() >= 2 && t.bytes().all(|c| c.is_ascii_alphabetic()));
    let port_ok = port.is_empty() || port.bytes().all(|c| c.is_ascii_digit());
    if local || !shaped || !port_ok || !real_tld(labels.last().unwrap_or(&"")) {
        return None;
    }
    let link = format!("https://{name}");
    link_error(&link).is_none().then_some(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_only_web_and_mail_links() {
        for ok in [
            "https://github.com/Rikinshah787/open-skydive",
            "http://localhost:3000/a?b=c",
            "x.com",
            "localhost:8080",
            "news.ycombinator.com/item?id=1",
            "https://[::1]:8080/",
            "mailto:a@b.com?subject=Hi%20there&body=x",
            "mailto:a@b.com,c@d.org",
            "https://example.com/a%20b",
        ] {
            assert_eq!(link_error(ok), None, "{ok}");
        }
        for (bad, why) in [
            ("file:///etc/passwd", REFUSED),
            ("ssh://host", REFUSED),
            ("smb://server/share", REFUSED),
            ("javascript:alert(1)", REFUSED),
            ("x-apple.systempreferences:com.apple.preference.security", REFUSED),
            ("vnc://10.0.0.2", REFUSED),
            ("https://bank.com@evil.io/login", INVALID),
            ("https://exa mple.com", INVALID),
            ("https://example.com/%zz", INVALID),
            ("https://", INVALID),
            ("https://example.com:0/", INVALID),
            ("mailto://a@b.com", INVALID),
            ("mailto:a@b.com?attach=/etc/passwd", INVALID),
            ("", INVALID),
        ] {
            assert_eq!(link_error(bad), Some(why), "{bad}");
        }
    }

    #[test]
    fn bare_names_become_links_only_with_a_real_domain() {
        assert_eq!(web_link("github.com").as_deref(), Some("https://github.com"));
        assert_eq!(web_link("YouTube.com/watch?v=Ab1").as_deref(), Some("https://YouTube.com/watch?v=Ab1"));
        assert_eq!(web_link("localhost.dev:3000").as_deref(), Some("https://localhost.dev:3000"));
        assert_eq!(web_link("https://x.com/home").as_deref(), Some("https://x.com/home"));
        for name in ["notes.app", "budget.csv", "readme.md", "main.py", "run.sh", "lib.rs", "com.apple.Notes", "slack", "foo.notatld", "file:///x", "a..com"] {
            assert_eq!(web_link(name), None, "{name}");
        }
    }
}
