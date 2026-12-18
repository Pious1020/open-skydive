//! Model-agnostic chat layer with streaming tool calls.
//!
//! Two wire formats cover practically every model:
//! * [`openai`]: the Chat Completions API spoken by OpenAI, Ollama, vLLM,
//!   llama.cpp, LM Studio, OpenRouter, Groq, Together, Nous Portal, ...
//! * [`anthropic`]: the Anthropic Messages API.
//!
//! Tool calls can travel natively or as Hermes-style `<tool_call>` tags in
//! plain text (see [`crate::config::ToolProtocol`]); the tag parser is always
//! active so a model that falls back to tags still works. Every completed
//! tool call is handed to the caller *while the response is still
//! streaming*, so the first action starts before the model has finished.

pub mod anthropic;
pub mod openai;
pub mod tags;
#[cfg(test)]
mod stream_tests;

use crate::config::{ModelConfig, Provider, ToolProtocol};
use anyhow::Result;
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub enum Part {
    Text(String),
    /// Base64 JPEG.
    Image(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub args: Value,
}

#[derive(Debug, Clone)]
pub enum Message {
    User(Vec<Part>),
    Assistant { text: String, calls: Vec<ToolCall> },
    ToolResult { call_id: String, name: String, text: String },
}

impl Message {
    #[cfg(test)]
    pub fn user_text(t: impl Into<String>) -> Self {
        Message::User(vec![Part::Text(t.into())])
    }

    pub fn has_images(&self) -> bool {
        matches!(self, Message::User(parts) if parts.iter().any(|p| matches!(p, Part::Image(_))))
    }

    /// Replace images with a short placeholder (used for older turns so the
    /// context stays small: only the newest frames are sent as pixels).
    pub fn without_images(&self) -> Message {
        match self {
            Message::User(parts) => {
                let mut out = Vec::new();
                let mut dropped = 0;
                for p in parts {
                    match p {
                        Part::Image(_) => dropped += 1,
                        t => out.push(t.clone()),
                    }
                }
                if dropped > 0 {
                    out.push(Part::Text(format!(
                        "[{dropped} earlier screen frame(s) omitted]"
                    )));
                }
                Message::User(out)
            }
            m => m.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

pub struct Request<'a> {
    pub system: &'a str,
    pub messages: &'a [Message],
    pub tools: &'a [ToolSpec],
}

pub enum StreamEvent<'a> {
    /// Visible text from the model.
    Text(&'a str),
    /// Reasoning text (`<think>` blocks, `reasoning_content`), not a reply.
    Thinking(&'a str),
    /// A complete tool call, ready to execute.
    Call(ToolCall),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Flow {
    Continue,
    /// Stop reading the stream (the user stopped or took over).
    Abort,
}

#[derive(Debug, Default, Clone)]
pub struct Turn {
    pub text: String,
    pub calls: Vec<ToolCall>,
    pub aborted: bool,
}

pub trait ChatModel: Send {
    fn stream(
        &self,
        req: &Request<'_>,
        on_event: &mut dyn FnMut(StreamEvent<'_>) -> Flow,
    ) -> Result<Turn>;

    /// Convenience used by the "eyes" model.
    fn complete_text(&self, req: &Request<'_>) -> Result<String> {
        let t = self.stream(req, &mut |_| Flow::Continue)?;
        Ok(t.text)
    }
}

pub fn build(cfg: &ModelConfig) -> Result<Box<dyn ChatModel>> {
    Ok(match cfg.provider {
        Provider::Openai => Box::new(openai::OpenAiCompatible::new(cfg.clone())?),
        Provider::Anthropic => Box::new(anthropic::Anthropic::new(cfg.clone())?),
    })
}

/// The system prompt addition for the Hermes text protocol: the tool list in
/// the `<tools>` format Hermes models are trained on.
pub fn hermes_tools_prompt(tools: &[ToolSpec]) -> String {
    let list: Vec<String> = tools
        .iter()
        .map(|t| {
            json!({"type": "function", "function": {
                "name": t.name, "description": t.description, "parameters": t.parameters}})
            .to_string()
        })
        .collect();
    format!(
        "\n\n# Tools\n\nYou are a function calling AI model. You are provided with function \
         signatures within <tools></tools> XML tags. You may call one or more functions to \
         assist with the user query. Don't make assumptions about what values to plug into \
         functions.\n<tools>\n{}\n</tools>\n\nFor each function call return a json object with \
         function name and arguments within <tool_call></tool_call> XML tags:\n<tool_call>\n\
         {{\"name\": <function-name>, \"arguments\": <args-dict>}}\n</tool_call>",
        list.join("\n")
    )
}

/// Render an assistant turn's calls as Hermes text, for the text protocol.
pub fn hermes_render_calls(text: &str, calls: &[ToolCall]) -> String {
    let mut out = text.trim().to_string();
    for c in calls {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!(
            "<tool_call>\n{}\n</tool_call>",
            json!({"name": c.name, "arguments": c.args})
        ));
    }
    out
}

pub fn hermes_render_result(name: &str, text: &str) -> String {
    format!(
        "<tool_response>\n{}\n</tool_response>",
        json!({"name": name, "content": text})
    )
}

/// Whether tools go through the API or through text.
pub fn uses_native_tools(cfg: &ModelConfig) -> bool {
    cfg.tool_protocol == ToolProtocol::Native
}

/// Join an API base URL and a path without doubling slashes.
pub fn endpoint(base: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

/// The model ids the configured server offers (`GET /models`), sorted.
/// Used by the chat window's model picker.
pub fn list_models(cfg: &ModelConfig) -> Result<Vec<String>> {
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()?;
    let mut base = cfg.base_url.clone();
    let mut rb = match cfg.provider {
        Provider::Anthropic => {
            if !base.contains("anthropic") && base.contains("localhost:11434") {
                base = "https://api.anthropic.com/v1".into();
            }
            let mut rb = client
                .get(endpoint(&base, "models?limit=200"))
                .header("anthropic-version", "2023-06-01");
            let mut kc = cfg.clone();
            if kc.api_key_env == "OPENAI_API_KEY" {
                kc.api_key_env = "ANTHROPIC_API_KEY".into();
            }
            if let Some(k) = kc.api_key() {
                rb = rb.header("x-api-key", k);
            }
            rb
        }
        Provider::Openai => {
            let mut rb = client.get(endpoint(&base, "models"));
            if let Some(k) = cfg.api_key() {
                rb = rb.bearer_auth(k);
            }
            rb
        }
    };
    rb = rb.header("accept", "application/json");
    let resp = rb.send()?;
    if !resp.status().is_success() {
        return Err(http_error(resp));
    }
    let v: Value = resp.json()?;
    let mut ids: Vec<String> = v["data"]
        .as_array()
        .or_else(|| v["models"].as_array())
        .map(|a| {
            a.iter()
                .filter_map(|m| m["id"].as_str().or_else(|| m["name"].as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// Turn a non-success HTTP response into a readable error.
pub fn http_error(resp: reqwest::blocking::Response) -> anyhow::Error {
    let status = resp.status();
    let body = crate::redact::redact(&resp.text().unwrap_or_default());
    let msg = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.get("error"))
                .or_else(|| v.get("message"))
                .map(|m| {
                    m.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| m.to_string())
                })
        })
        .unwrap_or_else(|| body.chars().take(400).collect());
    let msg = crate::redact::redact(&msg);
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return anyhow::anyhow!(
            "the model server rejected the API key ({status}: {msg}). Set api_key_file (or \
             api_key_env / api_key) in the [model] section of the config"
        );
    }
    anyhow::anyhow!("model server returned {status}: {msg}")
}

/// Reads a `text/event-stream` body line by line and calls `on_data` with
/// each `data:` payload (and the preceding `event:` name, if any). Stops
/// when `on_data` returns `false`.
pub fn read_sse(
    resp: reqwest::blocking::Response,
    mut on_data: impl FnMut(Option<&str>, &str) -> Result<bool>,
) -> Result<()> {
    use std::io::{BufRead, BufReader};
    let reader = BufReader::with_capacity(16 * 1024, resp);
    let mut event: Option<String> = None;
    for line in reader.lines() {
        let line = line?;
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            event = None;
            continue;
        }
        if let Some(e) = line.strip_prefix("event:") {
            event = Some(e.trim().to_string());
        } else if let Some(d) = line.strip_prefix("data:")
            && !on_data(event.as_deref(), d.trim_start())? {
                break;
            }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_joins_cleanly() {
        assert_eq!(
            endpoint("http://x/v1/", "/chat/completions"),
            "http://x/v1/chat/completions"
        );
        assert_eq!(endpoint("http://x/v1", "messages"), "http://x/v1/messages");
    }

    #[test]
    fn strips_old_images() {
        let m = Message::User(vec![Part::Text("hi".into()), Part::Image("abc".into())]);
        assert!(m.has_images());
        let s = m.without_images();
        assert!(!s.has_images());
        match s {
            Message::User(p) => assert_eq!(p.len(), 2),
            _ => panic!("expected user message"),
        }
    }

    #[test]
    fn hermes_round_trip_render() {
        let c = ToolCall {
            id: "1".into(),
            name: "click".into(),
            args: json!({"x": 1, "y": 2}),
        };
        let text = hermes_render_calls("Clicking.", std::slice::from_ref(&c));
        let mut p = tags::TagParser::new();
        let mut calls = Vec::new();
        let mut sink = |e| {
            if let tags::TagEvent::Call(c) = e {
                calls.push(c)
            }
        };
        p.feed(&text, &mut sink);
        p.finish(&mut sink);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "click");
        assert_eq!(calls[0].args, json!({"x": 1, "y": 2}));
    }
}
