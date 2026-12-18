//! Skills: reusable instructions the agent loads when a task calls for them.
//!
//! A skill is a folder `<config dir>/skills/<name>/` holding a `SKILL.md`
//! (the same format as Claude skills: a `---` frontmatter block with `name:`
//! and `description:`, then Markdown instructions) and, optionally, any other
//! files it refers to. Only names and descriptions go into the system prompt;
//! the model calls `use_skill` to read a skill's instructions (and its files)
//! when it needs them.
//!
//! Open Skydive ships a set of skills (the repo's `skills/` folder) that are
//! copied in on first start. Installed bundled skills are remembered in
//! `skills/.bundled`, so one the user deleted is not brought back.

use crate::config::{Config, SkillsConfig};
use crate::llm::ToolSpec;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};

/// The tool the model calls to load a skill.
pub const TOOL: &str = "use_skill";
const MARKER: &str = ".bundled";
/// Longest file `use_skill` returns, in characters.
const MAX_FILE_CHARS: usize = 60_000;
/// Longest description shown in the system prompt.
const MAX_DESC_CHARS: usize = 240;

/// Skills shipped with the app: (folder name, SKILL.md).
const BUNDLED: &[(&str, &str)] = &[
    ("recovering", include_str!("../skills/recovering/SKILL.md")),
    ("browser", include_str!("../skills/browser/SKILL.md")),
    ("email", include_str!("../skills/email/SKILL.md")),
    ("calendar", include_str!("../skills/calendar/SKILL.md")),
    ("files", include_str!("../skills/files/SKILL.md")),
    ("research", include_str!("../skills/research/SKILL.md")),
    ("forms", include_str!("../skills/forms/SKILL.md")),
    ("messaging", include_str!("../skills/messaging/SKILL.md")),
    ("writing", include_str!("../skills/writing/SKILL.md")),
    ("spreadsheets", include_str!("../skills/spreadsheets/SKILL.md")),
    ("shopping-and-booking", include_str!("../skills/shopping-and-booking/SKILL.md")),
    ("macos", include_str!("../skills/macos/SKILL.md")),
    ("linkedin", include_str!("../skills/linkedin/SKILL.md")),
];

#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    /// The skill's name (from the frontmatter, else the folder name).
    pub name: String,
    pub description: String,
    /// The skill's folder.
    pub dir: PathBuf,
    pub enabled: bool,
}

/// `<config dir>/skills`.
pub fn root() -> PathBuf {
    Config::dir().join("skills")
}

// ----------------------------------------------------------------------
// SKILL.md parsing
// ----------------------------------------------------------------------

#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    pub name: Option<String>,
    pub description: Option<String>,
    /// The Markdown after the frontmatter.
    pub body: String,
}

/// Split a SKILL.md into frontmatter fields and body. Tolerates a BOM, CRLF
/// line endings, quoted values, `>`/`|` block scalars and a missing
/// frontmatter (then the description is the first paragraph of text).
pub fn parse(text: &str) -> Parsed {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let trimmed = text.trim_start();
    let mut out = Parsed::default();

    let after_open = trimmed.strip_prefix("---").filter(|r| r.starts_with('\n') || r.is_empty());
    let Some(rest) = after_open else {
        out.body = trimmed.to_string();
        out.description = first_paragraph(&out.body);
        return out;
    };
    let rest = rest.strip_prefix('\n').unwrap_or(rest);
    // The frontmatter ends at a line that is exactly `---` (or `...`).
    let mut front = Vec::new();
    let mut body_start = None;
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        let l = line.trim_end();
        if l == "---" || l == "..." {
            body_start = Some(offset + line.len());
            break;
        }
        front.push(line.trim_end_matches('\n'));
        offset += line.len();
    }
    let Some(start) = body_start else {
        // Unclosed frontmatter: treat the whole file as body.
        out.body = trimmed.to_string();
        out.description = first_paragraph(&out.body);
        return out;
    };
    out.body = rest[start..].trim_start_matches('\n').to_string();

    let mut i = 0;
    while i < front.len() {
        let line = front[i];
        i += 1;
        if line.starts_with([' ', '\t']) || line.trim_start().starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else { continue };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        let value = if value.starts_with(['>', '|']) {
            // Block scalar: the indented lines that follow.
            let folded = value.starts_with('>');
            let mut lines = Vec::new();
            while i < front.len() && (front[i].starts_with([' ', '\t']) || front[i].trim().is_empty()) {
                lines.push(front[i].trim());
                i += 1;
            }
            let sep = if folded { " " } else { "\n" };
            lines.into_iter().filter(|l| !l.is_empty()).collect::<Vec<_>>().join(sep)
        } else {
            // Plain value, possibly continued on indented lines.
            let mut v = unquote(value);
            while i < front.len() && front[i].starts_with([' ', '\t']) && !front[i].trim().is_empty() {
                v.push(' ');
                v.push_str(front[i].trim());
                i += 1;
            }
            v
        };
        let value = value.trim().to_string();
        if value.is_empty() {
            continue;
        }
        match key.as_str() {
            "name" => out.name = Some(value),
            "description" => out.description = Some(value),
            _ => {}
        }
    }
    if out.description.is_none() {
        out.description = first_paragraph(&out.body);
    }
    out
}

fn unquote(v: &str) -> String {
    let v = v.trim();
    if v.len() >= 2
        && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')))
    {
        let inner = &v[1..v.len() - 1];
        if v.starts_with('"') {
            inner.replace("\\\"", "\"").replace("\\n", " ")
        } else {
            inner.replace("''", "'")
        }
    } else {
        v.to_string()
    }
}

/// The first paragraph of prose (skipping headings), on one line.
fn first_paragraph(body: &str) -> Option<String> {
    let mut lines = Vec::new();
    for l in body.lines() {
        let t = l.trim();
        if t.is_empty() {
            if !lines.is_empty() {
                break;
            }
            continue;
        }
        if t.starts_with('#') {
            if !lines.is_empty() {
                break;
            }
            continue;
        }
        lines.push(t);
    }
    let p = lines.join(" ");
    (!p.is_empty()).then_some(p)
}

/// A folder-safe skill name: lowercase letters, digits, `-` and `_`.
pub fn slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            s.push(c.to_ascii_lowercase());
        } else if !s.ends_with('-') {
            s.push('-');
        }
    }
    s.trim_matches('-').chars().take(64).collect()
}

// ----------------------------------------------------------------------
// Listing
// ----------------------------------------------------------------------

/// Installed skills, sorted by name, with `enabled` from the config.
pub fn list(cfg: &SkillsConfig) -> Vec<Skill> {
    list_in(&root(), &cfg.disabled)
}

pub fn list_in(root: &Path, disabled: &[String]) -> Vec<Skill> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut out: Vec<Skill> = entries
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let dir = e.path();
            let text = std::fs::read_to_string(skill_file(&dir)?).ok()?;
            let p = parse(&text);
            let folder = e.file_name().to_string_lossy().to_string();
            let name = p.name.filter(|n| !n.trim().is_empty()).unwrap_or(folder.clone());
            let enabled = !disabled.iter().any(|d| d.eq_ignore_ascii_case(&name) || d.eq_ignore_ascii_case(&folder));
            Some(Skill { name, description: p.description.unwrap_or_default(), dir, enabled })
        })
        .collect();
    out.sort_by_key(|s| s.name.to_lowercase());
    out
}

/// `SKILL.md` in a folder (any capitalisation).
fn skill_file(dir: &Path) -> Option<PathBuf> {
    let exact = dir.join("SKILL.md");
    if exact.is_file() {
        return Some(exact);
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_file() && p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("skill.md")))
}

fn find<'a>(skills: &'a [Skill], name: &str) -> Option<&'a Skill> {
    let want = name.trim();
    skills.iter().find(|s| s.name.eq_ignore_ascii_case(want)).or_else(|| {
        skills.iter().find(|s| {
            s.dir.file_name().is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(want))
                || slug(&s.name) == slug(want)
        })
    })
}

// ----------------------------------------------------------------------
// Creating, importing, deleting
// ----------------------------------------------------------------------

/// Write a new skill. Returns its folder.
pub fn create(name: &str, description: &str, instructions: &str) -> Result<PathBuf> {
    create_in(&root(), name, description, instructions)
}

pub fn create_in(root: &Path, name: &str, description: &str, instructions: &str) -> Result<PathBuf> {
    let folder = slug(name);
    if folder.is_empty() {
        bail!("give the skill a name");
    }
    let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if description.is_empty() {
        bail!("describe when the skill should be used");
    }
    let dir = root.join(&folder);
    if dir.exists() {
        bail!("a skill named {folder:?} already exists");
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let text = format!(
        "---\nname: {folder}\ndescription: {}\n---\n\n{}\n",
        yaml_value(&description),
        instructions.trim()
    );
    std::fs::write(dir.join("SKILL.md"), text)?;
    Ok(dir)
}

/// Quote a frontmatter value when YAML would misread it.
fn yaml_value(s: &str) -> String {
    let risky = s.contains(": ")
        || s.contains(" #")
        || s.starts_with(['"', '\'', '>', '|', '-', '[', '{', '!', '&', '*', '%', '@', '`', '?']);
    if risky { format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")) } else { s.to_string() }
}

/// Import a skill folder (copied) or a single Markdown file. Returns the
/// skill's name.
pub fn import(path: &str) -> Result<String> {
    import_in(&root(), path)
}

pub fn import_in(root: &Path, path: &str) -> Result<String> {
    let raw = path.trim().trim_matches(['"', '\'']);
    if raw.is_empty() {
        bail!("enter the path of a skill folder or a .md file");
    }
    let src = crate::config::expand_home(raw);
    if !src.exists() {
        bail!("{} does not exist", src.display());
    }
    // A SKILL.md inside a folder: import the whole folder.
    let src = if src.is_file() && src.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("skill.md")) {
        src.parent().map(Path::to_path_buf).unwrap_or(src)
    } else {
        src
    };
    std::fs::create_dir_all(root)?;
    if src.is_dir() {
        let file = skill_file(&src).ok_or_else(|| anyhow!("{} has no SKILL.md", src.display()))?;
        let p = parse(&std::fs::read_to_string(&file)?);
        let folder_name = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let name = slug(p.name.as_deref().unwrap_or(&folder_name));
        if name.is_empty() {
            bail!("could not tell the skill's name");
        }
        let dest = root.join(&name);
        if dest.exists() {
            bail!("a skill named {name:?} already exists");
        }
        if dest.starts_with(&src) {
            bail!("that folder is already in the skills folder");
        }
        copy_dir(&src, &dest, 0)?;
        Ok(name)
    } else {
        let is_md = src
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"));
        if !is_md {
            bail!("pick a skill folder or a Markdown (.md) file");
        }
        let text = std::fs::read_to_string(&src)?;
        let p = parse(&text);
        let stem = src.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let name = slug(p.name.as_deref().unwrap_or(&stem));
        if name.is_empty() {
            bail!("could not tell the skill's name");
        }
        let dest = root.join(&name);
        if dest.exists() {
            bail!("a skill named {name:?} already exists");
        }
        std::fs::create_dir_all(&dest)?;
        // Without frontmatter, add one so the skill lists properly.
        let has_front = text.trim_start_matches('\u{feff}').trim_start().starts_with("---");
        let out = if has_front && p.description.is_some() {
            text
        } else {
            let desc = p.description.unwrap_or_else(|| format!("Instructions for {name}"));
            format!("---\nname: {name}\ndescription: {}\n---\n\n{}\n", yaml_value(&desc), p.body.trim())
        };
        std::fs::write(dest.join("SKILL.md"), out)?;
        Ok(name)
    }
}

fn copy_dir(src: &Path, dest: &Path, depth: usize) -> Result<()> {
    if depth > 8 {
        bail!("skill folder is nested too deeply");
    }
    std::fs::create_dir_all(dest)?;
    for e in std::fs::read_dir(src)?.flatten() {
        let name = e.file_name();
        if name == ".git" || name == ".DS_Store" {
            continue;
        }
        let ft = e.file_type()?;
        let to = dest.join(&name);
        if ft.is_dir() {
            copy_dir(&e.path(), &to, depth + 1)?;
        } else if ft.is_file() {
            std::fs::copy(e.path(), &to)?;
        }
        // Symlinks are skipped: a skill must be self-contained.
    }
    Ok(())
}

/// Delete an installed skill's folder.
pub fn delete(dir: &Path) -> Result<()> {
    delete_in(&root(), dir)
}

pub fn delete_in(root: &Path, dir: &Path) -> Result<()> {
    let root = root.canonicalize().context("no skills folder")?;
    let dir = dir.canonicalize().context("skill not found")?;
    if dir.parent() != Some(root.as_path()) {
        bail!("not a skill folder");
    }
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

// ----------------------------------------------------------------------
// Bundled skills
// ----------------------------------------------------------------------

/// Copy bundled skills into the skills folder if they were never installed.
pub fn install_bundled() {
    if let Err(e) = install_bundled_in(&root(), BUNDLED) {
        log::warn!("installing bundled skills: {e:#}");
    }
}

/// Returns the names newly installed.
pub fn install_bundled_in(root: &Path, bundled: &[(&str, &str)]) -> Result<Vec<String>> {
    std::fs::create_dir_all(root)?;
    let marker = root.join(MARKER);
    let mut known: Vec<String> = std::fs::read_to_string(&marker)
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    let mut installed = Vec::new();
    let mut changed = false;
    for (name, text) in bundled {
        if known.iter().any(|k| k == name) {
            continue; // installed before (maybe deleted since): leave it
        }
        let dir = root.join(name);
        if !dir.exists() {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join("SKILL.md"), text)?;
            installed.push(name.to_string());
        }
        known.push(name.to_string());
        changed = true;
    }
    if changed {
        let mut text = String::from("# Bundled skills already installed (delete a line to reinstall one)\n");
        for k in &known {
            text.push_str(k);
            text.push('\n');
        }
        std::fs::write(&marker, text)?;
    }
    Ok(installed)
}

// ----------------------------------------------------------------------
// Model-facing
// ----------------------------------------------------------------------

/// Enabled skills, or none when skills are off.
pub fn active(cfg: &SkillsConfig) -> Vec<Skill> {
    if !cfg.enabled {
        return Vec::new();
    }
    list(cfg).into_iter().filter(|s| s.enabled).collect()
}

/// The system-prompt section listing enabled skills (empty when none).
pub fn prompt_section(skills: &[Skill]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "Skills: expert playbooks for common tasks. When a task matches one, call use_skill with \
         its name first and follow its instructions (they are not repeated here):\n",
    );
    for k in skills {
        let desc = k.description.split_whitespace().collect::<Vec<_>>().join(" ");
        let desc = crate::tools::ellipsize(&desc, MAX_DESC_CHARS);
        s.push_str(&format!("- {}: {}\n", k.name, desc));
    }
    s
}

pub fn tool_spec() -> ToolSpec {
    ToolSpec {
        name: TOOL,
        description: "Load a skill's full instructions (listed under Skills in the system prompt) before doing a task it covers. With `file`, read another file from that skill's folder.",
        parameters: json!({"type": "object", "properties": {
            "name": {"type": "string", "description": "The skill's name"},
            "file": {"type": "string", "description": "Optional: a file inside the skill's folder, e.g. 'reference.md'"}
        }, "required": ["name"]}),
    }
}

/// Run a `use_skill` call against the enabled skills.
pub fn use_skill(cfg: &SkillsConfig, args: &Value) -> Result<String> {
    use_skill_from(&active(cfg), args)
}

pub fn use_skill_from(skills: &[Skill], args: &Value) -> Result<String> {
    let name = args
        .get("name")
        .or_else(|| args.get("skill"))
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing string 'name'"))?;
    let Some(skill) = find(skills, name) else {
        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        bail!("no enabled skill named {name:?}; available: {}", names.join(", "));
    };
    let file = args.get("file").and_then(Value::as_str).map(str::trim).filter(|f| !f.is_empty());
    let skill_md = skill_file(&skill.dir).ok_or_else(|| anyhow!("{} has no SKILL.md", skill.name))?;
    match file {
        None => {
            let text = std::fs::read_to_string(&skill_md)?;
            let body = parse(&text).body;
            let mut out = format!("# Skill: {}\n\n{}", skill.name, body.trim());
            let others: Vec<String> =
                files_in(&skill.dir).into_iter().filter(|f| !f.eq_ignore_ascii_case("skill.md")).collect();
            if !others.is_empty() {
                out.push_str(&format!(
                    "\n\nOther files in this skill (read with use_skill and \"file\"): {}",
                    others.join(", ")
                ));
            }
            Ok(out)
        }
        Some(rel) => {
            let path = resolve_inside(&skill.dir, rel)?;
            let bytes = std::fs::read(&path).with_context(|| format!("no file {rel:?} in skill {}", skill.name))?;
            let text = String::from_utf8(bytes).map_err(|_| anyhow!("{rel} is not a text file"))?;
            Ok(if text.chars().count() > MAX_FILE_CHARS {
                let cut: String = text.chars().take(MAX_FILE_CHARS).collect();
                format!("{cut}\n\n[file truncated]")
            } else {
                text
            })
        }
    }
}

/// A path inside `dir`, refusing absolute paths, `..` and symlinks that
/// lead outside it.
pub fn resolve_inside(dir: &Path, rel: &str) -> Result<PathBuf> {
    let p = Path::new(rel);
    if p.is_absolute() || rel.starts_with('~') {
        bail!("file must be a path inside the skill's folder");
    }
    if p.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
        bail!("file must be a path inside the skill's folder");
    }
    let base = dir.canonicalize().context("skill folder missing")?;
    let full = base.join(p).canonicalize().with_context(|| format!("no file {rel:?} in this skill"))?;
    if !full.starts_with(&base) {
        bail!("file must be a path inside the skill's folder");
    }
    if !full.is_file() {
        bail!("{rel:?} is not a file");
    }
    Ok(full)
}

/// Files in a skill folder, relative, sorted (at most 100).
fn files_in(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, depth: usize, out: &mut Vec<String>) {
        if depth > 4 || out.len() >= 100 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                walk(base, &e.path(), depth + 1, out);
            } else if ft.is_file()
                && let Ok(rel) = e.path().strip_prefix(base)
            {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, 0, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "osk-skills-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn parses_frontmatter() {
        let p = parse("---\nname: browser\ndescription: Use the web: fast.\n---\n\n# Browser\nDo things.\n");
        assert_eq!(p.name.as_deref(), Some("browser"));
        assert_eq!(p.description.as_deref(), Some("Use the web: fast."));
        assert!(p.body.starts_with("# Browser"));

        // BOM, CRLF, quotes, extra keys.
        let p = parse("\u{feff}---\r\nname: \"my skill\"\r\nlicense: MIT\r\ndescription: 'It''s good'\r\n---\r\nBody\r\n");
        assert_eq!(p.name.as_deref(), Some("my skill"));
        assert_eq!(p.description.as_deref(), Some("It's good"));
        assert_eq!(p.body.trim(), "Body");

        // Folded block scalar and a continued plain value.
        let p = parse("---\nname: x\ndescription: >\n  Line one\n  line two\nmetadata:\n  a: b\n---\nB");
        assert_eq!(p.description.as_deref(), Some("Line one line two"));
        let p = parse("---\ndescription: starts here\n  and continues\nname: y\n---\n");
        assert_eq!(p.description.as_deref(), Some("starts here and continues"));
        assert_eq!(p.name.as_deref(), Some("y"));

        // No frontmatter: first paragraph is the description.
        let p = parse("# Title\n\nFirst para\nstill first.\n\nSecond.");
        assert_eq!(p.name, None);
        assert_eq!(p.description.as_deref(), Some("First para still first."));

        // Unclosed frontmatter falls back to body.
        let p = parse("---\nname: z\nno end");
        assert_eq!(p.name, None);
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("  Shopping & Booking! "), "shopping-booking");
        assert_eq!(slug("my_skill"), "my_skill");
        assert_eq!(slug("../etc"), "etc");
        assert_eq!(slug("///"), "");
    }

    #[test]
    fn bundled_install_respects_marker() {
        let root = temp("bundled");
        let bundled: &[(&str, &str)] =
            &[("one", "---\nname: one\ndescription: First\n---\nA"), ("two", "---\nname: two\ndescription: Second\n---\nB")];
        let got = install_bundled_in(&root, bundled).unwrap();
        assert_eq!(got, vec!["one", "two"]);
        assert_eq!(list_in(&root, &[]).len(), 2);

        // The user deletes one: it is not reinstalled.
        let skills = list_in(&root, &[]);
        delete_in(&root, &skills[0].dir).unwrap();
        assert!(install_bundled_in(&root, bundled).unwrap().is_empty());
        assert_eq!(list_in(&root, &[]).len(), 1);

        // A new bundled skill is added later; a user's same-named skill is kept.
        std::fs::create_dir_all(root.join("three")).unwrap();
        std::fs::write(root.join("three/SKILL.md"), "---\nname: three\ndescription: Mine\n---\n").unwrap();
        let more = [bundled[0], bundled[1], ("three", "---\nname: three\ndescription: Theirs\n---\n"), ("four", "---\nname: four\ndescription: New\n---\n")];
        assert_eq!(install_bundled_in(&root, &more).unwrap(), vec!["four"]);
        let three = list_in(&root, &[]).into_iter().find(|s| s.name == "three").unwrap();
        assert_eq!(three.description, "Mine");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn real_bundled_skills_parse() {
        for (name, text) in BUNDLED {
            let p = parse(text);
            assert_eq!(p.name.as_deref(), Some(*name), "name of {name}");
            assert!(p.description.as_deref().is_some_and(|d| d.len() > 30), "description of {name}");
            assert!(p.body.lines().count() >= 20, "body of {name}");
        }
    }

    #[test]
    fn a_recovery_playbook_is_bundled() {
        let (_, text) = BUNDLED.iter().find(|(n, _)| *n == "recovering").expect("a skill for when a step fails");
        let p = parse(text);
        let d = p.description.unwrap_or_default();
        for when in ["missed", "did nothing", "didn't land", "unsure"] {
            assert!(d.contains(when), "description says when to use it: {when}");
        }
        assert!(d.len() <= MAX_DESC_CHARS, "fits in the prompt");
        for rule in ["Never repeat", "keyboard", "ask_user"] {
            assert!(p.body.contains(rule), "playbook covers: {rule}");
        }
    }

    #[test]
    fn create_import_and_use() {
        let root = temp("create");
        let dir = create_in(&root, "Trip Planner", "Plan trips: flights, hotels", "Step 1. Ask dates.").unwrap();
        assert!(dir.ends_with("trip-planner"));
        assert!(create_in(&root, "trip planner", "dup", "x").is_err());
        std::fs::write(dir.join("notes.md"), "extra notes").unwrap();
        std::fs::create_dir_all(dir.join("ref")).unwrap();
        std::fs::write(dir.join("ref/deep.txt"), "deep").unwrap();

        let skills = list_in(&root, &[]);
        assert_eq!(skills[0].name, "trip-planner");
        assert_eq!(skills[0].description, "Plan trips: flights, hotels");
        let out = use_skill_from(&skills, &json!({"name": "Trip-Planner"})).unwrap();
        assert!(out.contains("Step 1. Ask dates."));
        assert!(out.contains("notes.md") && out.contains("ref/deep.txt"));
        assert_eq!(use_skill_from(&skills, &json!({"name": "trip-planner", "file": "ref/deep.txt"})).unwrap(), "deep");
        assert!(use_skill_from(&skills, &json!({"name": "nope"})).is_err());

        // Import a single file without frontmatter.
        let src = temp("src");
        std::fs::write(src.join("Gardening.md"), "# Gardening\n\nWater plants in the morning.\n").unwrap();
        let name = import_in(&root, src.join("Gardening.md").to_str().unwrap()).unwrap();
        assert_eq!(name, "gardening");
        let g = list_in(&root, &[]).into_iter().find(|s| s.name == "gardening").unwrap();
        assert_eq!(g.description, "Water plants in the morning.");

        // Import a folder (copied, with its files).
        let folder = src.join("pack");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SKILL.md"), "---\nname: pack-skill\ndescription: Packing lists\n---\nBody").unwrap();
        std::fs::write(folder.join("list.txt"), "socks").unwrap();
        assert_eq!(import_in(&root, folder.to_str().unwrap()).unwrap(), "pack-skill");
        assert!(root.join("pack-skill/list.txt").is_file());
        assert!(import_in(&root, folder.to_str().unwrap()).is_err());

        // Disabled skills are listed but not enabled.
        let listed = list_in(&root, &["gardening".into()]);
        assert!(!listed.iter().find(|s| s.name == "gardening").unwrap().enabled);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&src);
    }

    #[test]
    fn use_skill_refuses_escapes() {
        let root = temp("escape");
        let dir = create_in(&root, "safe", "A safe skill", "Body").unwrap();
        std::fs::write(root.join("secret.txt"), "secret").unwrap();
        let skills = list_in(&root, &[]);
        for bad in ["../secret.txt", "/etc/passwd", "~/x", "a/../../secret.txt", "..", "ok/../../../etc/hosts"] {
            let r = use_skill_from(&skills, &json!({"name": "safe", "file": bad}));
            assert!(r.is_err(), "{bad} should be refused");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("secret.txt"), dir.join("link.txt")).unwrap();
            assert!(use_skill_from(&skills, &json!({"name": "safe", "file": "link.txt"})).is_err());
        }
        assert!(resolve_inside(&dir, "SKILL.md").is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_only_inside_root() {
        let root = temp("del");
        let other = temp("other");
        assert!(delete_in(&root, &other).is_err());
        assert!(other.exists());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn prompt_lists_names_only() {
        let s = vec![Skill { name: "a".into(), description: "Does A\nwell".into(), dir: PathBuf::new(), enabled: true }];
        let p = prompt_section(&s);
        assert!(p.contains("- a: Does A well"));
        assert!(prompt_section(&[]).is_empty());
    }
}
