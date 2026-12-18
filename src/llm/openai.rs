//! OpenAI-compatible Chat Completions with streaming.
//!
//! Works with OpenAI, Ollama, vLLM, llama.cpp server, LM Studio, OpenRouter,
//! Groq, Together, Fireworks, DeepInfra, Nous Portal (Hermes), Gemini's
//! OpenAI endpoint and anything else that speaks the same API.

use super::tags::{TagEvent, TagParser};
use super::{
    endpoint, hermes_render_calls, hermes_render_result, hermes_tools_prompt, http_error, read_sse,
    uses_native_tools, ChatModel, Flow, Message, Part, Request, StreamEvent, ToolCall, Turn,
};
use crate::config::ModelConfig;
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

pub struct OpenAiCompatible {
    cfg: ModelConfig,
    http: reqwest::blocking::Client,
}

impl OpenAiCompatible {
    pub fn new(cfg: ModelConfig) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(cfg.timeout_secs.max(10)))
            .connect_timeout(Duration::from_secs(10))
            .pool_idle_timeout(Duration::from_secs(300))
            .tcp_nodelay(true)
            .build()?;
        Ok(Self { cfg, http })
    }

    fn is_official_openai(&self) -> bool {
        self.cfg.base_url.contains("api.openai.com")
    }

    pub fn build_body(&self, req: &Request<'_>) -> Value {
        let native = uses_native_tools(&self.cfg);
        let mut system = req.system.to_string();
        if !native && !req.tools.is_empty() {
            system.push_str(&hermes_tools_prompt(req.tools));
        }
        let mut messages = vec![json!({"role": "system", "content": system})];
        for m in req.messages {
            match m {
                Message::User(parts) => push_user(&mut messages, user_message(parts)),
                Message::Assistant { text, calls } => {
                    if native {
                        let mut msg = json!({"role": "assistant"});
                        msg["content"] = if text.is_empty() { Value::Null } else { json!(text) };
                        if !calls.is_empty() {
                            msg["tool_calls"] = calls
                                .iter()
                                .map(|c| {
                                    json!({"id": c.id, "type": "function", "function": {
                                        "name": c.name, "arguments": c.args.to_string()}})
                                })
                                .collect();
                        }
                        if msg["content"].is_null() && calls.is_empty() {
                            msg["content"] = json!("(no action)");
                        }
                        messages.push(msg);
                    } else {
                        let t = hermes_render_calls(text, calls);
                        messages.push(json!({"role": "assistant",
                            "content": if t.is_empty() { "(no action)".to_string() } else { t }}));
                    }
                }
                Message::ToolResult { call_id, name, text } => {
                    if native {
                        messages.push(json!({"role": "tool", "tool_call_id": call_id, "content": text}));
                    } else {
                        // Hermes: tool responses come back in a "tool" role
                        // on most servers, but a user turn is the most
                        // portable; merge consecutive results.
                        let rendered = hermes_render_result(name, text);
                        push_or_merge_user_text(&mut messages, rendered);
                    }
                }
            }
        }
        let mut body = json!({
            "model": self.cfg.name,
            "messages": messages,
            "stream": true,
        });
        if self.is_official_openai() {
            body["max_completion_tokens"] = json!(self.cfg.max_tokens);
        } else {
            body["max_tokens"] = json!(self.cfg.max_tokens);
            if self.cfg.temperature >= 0.0 {
                body["temperature"] = json!(self.cfg.temperature);
            }
        }
        if native && !req.tools.is_empty() {
            body["tools"] = req
                .tools
                .iter()
                .map(|t| {
                    json!({"type": "function", "function": {
                        "name": t.name, "description": t.description, "parameters": t.parameters}})
                })
                .collect();
            body["tool_choice"] = json!("auto");
        }
        body
    }
}

fn user_message(parts: &[Part]) -> Value {
    let has_image = parts.iter().any(|p| matches!(p, Part::Image(_)));
    if !has_image {
        let text: Vec<&str> = parts
            .iter()
            .filter_map(|p| match p {
                Part::Text(t) => Some(t.as_str()),
                Part::Image(_) => None,
            })
            .collect();
        return json!({"role": "user", "content": text.join("\n")});
    }
    let content: Vec<Value> = parts
        .iter()
        .map(|p| match p {
            Part::Text(t) => json!({"type": "text", "text": t}),
            Part::Image(b64) => json!({"type": "image_url", "image_url": {
                "url": format!("data:image/jpeg;base64,{b64}"), "detail": "high"}}),
        })
        .collect();
    json!({"role": "user", "content": content})
}

fn push_or_merge_user_text(messages: &mut Vec<Value>, text: String) {
    push_user(messages, json!({"role": "user", "content": text}));
}

/// Append a user message, merging it into the previous one if that is also
/// a user message: many chat templates (llama.cpp, Hermes, Mistral) reject
/// two user turns in a row.
fn push_user(messages: &mut Vec<Value>, msg: Value) {
    let Some(last) = messages.last_mut() else {
        messages.push(msg);
        return;
    };
    if last["role"] != "user" {
        messages.push(msg);
        return;
    }
    match (last["content"].as_str(), msg["content"].as_str()) {
        (Some(a), Some(b)) => {
            last["content"] = json!(format!("{a}\n{b}"));
        }
        _ => {
            let as_parts = |c: &Value| -> Vec<Value> {
                match c {
                    Value::String(s) => vec![json!({"type": "text", "text": s})],
                    Value::Array(a) => a.clone(),
                    _ => vec![],
                }
            };
            let mut parts = as_parts(&last["content"]);
            parts.extend(as_parts(&msg["content"]));
            last["content"] = Value::Array(parts);
        }
    }
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    args: String,
    emitted: bool,
}

fn finish_call(p: &mut PartialCall, idx: u64) -> Option<ToolCall> {
    if p.emitted || p.name.is_empty() {
        return None;
    }
    p.emitted = true;
    let args = if p.args.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&p.args).unwrap_or_else(|e| {
            log::warn!("bad tool arguments ({e}): {}", p.args);
            json!({})
        })
    };
    Some(ToolCall {
        id: if p.id.is_empty() { format!("call_{idx}") } else { p.id.clone() },
        name: p.name.clone(),
        args,
    })
}

impl ChatModel for OpenAiCompatible {
    fn stream(
        &self,
        req: &Request<'_>,
        on_event: &mut dyn FnMut(StreamEvent<'_>) -> Flow,
    ) -> Result<Turn> {
        let body = self.build_body(req);
        let mut rb = self
            .http
            .post(endpoint(&self.cfg.base_url, "chat/completions"))
            .header("Accept", "text/event-stream")
            .json(&body);
        if let Some(key) = self.cfg.api_key() {
            rb = rb.bearer_auth(key);
        }
        if self.cfg.base_url.contains("openrouter.ai") {
            rb = rb
                .header("X-Title", "Open Skydive")
                .header("HTTP-Referer", "https://github.com/open-skydive/open-skydive");
        }
        let resp = rb.send()?;
        if !resp.status().is_success() {
            return Err(http_error(resp));
        }
        let is_sse = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("event-stream"));

        let mut turn = Turn::default();
        let mut tags = TagParser::new();
        let mut partial: BTreeMap<u64, PartialCall> = BTreeMap::new();
        let mut aborted = false;

        // Handles one parsed chunk (a streamed delta, or a whole message for
        // servers that ignore `stream`).
        let mut handle = |v: &Value,
                          turn: &mut Turn,
                          tags: &mut TagParser,
                          partial: &mut BTreeMap<u64, PartialCall>|
         -> Flow {
            let choice = &v["choices"][0];
            let delta = if choice.get("delta").is_some() { &choice["delta"] } else { &choice["message"] };
            let mut flow = Flow::Continue;
            for key in ["reasoning_content", "reasoning"] {
                if let Some(r) = delta.get(key).and_then(|r| r.as_str())
                    && !r.is_empty() && on_event(StreamEvent::Thinking(r)) == Flow::Abort {
                        flow = Flow::Abort;
                    }
            }
            if let Some(content) = delta.get("content").and_then(|c| c.as_str()) {
                tags.feed(content, &mut |e| match e {
                    TagEvent::Text(t) => {
                        turn.text.push_str(&t);
                        if on_event(StreamEvent::Text(&t)) == Flow::Abort {
                            flow = Flow::Abort;
                        }
                    }
                    TagEvent::Thinking(t) => {
                        if on_event(StreamEvent::Thinking(&t)) == Flow::Abort {
                            flow = Flow::Abort;
                        }
                    }
                    TagEvent::Call(c) => {
                        if flow == Flow::Continue {
                            turn.calls.push(c.clone());
                            if on_event(StreamEvent::Call(c)) == Flow::Abort {
                                flow = Flow::Abort;
                            }
                        }
                    }
                });
            }
            if let Some(tcs) = delta.get("tool_calls").and_then(|t| t.as_array()) {
                for tc in tcs {
                    let idx = tc.get("index").and_then(|i| i.as_u64()).unwrap_or(partial.len() as u64);
                    // A new index means every earlier call is complete:
                    // run it now instead of waiting for the end.
                    let earlier: Vec<u64> = partial.keys().copied().filter(|k| *k < idx).collect();
                    for k in earlier {
                        if let Some(c) = partial.get_mut(&k).and_then(|p| finish_call(p, k))
                            && flow == Flow::Continue {
                                turn.calls.push(c.clone());
                                if on_event(StreamEvent::Call(c)) == Flow::Abort {
                                    flow = Flow::Abort;
                                }
                            }
                    }
                    let p = partial.entry(idx).or_default();
                    if let Some(id) = tc.get("id").and_then(|i| i.as_str())
                        && !id.is_empty() {
                            p.id = id.to_string();
                        }
                    let f = &tc["function"];
                    if let Some(n) = f.get("name").and_then(|n| n.as_str()) {
                        p.name.push_str(n);
                    }
                    match f.get("arguments") {
                        Some(Value::String(a)) => p.args.push_str(a),
                        Some(obj @ Value::Object(_)) => p.args = obj.to_string(),
                        _ => {}
                    }
                }
            }
            flow
        };

        if is_sse {
            read_sse(resp, |_, data| {
                if data == "[DONE]" {
                    return Ok(false);
                }
                let v: Value = match serde_json::from_str(data) {
                    Ok(v) => v,
                    Err(_) => return Ok(true),
                };
                if let Some(err) = v.get("error") {
                    bail!("model error: {}", err.get("message").unwrap_or(err));
                }
                if handle(&v, &mut turn, &mut tags, &mut partial) == Flow::Abort {
                    aborted = true;
                    return Ok(false);
                }
                Ok(true)
            })?;
        } else {
            let v: Value = resp.json()?;
            if handle(&v, &mut turn, &mut tags, &mut partial) == Flow::Abort {
                aborted = true;
            }
        }

        if !aborted {
            let keys: Vec<u64> = partial.keys().copied().collect();
            for k in keys {
                if let Some(c) = partial.get_mut(&k).and_then(|p| finish_call(p, k)) {
                    turn.calls.push(c.clone());
                    if on_event(StreamEvent::Call(c)) == Flow::Abort {
                        aborted = true;
                        break;
                    }
                }
            }
        }
        if !aborted {
            let mut late = Vec::new();
            tags.finish(&mut |e| match e {
                TagEvent::Text(t) => {
                    turn.text.push_str(&t);
                    on_event(StreamEvent::Text(&t));
                }
                TagEvent::Thinking(t) => {
                    on_event(StreamEvent::Thinking(&t));
                }
                TagEvent::Call(c) => late.push(c),
            });
            for c in late {
                turn.calls.push(c.clone());
                if on_event(StreamEvent::Call(c)) == Flow::Abort {
                    aborted = true;
                    break;
                }
            }
        }
        turn.aborted = aborted;
        Ok(turn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ToolProtocol;
    use crate::llm::ToolSpec;

    fn tools() -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "click",
            description: "click",
            parameters: json!({"type": "object", "properties": {}}),
        }]
    }

    #[test]
    fn native_body_has_tools_and_tool_messages() {
        let m = OpenAiCompatible::new(ModelConfig::default()).unwrap();
        let msgs = vec![
            Message::user_text("do it"),
            Message::Assistant {
                text: String::new(),
                calls: vec![ToolCall { id: "c1".into(), name: "click".into(), args: json!({"x": 1}) }],
            },
            Message::ToolResult { call_id: "c1".into(), name: "click".into(), text: "ok".into() },
        ];
        let t = tools();
        let body = m.build_body(&Request { system: "sys", messages: &msgs, tools: &t });
        assert_eq!(body["tools"][0]["function"]["name"], "click");
        assert_eq!(body["messages"][2]["tool_calls"][0]["function"]["arguments"], "{\"x\":1}");
        assert_eq!(body["messages"][3]["role"], "tool");
        assert_eq!(body["stream"], true);
    }

    #[test]
    fn hermes_body_puts_tools_in_prompt() {
        let cfg = ModelConfig { tool_protocol: ToolProtocol::Hermes, ..ModelConfig::default() };
        let m = OpenAiCompatible::new(cfg).unwrap();
        let msgs = vec![
            Message::user_text("do it"),
            Message::Assistant {
                text: "ok".into(),
                calls: vec![ToolCall { id: "c1".into(), name: "click".into(), args: json!({}) }],
            },
            Message::ToolResult { call_id: "c1".into(), name: "click".into(), text: "done".into() },
            Message::user_text("next frame"),
        ];
        let t = tools();
        let body = m.build_body(&Request { system: "sys", messages: &msgs, tools: &t });
        assert!(body.get("tools").is_none());
        let sys = body["messages"][0]["content"].as_str().unwrap();
        assert!(sys.contains("<tools>") && sys.contains("\"click\""));
        let asst = body["messages"][2]["content"].as_str().unwrap();
        assert!(asst.contains("<tool_call>"));
        let user = body["messages"][3]["content"].as_str().unwrap();
        assert!(user.contains("<tool_response>") && user.contains("next frame"));
    }
}
