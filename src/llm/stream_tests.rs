//! End-to-end streaming tests against a fake SSE server on localhost.
//! They check the property that makes Open Skydive feel real-time: each tool
//! call is delivered as soon as it is complete, before the response ends,
//! and an abort closes the stream immediately.

use super::*;
use crate::config::{ModelConfig, Provider, ToolProtocol};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

const PAUSE: Duration = Duration::from_millis(500);

/// Serve one request: send `before`, wait `PAUSE`, send `after`.
/// Returns the base URL and a handle yielding the raw request.
fn serve(before: Vec<String>, after: Vec<String>) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let h = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut req = Vec::new();
        let mut buf = [0u8; 65536];
        // Read headers, then the body by Content-Length.
        loop {
            let n = s.read(&mut buf).unwrap();
            req.extend_from_slice(&buf[..n]);
            if let Some(pos) = find(&req, b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&req[..pos]).to_lowercase();
                let len = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                while req.len() < pos + 4 + len {
                    let n = s.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                }
                break;
            }
            if n == 0 {
                break;
            }
        }
        let _ = s.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        );
        for e in before {
            let _ = s.write_all(e.as_bytes());
        }
        let _ = s.flush();
        std::thread::sleep(PAUSE);
        for e in after {
            let _ = s.write_all(e.as_bytes());
        }
        let _ = s.flush();
        String::from_utf8_lossy(&req).to_string()
    });
    (format!("http://{addr}/v1"), h)
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

fn data(v: serde_json::Value) -> String {
    format!("data: {v}\n\n")
}

fn tools() -> Vec<ToolSpec> {
    crate::tools::specs()
}

/// Run a stream, recording when each event arrived.
fn run(
    model: &dyn ChatModel,
    abort_on_first_call: bool,
) -> (Turn, Vec<(Duration, ToolCall)>, Duration) {
    let t0 = Instant::now();
    let msgs = vec![Message::User(vec![
        Part::Text("open safari".into()),
        Part::Image("AAAA".into()),
    ])];
    let specs = tools();
    let mut calls = Vec::new();
    let turn = model
        .stream(
            &Request { system: "sys", messages: &msgs, tools: &specs },
            &mut |e| match e {
                StreamEvent::Call(c) => {
                    calls.push((t0.elapsed(), c));
                    if abort_on_first_call { Flow::Abort } else { Flow::Continue }
                }
                _ => Flow::Continue,
            },
        )
        .unwrap();
    (turn, calls, t0.elapsed())
}

fn openai_events() -> (Vec<String>, Vec<String>) {
    let before = vec![
        data(json!({"choices":[{"delta":{"content":"Opening Safari."}}]})),
        data(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"open_app","arguments":"{\"name\":"}}]}}]})),
        data(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"Safari\"}"}}]}}]})),
        // Second call starts: the first is now complete.
        data(json!({"choices":[{"delta":{"tool_calls":[{"index":1,"id":"c2","function":{"name":"key","arguments":""}}]}}]})),
    ];
    let after = vec![
        data(json!({"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"arguments":"{\"combo\":\"cmd+l\"}"}}]}}]})),
        data(json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]})),
        "data: [DONE]\n\n".to_string(),
    ];
    (before, after)
}

#[test]
fn openai_native_calls_arrive_before_stream_ends() {
    let (before, after) = openai_events();
    let (base, server) = serve(before, after);
    let cfg = ModelConfig { base_url: base, ..ModelConfig::default() };
    let model = openai::OpenAiCompatible::new(cfg).unwrap();
    let (turn, calls, total) = run(&model, false);
    let req = server.join().unwrap();

    assert_eq!(turn.text, "Opening Safari.");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].1.name, "open_app");
    assert_eq!(calls[0].1.args, json!({"name": "Safari"}));
    assert_eq!(calls[1].1.args, json!({"combo": "cmd+l"}));
    assert!(
        calls[0].0 + PAUSE / 2 < total,
        "first call must be delivered before the stream ends ({:?} vs {:?})",
        calls[0].0,
        total
    );
    assert!(req.contains("\"stream\":true"));
    assert!(req.contains("data:image/jpeg;base64,AAAA"));
    assert!(req.contains("\"tools\""));
}

#[test]
fn abort_closes_the_stream_immediately() {
    let (before, after) = openai_events();
    let (base, server) = serve(before, after);
    let cfg = ModelConfig { base_url: base, ..ModelConfig::default() };
    let model = openai::OpenAiCompatible::new(cfg).unwrap();
    let (turn, calls, total) = run(&model, true);
    assert!(turn.aborted);
    assert_eq!(calls.len(), 1);
    assert!(total < PAUSE, "abort should not wait for the rest of the stream ({total:?})");
    let _ = server.join();
}

#[test]
fn hermes_tags_stream_with_any_model() {
    let chunks = [
        "<think>The browser is closed.</think>Opening Safari.\n<tool_",
        "call>\n{\"name\": \"open_app\", \"arguments\": {\"name\": \"Safari\"}}\n</tool_call>\n",
    ];
    let before: Vec<String> = chunks
        .iter()
        .map(|c| data(json!({"choices":[{"delta":{"content": c}}]})))
        .collect();
    let after = vec![
        data(json!({"choices":[{"delta":{"content":"<tool_call>{\"name\":\"done\",\"arguments\":{\"summary\":\"ok\"}}</tool_call>"}}]})),
        "data: [DONE]\n\n".to_string(),
    ];
    let (base, server) = serve(before, after);
    let cfg = ModelConfig {
        base_url: base,
        name: "hermes-4-70b".into(),
        vision: false,
        tool_protocol: ToolProtocol::Hermes,
        ..ModelConfig::default()
    };
    let model = openai::OpenAiCompatible::new(cfg).unwrap();
    let (turn, calls, total) = run(&model, false);
    let req = server.join().unwrap();

    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].1.name, "open_app");
    assert_eq!(calls[1].1.name, "done");
    assert!(calls[0].0 + PAUSE / 2 < total, "tag call must stream early");
    assert!(!turn.text.contains("<think>") && !turn.text.contains("tool_call"));
    assert!(req.contains("<tools>"), "Hermes tools prompt must be in the system message");
    assert!(!req.contains("\"tools\":["), "no native tools param in Hermes mode");
}

#[test]
fn anthropic_tool_use_blocks_stream() {
    let ev = |name: &str, v: serde_json::Value| format!("event: {name}\ndata: {v}\n\n");
    let before = vec![
        ev("message_start", json!({"type":"message_start","message":{"id":"m"}})),
        ev("content_block_start", json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}})),
        ev("content_block_delta", json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Clicking Save."}})),
        ev("content_block_stop", json!({"type":"content_block_stop","index":0})),
        ev("content_block_start", json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"tu1","name":"click","input":{}}})),
        ev("content_block_delta", json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"x\": 512, \"y\""}})),
        ev("content_block_delta", json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":": 300}"}})),
        ev("content_block_stop", json!({"type":"content_block_stop","index":1})),
    ];
    let after = vec![
        ev("message_delta", json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}})),
        ev("message_stop", json!({"type":"message_stop"})),
    ];
    let (base, server) = serve(before, after);
    let cfg = ModelConfig {
        provider: Provider::Anthropic,
        base_url: base,
        name: "claude-sonnet-5-5".into(),
        ..ModelConfig::default()
    };
    let model = anthropic::Anthropic::new(cfg).unwrap();
    let (turn, calls, total) = run(&model, false);
    let req = server.join().unwrap();

    assert_eq!(turn.text, "Clicking Save.");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1.args, json!({"x": 512, "y": 300}));
    assert!(calls[0].0 + PAUSE / 2 < total);
    assert!(req.to_lowercase().contains("anthropic-version: 2023-06-01"));
    assert!(req.contains("\"input_schema\""));
}
