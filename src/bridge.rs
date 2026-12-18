//! Lets other apps on this Mac drive Open Skydive, as freefall's MCP server
//! does: `open-skydive --mcp` is a stdio MCP server (add it to Claude Code,
//! Cursor…) that talks to the running app over a Unix socket in the data
//! folder. The app does the work, with its own Screen Recording and
//! Accessibility permissions. Off unless "Let other apps use Open Skydive"
//! is on in Settings; the socket is readable by this user only.

use crate::agent::AgentCmd;
use crate::shared::Shared;
use base64::Engine;
use crossbeam_channel::Sender;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::Arc;

pub fn socket_path() -> PathBuf {
    crate::config::Config::data_dir().join("bridge.sock")
}

/// The tools the MCP server offers.
pub fn tools() -> Value {
    json!([
        {"name": "skydive_run_task", "description": "Ask Open Skydive to do a task on this Mac (it sees the screen and uses mouse and keyboard). Returns at once; poll skydive_status.",
         "inputSchema": {"type": "object", "properties": {"text": {"type": "string", "description": "The task, as you'd say it"}}, "required": ["text"]}},
        {"name": "skydive_status", "description": "What Open Skydive is doing now, and its latest feed lines (steps, answers, errors).",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "skydive_stop", "description": "Stop the current task.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "skydive_observe", "description": "A screenshot of the main display (JPEG, 1280 wide).",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "skydive_find", "description": "Where a labelled control is on screen (Accessibility), in screen points.",
         "inputSchema": {"type": "object", "properties": {"target": {"type": "string"}}, "required": ["target"]}}
    ])
}

/// Listen for requests from `--mcp` (one JSON object per line, one answer
/// per line).
#[cfg(unix)]
pub fn start(shared: Arc<Shared>, agent: Sender<AgentCmd>) {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    let path = socket_path();
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    // Our own socket from an earlier run.
    if std::fs::symlink_metadata(&path).is_ok_and(|m| {
        use std::os::unix::fs::FileTypeExt;
        m.file_type().is_socket()
    }) {
        let _ = std::fs::remove_file(&path);
    }
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => return log::warn!("bridge: can't listen at {}: {e}", path.display()),
    };
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let _ = std::thread::Builder::new().name("bridge".into()).spawn(move || {
        for conn in listener.incoming().flatten() {
            let (shared, agent) = (shared.clone(), agent.clone());
            let _ = std::thread::Builder::new().name("bridge-conn".into()).spawn(move || {
                let mut out = match conn.try_clone() {
                    Ok(o) => o,
                    Err(_) => return,
                };
                for line in BufReader::new(conn).lines().map_while(Result::ok) {
                    let req: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                    let answer = handle(&shared, &agent, &req);
                    if writeln!(out, "{answer}").is_err() {
                        break;
                    }
                }
            });
        }
    });
}

#[cfg(not(unix))]
pub fn start(_: Arc<Shared>, _: Sender<AgentCmd>) {}

/// A task from another app may not start right after one was handed over:
/// the agent sets `running` only once it picks the message up.
const TASK_GAP: std::time::Duration = std::time::Duration::from_secs(2);
static LAST_TASK: parking_lot::Mutex<Option<std::time::Instant>> = parking_lot::Mutex::new(None);

/// One agent acts at a time. Another app's task never joins a live call
/// (it would reach the model as if the user had said it) or a task that is
/// already running (two agents typing into the same screen).
fn busy(shared: &Shared, last: Option<std::time::Instant>) -> Option<&'static str> {
    use std::sync::atomic::Ordering::SeqCst;
    if shared.live.load(SeqCst) {
        return Some("Open Skydive is in a live call with its user; it takes no tasks from other apps until the call ends");
    }
    if shared.running.load(SeqCst) || last.is_some_and(|t| t.elapsed() < TASK_GAP) {
        return Some("Open Skydive is already doing a task; poll skydive_status and try again when working is false");
    }
    None
}

fn handle(shared: &Shared, agent: &Sender<AgentCmd>, req: &Value) -> Value {
    if !shared.config.read().behavior.allow_other_apps {
        return json!({"error": "Open Skydive doesn't take requests from other apps. Turn on \"Let other apps use Open Skydive\" in its Settings."});
    }
    let op = req.get("op").and_then(Value::as_str).unwrap_or("");
    log::info!("bridge: {op}");
    match op {
        "run_task" => {
            let text = req.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
            if text.is_empty() {
                return json!({"error": "give the task as text"});
            }
            // Checked and claimed under one lock: two connections at once
            // can't both get through.
            let mut last = LAST_TASK.lock();
            if let Some(why) = busy(shared, *last) {
                log::info!("bridge: run_task refused: {why}");
                return json!({"error": why});
            }
            *last = Some(std::time::Instant::now());
            drop(last);
            shared.push_feed(crate::shared::FeedKind::System, format!("From another app: {text}"));
            let _ = agent.send(AgentCmd::FromApp(text));
            json!({"ok": true, "note": "started; poll skydive_status"})
        }
        "status" => {
            let ui = shared.ui.lock();
            let feed: Vec<Value> = ui
                .feed
                .iter()
                .rev()
                .take(12)
                .rev()
                .map(|f| json!({"kind": format!("{:?}", f.kind), "text": f.text}))
                .collect();
            drop(ui);
            json!({
                "status": format!("{:?}", shared.status()),
                "working": shared.running.load(std::sync::atomic::Ordering::SeqCst),
                "feed": feed
            })
        }
        "stop" => {
            shared.request_stop();
            let _ = agent.send(AgentCmd::Stop);
            json!({"ok": true})
        }
        "observe" => match crate::capture::LiveFeed::primary_monitor().and_then(|m| Ok(m.capture_image()?)) {
            Ok(mut img) => {
                if shared.config.read().privacy.private_mode {
                    crate::capture::private::mask(&mut img);
                }
                let f = crate::capture::encode_frame(&img, 1280, 80);
                json!({"jpeg": base64::engine::general_purpose::STANDARD.encode(&f.jpeg[..]), "width": f.width, "height": f.height})
            }
            Err(e) => json!({"error": format!("no screenshot: {e:#}")}),
        },
        "find" => {
            let target = req.get("target").and_then(Value::as_str).unwrap_or("");
            if crate::ax::target_words(target).is_empty() {
                return json!({"error": "give the target's label"});
            }
            // The front window: the one under the middle of the main display.
            let (w, h) = {
                use enigo::Mouse;
                enigo::Enigo::new(&enigo::Settings::default()).ok().and_then(|e| e.main_display().ok()).unwrap_or((1440, 900))
            };
            let middle = (w as f64 / 2.0, h as f64 / 2.0);
            let found = crate::ax::labelled_near(middle, 0.0, target);
            match crate::ax::decide(middle, target, None, &found) {
                crate::ax::Check::Moved { to, .. } | crate::ax::Check::Hit(to) => {
                    let (x, y) = to.center();
                    json!({"found": to.describe(), "x": x.round(), "y": y.round(), "frame": [to.frame.0, to.frame.1, to.frame.2, to.frame.3]})
                }
                _ => json!({"found": null, "note": format!("nothing named \u{201c}{target}\u{201d} in the front window")}),
            }
        }
        _ => json!({"error": format!("unknown op {op:?}")}),
    }
}

/// An MCP tool call as a bridge request.
pub fn request_for(tool: &str, args: &Value) -> Option<Value> {
    let op = tool.strip_prefix("skydive_")?;
    let mut req = json!({"op": if op == "run_task" { "run_task" } else { op }});
    for k in ["text", "target"] {
        if let Some(v) = args.get(k) {
            req[k] = v.clone();
        }
    }
    matches!(op, "run_task" | "status" | "stop" | "observe" | "find").then_some(req)
}

/// A bridge answer as MCP tool content.
pub fn content_for(answer: &Value) -> Value {
    let is_error = answer.get("error").is_some();
    let content = match answer.get("jpeg").and_then(Value::as_str) {
        Some(b64) => json!([{"type": "image", "data": b64, "mimeType": "image/jpeg"},
                            {"type": "text", "text": format!("{}x{}", answer["width"], answer["height"])}]),
        None => json!([{"type": "text", "text": answer.to_string()}]),
    };
    json!({"content": content, "isError": is_error})
}

/// `open-skydive --mcp`: an MCP server on stdin/stdout.
#[cfg(unix)]
pub fn serve_stdio() -> anyhow::Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        if let Some(reply) = mcp_reply(&msg, &mut ask_app) {
            writeln!(stdout, "{reply}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn serve_stdio() -> anyhow::Result<()> {
    anyhow::bail!("--mcp needs Unix sockets")
}

#[cfg(unix)]
fn ask_app(req: &Value) -> Value {
    use std::os::unix::net::UnixStream;
    let r = (|| -> anyhow::Result<Value> {
        let mut s = UnixStream::connect(socket_path())?;
        s.set_read_timeout(Some(std::time::Duration::from_secs(20)))?;
        writeln!(s, "{req}")?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    })();
    r.unwrap_or_else(|e| json!({"error": format!("Open Skydive isn't reachable (is the app running?): {e}")}))
}

/// The answer to one MCP message (None for notifications).
pub fn mcp_reply(msg: &Value, ask: &mut dyn FnMut(&Value) -> Value) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let result = match method {
        "initialize" => json!({
            "protocolVersion": msg.pointer("/params/protocolVersion").cloned().unwrap_or(json!("2025-06-18")),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "open-skydive", "version": env!("CARGO_PKG_VERSION")}
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => {
            let name = msg.pointer("/params/name").and_then(Value::as_str).unwrap_or("");
            let args = msg.pointer("/params/arguments").cloned().unwrap_or(json!({}));
            match request_for(name, &args) {
                Some(req) => content_for(&ask(&req)),
                None => return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": format!("unknown tool {name}")}})),
            }
        }
        _ => return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "method not found"}})),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_agent_acts_at_a_time() {
        use std::sync::atomic::Ordering::SeqCst;
        let mut cfg = crate::config::Config::default();
        cfg.behavior.allow_other_apps = true;
        let shared = crate::shared::Shared::new(cfg);
        let (tx, rx) = crossbeam_channel::unbounded();
        let task = json!({"op": "run_task", "text": "open LinkedIn"});

        shared.live.store(true, SeqCst);
        let r = handle(&shared, &tx, &task);
        assert!(r["error"].as_str().unwrap().contains("live call"), "{r}");
        shared.live.store(false, SeqCst);
        shared.running.store(true, SeqCst);
        let r = handle(&shared, &tx, &task);
        assert!(r["error"].as_str().unwrap().contains("already doing a task"), "{r}");
        assert!(rx.try_recv().is_err(), "nothing reaches the agent while it is busy");

        shared.running.store(false, SeqCst);
        assert_eq!(handle(&shared, &tx, &task)["ok"], true);
        assert!(matches!(rx.try_recv(), Ok(AgentCmd::FromApp(t)) if t == "open LinkedIn"));
        // Handed over but not picked up yet: a second one waits.
        assert!(handle(&shared, &tx, &task)["error"].is_string());
        // Stop always goes through.
        shared.live.store(true, SeqCst);
        assert_eq!(handle(&shared, &tx, &json!({"op": "stop"}))["ok"], true);
    }

    #[test]
    fn mcp_handshake_lists_the_tools() {
        let mut never = |_: &Value| -> Value { panic!("no app call expected") };
        let init = mcp_reply(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}), &mut never).unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "open-skydive");
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert!(mcp_reply(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), &mut never).is_none());
        let list = mcp_reply(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}), &mut never).unwrap();
        let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["skydive_run_task", "skydive_status", "skydive_stop", "skydive_observe", "skydive_find"]);
    }

    #[test]
    fn tool_calls_become_app_requests_and_answers_become_content() {
        let seen = std::cell::RefCell::new(Vec::new());
        let mut app = |req: &Value| -> Value {
            seen.borrow_mut().push(req.clone());
            json!({"ok": true})
        };
        let r = mcp_reply(
            &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "skydive_run_task", "arguments": {"text": "open LinkedIn"}}}),
            &mut app,
        )
        .unwrap();
        assert_eq!(seen.borrow()[0], json!({"op": "run_task", "text": "open LinkedIn"}));
        assert_eq!(r["result"]["isError"], false);
        let bad = mcp_reply(&json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "rm_rf"}}), &mut app).unwrap();
        assert!(bad.get("error").is_some());

        let img = content_for(&json!({"jpeg": "AAAA", "width": 1280, "height": 832}));
        assert_eq!(img["content"][0]["type"], "image");
        assert_eq!(img["content"][0]["mimeType"], "image/jpeg");
        let err = content_for(&json!({"error": "app not running"}));
        assert_eq!(err["isError"], true);
    }
}
