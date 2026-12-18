//! Anthropic Messages API with streaming. Each `tool_use` block is executed
//! the moment its `content_block_stop` arrives.

use super::tags::{TagEvent, TagParser};
use super::{
    endpoint, hermes_render_calls, hermes_render_result, hermes_tools_prompt, http_error, read_sse,
    uses_native_tools, ChatModel, Flow, Message, Part, Request, StreamEvent, ToolCall, Turn,
};
use crate::config::ModelConfig;
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

pub struct Anthropic {
    cfg: ModelConfig,
    http: reqwest::blocking::Client,
}

impl Anthropic {
    pub fn new(mut cfg: ModelConfig) -> Result<Self> {
        if cfg.base_url.contains("localhost:11434") || cfg.base_url.is_empty() {
            cfg.base_url = "https://api.anthropic.com/v1".into();
        }
        if cfg.api_key_env == "OPENAI_API_KEY" {
            cfg.api_key_env = "ANTHROPIC_API_KEY".into();
        }
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(cfg.timeout_secs.max(10)))
            .connect_timeout(Duration::from_secs(10))
            .pool_idle_timeout(Duration::from_secs(300))
            .tcp_nodelay(true)
            .build()?;
        Ok(Self { cfg, http })
    }

    pub fn build_body(&self, req: &Request<'_>) -> Value {
        let native = uses_native_tools(&self.cfg);
        let mut system = req.system.to_string();
        if !native && !req.tools.is_empty() {
            system.push_str(&hermes_tools_prompt(req.tools));
        }
        let mut messages: Vec<Value> = Vec::new();
        for m in req.messages {
            let (role, blocks): (&str, Vec<Value>) = match m {
                Message::User(parts) => (
                    "user",
                    parts
                        .iter()
                        .map(|p| match p {
                            Part::Text(t) => json!({"type": "text", "text": t}),
                            Part::Image(b64) => json!({"type": "image", "source": {
                                "type": "base64", "media_type": "image/jpeg", "data": b64}}),
                        })
                        .collect(),
                ),
                Message::Assistant { text, calls } => {
                    let mut blocks = Vec::new();
                    if native {
                        if !text.trim().is_empty() {
                            blocks.push(json!({"type": "text", "text": text}));
                        }
                        for c in calls {
                            blocks.push(json!({"type": "tool_use", "id": c.id, "name": c.name,
                                "input": if c.args.is_object() { c.args.clone() } else { json!({}) }}));
                        }
                    } else {
                        let t = hermes_render_calls(text, calls);
                        if !t.is_empty() {
                            blocks.push(json!({"type": "text", "text": t}));
                        }
                    }
                    if blocks.is_empty() {
                        blocks.push(json!({"type": "text", "text": "(no action)"}));
                    }
                    ("assistant", blocks)
                }
                Message::ToolResult { call_id, name, text } => {
                    let block = if native {
                        json!({"type": "tool_result", "tool_use_id": call_id, "content": text})
                    } else {
                        json!({"type": "text", "text": hermes_render_result(name, text)})
                    };
                    ("user", vec![block])
                }
            };
            // The API wants alternating roles: merge consecutive turns.
            match messages.last_mut() {
                Some(last) if last["role"] == role => {
                    if let Some(arr) = last["content"].as_array_mut() {
                        arr.extend(blocks);
                    }
                }
                _ => messages.push(json!({"role": role, "content": blocks})),
            }
        }
        let mut body = json!({
            "model": self.cfg.name,
            "max_tokens": self.cfg.max_tokens,
            "system": system,
            "messages": messages,
            "stream": true,
        });
        if self.cfg.temperature >= 0.0 {
            body["temperature"] = json!(self.cfg.temperature);
        }
        if native && !req.tools.is_empty() {
            body["tools"] = req
                .tools
                .iter()
                .map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.parameters}))
                .collect();
        }
        body
    }
}

struct Block {
    kind: String,
    id: String,
    name: String,
    json: String,
}

impl ChatModel for Anthropic {
    fn stream(
        &self,
        req: &Request<'_>,
        on_event: &mut dyn FnMut(StreamEvent<'_>) -> Flow,
    ) -> Result<Turn> {
        let body = self.build_body(req);
        let mut rb = self
            .http
            .post(endpoint(&self.cfg.base_url, "messages"))
            .header("anthropic-version", "2023-06-01")
            .header("Accept", "text/event-stream")
            .json(&body);
        if let Some(key) = self.cfg.api_key() {
            rb = rb.header("x-api-key", key);
        }
        let resp = rb.send()?;
        if !resp.status().is_success() {
            return Err(http_error(resp));
        }
        let mut turn = Turn::default();
        let mut tags = TagParser::new();
        let mut blocks: HashMap<u64, Block> = HashMap::new();
        let mut aborted = false;

        read_sse(resp, |_event, data| {
            let v: Value = match serde_json::from_str(data) {
                Ok(v) => v,
                Err(_) => return Ok(true),
            };
            let mut flow = Flow::Continue;
            match v["type"].as_str().unwrap_or("") {
                "error" => bail!("model error: {}", v["error"]["message"].as_str().unwrap_or("unknown")),
                "content_block_start" => {
                    let idx = v["index"].as_u64().unwrap_or(0);
                    let cb = &v["content_block"];
                    blocks.insert(
                        idx,
                        Block {
                            kind: cb["type"].as_str().unwrap_or("").to_string(),
                            id: cb["id"].as_str().unwrap_or("").to_string(),
                            name: cb["name"].as_str().unwrap_or("").to_string(),
                            json: String::new(),
                        },
                    );
                }
                "content_block_delta" => {
                    let idx = v["index"].as_u64().unwrap_or(0);
                    let d = &v["delta"];
                    match d["type"].as_str().unwrap_or("") {
                        "text_delta" => {
                            let text = d["text"].as_str().unwrap_or("");
                            tags.feed(text, &mut |e| match e {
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
                        "thinking_delta" => {
                            if let Some(t) = d["thinking"].as_str()
                                && on_event(StreamEvent::Thinking(t)) == Flow::Abort {
                                    flow = Flow::Abort;
                                }
                        }
                        "input_json_delta" => {
                            if let Some(b) = blocks.get_mut(&idx) {
                                b.json.push_str(d["partial_json"].as_str().unwrap_or(""));
                            }
                        }
                        _ => {}
                    }
                }
                "content_block_stop" => {
                    let idx = v["index"].as_u64().unwrap_or(0);
                    if let Some(b) = blocks.remove(&idx)
                        && b.kind == "tool_use" {
                            let args = if b.json.trim().is_empty() {
                                json!({})
                            } else {
                                serde_json::from_str(&b.json).unwrap_or(json!({}))
                            };
                            let call = ToolCall { id: b.id, name: b.name, args };
                            turn.calls.push(call.clone());
                            if on_event(StreamEvent::Call(call)) == Flow::Abort {
                                flow = Flow::Abort;
                            }
                        }
                }
                "message_stop" => return Ok(false),
                _ => {}
            }
            if flow == Flow::Abort {
                aborted = true;
                return Ok(false);
            }
            Ok(true)
        })?;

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
    use crate::config::Provider;
    use crate::llm::ToolSpec;

    #[test]
    fn merges_tool_results_with_next_user_turn() {
        let cfg = ModelConfig {
            provider: Provider::Anthropic,
            name: "claude-sonnet-5-5".into(),
            ..ModelConfig::default()
        };
        let m = Anthropic::new(cfg).unwrap();
        let msgs = vec![
            Message::user_text("task"),
            Message::Assistant {
                text: "Clicking".into(),
                calls: vec![ToolCall { id: "t1".into(), name: "click".into(), args: json!({"x": 2}) }],
            },
            Message::ToolResult { call_id: "t1".into(), name: "click".into(), text: "ok".into() },
            Message::User(vec![Part::Text("frame".into()), Part::Image("AAAA".into())]),
        ];
        let tools = vec![ToolSpec { name: "click", description: "d", parameters: json!({"type": "object"}) }];
        let body = m.build_body(&Request { system: "s", messages: &msgs, tools: &tools });
        let ms = body["messages"].as_array().unwrap();
        assert_eq!(ms.len(), 3, "tool_result and next frame share one user turn");
        assert_eq!(ms[1]["content"][1]["type"], "tool_use");
        assert_eq!(ms[2]["content"][0]["type"], "tool_result");
        assert_eq!(ms[2]["content"][2]["type"], "image");
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
    }
}
