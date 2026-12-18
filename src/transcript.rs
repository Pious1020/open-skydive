//! Text-only session transcripts (JSON Lines). What was asked, said and
//! done, plus the model's text notes about the screen. Never images, video
//! or audio.
//!
//! One file per conversation: `transcripts/2026-12-14T13-20-00.jsonl`, lines
//! like `{"t":"2026-12-14T13:20:01Z","role":"user","text":"..."}`. The file
//! is created on the first line, so empty sessions leave nothing behind.
//! The chat window lists these files as past conversations and can reopen
//! one to continue it.

use crate::config::Config;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub struct Transcript {
    enabled: bool,
    path: Option<PathBuf>,
    file: Option<File>,
}

/// One line of a transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub role: String,
    pub text: String,
}

/// A past conversation, for the chat sidebar.
#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub path: PathBuf,
    pub title: String,
    pub modified: SystemTime,
}

pub fn dir() -> PathBuf {
    Config::data_dir().join("transcripts")
}

impl Transcript {
    pub fn new(enabled: bool) -> Self {
        Self { enabled, path: None, file: None }
    }

    /// Continue an existing conversation file.
    pub fn resume(enabled: bool, path: &Path) -> Self {
        Self { enabled, path: Some(path.to_path_buf()), file: None }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn log(&mut self, role: &str, text: &str) {
        if !self.enabled || text.trim().is_empty() {
            return;
        }
        if self.file.is_none() {
            let path = self.path.clone().unwrap_or_else(|| {
                let name = chrono::Local::now().format("%Y-%m-%dT%H-%M-%S.jsonl").to_string();
                dir().join(name)
            });
            let opened = std::fs::create_dir_all(dir())
                .and_then(|_| OpenOptions::new().create(true).append(true).open(&path))
                .map_err(|e| log::warn!("transcript disabled: {e}"))
                .ok();
            if opened.is_none() {
                self.enabled = false;
                return;
            }
            self.file = opened;
            self.path = Some(path);
        }
        let Some(f) = self.file.as_mut() else { return };
        let line = serde_json::json!({
            "t": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            "role": role,
            "text": text,
        });
        let _ = writeln!(f, "{line}");
    }
}

pub fn read(path: &Path) -> Vec<Line> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    text.lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| {
            Some(Line {
                role: v.get("role")?.as_str()?.to_string(),
                text: v.get("text")?.as_str()?.to_string(),
            })
        })
        .collect()
}

/// Past conversations, newest first. Files without a user message are skipped.
pub fn list() -> Vec<SessionInfo> {
    let Ok(entries) = std::fs::read_dir(dir()) else { return Vec::new() };
    let mut out: Vec<SessionInfo> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|path| {
            let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
            let title = title_of(&path)?;
            Some(SessionInfo { path, title, modified })
        })
        .collect();
    out.sort_by_key(|s| std::cmp::Reverse(s.modified));
    out
}

/// The first thing the user said, on one line.
fn title_of(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let first = text
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|v| v.get("role").and_then(|r| r.as_str()) == Some("user"))?;
    let t = first.get("text")?.as_str()?.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(if t.chars().count() > 60 { format!("{}…", t.chars().take(58).collect::<String>()) } else { t })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_and_lines_round_trip() {
        let d = std::env::temp_dir().join(format!("osk-tr-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("a.jsonl");
        let mut t = Transcript::resume(true, &p);
        t.log("system", "hello");
        t.log("user", "Open   TextEdit\nplease");
        t.log("assistant", "Done.");
        assert_eq!(title_of(&p).as_deref(), Some("Open TextEdit please"));
        let lines = read(&p);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[2], Line { role: "assistant".into(), text: "Done.".into() });
        std::fs::remove_dir_all(d).ok();
    }
}
