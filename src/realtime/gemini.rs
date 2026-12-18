//! Google Gemini Live API: `BidiGenerateContent` over a WebSocket.
//!
//! Protocol (https://ai.google.dev/api/live): the first client message is
//! `setup`; the server answers `setupComplete`. Then the client streams
//! `realtimeInput` (16 kHz PCM16 audio, JPEG frames, text) and answers
//! `toolCall`s with `toolResponse`. The server streams `serverContent`
//! (24 kHz PCM16 audio in `modelTurn.parts[].inlineData`, transcriptions,
//! `interrupted`, `turnComplete`), `toolCall`, `goAway` and
//! `sessionResumptionUpdate`.

use super::{Event, Input, Output, Protocol, b64, base64_to_pcm16};
use crate::config::RealtimeConfig;
use crate::llm::{ToolCall, ToolSpec};
use anyhow::Result;
use serde_json::{Map, Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::handshake::client::Request;

pub const DEFAULT_MODEL: &str = "gemini-4-live";
const URL: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
pub const INPUT_RATE: u32 = 16_000;
const OUTPUT_RATE: u32 = 24_000;

pub struct Gemini {
    key: String,
    model: String,
    voice: Option<String>,
    language: Option<String>,
    system: String,
    tools: Vec<Value>,
    /// Latest session resumption handle.
    handle: Option<String>,
    user_text: String,
    model_text: String,
    call_seq: u64,
    fill: Fill,
}

/// How full the session's context is, from the server's `usageMetadata`.
#[derive(Debug, Default)]
struct Fill {
    last: u64,
    /// The last 10k mark logged.
    logged: u64,
}

impl Fill {
    const STEP: u64 = 10_000;

    /// The context is now `tokens`. `Some((before, after))` when it shrank
    /// by a quarter or more: the sliding window dropped the oldest turns.
    fn update(&mut self, tokens: u64) -> Option<(u64, u64)> {
        let before = std::mem::replace(&mut self.last, tokens);
        if before >= 4_000 && tokens * 4 <= before * 3 {
            self.logged = tokens / Self::STEP * Self::STEP;
            return Some((before, tokens));
        }
        None
    }

    /// Whether `tokens` passed a new 10k mark (worth a log line).
    fn passed_mark(&mut self, tokens: u64) -> bool {
        let mark = tokens / Self::STEP * Self::STEP;
        if mark > self.logged {
            self.logged = mark;
            return true;
        }
        false
    }
}

/// "VIDEO 20480, AUDIO 3100, TEXT 900" from `promptTokensDetails`.
fn by_modality(u: &Value) -> String {
    u.get("promptTokensDetails")
        .and_then(Value::as_array)
        .map(|d| {
            d.iter()
                .filter_map(|m| Some(format!("{} {}", m.get("modality")?.as_str()?, m.get("tokenCount")?.as_u64()?)))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

impl Gemini {
    pub fn new(cfg: &RealtimeConfig, key: String, system: &str, tools: &[ToolSpec]) -> Self {
        Self {
            key,
            model: cfg.model.clone().filter(|m| !m.trim().is_empty()).unwrap_or_else(|| DEFAULT_MODEL.into()),
            voice: cfg.voice.clone().filter(|v| !v.trim().is_empty()),
            language: cfg.language.clone().filter(|l| !l.trim().is_empty()),
            system: system.to_string(),
            tools: tools.iter().map(function_declaration).collect(),
            handle: None,
            user_text: String::new(),
            model_text: String::new(),
            call_seq: 0,
            fill: Fill::default(),
        }
    }

    pub(crate) fn setup_message(&self) -> Value {
        let model = if self.model.starts_with("models/") {
            self.model.clone()
        } else {
            format!("models/{}", self.model)
        };
        let mut generation = json!({ "responseModalities": ["AUDIO"] });
        if let Some(v) = &self.voice {
            generation["speechConfig"] =
                json!({ "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": v } } });
        }
        if let Some(l) = &self.language {
            generation["speechConfig"]["languageCode"] = json!(l);
        }
        let mut setup = json!({
            "model": model,
            "generationConfig": generation,
            "inputAudioTranscription": {},
            "outputAudioTranscription": {},
            // Room noise (a fan, typing) must not count as the user talking:
            // it would cancel the model's reply and its actions. Speech has
            // to be clear and last a moment before it interrupts.
            "realtimeInputConfig": { "automaticActivityDetection": {
                "startOfSpeechSensitivity": "START_SENSITIVITY_LOW",
                "prefixPaddingMs": 200,
                "silenceDurationMs": 600,
            } },
            // Audio+video sessions are cut after ~2 minutes without this.
            "contextWindowCompression": { "slidingWindow": {} },
            "sessionResumption": match &self.handle {
                Some(h) => json!({ "handle": h }),
                None => json!({}),
            },
        });
        if !self.system.is_empty() {
            setup["systemInstruction"] = json!({ "parts": [{ "text": self.system }] });
        }
        if !self.tools.is_empty() {
            setup["tools"] = json!([{ "functionDeclarations": self.tools }]);
        }
        json!({ "setup": setup })
    }

    fn server_content(&mut self, sc: &Value, out: &mut Vec<Event>) {
        if let Some(t) = sc.pointer("/inputTranscription/text").and_then(Value::as_str)
            && !t.is_empty()
        {
            self.user_text.push_str(t);
            out.push(Event::Out(Output::UserTranscript { text: t.into(), done: false }));
        }
        if sc.pointer("/inputTranscription/finished").and_then(Value::as_bool) == Some(true) {
            self.finish_user(out);
        }
        if let Some(parts) = sc.pointer("/modelTurn/parts").and_then(Value::as_array) {
            self.finish_user(out);
            for p in parts {
                if let Some(data) = p.pointer("/inlineData/data").and_then(Value::as_str) {
                    let mime = p.pointer("/inlineData/mimeType").and_then(Value::as_str).unwrap_or("");
                    if mime.is_empty() || mime.starts_with("audio/pcm") {
                        if let Some(pcm) = base64_to_pcm16(data) {
                            out.push(Event::Out(Output::Audio(pcm, rate_of(mime))));
                        }
                    } else {
                        log::debug!("gemini: ignoring inline data of type {mime}");
                    }
                }
                let thought = p.get("thought").and_then(Value::as_bool) == Some(true);
                if !thought
                    && let Some(t) = p.get("text").and_then(Value::as_str)
                    && !t.is_empty()
                {
                    self.model_text.push_str(t);
                    out.push(Event::Out(Output::ModelTranscript { text: t.into(), done: false }));
                }
            }
        }
        if let Some(t) = sc.pointer("/outputTranscription/text").and_then(Value::as_str)
            && !t.is_empty()
        {
            self.finish_user(out);
            self.model_text.push_str(t);
            out.push(Event::Out(Output::ModelTranscript { text: t.into(), done: false }));
        }
        if sc.get("interrupted").and_then(Value::as_bool) == Some(true) {
            out.push(Event::Out(Output::Interrupted));
            self.finish_model(out);
        }
        if sc.get("turnComplete").and_then(Value::as_bool) == Some(true) {
            self.finish_user(out);
            self.finish_model(out);
            out.push(Event::Out(Output::TurnComplete));
        }
    }

    fn finish_user(&mut self, out: &mut Vec<Event>) {
        if !self.user_text.is_empty() {
            let text = std::mem::take(&mut self.user_text);
            out.push(Event::Out(Output::UserTranscript { text: text.trim().into(), done: true }));
        }
    }

    fn finish_model(&mut self, out: &mut Vec<Event>) {
        if !self.model_text.is_empty() {
            let text = std::mem::take(&mut self.model_text);
            out.push(Event::Out(Output::ModelTranscript { text: text.trim().into(), done: true }));
        }
    }
}

impl Protocol for Gemini {
    fn name(&self) -> &'static str {
        "gemini"
    }

    fn request(&self) -> Result<Request> {
        // The key goes in a header, never in the URL (URLs end up in errors).
        let mut req = URL.into_client_request()?;
        req.headers_mut().insert("x-goog-api-key", self.key.parse()?);
        Ok(req)
    }

    fn setup(&mut self) -> Vec<String> {
        self.user_text.clear();
        self.model_text.clear();
        if self.handle.is_none() {
            // A fresh session starts with an empty context.
            self.fill = Fill::default();
        }
        vec![self.setup_message().to_string()]
    }

    fn input_rate(&self) -> u32 {
        INPUT_RATE
    }

    fn max_fps(&self) -> f32 {
        // The Live API takes at most one frame per second.
        1.0
    }

    fn audio(&mut self, pcm: &[i16]) -> String {
        json!({ "realtimeInput": { "audio": {
            "data": super::pcm16_to_base64(pcm),
            "mimeType": format!("audio/pcm;rate={INPUT_RATE}"),
        }}})
        .to_string()
    }

    fn encode(&mut self, input: Input) -> Vec<String> {
        let msg = match input {
            Input::Frame(jpeg) => json!({ "realtimeInput": { "video": {
                "data": b64(&jpeg),
                "mimeType": "image/jpeg",
            }}}),
            Input::Text(t) => json!({ "realtimeInput": { "text": t } }),
            Input::ToolResult { call_id, name, output } => tool_response(&call_id, &name, &output),
            Input::Audio(..) | Input::Note(_) | Input::Override | Input::Elements(_) | Input::Close => return Vec::new(),
        };
        vec![msg.to_string()]
    }

    fn decode(&mut self, text: &str) -> Vec<Event> {
        let v: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                log::warn!("gemini: unparseable server message: {e}");
                return Vec::new();
            }
        };
        let mut out = Vec::new();
        if v.get("setupComplete").is_some() {
            out.push(Event::Ready);
        }
        if let Some(sc) = v.get("serverContent") {
            self.server_content(sc, &mut out);
        }
        if let Some(calls) = v.pointer("/toolCall/functionCalls").and_then(Value::as_array) {
            self.finish_user(&mut out);
            for c in calls {
                let Some(name) = c.get("name").and_then(Value::as_str) else { continue };
                let id = match c.get("id").and_then(Value::as_str) {
                    Some(id) if !id.is_empty() => id.to_string(),
                    _ => {
                        self.call_seq += 1;
                        format!("gemini_call_{}", self.call_seq)
                    }
                };
                let args = match c.get("args") {
                    Some(a) if a.is_object() => a.clone(),
                    _ => json!({}),
                };
                out.push(Event::Out(Output::ToolCall(ToolCall { id, name: name.into(), args })));
            }
            out.push(Event::Out(Output::CallsEnd));
        }
        if let Some(ids) = v.pointer("/toolCallCancellation/ids").and_then(Value::as_array) {
            log::info!("gemini: tool calls cancelled: {ids:?}");
            super::note_cancelled(ids.iter().filter_map(Value::as_str).map(String::from));
        }
        if let Some(u) = v.get("usageMetadata") {
            let tokens = ["promptTokenCount", "totalTokenCount"]
                .iter()
                .find_map(|k| u.get(*k).and_then(Value::as_u64))
                .unwrap_or(0);
            if let Some((from, to)) = self.fill.update(tokens) {
                log::info!("gemini: context full, oldest turns dropped ({from} -> {to} tokens)");
                out.push(Event::Out(Output::ContextTrimmed { from, to }));
            } else if self.fill.passed_mark(tokens) {
                log::info!("gemini: context at {tokens} tokens ({})", by_modality(u));
            }
        }
        if let Some(u) = v.get("sessionResumptionUpdate") {
            let resumable = u.get("resumable").and_then(Value::as_bool).unwrap_or(false);
            match u.get("newHandle").and_then(Value::as_str) {
                Some(h) if resumable && !h.is_empty() => self.handle = Some(h.to_string()),
                _ => {}
            }
        }
        if let Some(g) = v.get("goAway") {
            log::info!("gemini: server going away (time left {})", g.get("timeLeft").unwrap_or(&Value::Null));
            if self.handle.is_some() {
                out.push(Event::Reconnect);
            }
        }
        if let Some(e) = v.get("error") {
            let msg = e.get("message").and_then(Value::as_str).map(String::from).unwrap_or_else(|| e.to_string());
            out.push(Event::Out(Output::Error(msg)));
        }
        out
    }

    fn can_resume(&self) -> bool {
        self.handle.is_some()
    }

    fn forget_resumption(&mut self) {
        self.handle = None;
    }
}

/// `audio/pcm;rate=24000` → 24000.
fn rate_of(mime: &str) -> u32 {
    mime.split(';')
        .filter_map(|p| p.trim().strip_prefix("rate="))
        .find_map(|r| r.parse().ok())
        .unwrap_or(OUTPUT_RATE)
}

pub(crate) fn tool_response(call_id: &str, name: &str, output: &str) -> Value {
    // `response` must be an object: pass JSON objects through, wrap the rest.
    let response = match serde_json::from_str::<Value>(output) {
        Ok(v @ Value::Object(_)) => v,
        _ => json!({ "result": output }),
    };
    let mut response = response;
    if super::SILENT_TOOLS.contains(&name) {
        response["scheduling"] = json!("SILENT");
    }
    json!({ "toolResponse": { "functionResponses": [{
        "id": call_id,
        "name": name,
        "response": response,
    }]}})
}

pub(crate) fn function_declaration(t: &ToolSpec) -> Value {
    let mut d = json!({ "name": t.name, "description": t.description });
    let params = clean_schema(&t.parameters);
    // An OBJECT without properties is rejected; a tool without arguments
    // simply has no `parameters`.
    let empty = params.get("type").and_then(Value::as_str) == Some("OBJECT")
        && params.get("properties").and_then(Value::as_object).is_none_or(|p| p.is_empty());
    if !params.as_object().is_none_or(|p| p.is_empty()) && !empty {
        d["parameters"] = params;
    }
    if super::SILENT_TOOLS.contains(&t.name) {
        d["behavior"] = json!("NON_BLOCKING");
    }
    d
}

/// Turn a JSON Schema into the OpenAPI subset Gemini function declarations
/// accept: known keys only, upper-case types, string enums, nullable
/// instead of `["x", "null"]`, `anyOf` instead of `oneOf`.
pub(crate) fn clean_schema(schema: &Value) -> Value {
    let Some(obj) = schema.as_object() else {
        return Value::Object(Map::new());
    };
    let mut out = Map::new();
    let mut description = obj.get("description").and_then(Value::as_str).map(String::from);
    for (k, v) in obj {
        match k.as_str() {
            "type" => match v {
                Value::String(t) => {
                    out.insert("type".into(), json!(t.to_uppercase()));
                }
                Value::Array(ts) => {
                    let names: Vec<&str> = ts.iter().filter_map(Value::as_str).collect();
                    if names.contains(&"null") {
                        out.insert("nullable".into(), json!(true));
                    }
                    if let Some(t) = names.iter().find(|t| **t != "null") {
                        out.insert("type".into(), json!(t.to_uppercase()));
                    }
                }
                _ => {}
            },
            "properties" => {
                if let Some(props) = v.as_object() {
                    let cleaned: Map<String, Value> =
                        props.iter().map(|(name, s)| (name.clone(), clean_schema(s))).collect();
                    out.insert("properties".into(), Value::Object(cleaned));
                }
            }
            "items" => {
                out.insert("items".into(), clean_schema(v));
            }
            "anyOf" | "oneOf" => {
                if let Some(list) = v.as_array() {
                    out.insert("anyOf".into(), Value::Array(list.iter().map(clean_schema).collect()));
                }
            }
            "enum" => {
                if let Some(list) = v.as_array() {
                    if list.iter().all(Value::is_string) {
                        out.insert("enum".into(), v.clone());
                    } else {
                        // Gemini enums are strings only; keep the hint in words.
                        let vals: Vec<String> = list.iter().map(|x| x.to_string()).collect();
                        let hint = format!("One of: {}.", vals.join(", "));
                        description = Some(match description {
                            Some(d) => format!("{d} {hint}"),
                            None => hint,
                        });
                    }
                }
            }
            "const" => {
                if let Some(s) = v.as_str() {
                    out.insert("enum".into(), json!([s]));
                }
            }
            "required" => {
                if let Some(list) = v.as_array() {
                    let names: Vec<Value> = list.iter().filter(|x| x.is_string()).cloned().collect();
                    out.insert("required".into(), Value::Array(names));
                }
            }
            "format" | "title" | "nullable" | "minItems" | "maxItems" | "minimum" | "maximum"
            | "minLength" | "maxLength" | "pattern" | "minProperties" | "maxProperties"
            | "propertyOrdering" => {
                out.insert(k.clone(), v.clone());
            }
            // "description" is handled below; everything else ($schema,
            // additionalProperties, default, $ref, examples, ...) is dropped.
            _ => {}
        }
    }
    if let Some(d) = description {
        out.insert("description".into(), json!(d));
    }
    // `required` may only name declared properties.
    let declared: Option<Vec<String>> =
        out.get("properties").and_then(Value::as_object).map(|p| p.keys().cloned().collect());
    if let Some(Value::Array(req)) = out.get_mut("required") {
        req.retain(|r| declared.as_ref().is_some_and(|d| r.as_str().is_some_and(|r| d.iter().any(|k| k == r))));
        if req.is_empty() {
            out.remove("required");
        }
    }
    if out.get("type").and_then(Value::as_str) == Some("STRING")
        && let Some(f) = out.get("format").and_then(Value::as_str)
        && !matches!(f, "enum" | "date-time")
    {
        // Only "enum" and "date-time" formats are accepted for strings.
        out.remove("format");
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RealtimeProvider;

    fn gemini(tools: &[ToolSpec]) -> Gemini {
        let cfg = RealtimeConfig {
            provider: RealtimeProvider::Gemini,
            voice: Some("Kore".into()),
            ..RealtimeConfig::default()
        };
        Gemini::new(&cfg, "test-key".into(), "Be brief.", tools)
    }

    fn click_tool() -> ToolSpec {
        ToolSpec {
            name: "click",
            description: "Click somewhere.",
            parameters: json!({
                "$schema": "http://json-schema.org/draft-07/schema#",
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "x": {"type": "number", "description": "X"},
                    "button": {"type": "string", "enum": ["left", "right"], "default": "left"},
                    "count": {"type": ["integer", "null"], "enum": [1, 2]},
                    "keys": {"type": "array", "items": {"type": "string", "additionalProperties": false}},
                },
                "required": ["x", "missing"],
            }),
        }
    }

    #[test]
    fn setup_message_shape() {
        let g = gemini(&[click_tool(), ToolSpec { name: "done", description: "Finish.", parameters: json!({"type": "object", "properties": {}}) }]);
        let v = g.setup_message();
        let s = &v["setup"];
        assert_eq!(s["model"], "models/gemini-4-live");
        assert_eq!(s["generationConfig"]["responseModalities"], json!(["AUDIO"]));
        assert_eq!(s["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"], "Kore");
        assert_eq!(s["systemInstruction"]["parts"][0]["text"], "Be brief.");
        assert_eq!(s["inputAudioTranscription"], json!({}));
        assert_eq!(s["outputAudioTranscription"], json!({}));
        assert_eq!(s["sessionResumption"], json!({}));
        assert!(s["contextWindowCompression"]["slidingWindow"].is_object());
        let decls = s["tools"][0]["functionDeclarations"].as_array().unwrap();
        assert_eq!(decls[0]["name"], "click");
        assert_eq!(decls[0]["parameters"]["type"], "OBJECT");
        assert!(decls[1].get("parameters").is_none(), "no-arg tool has no parameters");
        // Only one top-level field per client message.
        assert_eq!(v.as_object().unwrap().len(), 1);
    }

    #[test]
    fn a_shrinking_context_means_old_turns_were_dropped() {
        let mut g = gemini(&[]);
        let usage = |n: u64| format!(r#"{{"serverContent":{{"turnComplete":true}},"usageMetadata":{{"promptTokenCount":{n},"promptTokensDetails":[{{"modality":"VIDEO","tokenCount":{n}}}]}}}}"#);
        let trimmed = |ev: &[Event]| {
            ev.iter().find_map(|e| match e {
                Event::Out(Output::ContextTrimmed { from, to }) => Some((*from, *to)),
                _ => None,
            })
        };
        assert_eq!(trimmed(&g.decode(&usage(20_000))), None);
        assert_eq!(trimmed(&g.decode(&usage(31_000))), None, "growing is normal");
        assert_eq!(trimmed(&g.decode(&usage(29_000))), None, "a small dip is not a trim");
        assert_eq!(trimmed(&g.decode(&usage(14_000))), Some((29_000, 14_000)));
        // A fresh session starts counting again.
        g.forget_resumption();
        g.setup();
        assert_eq!(trimmed(&g.decode(&usage(2_000))), None);
    }

    #[test]
    fn context_size_is_logged_at_each_10k() {
        let mut f = Fill::default();
        assert!(!f.passed_mark(9_000));
        assert!(f.passed_mark(10_500));
        assert!(!f.passed_mark(12_000));
        assert!(f.passed_mark(31_000));
    }

    #[test]
    fn setup_resumes_with_handle() {
        let mut g = gemini(&[]);
        g.decode(r#"{"sessionResumptionUpdate":{"newHandle":"h-123","resumable":true}}"#);
        assert!(g.can_resume());
        assert_eq!(g.setup_message()["setup"]["sessionResumption"]["handle"], "h-123");
        assert!(g.setup_message()["setup"].get("tools").is_none());
        let ev = g.decode(r#"{"goAway":{"timeLeft":"50s"}}"#);
        assert_eq!(ev, vec![Event::Reconnect]);
    }

    #[test]
    fn schema_cleaning() {
        let c = clean_schema(&click_tool().parameters);
        assert!(c.get("$schema").is_none());
        assert!(c.get("additionalProperties").is_none());
        assert_eq!(c["required"], json!(["x"]));
        let p = &c["properties"];
        assert_eq!(p["x"], json!({"type": "NUMBER", "description": "X"}));
        assert_eq!(p["button"], json!({"type": "STRING", "enum": ["left", "right"]}));
        assert_eq!(p["count"]["type"], "INTEGER");
        assert_eq!(p["count"]["nullable"], true);
        assert!(p["count"].get("enum").is_none());
        assert_eq!(p["count"]["description"], "One of: 1, 2.");
        assert_eq!(p["keys"], json!({"type": "ARRAY", "items": {"type": "STRING"}}));
    }

    #[test]
    fn parses_audio_and_transcripts() {
        let mut g = gemini(&[]);
        assert_eq!(g.decode(r#"{"setupComplete":{}}"#), vec![Event::Ready]);
        let ev = g.decode(r#"{"serverContent":{"inputTranscription":{"text":"open "}}}"#);
        assert_eq!(ev, vec![Event::Out(Output::UserTranscript { text: "open ".into(), done: false })]);
        g.decode(r#"{"serverContent":{"inputTranscription":{"text":"safari"}}}"#);
        // PCM16 LE [1, -2] = 01 00 FE FF = "AQD+/w=="
        let ev = g.decode(
            r#"{"serverContent":{"modelTurn":{"parts":[{"inlineData":{"mimeType":"audio/pcm;rate=24000","data":"AQD+/w=="}}]}}}"#,
        );
        assert_eq!(
            ev,
            vec![
                Event::Out(Output::UserTranscript { text: "open safari".into(), done: true }),
                Event::Out(Output::Audio(vec![1, -2], 24_000)),
            ]
        );
        g.decode(r#"{"serverContent":{"outputTranscription":{"text":"Opening"}}}"#);
        g.decode(r#"{"serverContent":{"outputTranscription":{"text":" Safari."}}}"#);
        let ev = g.decode(r#"{"serverContent":{"turnComplete":true},"usageMetadata":{"totalTokenCount":9}}"#);
        assert_eq!(
            ev,
            vec![
                Event::Out(Output::ModelTranscript { text: "Opening Safari.".into(), done: true }),
                Event::Out(Output::TurnComplete),
            ]
        );
    }

    #[test]
    fn parses_interruption() {
        let mut g = gemini(&[]);
        g.decode(r#"{"serverContent":{"outputTranscription":{"text":"Sure, I"}}}"#);
        let ev = g.decode(r#"{"serverContent":{"interrupted":true}}"#);
        assert_eq!(ev[0], Event::Out(Output::Interrupted));
        assert_eq!(ev[1], Event::Out(Output::ModelTranscript { text: "Sure, I".into(), done: true }));
    }

    #[test]
    fn done_needs_no_reply() {
        let spec = ToolSpec { name: "done", description: "d", parameters: json!({"type": "object", "properties": {}}) };
        assert_eq!(function_declaration(&spec)["behavior"], "NON_BLOCKING");
        let v = tool_response("fc-9", "done", "done");
        assert_eq!(v["toolResponse"]["functionResponses"][0]["response"]["scheduling"], "SILENT");
        let v = tool_response("fc-1", "click", "ok");
        assert!(v["toolResponse"]["functionResponses"][0]["response"].get("scheduling").is_none());
    }

    #[test]
    fn parses_tool_call_and_encodes_response() {
        let mut g = gemini(&[]);
        let ev = g.decode(
            r#"{"toolCall":{"functionCalls":[{"id":"fc-1","name":"click","args":{"x":10,"y":20}},{"name":"done"}]}}"#,
        );
        assert_eq!(
            ev,
            vec![
                Event::Out(Output::ToolCall(ToolCall { id: "fc-1".into(), name: "click".into(), args: json!({"x": 10, "y": 20}) })),
                Event::Out(Output::ToolCall(ToolCall { id: "gemini_call_1".into(), name: "done".into(), args: json!({}) })),
                Event::Out(Output::CallsEnd),
            ]
        );
        // A cancellation is known at once, even with the calls still queued.
        g.decode(r#"{"toolCallCancellation":{"ids":["fc-1"]}}"#);
        assert!(crate::realtime::take_cancelled("fc-1"));
        assert!(!crate::realtime::take_cancelled("fc-1"), "asked once, then forgotten");
        let msg = g.encode(Input::ToolResult { call_id: "fc-1".into(), name: "click".into(), output: "clicked".into() });
        let v: Value = serde_json::from_str(&msg[0]).unwrap();
        assert_eq!(
            v,
            json!({"toolResponse": {"functionResponses": [{"id": "fc-1", "name": "click", "response": {"result": "clicked"}}]}})
        );
        let v = tool_response("a", "b", r#"{"ok":true}"#);
        assert_eq!(v["toolResponse"]["functionResponses"][0]["response"], json!({"ok": true}));
    }

    #[test]
    fn encodes_realtime_input() {
        let mut g = gemini(&[]);
        let v: Value = serde_json::from_str(&g.audio(&[1, -2])).unwrap();
        assert_eq!(v, json!({"realtimeInput": {"audio": {"data": "AQD+/w==", "mimeType": "audio/pcm;rate=16000"}}}));
        let v: Value = serde_json::from_str(&g.encode(Input::Frame(vec![0xff, 0xd8]))[0]).unwrap();
        assert_eq!(v, json!({"realtimeInput": {"video": {"data": "/9g=", "mimeType": "image/jpeg"}}}));
        let v: Value = serde_json::from_str(&g.encode(Input::Text("hi".into()))[0]).unwrap();
        assert_eq!(v, json!({"realtimeInput": {"text": "hi"}}));
    }

    #[test]
    fn request_carries_key_in_header_not_url() {
        let g = gemini(&[]);
        let r = g.request().unwrap();
        assert_eq!(r.uri().host(), Some("generativelanguage.googleapis.com"));
        assert!(r.uri().query().is_none(), "the key must not be in the URL");
        assert!(r.headers().contains_key("x-goog-api-key"));
    }
}
