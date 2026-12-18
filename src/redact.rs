//! Scrub credentials from text before it is shown or logged.
//!
//! Provider gateways sometimes echo the request back in an error: the key in
//! a `?key=` query, an `Authorization: Bearer …` header, or the raw key in a
//! message. `redact` replaces every key this app has loaded and common token
//! shapes with `[redacted]`, and keeps the rest (status codes, error types,
//! plain messages) so errors stay useful. Ported from freefall's redact.py.

use parking_lot::RwLock;

pub const MARK: &str = "[redacted]";
/// Shorter values are not keys and would scrub ordinary words.
const MIN_SECRET: usize = 8;
/// Shorter values after `key=` or `Bearer` are not tokens ("key: Enter").
const MIN_VALUE: usize = 6;

static KNOWN: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// Prefixes that only ever start a credential.
const PREFIXES: &[&str] = &[
    "sk-", "sk_", "AIza", "ghp_", "gho_", "ghs_", "ghu_", "github_pat_", "xoxb-", "xoxp-", "hf_", "glpat-",
    "AKIA", "ya29.", "gsk_", "xai-", "pplx-", "r8_", "nvapi-",
];
/// Field names whose value is a secret: `key=…`, `"api_key": "…"`, `x-goog-api-key: …`.
const FIELDS: &[&str] = &[
    "key", "api_key", "apikey", "api-key", "access_token", "refresh_token", "token", "secret", "client_secret",
    "password", "passwd", "authorization",
];

/// Remember a key this app loaded so it is scrubbed wherever it shows up.
pub fn remember(key: &str) {
    let k = key.trim();
    // Placeholder keys for local servers ("lm-studio", "ollama") are
    // ordinary words: scrubbing them would mangle messages.
    if k.len() < MIN_SECRET || !looks_secret(k) {
        return;
    }
    let mut known = KNOWN.write();
    if !known.iter().any(|x| x == k) {
        known.push(k.to_string());
    }
}

pub fn redact(text: &str) -> String {
    let mut s = text.to_string();
    for k in KNOWN.read().iter() {
        if s.contains(k.as_str()) {
            s = s.replace(k.as_str(), MARK);
        }
    }
    let s = apply(&s, schemes(&s));
    let s = apply(&s, fields(&s));
    let s = apply(&s, prefixed(&s));
    apply(&s, url_credentials(&s))
}

/// A token, not a word: it has a digit, or it is long.
fn looks_secret(v: &str) -> bool {
    v.len() >= 16 || (v.len() >= MIN_VALUE && v.bytes().any(|c| c.is_ascii_digit()))
}

fn is_tok(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"._~+/=-".contains(&c)
}

/// Where a field value ends: whitespace, a quote, or a separator.
fn value_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && !b[i].is_ascii_whitespace() && !b"\"',;&}<>)".contains(&b[i]) {
        i += 1;
    }
    i
}

/// Starts of `word` in `lower` that are not the tail of a longer word.
fn starts<'a>(lower: &'a str, word: &'a str) -> impl Iterator<Item = usize> + 'a {
    let b = lower.as_bytes();
    lower
        .match_indices(word)
        .map(|(i, _)| i)
        .filter(move |&i| i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
}

/// `Bearer <token>`, `Basic <token>`.
fn schemes(s: &str) -> Vec<(usize, usize)> {
    let lower = s.to_ascii_lowercase();
    let b = s.as_bytes();
    let mut spans = Vec::new();
    for scheme in ["bearer", "basic"] {
        for p in starts(&lower, scheme) {
            let mut t = p + scheme.len();
            if t >= b.len() || !b[t].is_ascii_whitespace() {
                continue;
            }
            while t < b.len() && b[t].is_ascii_whitespace() {
                t += 1;
            }
            let mut e = t;
            while e < b.len() && is_tok(b[e]) {
                e += 1;
            }
            if looks_secret(&s[t..e]) {
                spans.push((t, e));
            }
        }
    }
    spans
}

/// `key=…`, `"api_key": "…"`, `Authorization: Token …`.
fn fields(s: &str) -> Vec<(usize, usize)> {
    let lower = s.to_ascii_lowercase();
    let b = s.as_bytes();
    let mut spans = Vec::new();
    for name in FIELDS {
        for p in starts(&lower, name) {
            let mut j = p + name.len();
            if j < b.len() && (b[j] == b'"' || b[j] == b'\'') {
                j += 1;
            }
            while j < b.len() && b[j] == b' ' {
                j += 1;
            }
            if j >= b.len() || !(b[j] == b'=' || b[j] == b':') {
                continue;
            }
            j += 1;
            while j < b.len() && (b[j] == b' ' || b[j] == b'"' || b[j] == b'\'') {
                j += 1;
            }
            let rest = &lower[j..];
            if rest.starts_with(MARK) || rest.starts_with("bearer ") || rest.starts_with("basic ") {
                continue;
            }
            // Any other scheme ("Token abc…") cannot be told from the token:
            // nothing of an Authorization value survives.
            let e = if *name == "authorization" {
                lower[j..].find(['\n', '"', '\'', ',']).map_or(b.len(), |n| j + n)
            } else {
                value_end(b, j)
            };
            // Authorization values go whatever they look like; other
            // fields only when the value looks like a token ("key: Escape"
            // and "token: expired" are words).
            if e > j && (*name == "authorization" || looks_secret(&s[j..e])) {
                spans.push((j, e));
            }
        }
    }
    spans
}

/// Tokens with a credential prefix, and JWTs.
fn prefixed(s: &str) -> Vec<(usize, usize)> {
    let b = s.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if !(b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'-' || b[i] == b'.') {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && (b[i].is_ascii_alphanumeric() || b"_-.".contains(&b[i])) {
            i += 1;
        }
        let tok = &s[start..i];
        let jwt = tok.starts_with("eyJ") && tok.matches('.').count() == 2 && tok.len() >= 30;
        if jwt || (tok.len() >= 20 && PREFIXES.iter().any(|p| tok.starts_with(p))) {
            spans.push((start, i));
        }
    }
    spans
}

/// `user:password@` in a URL (a proxy URL in a connection error).
fn url_credentials(s: &str) -> Vec<(usize, usize)> {
    let b = s.as_bytes();
    let mut spans = Vec::new();
    for (p, _) in s.match_indices("://") {
        let start = p + 3;
        let mut end = start;
        while end < b.len() && !b[end].is_ascii_whitespace() && !b"\"'<>".contains(&b[end]) {
            end += 1;
        }
        let tok = &s[start..end];
        if tok.starts_with(MARK) {
            continue;
        }
        // "user:pass@host": a colon before any "/" and an "@" after it. The
        // password may hold "/" or "@", so up to the last "@". A path or
        // query with "@" in it (medium.com/@user, ?email=a@b.c) is not this.
        let at = match (tok.find(':'), tok.find(['/', '?', '#']), tok.rfind('@')) {
            (Some(c), slash, Some(at))
                if slash.is_none_or(|sl| c < sl)
                    && at > c
                    // host:port/path@x is a port, not a password
                    && !tok[c + 1..slash.unwrap_or(tok.len())].bytes().all(|b| b.is_ascii_digit()) =>
            {
                Some(at)
            }
            // "user@host" with no password: the "@" before the path.
            (_, slash, _) => tok[..slash.unwrap_or(tok.len())].rfind('@'),
        };
        if let Some(at) = at.filter(|&a| a > 0) {
            spans.push((start, start + at));
        }
    }
    spans
}

fn apply(s: &str, mut spans: Vec<(usize, usize)>) -> String {
    if spans.is_empty() {
        return s.to_string();
    }
    spans.sort_unstable();
    let mut out = String::with_capacity(s.len());
    let mut at = 0;
    for (a, e) in spans {
        if a < at {
            continue;
        }
        out.push_str(&s[at..a]);
        out.push_str(MARK);
        at = e;
    }
    out.push_str(&s[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_keys_this_app_loaded() {
        remember("loaded-key-7f3a9c1e");
        let out = redact("403: API key loaded-key-7f3a9c1e is not valid");
        assert_eq!(out, "403: API key [redacted] is not valid");
        remember("short");
        remember("lm-studio");
        assert_eq!(redact("start lm-studio first"), "start lm-studio first");
        assert_eq!(redact("a short note"), "a short note");
    }

    #[test]
    fn scrubs_token_shapes_providers_echo_back() {
        let cases = [
            ("Authorization: Bearer abcDEF123456789", "Authorization: Bearer [redacted]"),
            ("GET /v1?key=AbC123xyz789&alt=sse failed", "GET /v1?key=[redacted]&alt=sse failed"),
            (r#"{"api_key": "abcd1234efgh"}"#, r#"{"api_key": "[redacted]"}"#),
            ("x-goog-api-key: q1w2e3r4t5y6", "x-goog-api-key: [redacted]"),
            ("Authorization: Token abc123def456", "Authorization: [redacted]"),
            ("bad key AIzaSyA1b2C3d4E5f6G7h8I9j0KlmnopQRSTuv", "bad key [redacted]"),
            ("key sk-proj-AAAAAAAAAAAAAAAAAAAAAAAA rejected", "key [redacted] rejected"),
            ("proxy http://user:p@ss/w0rd@proxy.local:8080 down", "proxy http://[redacted]@proxy.local:8080 down"),
        ];
        for (text, want) in cases {
            assert_eq!(redact(text), want, "{text}");
        }
    }

    #[test]
    fn keeps_ordinary_error_text() {
        for text in [
            "model server returned 429 Too Many Requests: quota exceeded",
            "monkey=banana12345 and turkey: sandwich",
            "max_tokens=4096 is over the token limit",
            "press key: Enter",
            "https://generativelanguage.googleapis.com/v1beta/models",
            "the session ended: deadline exceeded",
            "basic settings are wrong",
            "GET http://localhost:8080/a@b failed",
            "invalid token: expired",
            "press key: Escape",
            "see https://medium.com/@user/post and https://x.com/a?email=me@x.com",
        ] {
            assert_eq!(redact(text), text);
        }
    }
}
