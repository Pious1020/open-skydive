//! Mistakes the agent made, kept between sessions so it stops repeating them.
//!
//! When something goes wrong in a recognisable way (clicks on a named
//! element that changed nothing, `done` said before the task showed on
//! screen, a click aimed at the wrong element), a short note is recorded
//! against the app it happened in. The same mistake again raises its count.
//! The most frequent and recent notes go into the next session's prompt.
//! The user can also teach it directly ("note this down"): the model saves
//! that with the `remember` tool, and it goes into every later prompt ahead
//! of the automatic notes.
//! The file is `lessons.json` next to the config; delete it to start over.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lesson {
    /// The app in front when it happened ("" when unknown).
    pub app: String,
    /// What to do differently, written to the model.
    pub note: String,
    /// How many times this happened.
    pub count: u32,
    /// Unix seconds of the last time.
    pub last: u64,
    /// Saved because the user asked (the `remember` tool), not noticed by
    /// the agent. Kept ahead of mistakes and shown first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub taught: bool,
}

/// A recognisable mistake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mistake {
    /// Clicks on this element changed nothing, twice.
    DeadClick { target: String },
    /// A click aimed at this element landed on something else.
    Misaimed { target: String },
    /// `done` was said while the last step was doubtful.
    EarlyDone,
}

impl Mistake {
    fn note(&self) -> String {
        match self {
            Mistake::DeadClick { target } => format!(
                "Clicking \u{201c}{target}\u{201d} has done nothing before: check it is enabled and visible, or use \
                 its keyboard shortcut or menu item instead of clicking it again."
            ),
            Mistake::Misaimed { target } => format!(
                "Your point for \u{201c}{target}\u{201d} has been off before: give its exact label in target and aim \
                 at the middle of it."
            ),
            Mistake::EarlyDone => {
                "You have called done too early here: before done, see the result on screen (the sent message, \
                 the open page)."
                    .into()
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct Lessons {
    list: Vec<Lesson>,
    path: Option<PathBuf>,
}

impl Lessons {
    /// Kept at most; the least used and oldest go first.
    const KEEP: usize = 60;
    /// Given to the model at most.
    const SHOW: usize = 8;
    /// What the user taught, shown at most.
    const SHOW_TAUGHT: usize = 12;
    /// Longest note the user can have saved, in characters.
    const NOTE_MAX: usize = 300;

    pub fn file() -> PathBuf {
        crate::config::Config::dir().join("lessons.json")
    }

    /// Read from `path` (missing or broken file: start empty).
    pub fn load(path: &Path) -> Self {
        let list = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Vec<Lesson>>(&t).ok())
            .unwrap_or_default();
        Self { list, path: Some(path.to_path_buf()) }
    }

    /// Note a mistake in `app` at `now` (unix seconds) and save.
    pub fn record(&mut self, app: &str, mistake: &Mistake, now: u64) {
        let note = mistake.note();
        match self.list.iter_mut().find(|l| l.app == app && l.note == note) {
            Some(l) => {
                l.count += 1;
                l.last = now;
            }
            None => self.list.push(Lesson { app: app.to_string(), note, count: 1, last: now, taught: false }),
        }
        self.trim();
        log::info!("lessons: {mistake:?} in {app:?}");
        self.save();
    }

    /// Save something the user asked to be remembered, in `app`. Returns
    /// the tool result for the model.
    pub fn teach(&mut self, app: &str, note: &str, now: u64) -> String {
        let note: String = note.split_whitespace().collect::<Vec<_>>().join(" ");
        if note.is_empty() {
            return "Nothing saved: the note was empty.".into();
        }
        let note = if note.chars().count() > Self::NOTE_MAX {
            note.chars().take(Self::NOTE_MAX).collect::<String>() + "\u{2026}"
        } else {
            note
        };
        if let Some(l) = self.list.iter_mut().find(|l| l.taught && l.note.eq_ignore_ascii_case(&note)) {
            l.last = now;
            self.save();
            return "Already saved; it is in your instructions for every session.".into();
        }
        self.list.push(Lesson { app: app.to_string(), note, count: 1, last: now, taught: true });
        self.trim();
        log::info!("lessons: taught in {app:?}");
        self.save();
        "Saved. It will be in your instructions in every later session. Tell the user in a few words.".into()
    }

    /// Keep at most KEEP: what the user taught first, then the most
    /// repeated and recent mistakes.
    fn trim(&mut self) {
        if self.list.len() > Self::KEEP {
            self.list.sort_by(|a, b| b.taught.cmp(&a.taught).then(b.count.cmp(&a.count)).then(b.last.cmp(&a.last)));
            self.list.truncate(Self::KEEP);
        }
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match serde_json::to_string_pretty(&self.list) {
            Ok(t) => {
                if let Err(e) = std::fs::write(path, t) {
                    log::warn!("lessons: can't save {}: {e}", path.display());
                }
            }
            Err(e) => log::warn!("lessons: {e}"),
        }
    }

    /// The prompt section: the most repeated and recent lessons.
    pub fn prompt(&self) -> String {
        if self.list.is_empty() {
            return String::new();
        }
        let at = |l: &Lesson| if l.app.is_empty() { String::new() } else { format!("In {}: ", l.app) };
        let mut s = String::new();
        let mut taught: Vec<&Lesson> = self.list.iter().filter(|l| l.taught).collect();
        if !taught.is_empty() {
            taught.sort_by_key(|l| std::cmp::Reverse(l.last));
            s.push_str("\n\nWhat the user taught you (follow it):\n");
            for l in taught.into_iter().take(Self::SHOW_TAUGHT) {
                s.push_str(&format!("- {}{}\n", at(l), l.note));
            }
        }
        let mut list: Vec<&Lesson> = self.list.iter().filter(|l| !l.taught).collect();
        if !list.is_empty() {
            list.sort_by(|a, b| b.count.cmp(&a.count).then(b.last.cmp(&a.last)));
            s.push_str("\n\nLessons from earlier sessions (mistakes not to repeat):\n");
            for l in list.into_iter().take(Self::SHOW) {
                let times = if l.count > 1 { format!(" ({} times)", l.count) } else { String::new() };
                s.push_str(&format!("- {}{}{times}\n", at(l), l.note));
            }
        }
        s
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Record a mistake in the app in front, in the lessons file.
pub fn note(mistake: Mistake) {
    // Tests must never write into the user's real lessons.
    if cfg!(test) {
        return;
    }
    let app = crate::apps::front().unwrap_or_default();
    Lessons::load(&Lessons::file()).record(&app, &mistake, now());
}

/// Save what the user asked to be remembered (the `remember` tool).
pub fn remember(note: &str) -> String {
    if cfg!(test) {
        return "Saved.".into();
    }
    let app = crate::apps::front().unwrap_or_default();
    Lessons::load(&Lessons::file()).teach(&app, note, now())
}

/// The lessons section for a system prompt.
pub fn prompt() -> String {
    Lessons::load(&Lessons::file()).prompt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("osd-lessons-{}-{name}.json", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn a_repeated_mistake_counts_up_and_survives_a_restart() {
        let path = temp("repeat");
        let mut l = Lessons::load(&path);
        assert_eq!(l.prompt(), "", "nothing learned yet: nothing in the prompt");
        let dead = Mistake::DeadClick { target: "Polish".into() };
        l.record("Google Chrome", &dead, 100);
        l.record("Google Chrome", &dead, 200);
        l.record("Mail", &Mistake::EarlyDone, 150);
        let again = Lessons::load(&path);
        assert_eq!(again.list.len(), 2);
        let p = again.prompt();
        let chrome = p.find("In Google Chrome: Clicking “Polish”").expect("the dead click is noted");
        assert!(p.contains("(2 times)"));
        assert!(chrome < p.find("In Mail:").unwrap(), "the most repeated first");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_prompt_and_the_file_stay_small() {
        let path = temp("small");
        let mut l = Lessons::load(&path);
        for i in 0..100 {
            l.record("App", &Mistake::Misaimed { target: format!("Button {i}") }, i);
        }
        l.record("App", &Mistake::Misaimed { target: "Button 3".into() }, 500);
        assert!(l.list.len() <= Lessons::KEEP);
        let p = l.prompt();
        assert_eq!(p.matches("\n- ").count(), Lessons::SHOW);
        assert!(p.contains("“Button 3”"), "a repeated one is kept and shown");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn what_the_user_teaches_comes_first_and_is_kept() {
        let path = temp("taught");
        let mut l = Lessons::load(&path);
        for i in 0..100 {
            l.record("App", &Mistake::Misaimed { target: format!("Button {i}") }, 1000 + i);
        }
        let how = "To expand a LinkedIn post, move the mouse onto \u{201c}more\u{201d} first, then click.";
        assert!(l.teach("Google Chrome", how, 5).starts_with("Saved"));
        assert!(l.teach("Google Chrome", &format!("  {how} "), 6).starts_with("Already"), "the same note again is not a second one");
        assert!(l.teach("", "   ", 7).starts_with("Nothing"), "an empty note is not saved");
        let again = Lessons::load(&path);
        let p = again.prompt();
        let taught = p.find("What the user taught you").expect("a section for what the user taught");
        assert!(p.contains(how), "kept although 100 newer mistakes were recorded");
        assert!(taught < p.find("mistakes not to repeat").unwrap(), "the user's own words come first");
        assert_eq!(p.matches(how).count(), 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_broken_file_starts_empty() {
        let path = temp("broken");
        std::fs::write(&path, "not json").unwrap();
        assert!(Lessons::load(&path).list.is_empty());
        let _ = std::fs::remove_file(&path);
    }
}
