//! Weekly active-time accounting: time spent acting or listening counts
//! towards an optional weekly cap (`[usage] weekly_limit_hours`).
//!
//! Stored as `usage.json`: `{"2026-W51": 1234.5, ...}` (seconds per ISO week).

use crate::config::Config;
use chrono::Datelike;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

pub struct Usage {
    path: PathBuf,
    weeks: Mutex<BTreeMap<String, f64>>,
    active_since: Mutex<Option<Instant>>,
}

pub fn week_key(date: chrono::NaiveDate) -> String {
    let w = date.iso_week();
    format!("{}-W{:02}", w.year(), w.week())
}

fn this_week() -> String {
    week_key(chrono::Local::now().date_naive())
}

impl Usage {
    pub fn load() -> Self {
        let path = Config::data_dir().join("usage.json");
        let weeks = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        Self {
            path,
            weeks: Mutex::new(weeks),
            active_since: Mutex::new(None),
        }
    }

    /// Start counting (idempotent).
    pub fn begin(&self) {
        let mut a = self.active_since.lock();
        if a.is_none() {
            *a = Some(Instant::now());
        }
    }

    /// Stop counting and persist.
    pub fn end(&self) {
        let started = self.active_since.lock().take();
        if let Some(t) = started {
            self.add(t.elapsed().as_secs_f64());
        }
    }

    fn add(&self, secs: f64) {
        let mut w = self.weeks.lock();
        *w.entry(this_week()).or_insert(0.0) += secs;
        // Keep a year of history.
        while w.len() > 53 {
            let first = w.keys().next().cloned();
            if let Some(k) = first {
                w.remove(&k);
            }
        }
        let text = serde_json::to_string_pretty(&*w).unwrap_or_default();
        drop(w);
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&self.path, text) {
            log::warn!("could not save usage: {e}");
        }
    }

    /// Hours used this week, including the running stretch.
    pub fn hours_this_week(&self) -> f32 {
        let stored = self.weeks.lock().get(&this_week()).copied().unwrap_or(0.0);
        let live = self
            .active_since
            .lock()
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        ((stored + live) / 3600.0) as f32
    }

    pub fn over_limit(&self, limit_hours: f32) -> bool {
        limit_hours > 0.0 && self.hours_this_week() >= limit_hours
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_week_keys() {
        let d = chrono::NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        assert_eq!(week_key(d), "2026-W51");
        // Jan 1 2027 is a Friday: still ISO week 53 of 2026.
        let d = chrono::NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
        assert_eq!(week_key(d), "2026-W53");
    }
}
