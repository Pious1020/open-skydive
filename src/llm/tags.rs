//! Incremental parser for text-embedded tool calls and reasoning.
//!
//! Handles Hermes `<tool_call>{json}</tool_call>`, `<think>..</think>`
//! reasoning blocks, and (at the end of a stream) bare JSON objects or
//! fenced ```json blocks that look like tool calls. Text is emitted as soon
//! as it cannot be the start of a tag, so the UI streams smoothly.

use super::ToolCall;
use serde_json::Value;

pub enum TagEvent {
    Text(String),
    Thinking(String),
    Call(ToolCall),
}

#[derive(PartialEq)]
enum Mode {
    Text,
    ToolCall,
    Think,
}

const OPEN_CALL: &str = "<tool_call>";
const CLOSE_CALL: &str = "</tool_call>";
const OPEN_THINK: &str = "<think>";
const CLOSE_THINK: &str = "</think>";

pub struct TagParser {
    buf: String,
    mode: Mode,
    counter: usize,
    /// All visible text, for the end-of-stream JSON fallback.
    visible: String,
    emitted_calls: usize,
}

impl Default for TagParser {
    fn default() -> Self {
        Self::new()
    }
}

impl TagParser {
    pub fn new() -> Self {
        Self {
            buf: String::new(),
            mode: Mode::Text,
            counter: 0,
            visible: String::new(),
            emitted_calls: 0,
        }
    }

    pub fn feed(&mut self, delta: &str, out: &mut dyn FnMut(TagEvent)) {
        self.buf.push_str(delta);
        loop {
            match self.mode {
                Mode::Text => {
                    let call = self.buf.find(OPEN_CALL);
                    let think = self.buf.find(OPEN_THINK);
                    let next = match (call, think) {
                        (Some(a), Some(b)) => Some(if a < b { (a, Mode::ToolCall) } else { (b, Mode::Think) }),
                        (Some(a), None) => Some((a, Mode::ToolCall)),
                        (None, Some(b)) => Some((b, Mode::Think)),
                        (None, None) => None,
                    };
                    match next {
                        Some((pos, mode)) => {
                            let before: String = self.buf[..pos].to_string();
                            self.emit_text(before, out);
                            let tag_len = if mode == Mode::ToolCall { OPEN_CALL.len() } else { OPEN_THINK.len() };
                            self.buf.drain(..pos + tag_len);
                            self.mode = mode;
                        }
                        None => {
                            // Hold back a possible partial tag at the end.
                            let keep = partial_tag_suffix(&self.buf);
                            let cut = self.buf.len() - keep;
                            if cut > 0 {
                                let text: String = self.buf.drain(..cut).collect();
                                self.emit_text(text, out);
                            }
                            return;
                        }
                    }
                }
                Mode::ToolCall => match self.buf.find(CLOSE_CALL) {
                    Some(pos) => {
                        let body: String = self.buf[..pos].to_string();
                        self.buf.drain(..pos + CLOSE_CALL.len());
                        self.mode = Mode::Text;
                        for c in parse_calls(&body, &mut self.counter) {
                            self.emitted_calls += 1;
                            out(TagEvent::Call(c));
                        }
                    }
                    None => return,
                },
                Mode::Think => match self.buf.find(CLOSE_THINK) {
                    Some(pos) => {
                        let body: String = self.buf[..pos].to_string();
                        self.buf.drain(..pos + CLOSE_THINK.len());
                        self.mode = Mode::Text;
                        if !body.trim().is_empty() {
                            out(TagEvent::Thinking(body));
                        }
                    }
                    None => {
                        // Stream reasoning out as it comes, keeping a
                        // possible partial closing tag.
                        let keep = partial_suffix_of(&self.buf, CLOSE_THINK);
                        let cut = self.buf.len() - keep;
                        if cut > 0 {
                            let t: String = self.buf.drain(..cut).collect();
                            out(TagEvent::Thinking(t));
                        }
                        return;
                    }
                },
            }
        }
    }

    /// Flush at end of stream. An unterminated `<tool_call>` is still parsed,
    /// and if the model produced no calls at all, JSON in the visible text
    /// that looks like a call is accepted.
    pub fn finish(&mut self, out: &mut dyn FnMut(TagEvent)) {
        let rest = std::mem::take(&mut self.buf);
        match self.mode {
            Mode::ToolCall => {
                for c in parse_calls(&rest, &mut self.counter) {
                    self.emitted_calls += 1;
                    out(TagEvent::Call(c));
                }
            }
            Mode::Think => {
                if !rest.trim().is_empty() {
                    out(TagEvent::Thinking(rest));
                }
            }
            Mode::Text => self.emit_text(rest, out),
        }
        self.mode = Mode::Text;
        if self.emitted_calls == 0 {
            let visible = std::mem::take(&mut self.visible);
            for c in fallback_calls(&visible, &mut self.counter) {
                self.emitted_calls += 1;
                out(TagEvent::Call(c));
            }
        }
    }

    fn emit_text(&mut self, text: String, out: &mut dyn FnMut(TagEvent)) {
        if text.is_empty() {
            return;
        }
        self.visible.push_str(&text);
        out(TagEvent::Text(text));
    }
}

fn partial_suffix_of(buf: &str, tag: &str) -> usize {
    for len in (1..tag.len()).rev() {
        if buf.len() >= len && buf.is_char_boundary(buf.len() - len) && tag.starts_with(&buf[buf.len() - len..]) {
            return len;
        }
    }
    0
}

fn partial_tag_suffix(buf: &str) -> usize {
    partial_suffix_of(buf, OPEN_CALL).max(partial_suffix_of(buf, OPEN_THINK))
}

/// Parse the inside of a `<tool_call>` block: one JSON object, several, or
/// a JSON array.
fn parse_calls(body: &str, counter: &mut usize) -> Vec<ToolCall> {
    let body = strip_fence(body.trim());
    let mut out = Vec::new();
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        collect_calls(&v, counter, &mut out);
        return out;
    }
    for v in json_objects(body) {
        collect_calls(&v, counter, &mut out);
    }
    if out.is_empty() {
        log::warn!("could not parse tool call: {}", body.chars().take(300).collect::<String>());
    }
    out
}

fn collect_calls(v: &Value, counter: &mut usize, out: &mut Vec<ToolCall>) {
    match v {
        Value::Array(items) => {
            for i in items {
                collect_calls(i, counter, out);
            }
        }
        Value::Object(map) => {
            if let Some(actions) = map.get("actions").or_else(|| map.get("tool_calls")) {
                collect_calls(actions, counter, out);
                return;
            }
            if let Some(f) = map.get("function") {
                // OpenAI-shaped object inside text.
                collect_calls(f, counter, out);
                return;
            }
            let name = map
                .get("name")
                .or_else(|| map.get("tool"))
                .or_else(|| map.get("action"))
                .and_then(|n| n.as_str());
            if let Some(name) = name {
                let mut args = map
                    .get("arguments")
                    .or_else(|| map.get("args"))
                    .or_else(|| map.get("parameters"))
                    .or_else(|| map.get("input"))
                    .cloned()
                    .unwrap_or(Value::Object(Default::default()));
                if let Value::String(s) = &args {
                    args = serde_json::from_str(s).unwrap_or(Value::Object(Default::default()));
                }
                *counter += 1;
                out.push(ToolCall {
                    id: format!("call_{}", *counter),
                    name: name.to_string(),
                    args,
                });
            }
        }
        _ => {}
    }
}

fn strip_fence(s: &str) -> &str {
    let s = s.trim();
    let s = s
        .strip_prefix("```json")
        .or_else(|| s.strip_prefix("```"))
        .unwrap_or(s);
    s.strip_suffix("```").unwrap_or(s).trim()
}

/// Find top-level `{...}` objects in free text.
fn json_objects(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let mut depth = 0i32;
            let mut in_str = false;
            let mut esc = false;
            let mut end = None;
            for (j, &b) in bytes.iter().enumerate().skip(i) {
                if in_str {
                    if esc {
                        esc = false;
                    } else if b == b'\\' {
                        esc = true;
                    } else if b == b'"' {
                        in_str = false;
                    }
                    continue;
                }
                match b {
                    b'"' => in_str = true,
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(j);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(e) = end
                && let Ok(v) = serde_json::from_str::<Value>(&text[i..=e]) {
                    out.push(v);
                    i = e + 1;
                    continue;
                }
        }
        i += 1;
    }
    out
}

fn fallback_calls(text: &str, counter: &mut usize) -> Vec<ToolCall> {
    if !text.contains('{') {
        return Vec::new();
    }
    let mut out = Vec::new();
    for v in json_objects(text) {
        let looks_like_call = v.get("name").is_some() && (v.get("arguments").is_some() || v.get("args").is_some())
            || v.get("actions").is_some()
            || v.get("tool").is_some();
        if looks_like_call {
            collect_calls(&v, counter, &mut out);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(chunks: &[&str]) -> (String, String, Vec<ToolCall>) {
        let mut p = TagParser::new();
        let (mut text, mut think, mut calls) = (String::new(), String::new(), Vec::new());
        let mut sink = |e: TagEvent| match e {
            TagEvent::Text(t) => text.push_str(&t),
            TagEvent::Thinking(t) => think.push_str(&t),
            TagEvent::Call(c) => calls.push(c),
        };
        for c in chunks {
            p.feed(c, &mut sink);
        }
        p.finish(&mut sink);
        (text, think, calls)
    }

    #[test]
    fn parses_split_hermes_tags() {
        let (text, _, calls) = run(&[
            "Opening Safari. <tool",
            "_call>\n{\"name\": \"open_app\", \"argu",
            "ments\": {\"name\": \"Safari\"}}\n</tool_c",
            "all> done",
        ]);
        assert_eq!(text, "Opening Safari.  done");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "open_app");
        assert_eq!(calls[0].args, json!({"name": "Safari"}));
    }

    #[test]
    fn emits_calls_incrementally() {
        let mut p = TagParser::new();
        let mut n = 0;
        p.feed("<tool_call>{\"name\":\"a\",\"arguments\":{}}</tool_call>", &mut |e| {
            if matches!(e, TagEvent::Call(_)) {
                n += 1
            }
        });
        assert_eq!(n, 1, "call must be emitted before the stream ends");
    }

    #[test]
    fn separates_thinking() {
        let (text, think, calls) = run(&["<think>the button is", " top-left</think>Clicking."]);
        assert_eq!(text, "Clicking.");
        assert_eq!(think, "the button is top-left");
        assert!(calls.is_empty());
    }

    #[test]
    fn fallback_json_in_text() {
        let (_, _, calls) = run(&["Sure: ```json\n{\"actions\": [{\"tool\": \"click\", \"args\": {\"x\": 5, \"y\": 6}}]}\n```"]);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "click");
        assert_eq!(calls[0].args, json!({"x": 5, "y": 6}));
    }

    #[test]
    fn plain_text_has_no_calls() {
        let (text, _, calls) = run(&["The answer is {not json} 42 < 50."]);
        assert!(calls.is_empty());
        assert_eq!(text, "The answer is {not json} 42 < 50.");
    }

    #[test]
    fn string_arguments_are_decoded() {
        let (_, _, calls) = run(&["<tool_call>{\"name\":\"key\",\"arguments\":\"{\\\"combo\\\":\\\"enter\\\"}\"}</tool_call>"]);
        assert_eq!(calls[0].args, json!({"combo": "enter"}));
    }
}
