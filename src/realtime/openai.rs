//! OpenAI Realtime API (GA) over a WebSocket.
//!
//! Protocol (https://platform.openai.com/docs/api-reference/realtime):
//! `session.update` configures the session (`session.updated` confirms);
//! the client streams `input_audio_buffer.append` (24 kHz PCM16) and adds
//! screen frames as `input_image` message items. Server VAD commits the
//! user's speech and starts responses on its own. The server streams
//! `response.output_audio.delta`, transcripts and
//! `response.function_call_arguments.done`; the client answers with a
//! `function_call_output` item and `response.create`. The beta names
//! (`response.audio.delta`, ...) are accepted too.

use super::{Event, Input, Output, Protocol, b64, base64_to_pcm16};
use crate::config::RealtimeConfig;
use crate::llm::{ToolCall, ToolSpec};
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Instant;
use tungstenite::client::IntoClientRequest;
use tungstenite::handshake::client::Request;
use tungstenite::http::HeaderValue;

pub const DEFAULT_MODEL: &str = "gpt-realtime";
pub const DEFAULT_VOICE: &str = "marin";
const URL: &str = "wss://api.openai.com/v1/realtime";
pub const RATE: u32 = 24_000;
/// Screen frames kept in the conversation; older ones are deleted so the
/// context does not fill up with stale screenshots.
const KEEP_FRAMES: usize = 3;
const TRANSCRIBE_MODEL: &str = "gpt-4o-mini-transcribe";

/// The assistant audio item being played, for truncation on barge-in.
struct Speaking {
    item_id: String,
    content_index: u64,
    started: Instant,
    received_ms: f64,
}

pub struct OpenAi {
    key: String,
    model: String,
    voice: String,
    system: String,
    tools: Vec<Value>,
    /// A response is in progress (or `response.create` is on its way).
    response_active: bool,
    /// `response.create` was sent and `response.created` has not come yet.
    create_sent: bool,
    /// Tool calls the model is waiting on.
    pending_calls: HashSet<String>,
    /// Tool names by call id, from `response.output_item.added`.
    call_names: HashMap<String, String>,
    /// A response should be requested once nothing is pending.
    want_response: bool,
    frames: VecDeque<String>,
    seq: u64,
    nonce: String,
    speaking: Option<Speaking>,
}

impl OpenAi {
    pub fn new(cfg: &RealtimeConfig, key: String, system: &str, tools: &[ToolSpec]) -> Self {
        let nonce = format!(
            "{:x}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64 & 0xff_ffff_ffff)
                .unwrap_or(0)
        );
        Self {
            key,
            model: cfg.model.clone().filter(|m| !m.trim().is_empty()).unwrap_or_else(|| DEFAULT_MODEL.into()),
            voice: cfg.voice.clone().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| DEFAULT_VOICE.into()),
            system: system.to_string(),
            tools: tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    })
                })
                .collect(),
            response_active: false,
            create_sent: false,
            pending_calls: HashSet::new(),
            call_names: HashMap::new(),
            want_response: false,
            frames: VecDeque::new(),
            seq: 0,
            nonce,
            speaking: None,
        }
    }

    pub(crate) fn session_update(&self) -> Value {
        let format = json!({ "type": "audio/pcm", "rate": RATE });
        let mut session = json!({
            "type": "realtime",
            "output_modalities": ["audio"],
            "audio": {
                "input": {
                    "format": format,
                    "transcription": { "model": TRANSCRIBE_MODEL },
                    "turn_detection": {
                        "type": "server_vad",
                        "create_response": true,
                        "interrupt_response": true,
                    },
                },
                "output": {
                    "format": format,
                    "voice": self.voice,
                },
            },
        });
        if !self.system.is_empty() {
            session["instructions"] = json!(self.system);
        }
        if !self.tools.is_empty() {
            session["tools"] = json!(self.tools);
            session["tool_choice"] = json!("auto");
        }
        json!({ "type": "session.update", "session": session })
    }

    fn next_id(&mut self, prefix: &str) -> String {
        self.seq += 1;
        // Item ids are limited to 32 characters.
        let mut id = format!("{prefix}_{}_{}", self.nonce, self.seq);
        id.truncate(32);
        id
    }

    /// `response.create` if one is wanted and nothing blocks it.
    fn maybe_create(&mut self, out: &mut Vec<String>) {
        if self.want_response && self.pending_calls.is_empty() && !self.response_active {
            self.want_response = false;
            self.response_active = true;
            self.create_sent = true;
            out.push(json!({ "type": "response.create" }).to_string());
        }
    }

    fn user_message(content: Value) -> Value {
        json!({ "type": "conversation.item.create", "item": {
            "type": "message",
            "role": "user",
            "content": [content],
        }})
    }
}

impl Protocol for OpenAi {
    fn name(&self) -> &'static str {
        "openai"
    }

    fn request(&self) -> Result<Request> {
        let mut req = format!("{URL}?model={}", self.model).into_client_request()?;
        req.headers_mut()
            .insert("Authorization", HeaderValue::from_str(&format!("Bearer {}", self.key))?);
        Ok(req)
    }

    fn setup(&mut self) -> Vec<String> {
        vec![self.session_update().to_string()]
    }

    fn input_rate(&self) -> u32 {
        RATE
    }

    fn max_fps(&self) -> f32 {
        // Every frame becomes a conversation item; more than this only
        // burns tokens.
        2.0
    }

    fn audio(&mut self, pcm: &[i16]) -> String {
        json!({ "type": "input_audio_buffer.append", "audio": super::pcm16_to_base64(pcm) }).to_string()
    }

    fn encode(&mut self, input: Input) -> Vec<String> {
        let mut out = Vec::new();
        match input {
            Input::Frame(jpeg) => {
                let id = self.next_id("frame");
                let mut msg = Self::user_message(json!({
                    "type": "input_image",
                    "image_url": format!("data:image/jpeg;base64,{}", b64(&jpeg)),
                }));
                msg["item"]["id"] = json!(id);
                out.push(msg.to_string());
                self.frames.push_back(id);
                while self.frames.len() > KEEP_FRAMES {
                    if let Some(old) = self.frames.pop_front() {
                        out.push(json!({ "type": "conversation.item.delete", "item_id": old }).to_string());
                    }
                }
            }
            Input::Text(t) => {
                out.push(Self::user_message(json!({ "type": "input_text", "text": t })).to_string());
                self.want_response = true;
                self.maybe_create(&mut out);
            }
            Input::ToolResult { call_id, name, output } => {
                out.push(
                    json!({ "type": "conversation.item.create", "item": {
                        "type": "function_call_output",
                        "call_id": call_id,
                        "output": output,
                    }})
                    .to_string(),
                );
                self.pending_calls.remove(&call_id);
                if !super::SILENT_TOOLS.contains(&name.as_str()) {
                    self.want_response = true;
                }
                self.maybe_create(&mut out);
            }
            Input::Audio(..) | Input::Note(_) | Input::Override | Input::Elements(_) | Input::Close => {}
        }
        out
    }

    fn decode(&mut self, text: &str) -> Vec<Event> {
        let v: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                log::warn!("openai realtime: unparseable server event: {e}");
                return Vec::new();
            }
        };
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let mut ev = Vec::new();
        let mut replies = Vec::new();
        match v.get("type").and_then(Value::as_str).unwrap_or("") {
            "session.updated" => ev.push(Event::Ready),
            "error" => {
                let e = v.get("error").unwrap_or(&Value::Null);
                let code = e.get("code").and_then(Value::as_str).unwrap_or("");
                let msg = e.get("message").and_then(Value::as_str).unwrap_or("unknown error");
                if self.create_sent && code != "conversation_already_has_active_response" {
                    // Our response.create failed: don't wait for it forever.
                    self.create_sent = false;
                    self.response_active = false;
                }
                ev.push(Event::Out(Output::Error(if code.is_empty() {
                    msg.to_string()
                } else {
                    format!("{msg} ({code})")
                })));
            }
            "input_audio_buffer.speech_started" => {
                if let Some(sp) = self.speaking.take() {
                    let played = sp.started.elapsed().as_secs_f64() * 1000.0;
                    if played < sp.received_ms {
                        replies.push(json!({
                            "type": "conversation.item.truncate",
                            "item_id": sp.item_id,
                            "content_index": sp.content_index,
                            "audio_end_ms": played as u64,
                        }));
                    }
                }
                ev.push(Event::Out(Output::Interrupted));
            }
            "conversation.item.input_audio_transcription.delta" => {
                let d = s("delta");
                if !d.is_empty() {
                    ev.push(Event::Out(Output::UserTranscript { text: d, done: false }));
                }
            }
            "conversation.item.input_audio_transcription.completed" => {
                ev.push(Event::Out(Output::UserTranscript { text: s("transcript").trim().into(), done: true }));
            }
            "conversation.item.input_audio_transcription.failed" => {
                log::warn!("openai realtime: input transcription failed: {}", v["error"]);
            }
            "response.created" => {
                self.response_active = true;
                self.create_sent = false;
            }
            "response.output_audio.delta" | "response.audio.delta" => {
                if let Some(pcm) = base64_to_pcm16(&s("delta")) {
                    let item_id = s("item_id");
                    let ms = pcm.len() as f64 * 1000.0 / RATE as f64;
                    match &mut self.speaking {
                        Some(sp) if sp.item_id == item_id => sp.received_ms += ms,
                        _ => {
                            self.speaking = Some(Speaking {
                                item_id,
                                content_index: v.get("content_index").and_then(Value::as_u64).unwrap_or(0),
                                started: Instant::now(),
                                received_ms: ms,
                            })
                        }
                    }
                    ev.push(Event::Out(Output::Audio(pcm, RATE)));
                }
            }
            "response.output_audio_transcript.delta"
            | "response.audio_transcript.delta"
            | "response.output_text.delta"
            | "response.text.delta" => {
                let d = s("delta");
                if !d.is_empty() {
                    ev.push(Event::Out(Output::ModelTranscript { text: d, done: false }));
                }
            }
            "response.output_audio_transcript.done" | "response.audio_transcript.done" => {
                ev.push(Event::Out(Output::ModelTranscript { text: s("transcript"), done: true }));
            }
            "response.output_text.done" | "response.text.done" => {
                ev.push(Event::Out(Output::ModelTranscript { text: s("text"), done: true }));
            }
            "response.output_item.added" => {
                let item = &v["item"];
                if item["type"] == "function_call"
                    && let (Some(id), Some(name)) = (item["call_id"].as_str(), item["name"].as_str())
                {
                    self.call_names.insert(id.into(), name.into());
                }
            }
            "response.function_call_arguments.done" => {
                let id = s("call_id");
                let name = match v.get("name").and_then(Value::as_str) {
                    Some(n) if !n.is_empty() => n.to_string(),
                    _ => self.call_names.get(&id).cloned().unwrap_or_default(),
                };
                let raw = s("arguments");
                let args = if raw.trim().is_empty() {
                    json!({})
                } else {
                    serde_json::from_str(&raw).unwrap_or_else(|e| {
                        log::warn!("openai realtime: bad arguments for {name}: {e}");
                        json!({})
                    })
                };
                self.call_names.remove(&id);
                self.pending_calls.insert(id.clone());
                ev.push(Event::Out(Output::ToolCall(ToolCall { id, name, args })));
            }
            "response.done" => {
                self.response_active = false;
                self.create_sent = false;
                let r = &v["response"];
                match r["status"].as_str() {
                    Some("failed") => {
                        let why = r.pointer("/status_details/error/message").and_then(Value::as_str);
                        ev.push(Event::Out(Output::Error(format!(
                            "response failed: {}",
                            why.map(String::from).unwrap_or_else(|| r["status_details"].to_string())
                        ))));
                    }
                    Some("incomplete") => {
                        log::info!("openai realtime: response incomplete: {}", r["status_details"]);
                    }
                    _ => {}
                }
                ev.push(Event::Out(Output::TurnComplete));
                let mut more = Vec::new();
                self.maybe_create(&mut more);
                ev.extend(more.into_iter().map(Event::Reply));
            }
            _ => {}
        }
        ev.extend(replies.into_iter().map(|r| Event::Reply(r.to_string())));
        ev
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn openai(tools: &[ToolSpec]) -> OpenAi {
        OpenAi::new(&RealtimeConfig::default(), "sk-test".into(), "Be brief.", tools)
    }

    fn replies(ev: &[Event]) -> Vec<Value> {
        ev.iter()
            .filter_map(|e| match e {
                Event::Reply(r) => Some(serde_json::from_str(r).unwrap()),
                _ => None,
            })
            .collect()
    }

    fn parse(msgs: &[String]) -> Vec<Value> {
        msgs.iter().map(|m| serde_json::from_str(m).unwrap()).collect()
    }

    #[test]
    fn session_update_shape() {
        let tool = ToolSpec {
            name: "click",
            description: "Click.",
            parameters: json!({"type": "object", "properties": {"x": {"type": "number"}}}),
        };
        let v = openai(&[tool]).session_update();
        assert_eq!(v["type"], "session.update");
        let s = &v["session"];
        assert_eq!(s["type"], "realtime");
        assert_eq!(s["instructions"], "Be brief.");
        assert_eq!(s["output_modalities"], json!(["audio"]));
        assert_eq!(s["audio"]["input"]["format"], json!({"type": "audio/pcm", "rate": 24000}));
        assert_eq!(s["audio"]["input"]["turn_detection"]["type"], "server_vad");
        assert!(s["audio"]["input"]["transcription"]["model"].is_string());
        assert_eq!(s["audio"]["output"]["voice"], "marin");
        assert_eq!(s["tools"][0], json!({"type": "function", "name": "click", "description": "Click.", "parameters": {"type": "object", "properties": {"x": {"type": "number"}}}}));
        assert_eq!(s["tool_choice"], "auto");
    }

    #[test]
    fn request_has_bearer_and_model() {
        let r = openai(&[]).request().unwrap();
        assert_eq!(r.uri().query(), Some("model=gpt-realtime"));
        assert_eq!(r.headers()["Authorization"], "Bearer sk-test");
        assert!(r.headers().get("OpenAI-Beta").is_none());
    }

    #[test]
    fn ready_on_session_updated() {
        let mut o = openai(&[]);
        assert!(o.decode(r#"{"type":"session.created","session":{}}"#).is_empty());
        assert_eq!(o.decode(r#"{"type":"session.updated","session":{}}"#), vec![Event::Ready]);
    }

    #[test]
    fn audio_and_transcripts_new_and_old_names() {
        let mut o = openai(&[]);
        for name in ["response.output_audio.delta", "response.audio.delta"] {
            let ev = o.decode(&format!(r#"{{"type":"{name}","item_id":"msg_1","content_index":0,"delta":"AQD+/w=="}}"#));
            assert_eq!(ev, vec![Event::Out(Output::Audio(vec![1, -2], 24_000))]);
        }
        let ev = o.decode(r#"{"type":"response.output_audio_transcript.delta","delta":"Hi"}"#);
        assert_eq!(ev, vec![Event::Out(Output::ModelTranscript { text: "Hi".into(), done: false })]);
        let ev = o.decode(r#"{"type":"response.audio_transcript.done","transcript":"Hi there."}"#);
        assert_eq!(ev, vec![Event::Out(Output::ModelTranscript { text: "Hi there.".into(), done: true })]);
        let ev = o.decode(r#"{"type":"conversation.item.input_audio_transcription.delta","item_id":"i","delta":"Hey"}"#);
        assert_eq!(ev, vec![Event::Out(Output::UserTranscript { text: "Hey".into(), done: false })]);
        let ev = o.decode(r#"{"type":"conversation.item.input_audio_transcription.completed","item_id":"i","content_index":0,"transcript":"Hey, can you hear me?"}"#);
        assert_eq!(ev, vec![Event::Out(Output::UserTranscript { text: "Hey, can you hear me?".into(), done: true })]);
    }

    #[test]
    fn interruption_truncates_unplayed_audio() {
        let mut o = openai(&[]);
        // 1 s of audio arrives at once; the user talks right away.
        let second = super::super::pcm16_to_base64(&vec![0i16; 24_000]);
        o.decode(&format!(r#"{{"type":"response.output_audio.delta","item_id":"msg_7","content_index":0,"delta":"{second}"}}"#));
        let ev = o.decode(r#"{"type":"input_audio_buffer.speech_started","audio_start_ms":1000,"item_id":"msg_8"}"#);
        assert_eq!(ev[0], Event::Out(Output::Interrupted));
        let r = replies(&ev);
        assert_eq!(r[0]["type"], "conversation.item.truncate");
        assert_eq!(r[0]["item_id"], "msg_7");
        assert_eq!(r[0]["content_index"], 0);
        assert!(r[0]["audio_end_ms"].as_u64().unwrap() < 1000);
        // Talking again without new model audio sends no second truncate.
        let ev = o.decode(r#"{"type":"input_audio_buffer.speech_started","audio_start_ms":3000,"item_id":"msg_9"}"#);
        assert_eq!(ev, vec![Event::Out(Output::Interrupted)]);
    }

    #[test]
    fn function_call_round_trip() {
        let mut o = openai(&[]);
        o.decode(r#"{"type":"response.created","response":{"id":"resp_1"}}"#);
        o.decode(r#"{"type":"response.output_item.added","item":{"type":"function_call","call_id":"call_2","name":"scroll"}}"#);
        let ev = o.decode(r#"{"type":"response.function_call_arguments.done","response_id":"resp_1","item_id":"fc_1","output_index":0,"call_id":"call_1","name":"click","arguments":"{\"x\": 5}"}"#);
        assert_eq!(ev, vec![Event::Out(Output::ToolCall(ToolCall { id: "call_1".into(), name: "click".into(), args: json!({"x": 5}) }))]);
        // Beta event without a name: taken from output_item.added.
        let ev = o.decode(r#"{"type":"response.function_call_arguments.done","call_id":"call_2","arguments":""}"#);
        assert_eq!(ev, vec![Event::Out(Output::ToolCall(ToolCall { id: "call_2".into(), name: "scroll".into(), args: json!({}) }))]);

        // First result while the response is still running: no response.create yet.
        let m = parse(&o.encode(Input::ToolResult { call_id: "call_1".into(), name: "click".into(), output: "ok".into() }));
        assert_eq!(m, vec![json!({"type": "conversation.item.create", "item": {"type": "function_call_output", "call_id": "call_1", "output": "ok"}})]);
        let ev = o.decode(r#"{"type":"response.done","response":{"status":"completed","output":[]}}"#);
        assert_eq!(ev, vec![Event::Out(Output::TurnComplete)], "call_2 still pending");
        // Last result: now the model is asked to continue.
        let m = parse(&o.encode(Input::ToolResult { call_id: "call_2".into(), name: "scroll".into(), output: "done".into() }));
        assert_eq!(m.len(), 2);
        assert_eq!(m[1], json!({"type": "response.create"}));
        // A failed create does not leave the session stuck.
        o.decode(r#"{"type":"error","error":{"type":"invalid_request_error","code":"x","message":"bad"}}"#);
        assert!(!o.response_active);
    }

    #[test]
    fn finishing_asks_for_no_further_reply() {
        let mut o = openai(&[]);
        o.decode(r#"{"type":"response.created","response":{}}"#);
        o.decode(r#"{"type":"response.function_call_arguments.done","call_id":"d","name":"done","arguments":"{}"}"#);
        o.encode(Input::ToolResult { call_id: "d".into(), name: "done".into(), output: "ok".into() });
        let ev = o.decode(r#"{"type":"response.done","response":{"status":"completed"}}"#);
        assert_eq!(replies(&ev), Vec::<Value>::new(), "the model was asked to talk again after it finished");
        // The next thing the user says still gets an answer.
        let m = parse(&o.encode(Input::Text("now open mail".into())));
        assert_eq!(m[1], json!({"type": "response.create"}));
    }

    #[test]
    fn tool_result_after_response_done_waits_then_creates() {
        let mut o = openai(&[]);
        o.decode(r#"{"type":"response.created","response":{}}"#);
        o.decode(r#"{"type":"response.function_call_arguments.done","call_id":"c","name":"click","arguments":"{}"}"#);
        let m = o.encode(Input::ToolResult { call_id: "c".into(), name: "click".into(), output: "ok".into() });
        assert_eq!(m.len(), 1, "response still active");
        let ev = o.decode(r#"{"type":"response.done","response":{"status":"completed"}}"#);
        assert_eq!(replies(&ev), vec![json!({"type": "response.create"})]);
    }

    #[test]
    fn frames_become_image_items_and_old_ones_are_deleted() {
        let mut o = openai(&[]);
        let mut all = Vec::new();
        for _ in 0..4 {
            all.extend(parse(&o.encode(Input::Frame(vec![0xff, 0xd8]))));
        }
        let first = &all[0];
        assert_eq!(first["type"], "conversation.item.create");
        assert_eq!(first["item"]["role"], "user");
        assert_eq!(first["item"]["content"][0], json!({"type": "input_image", "image_url": "data:image/jpeg;base64,/9g="}));
        let id = first["item"]["id"].as_str().unwrap();
        assert!(id.len() <= 32);
        let last = all.last().unwrap();
        assert_eq!(last, &json!({"type": "conversation.item.delete", "item_id": id}));
    }

    #[test]
    fn text_input_creates_a_response() {
        let mut o = openai(&[]);
        let m = parse(&o.encode(Input::Text("open mail".into())));
        assert_eq!(m[0]["item"]["content"][0], json!({"type": "input_text", "text": "open mail"}));
        assert_eq!(m[1], json!({"type": "response.create"}));
        let v: Value = serde_json::from_str(&o.audio(&[1, -2])).unwrap();
        assert_eq!(v, json!({"type": "input_audio_buffer.append", "audio": "AQD+/w=="}));
    }

    #[test]
    fn error_event() {
        let mut o = openai(&[]);
        let ev = o.decode(r#"{"type":"error","error":{"type":"invalid_request_error","code":"invalid_event","message":"The 'type' field is missing.","param":null}}"#);
        assert_eq!(ev, vec![Event::Out(Output::Error("The 'type' field is missing. (invalid_event)".into()))]);
    }
}
