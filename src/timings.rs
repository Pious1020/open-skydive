//! A timing line per action, like freefall's latency clocks: what ran, how
//! (an Accessibility press or the pointer), how long it took and how it
//! ended. Appended to `timings.jsonl` in the data folder;
//! `open-skydive --timings` prints p50/p90 per tool.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;

/// Start a new file past this size (the old one is kept as `.1`).
const MAX_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    /// Unix time in seconds.
    pub at: f64,
    pub live: bool,
    pub tool: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
    pub ms: u64,
    /// How it ended: "ok", "not clicked", "error", "skipped", "cancelled"…
    pub outcome: String,
    /// For clicks: "press" (Accessibility) or "pointer".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

pub fn path() -> PathBuf {
    crate::config::Config::data_dir().join("timings.jsonl")
}

/// The first words of a tool result that say how it ended.
pub fn outcome(result: &str) -> String {
    let r = result.trim_start().to_lowercase();
    for o in ["not clicked", "not moved", "not run", "error", "skipped", "cancelled", "stopped", "held", "blocked"] {
        if r.starts_with(o) {
            return o.to_string();
        }
    }
    if r.starts_with("ok") || r.starts_with("done") {
        return "ok".into();
    }
    r.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty()).unwrap_or("").to_string()
}

pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Append one line. Never fails the action: a write error is only logged.
pub fn record(e: &Entry) {
    if cfg!(test) {
        return;
    }
    let p = path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = std::fs::rename(&p, p.with_extension("jsonl.1"));
    }
    let line = match serde_json::to_string(e) {
        Ok(l) => l,
        Err(err) => return log::warn!("timings: {err}"),
    };
    let r = std::fs::OpenOptions::new().create(true).append(true).open(&p).and_then(|mut f| writeln!(f, "{line}"));
    if let Err(err) = r {
        log::warn!("timings: can't write {}: {err}", p.display());
    }
}

fn pct(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let i = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

/// p50/p90/max per tool (clicks split by how they were done), and how
/// often each outcome came up.
pub fn summary(lines: &str) -> String {
    use std::collections::BTreeMap;
    let mut by: BTreeMap<String, (Vec<u64>, BTreeMap<String, usize>)> = BTreeMap::new();
    let mut n = 0;
    for e in lines.lines().filter_map(|l| serde_json::from_str::<Entry>(l).ok()) {
        n += 1;
        let key = match &e.via {
            Some(v) => format!("{} ({v})", e.tool),
            None => e.tool.clone(),
        };
        let slot = by.entry(key).or_default();
        slot.0.push(e.ms);
        *slot.1.entry(e.outcome).or_default() += 1;
    }
    if n == 0 {
        return "no timings yet".into();
    }
    let mut out = format!("{n} actions\n{:<22} {:>5} {:>7} {:>7} {:>7}  outcomes\n", "tool", "n", "p50 ms", "p90 ms", "max ms");
    for (tool, (mut ms, outcomes)) in by {
        ms.sort_unstable();
        let o: Vec<String> = outcomes.iter().map(|(k, v)| format!("{k} {v}")).collect();
        out.push_str(&format!(
            "{tool:<22} {:>5} {:>7} {:>7} {:>7}  {}\n",
            ms.len(),
            pct(&ms, 0.5),
            pct(&ms, 0.9),
            ms.last().copied().unwrap_or(0),
            o.join(", ")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(tool: &str, ms: u64, outcome: &str, via: Option<&str>) -> String {
        let e = Entry { at: 1.0, live: true, tool: tool.into(), target: String::new(), ms, outcome: outcome.into(), via: via.map(Into::into) };
        serde_json::to_string(&e).unwrap()
    }

    #[test]
    fn outcomes_are_read_from_the_result() {
        assert_eq!(outcome("ok; clicked button “Send”"), "ok");
        assert_eq!(outcome("not clicked: at that point is …"), "not clicked");
        assert_eq!(outcome("error: input control unavailable"), "error");
        assert_eq!(outcome("skipped: \"open Chrome\" was just done"), "skipped");
        assert_eq!(outcome("“View job” is link at x=1, y=2"), "view");
    }

    #[test]
    fn summary_gives_percentiles_per_tool_and_how_clicks_were_done() {
        let lines = [
            e("click", 10, "ok", Some("press")),
            e("click", 30, "ok", Some("press")),
            e("click", 400, "ok", Some("pointer")),
            e("click", 500, "not clicked", Some("pointer")),
            e("scroll", 50, "ok", None),
            "not json".to_string(),
        ]
        .join("\n");
        let s = summary(&lines);
        assert!(s.starts_with("5 actions"), "{s}");
        let press = s.lines().find(|l| l.starts_with("click (press)")).unwrap();
        assert!(press.contains(" 2 ") && press.contains("ok 2"), "{press}");
        let pointer = s.lines().find(|l| l.starts_with("click (pointer)")).unwrap();
        assert!(pointer.contains("not clicked 1") && pointer.contains("500"), "{pointer}");
        assert_eq!(summary(""), "no timings yet");
    }
}
