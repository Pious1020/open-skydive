//! A small Markdown renderer for chat replies: headings, paragraphs, bullet
//! and numbered lists, block quotes, tables, rules, fenced code blocks with a
//! copy button, and inline **bold**, *italic*, `code` and [links](url).
//! Bold and headings use the system font's weight axis (SF is variable).

use super::theme::{body, Palette};
use egui::epaint::text::VariationCoords;
use egui::text::LayoutJob;
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Frame, Layout, Margin, RichText, Sense,
    Stroke, TextFormat, Ui,
};

#[derive(Debug, PartialEq)]
pub enum Block {
    Heading(usize, String),
    Para(String),
    /// Indent level, marker ("•" or "3."), text.
    Item(usize, String, String),
    Quote(String),
    Code { lang: String, code: String },
    Table(Vec<Vec<String>>),
    Rule,
}

/// Split Markdown into blocks. Tolerant of unfinished input, since replies
/// are rendered while they stream in (an open code fence shows as code).
pub fn parse(src: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let mut lines = src.lines().peekable();
    let flush = |para: &mut Vec<&str>, out: &mut Vec<Block>| {
        if !para.is_empty() {
            out.push(Block::Para(para.join("\n")));
            para.clear();
        }
    };
    while let Some(line) = lines.next() {
        let t = line.trim_start();
        let indent = (line.len() - t.len()) / 2;
        if let Some(rest) = t.strip_prefix("```") {
            flush(&mut para, &mut out);
            let lang = rest.trim().to_string();
            let mut code = Vec::new();
            for l in lines.by_ref() {
                if l.trim_start().starts_with("```") {
                    break;
                }
                code.push(l);
            }
            out.push(Block::Code { lang, code: code.join("\n") });
        } else if t.is_empty() {
            flush(&mut para, &mut out);
        } else if let Some(h) = heading(t) {
            flush(&mut para, &mut out);
            out.push(h);
        } else if is_rule(t) {
            flush(&mut para, &mut out);
            out.push(Block::Rule);
        } else if t.starts_with('|') {
            flush(&mut para, &mut out);
            let mut rows = vec![cells(t)];
            while let Some(n) = lines.peek() {
                if !n.trim_start().starts_with('|') {
                    break;
                }
                let n = lines.next().unwrap_or_default().trim();
                if !n.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')) {
                    rows.push(cells(n));
                }
            }
            out.push(Block::Table(rows));
        } else if let Some(rest) = t.strip_prefix("> ").or_else(|| t.strip_prefix('>')) {
            flush(&mut para, &mut out);
            out.push(Block::Quote(rest.to_string()));
        } else if let Some(rest) = ["- ", "* ", "+ "].iter().find_map(|m| t.strip_prefix(m)) {
            flush(&mut para, &mut out);
            out.push(Block::Item(indent, "•".into(), rest.to_string()));
        } else if let Some((num, rest)) = numbered(t) {
            flush(&mut para, &mut out);
            out.push(Block::Item(indent, num, rest.to_string()));
        } else {
            para.push(line.trim());
        }
    }
    flush(&mut para, &mut out);
    out
}

fn heading(t: &str) -> Option<Block> {
    let level = t.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&level) && t[level..].starts_with(' ') {
        Some(Block::Heading(level, t[level..].trim().trim_end_matches('#').trim().to_string()))
    } else {
        None
    }
}

fn is_rule(t: &str) -> bool {
    let c: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    c.len() >= 3 && (c.chars().all(|x| x == '-') || c.chars().all(|x| x == '*') || c.chars().all(|x| x == '_'))
}

fn numbered(t: &str) -> Option<(String, &str)> {
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let rest = &t[digits..];
    let rest = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))?;
    Some((format!("{}.", &t[..digits]), rest))
}

fn cells(row: &str) -> Vec<String> {
    row.trim().trim_matches('|').split('|').map(|c| c.trim().to_string()).collect()
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Span {
    Plain,
    Bold,
    Italic,
    Code,
    Link,
}

/// Inline formatting: returns (style, text) runs. Unmatched markers are
/// kept as plain text.
pub fn inline(s: &str) -> Vec<(Span, String)> {
    let mut out: Vec<(Span, String)> = Vec::new();
    let mut plain = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    let find = |from: usize, pat: &[char]| -> Option<usize> {
        (from..chars.len().saturating_sub(pat.len() - 1)).find(|&j| chars[j..j + pat.len()] == *pat)
    };
    let push = |out: &mut Vec<(Span, String)>, plain: &mut String, span: Span, text: String| {
        if !plain.is_empty() {
            out.push((Span::Plain, std::mem::take(plain)));
        }
        out.push((span, text));
    };
    while i < chars.len() {
        let c = chars[i];
        if c == '`'
            && let Some(end) = find(i + 1, &['`'])
        {
            push(&mut out, &mut plain, Span::Code, chars[i + 1..end].iter().collect());
            i = end + 1;
            continue;
        }
        if (c == '*' || c == '_')
            && chars.get(i + 1) == Some(&c)
            && let Some(end) = find(i + 2, &[c, c])
            && end > i + 2
        {
            push(&mut out, &mut plain, Span::Bold, chars[i + 2..end].iter().collect());
            i = end + 2;
            continue;
        }
        if (c == '*' || c == '_')
            && chars.get(i + 1).is_some_and(|n| !n.is_whitespace())
            && (i == 0 || !chars[i - 1].is_alphanumeric())
            && let Some(end) = find(i + 1, &[c])
            && end > i + 1
        {
            push(&mut out, &mut plain, Span::Italic, chars[i + 1..end].iter().collect());
            i = end + 1;
            continue;
        }
        if c == '['
            && let Some(close) = find(i + 1, &[']', '('])
            && let Some(end) = find(close + 2, &[')'])
        {
            push(&mut out, &mut plain, Span::Link, chars[i + 1..close].iter().collect());
            i = end + 1;
            continue;
        }
        plain.push(c);
        i += 1;
    }
    if !plain.is_empty() {
        out.push((Span::Plain, plain));
    }
    out
}

fn weight(w: f32) -> VariationCoords {
    VariationCoords::new([(b"wght", w)])
}

fn layout(text: &str, size: f32, color: Color32, base_weight: f32, pal: &Palette, wrap: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
    for (span, t) in inline(text) {
        let mut f = TextFormat {
            font_id: body(size),
            color,
            line_height: Some(size * 1.5),
            ..Default::default()
        };
        if base_weight > 400.0 {
            f.coords = weight(base_weight);
        }
        match span {
            Span::Plain => {}
            Span::Bold => f.coords = weight(650.0),
            Span::Italic => f.italics = true,
            Span::Code => {
                f.font_id = FontId::new(size * 0.9, FontFamily::Monospace);
                f.background = pal.raised;
            }
            Span::Link => {
                f.color = pal.accent_text;
                f.underline = Stroke::new(1.0, pal.accent_text.gamma_multiply(0.5));
            }
        }
        job.append(&t, 0.0, f);
    }
    job
}

/// Render Markdown at the available width.
pub fn show(ui: &mut Ui, pal: &Palette, src: &str, size: f32) {
    let blocks = parse(src);
    ui.spacing_mut().item_spacing.y = 8.0;
    for (bi, b) in blocks.iter().enumerate() {
        let w = ui.available_width();
        match b {
            Block::Heading(level, t) => {
                if bi > 0 {
                    ui.add_space(4.0);
                }
                let s = match level {
                    1 => size + 7.0,
                    2 => size + 4.0,
                    3 => size + 2.0,
                    _ => size,
                };
                ui.label(layout(t, s, pal.text, 620.0, pal, w));
            }
            Block::Para(t) => {
                ui.label(layout(t, size, pal.text, 400.0, pal, w));
            }
            Block::Item(indent, marker, t) => {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add_space(6.0 + 18.0 * *indent as f32);
                    let mw = if marker == "•" { 12.0 } else { 20.0 };
                    ui.allocate_ui_with_layout(egui::vec2(mw, size * 1.5), Layout::right_to_left(Align::TOP), |ui| {
                        ui.label(RichText::new(marker).size(size).color(pal.muted));
                    });
                    let w = ui.available_width();
                    ui.label(layout(t, size, pal.text, 400.0, pal, w));
                });
            }
            Block::Quote(t) => {
                Frame::NONE
                    .inner_margin(Margin { left: 12, right: 0, top: 2, bottom: 2 })
                    .show(ui, |ui| {
                        let r = ui.label(layout(t, size, pal.muted, 400.0, pal, w - 12.0)).rect;
                        ui.painter().vline(
                            r.left() - 10.0,
                            r.y_range(),
                            Stroke::new(3.0, pal.surface_stroke.gamma_multiply(2.0)),
                        );
                    });
            }
            Block::Code { lang, code } => code_block(ui, pal, lang, code, size, bi),
            Block::Table(rows) => table(ui, pal, rows, size, bi),
            Block::Rule => {
                ui.add_space(2.0);
                let (r, _) = ui.allocate_exact_size(egui::vec2(w, 1.0), Sense::hover());
                ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, pal.surface_stroke));
                ui.add_space(2.0);
            }
        }
    }
}

fn code_block(ui: &mut Ui, pal: &Palette, lang: &str, code: &str, size: f32, salt: usize) {
    Frame::NONE
        .fill(pal.raised)
        .stroke(Stroke::new(1.0, pal.surface_stroke))
        .corner_radius(CornerRadius::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            Frame::NONE.inner_margin(Margin { left: 14, right: 8, top: 6, bottom: 0 }).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(if lang.is_empty() { "code" } else { lang }).size(12.0).color(pal.muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        copy_button(ui, pal, code, ("code-copy", salt));
                    });
                });
            });
            Frame::NONE.inner_margin(Margin { left: 14, right: 14, top: 2, bottom: 12 }).show(ui, |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt(("code", salt))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(code)
                                    .font(FontId::new(size * 0.88, FontFamily::Monospace))
                                    .color(pal.text),
                            )
                            .extend(),
                        );
                    });
            });
        });
}

/// A small "Copy" text button that shows "Copied" for a moment.
pub fn copy_button(ui: &mut Ui, pal: &Palette, text: &str, salt: impl std::hash::Hash + std::fmt::Debug) {
    let id = ui.scope_id().with(salt);
    let now = ui.input(|i| i.time);
    let copied = ui.data(|d| d.get_temp::<f64>(id)).is_some_and(|t| now - t < 1.5);
    let r = ui
        .add(
            egui::Button::new(RichText::new(if copied { "Copied" } else { "Copy" }).size(12.0).color(pal.muted))
                .frame(false),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if r.clicked() {
        ui.ctx().copy_text(text.to_string());
        ui.data_mut(|d| d.insert_temp(id, now));
    }
}

fn table(ui: &mut Ui, pal: &Palette, rows: &[Vec<String>], size: f32, salt: usize) {
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    if cols == 0 {
        return;
    }
    Frame::NONE
        .stroke(Stroke::new(1.0, pal.surface_stroke))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            egui::ScrollArea::horizontal().id_salt(("table", salt)).auto_shrink([true, true]).show(ui, |ui| {
                egui::Grid::new(("md-table", salt))
                    .spacing(egui::vec2(18.0, 6.0))
                    .show(ui, |ui| {
                        for (ri, row) in rows.iter().enumerate() {
                            for c in 0..cols {
                                let t = row.get(c).map(String::as_str).unwrap_or("");
                                let wgt = if ri == 0 { 620.0 } else { 400.0 };
                                ui.label(layout(t, size - 0.5, pal.text, wgt, pal, 320.0));
                            }
                            ui.end_row();
                        }
                    });
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks() {
        let md = "# Title\n\nSome **bold** text\nnext line\n\n- one\n  - two\n1. first\n\n```rust\nfn main() {}\n```\n| a | b |\n|---|---|\n| 1 | 2 |\n> quote\n---";
        let b = parse(md);
        assert_eq!(b[0], Block::Heading(1, "Title".into()));
        assert_eq!(b[1], Block::Para("Some **bold** text\nnext line".into()));
        assert_eq!(b[2], Block::Item(0, "•".into(), "one".into()));
        assert_eq!(b[3], Block::Item(1, "•".into(), "two".into()));
        assert_eq!(b[4], Block::Item(0, "1.".into(), "first".into()));
        assert_eq!(b[5], Block::Code { lang: "rust".into(), code: "fn main() {}".into() });
        assert_eq!(b[6], Block::Table(vec![vec!["a".into(), "b".into()], vec!["1".into(), "2".into()]]));
        assert_eq!(b[7], Block::Quote("quote".into()));
        assert_eq!(b[8], Block::Rule);
    }

    #[test]
    fn unfinished_fence_is_code() {
        assert_eq!(parse("```py\nprint(1)"), vec![Block::Code { lang: "py".into(), code: "print(1)".into() }]);
    }

    #[test]
    fn inline_spans() {
        let s = inline("a **b** *c* `d` [e](http://x) 2*3 snake_case");
        let kinds: Vec<Span> = s.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            kinds,
            vec![Span::Plain, Span::Bold, Span::Plain, Span::Italic, Span::Plain, Span::Code, Span::Plain, Span::Link, Span::Plain]
        );
        assert_eq!(s[1].1, "b");
        assert_eq!(s[7].1, "e");
        assert!(s.last().unwrap().1.contains("2*3 snake_case"));
    }
}
