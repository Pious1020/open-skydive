//! Model Context Protocol client.
//!
//! Connects to the MCP servers in `[mcp]` (local commands over stdio, or
//! URLs over streamable HTTP), lists their tools and offers them to the model
//! next to the computer-use tools. Servers connect in the background; a
//! server that is still starting is simply not offered yet.

use crate::config::McpServerConfig;
use crate::llm::ToolSpec;
use anyhow::{anyhow, bail, Context, Result};
use crossbeam_channel::{bounded, Sender};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const PROTOCOL_VERSION: &str = "2025-06-18";
/// First start of an `npx`/`uvx` server may download packages.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(120);
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// Tool results longer than this are cut (page snapshots can be huge).
const MAX_RESULT_CHARS: usize = 30_000;

// ----------------------------------------------------------------------
// Catalog
// ----------------------------------------------------------------------

/// A well-known server the settings page can add in one click.
pub struct Preset {
    pub name: &'static str,
    pub title: &'static str,
    pub about: &'static str,
    pub command: Option<&'static str>,
    pub args: &'static [&'static str],
    pub url: Option<&'static str>,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        name: "browser",
        title: "Browser (Playwright)",
        about: "Drive a real browser by page structure: open pages, click links and buttons, fill forms, read content. Faster and more reliable than pixels for web tasks.",
        command: Some("npx"),
        args: &["-y", "@playwright/mcp@latest"],
        url: None,
    },
    Preset {
        name: "search",
        title: "Web search (DuckDuckGo)",
        about: "Search the web and fetch results without an API key.",
        command: Some("uvx"),
        args: &["duckduckgo-mcp-server"],
        url: None,
    },
    Preset {
        name: "fetch",
        title: "Fetch",
        about: "Read any web page as clean text or markdown.",
        command: Some("uvx"),
        args: &["mcp-server-fetch"],
        url: None,
    },
    Preset {
        name: "files",
        title: "Files",
        about: "Read, write, search and organise files in your home folder.",
        command: Some("npx"),
        args: &["-y", "@modelcontextprotocol/server-filesystem", "~"],
        url: None,
    },
    Preset {
        name: "memory",
        title: "Memory",
        about: "A persistent knowledge graph so the agent remembers people, preferences and facts between sessions.",
        command: Some("npx"),
        args: &["-y", "@modelcontextprotocol/server-memory"],
        url: None,
    },
    Preset {
        name: "docs",
        title: "Library docs (Context7)",
        about: "Up-to-date documentation and code examples for programming libraries.",
        command: None,
        args: &[],
        url: Some("https://mcp.context7.com/mcp"),
    },
    Preset {
        name: "time",
        title: "Time",
        about: "Current time and time-zone conversion.",
        command: Some("uvx"),
        args: &["mcp-server-time"],
        url: None,
    },
    Preset {
        name: "thinking",
        title: "Sequential thinking",
        about: "Structured step-by-step reasoning for long, tricky tasks.",
        command: Some("npx"),
        args: &["-y", "@modelcontextprotocol/server-sequential-thinking"],
        url: None,
    },
];

impl Preset {
    pub fn config(&self) -> McpServerConfig {
        McpServerConfig {
            name: self.name.to_string(),
            command: self.command.map(str::to_string),
            args: self
                .args
                .iter()
                .map(|a| {
                    if *a == "~" {
                        dirs::home_dir().unwrap_or_default().display().to_string()
                    } else {
                        a.to_string()
                    }
                })
                .collect(),
            url: self.url.map(str::to_string),
            ..Default::default()
        }
    }
}

/// Parse a Claude Desktop / Cursor style `{"mcpServers": {...}}` document
/// (or just the inner object) into server configs.
pub fn parse_json_servers(text: &str) -> Result<Vec<McpServerConfig>> {
    let v: Value = serde_json::from_str(text.trim()).context("not valid JSON")?;
    let map = v
        .get("mcpServers")
        .or_else(|| v.get("servers"))
        .or_else(|| v.get("mcp").and_then(|m| m.get("servers")))
        .unwrap_or(&v)
        .as_object()
        .ok_or_else(|| anyhow!("expected an object of servers"))?;
    let mut out = Vec::new();
    for (name, s) in map {
        let strings = |k: &str| -> Vec<String> {
            s.get(k)
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default()
        };
        let table = |k: &str| -> std::collections::BTreeMap<String, String> {
            s.get(k)
                .and_then(Value::as_object)
                .map(|o| {
                    o.iter()
                        .map(|(k, v)| (k.clone(), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())))
                        .collect()
                })
                .unwrap_or_default()
        };
        let command = s.get("command").and_then(Value::as_str).map(str::to_string);
        let url = s
            .get("url")
            .or_else(|| s.get("serverUrl"))
            .and_then(Value::as_str)
            .map(str::to_string);
        if command.is_none() && url.is_none() {
            bail!("server {name:?} has neither a command nor a url");
        }
        out.push(McpServerConfig {
            name: name.clone(),
            enabled: !s.get("disabled").and_then(Value::as_bool).unwrap_or(false),
            command,
            args: strings("args"),
            env: table("env"),
            url,
            headers: table("headers"),
        });
    }
    if out.is_empty() {
        bail!("no servers found");
    }
    Ok(out)
}

// ----------------------------------------------------------------------
// Hub
// ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum ServerStatus {
    Connecting,
    Ready { tools: usize },
    Error(String),
}

#[derive(Debug, Clone)]
pub struct McpTool {
    pub server: String,
    pub name: String,
    /// The name the model sees: `server__tool`.
    pub exposed: &'static str,
    pub description: String,
    pub schema: Value,
    pub destructive: bool,
}

struct Entry {
    cfg: McpServerConfig,
    generation: u64,
    status: ServerStatus,
    client: Option<Arc<Client>>,
    tools: Vec<McpTool>,
}

pub struct Hub {
    servers: Mutex<HashMap<String, Entry>>,
    generation: AtomicU64,
}

impl Hub {
    pub fn global() -> &'static Hub {
        static HUB: OnceLock<Hub> = OnceLock::new();
        HUB.get_or_init(|| Hub { servers: Mutex::new(HashMap::new()), generation: AtomicU64::new(0) })
    }

    /// Bring connections in line with the config. Returns at once; servers
    /// connect in the background.
    pub fn sync(&'static self, servers: &[McpServerConfig]) {
        let wanted: Vec<&McpServerConfig> =
            servers.iter().filter(|s| s.enabled && !s.name.trim().is_empty()).collect();
        let names: HashSet<&str> = wanted.iter().map(|s| s.name.as_str()).collect();
        let mut map = self.servers.lock();
        map.retain(|name, _| names.contains(name.as_str()));
        for cfg in wanted {
            if map.get(&cfg.name).is_some_and(|e| e.cfg == *cfg) {
                continue;
            }
            let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
            map.insert(
                cfg.name.clone(),
                Entry { cfg: cfg.clone(), generation, status: ServerStatus::Connecting, client: None, tools: Vec::new() },
            );
            let cfg = cfg.clone();
            let _ = std::thread::Builder::new().name(format!("mcp-{}", cfg.name)).spawn(move || {
                let result = connect(&cfg);
                let mut map = self.servers.lock();
                let Some(e) = map.get_mut(&cfg.name) else { return };
                if e.generation != generation {
                    return; // replaced or removed meanwhile
                }
                match result {
                    Ok((client, tools)) => {
                        log::info!("mcp {}: {} tool(s)", cfg.name, tools.len());
                        e.status = ServerStatus::Ready { tools: tools.len() };
                        e.client = Some(Arc::new(client));
                        e.tools = tools;
                    }
                    Err(err) => {
                        log::warn!("mcp {}: {err:#}", cfg.name);
                        e.status = ServerStatus::Error(format!("{err:#}"));
                    }
                }
            });
        }
    }

    /// Reconnect one server (after an error).
    pub fn restart(&'static self, name: &str) {
        let removed = self.servers.lock().remove(name).map(|e| e.cfg);
        if let Some(cfg) = removed {
            let all: Vec<McpServerConfig> =
                self.servers.lock().values().map(|e| e.cfg.clone()).chain([cfg]).collect();
            self.sync(&all);
        }
    }

    pub fn status(&self, name: &str) -> Option<ServerStatus> {
        self.servers.lock().get(name).map(|e| e.status.clone())
    }

    pub fn tools(&self) -> Vec<McpTool> {
        let map = self.servers.lock();
        let mut names: Vec<&String> = map.keys().collect();
        names.sort();
        names.iter().flat_map(|n| map[*n].tools.clone()).collect()
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        self.tools()
            .into_iter()
            .map(|t| ToolSpec {
                name: t.exposed,
                description: intern(format!("[{}] {}", t.server, t.description)),
                parameters: t.schema,
            })
            .collect()
    }

    pub fn find(&self, exposed: &str) -> Option<McpTool> {
        self.servers
            .lock()
            .values()
            .flat_map(|e| e.tools.iter())
            .find(|t| t.exposed == exposed)
            .cloned()
    }

    /// Wait (briefly) for servers that are still connecting.
    pub fn wait_ready(&self, max: Duration) {
        let until = Instant::now() + max;
        while Instant::now() < until
            && self.servers.lock().values().any(|e| e.status == ServerStatus::Connecting)
        {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn call(&self, exposed: &str, args: &Value) -> Result<String> {
        let (client, tool) = {
            let map = self.servers.lock();
            let found = map.values().find_map(|e| {
                e.tools.iter().find(|t| t.exposed == exposed).map(|t| (e.client.clone(), t.clone()))
            });
            match found {
                Some((Some(c), t)) => (c, t),
                _ => bail!("no connected tool named {exposed}"),
            }
        };
        let args = if args.is_object() { args.clone() } else { json!({}) };
        let result =
            client.request("tools/call", json!({"name": tool.name, "arguments": args}), CALL_TIMEOUT)?;
        let text = render_result(&result);
        if result.get("isError").and_then(Value::as_bool).unwrap_or(false) {
            bail!("{text}");
        }
        Ok(text)
    }
}

/// Turn a `tools/call` result into text for the model.
fn render_result(result: &Value) -> String {
    let mut out = String::new();
    if let Some(items) = result.get("content").and_then(Value::as_array) {
        for item in items {
            let piece = match item.get("type").and_then(Value::as_str) {
                Some("text") => item.get("text").and_then(Value::as_str).unwrap_or("").to_string(),
                Some("image") => {
                    format!("[image {}]", item.get("mimeType").and_then(Value::as_str).unwrap_or(""))
                }
                Some("audio") => "[audio]".to_string(),
                Some("resource") => {
                    let r = item.get("resource").cloned().unwrap_or_default();
                    r.get("text").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| {
                        format!("[resource {}]", r.get("uri").and_then(Value::as_str).unwrap_or(""))
                    })
                }
                Some("resource_link") => {
                    format!("[link {}]", item.get("uri").and_then(Value::as_str).unwrap_or(""))
                }
                _ => item.to_string(),
            };
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&piece);
        }
    }
    if out.trim().is_empty()
        && let Some(s) = result.get("structuredContent")
    {
        out = s.to_string();
    }
    if out.trim().is_empty() {
        out = "(no output)".into();
    }
    if out.chars().count() > MAX_RESULT_CHARS {
        let cut: String = out.chars().take(MAX_RESULT_CHARS).collect();
        out = format!("{cut}\n… (cut: the result was longer)");
    }
    out
}

/// Leak a string once per distinct value, for `ToolSpec`'s `&'static str`.
pub fn intern(s: String) -> &'static str {
    static SET: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut set = SET.get_or_init(|| Mutex::new(HashSet::new())).lock();
    if let Some(v) = set.get(s.as_str()) {
        return v;
    }
    let leaked: &'static str = Box::leak(s.into_boxed_str());
    set.insert(leaked);
    leaked
}

/// `server__tool`, limited to the characters and length every API accepts.
pub fn exposed_name(server: &str, tool: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
    };
    let mut n = format!("{}__{}", clean(server), clean(tool));
    n.truncate(64);
    n
}

fn connect(cfg: &McpServerConfig) -> Result<(Client, Vec<McpTool>)> {
    let client = if let Some(url) = cfg.url.as_deref().filter(|u| !u.trim().is_empty()) {
        Client::Http(HttpConn::new(url, &cfg.headers)?)
    } else if let Some(cmd) = cfg.command.as_deref().filter(|c| !c.trim().is_empty()) {
        Client::Stdio(StdioConn::spawn(cmd, &cfg.args, &cfg.env)?)
    } else {
        bail!("set a command or a URL");
    };
    let init = client.request(
        "initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "open-skydive", "version": env!("CARGO_PKG_VERSION")}
        }),
        CONNECT_TIMEOUT,
    )?;
    if let Client::Http(h) = &client
        && let Some(v) = init.get("protocolVersion").and_then(Value::as_str)
    {
        *h.version.lock() = Some(v.to_string());
    }
    client.notify("notifications/initialized", json!({}))?;

    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..20 {
        let params = match &cursor {
            Some(c) => json!({"cursor": c}),
            None => json!({}),
        };
        let page = client.request("tools/list", params, CONNECT_TIMEOUT)?;
        for t in page.get("tools").and_then(Value::as_array).cloned().unwrap_or_default() {
            let Some(name) = t.get("name").and_then(Value::as_str) else { continue };
            let mut schema = t.get("inputSchema").cloned().unwrap_or_else(|| json!({"type": "object"}));
            if schema.get("type").is_none() {
                schema["type"] = json!("object");
            }
            if schema.get("properties").is_none() {
                schema["properties"] = json!({});
            }
            let ann = t.get("annotations").cloned().unwrap_or_default();
            let read_only = ann.get("readOnlyHint").and_then(Value::as_bool).unwrap_or(false);
            tools.push(McpTool {
                server: cfg.name.clone(),
                name: name.to_string(),
                exposed: intern(exposed_name(&cfg.name, name)),
                description: t
                    .get("description")
                    .and_then(Value::as_str)
                    .or_else(|| t.get("title").and_then(Value::as_str))
                    .unwrap_or(name)
                    .chars()
                    .take(1000)
                    .collect(),
                schema,
                destructive: !read_only && ann.get("destructiveHint").and_then(Value::as_bool).unwrap_or(false),
            });
        }
        cursor = page.get("nextCursor").and_then(Value::as_str).map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    Ok((client, tools))
}

// ----------------------------------------------------------------------
// Transports
// ----------------------------------------------------------------------

enum Client {
    Stdio(StdioConn),
    Http(HttpConn),
}

impl Client {
    fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        match self {
            Client::Stdio(c) => c.request(method, params, timeout),
            Client::Http(c) => c.request(method, params, timeout),
        }
    }

    fn notify(&self, method: &str, params: Value) -> Result<()> {
        let msg = json!({"jsonrpc": "2.0", "method": method, "params": params});
        match self {
            Client::Stdio(c) => c.send(&msg),
            Client::Http(c) => c.post(&msg, Duration::from_secs(30)).map(|_| ()),
        }
    }
}

fn rpc_result(msg: Value) -> Result<Value> {
    if let Some(err) = msg.get("error") {
        let text = err.get("message").and_then(Value::as_str).unwrap_or("error");
        bail!("{text}");
    }
    Ok(msg.get("result").cloned().unwrap_or(Value::Null))
}

type Waiters = Arc<Mutex<HashMap<u64, Sender<Value>>>>;

struct StdioConn {
    child: Mutex<Child>,
    stdin: Arc<Mutex<ChildStdin>>,
    waiters: Waiters,
    next_id: AtomicU64,
    stderr: Arc<Mutex<VecDeque<String>>>,
}

impl StdioConn {
    fn spawn(command: &str, args: &[String], env: &std::collections::BTreeMap<String, String>) -> Result<Self> {
        let path = child_path();
        let program = resolve(command, &path).ok_or_else(|| {
            anyhow!("{command} not found. Install it (for npx: Node.js; for uvx: uv) and try again")
        })?;
        let mut cmd = Command::new(program);
        cmd.args(args.iter().map(|a| crate::config::expand_home(a).display().to_string()))
            .env("PATH", &path)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().with_context(|| format!("starting {command}"))?;
        let stdin = Arc::new(Mutex::new(child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?));
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
        let stderr_pipe = child.stderr.take();

        let waiters: Waiters = Arc::new(Mutex::new(HashMap::new()));
        let stderr: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
        if let Some(pipe) = stderr_pipe {
            let lines = stderr.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                    let mut l = lines.lock();
                    l.push_back(line);
                    if l.len() > 20 {
                        l.pop_front();
                    }
                }
            });
        }
        let reader_waiters = waiters.clone();
        let reply_stdin = stdin.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else { continue };
                if let Some(reply) = route(msg, &reader_waiters) {
                    let mut s = reply_stdin.lock();
                    let _ = writeln!(s, "{reply}");
                    let _ = s.flush();
                }
            }
            reader_waiters.lock().clear(); // wakes waiters with an error
        });
        Ok(Self { child: Mutex::new(child), stdin, waiters, next_id: AtomicU64::new(1), stderr })
    }

    fn send(&self, msg: &Value) -> Result<()> {
        let mut s = self.stdin.lock();
        writeln!(s, "{msg}")
            .and_then(|_| s.flush())
            .map_err(|e| anyhow!("server closed: {e}{}", self.stderr_tail()))
    }

    fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = bounded(1);
        self.waiters.lock().insert(id, tx);
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        match rx.recv_timeout(timeout) {
            Ok(msg) => rpc_result(msg),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                self.waiters.lock().remove(&id);
                bail!("{method} timed out{}", self.stderr_tail())
            }
            Err(_) => bail!("the server exited{}", self.stderr_tail()),
        }
    }

    fn stderr_tail(&self) -> String {
        let l = self.stderr.lock();
        let tail: Vec<String> = l.iter().rev().take(3).rev().cloned().collect();
        if tail.is_empty() { String::new() } else { format!(": {}", tail.join(" | ")) }
    }
}

/// Deliver a message from the server: a response goes to its waiter; a
/// request from the server gets an answer, returned for sending.
fn route(msg: Value, waiters: &Waiters) -> Option<Value> {
    let is_request = msg.get("method").is_some();
    match (msg.get("id").cloned(), is_request) {
        (Some(id), false) => {
            if let Some(tx) = id.as_u64().and_then(|id| waiters.lock().remove(&id)) {
                let _ = tx.send(msg);
            }
            None
        }
        (Some(id), true) => Some(match msg["method"].as_str() {
            Some("ping") => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
            Some("roots/list") => json!({"jsonrpc": "2.0", "id": id, "result": {"roots": []}}),
            _ => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "not supported"}}),
        }),
        _ => None, // notifications
    }
}

impl Drop for StdioConn {
    fn drop(&mut self) {
        let mut c = self.child.lock();
        let _ = c.kill();
        let _ = c.wait();
    }
}

struct HttpConn {
    url: String,
    headers: std::collections::BTreeMap<String, String>,
    http: reqwest::blocking::Client,
    session: Mutex<Option<String>>,
    version: Mutex<Option<String>>,
    next_id: AtomicU64,
}

impl HttpConn {
    fn new(url: &str, headers: &std::collections::BTreeMap<String, String>) -> Result<Self> {
        Ok(Self {
            url: url.trim().to_string(),
            headers: headers.clone(),
            http: reqwest::blocking::Client::builder().tcp_nodelay(true).build()?,
            session: Mutex::new(None),
            version: Mutex::new(None),
            next_id: AtomicU64::new(1),
        })
    }

    fn post(&self, msg: &Value, timeout: Duration) -> Result<reqwest::blocking::Response> {
        let mut req = self
            .http
            .post(&self.url)
            .timeout(timeout)
            .header("Accept", "application/json, text/event-stream")
            .json(msg);
        for (k, v) in &self.headers {
            req = req.header(k, v);
        }
        if let Some(s) = self.session.lock().as_deref() {
            req = req.header("Mcp-Session-Id", s);
        }
        if let Some(v) = self.version.lock().as_deref() {
            req = req.header("MCP-Protocol-Version", v);
        }
        let resp = req.send()?;
        if let Some(s) = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
            *self.session.lock() = Some(s.to_string());
        }
        let status = resp.status();
        if !status.is_success() {
            let body: String = crate::redact::redact(&resp.text().unwrap_or_default()).chars().take(200).collect();
            if status.as_u16() == 401 || status.as_u16() == 403 {
                bail!("the server needs authorisation ({status}); add an Authorization header");
            }
            bail!("{status}: {body}");
        }
        Ok(resp)
    }

    fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let resp =
            self.post(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}), timeout)?;
        let sse = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|c| c.contains("text/event-stream"));
        if !sse {
            let v: Value = resp.json().context("bad JSON from server")?;
            if let Some(arr) = v.as_array() {
                let ours = arr.iter().find(|m| m.get("id").and_then(Value::as_u64) == Some(id)).cloned();
                return rpc_result(ours.ok_or_else(|| anyhow!("no reply"))?);
            }
            return rpc_result(v);
        }
        // Server-sent events: read until our reply arrives.
        let mut data = String::new();
        let reader = BufReader::new(resp.take(64 * 1024 * 1024));
        for line in reader.lines() {
            let line = line?;
            if let Some(d) = line.strip_prefix("data:") {
                data.push_str(d.trim_start());
            } else if line.is_empty() && !data.is_empty() {
                if let Ok(msg) = serde_json::from_str::<Value>(&data)
                    && msg.get("id").and_then(Value::as_u64) == Some(id)
                    && msg.get("method").is_none()
                {
                    return rpc_result(msg);
                }
                data.clear();
            }
        }
        if let Ok(msg) = serde_json::from_str::<Value>(&data)
            && msg.get("id").and_then(Value::as_u64) == Some(id)
        {
            return rpc_result(msg);
        }
        bail!("the server closed the stream without replying to {method}")
    }
}

// ----------------------------------------------------------------------
// Finding programs
// ----------------------------------------------------------------------

/// PATH for servers. Apps opened from the Finder get a minimal PATH, so
/// ask the login shell for the real one and add the usual install places.
pub fn child_path() -> String {
    static PATH: OnceLock<String> = OnceLock::new();
    PATH.get_or_init(|| {
        let mut dirs: Vec<String> = Vec::new();
        if let Some(shell_path) = login_shell_path() {
            dirs.extend(shell_path.split(':').map(str::to_string));
        }
        if let Ok(p) = std::env::var("PATH") {
            dirs.extend(p.split(':').map(str::to_string));
        }
        let home = dirs::home_dir().unwrap_or_default().display().to_string();
        for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"] {
            dirs.push(d.to_string());
        }
        for d in [".local/bin", ".cargo/bin", ".bun/bin", ".volta/bin", ".deno/bin"] {
            dirs.push(format!("{home}/{d}"));
        }
        let mut seen = HashSet::new();
        dirs.retain(|d| !d.is_empty() && seen.insert(d.clone()));
        dirs.join(if cfg!(windows) { ";" } else { ":" })
    })
    .clone()
}

#[cfg(unix)]
fn login_shell_path() -> Option<String> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let mut child = Command::new(shell)
        .args(["-l", "-c", "printf '__P__%s__P__' \"$PATH\""])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let until = Instant::now() + Duration::from_secs(4);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                return None;
            }
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    let start = out.find("__P__")? + 5;
    let end = out[start..].find("__P__")? + start;
    Some(out[start..end].to_string())
}

#[cfg(not(unix))]
fn login_shell_path() -> Option<String> {
    None
}

/// Find a program on `path` (or check an explicit path).
pub fn resolve(command: &str, path: &str) -> Option<std::path::PathBuf> {
    let p = crate::config::expand_home(command);
    if command.contains('/') || command.contains('\\') {
        return p.exists().then_some(p);
    }
    let sep = if cfg!(windows) { ';' } else { ':' };
    for dir in path.split(sep) {
        let candidate = std::path::Path::new(dir).join(command);
        if candidate.is_file() {
            return Some(candidate);
        }
        if cfg!(windows) {
            for ext in ["exe", "cmd", "bat"] {
                let c = candidate.with_extension(ext);
                if c.is_file() {
                    return Some(c);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_claude_desktop_json() {
        let text = r#"{"mcpServers": {
            "browser": {"command": "npx", "args": ["-y", "@playwright/mcp@latest"]},
            "docs": {"url": "https://mcp.context7.com/mcp", "headers": {"X-Key": "1"}},
            "off": {"command": "x", "disabled": true, "env": {"A": "b"}}
        }}"#;
        let s = parse_json_servers(text).unwrap();
        assert_eq!(s.len(), 3);
        let b = s.iter().find(|s| s.name == "browser").unwrap();
        assert_eq!(b.command.as_deref(), Some("npx"));
        assert_eq!(b.args, vec!["-y", "@playwright/mcp@latest"]);
        let d = s.iter().find(|s| s.name == "docs").unwrap();
        assert_eq!(d.headers.get("X-Key").map(String::as_str), Some("1"));
        assert!(!s.iter().find(|s| s.name == "off").unwrap().enabled);
        assert!(parse_json_servers("{}").is_err());
    }

    #[test]
    fn exposed_names_are_api_safe() {
        assert_eq!(exposed_name("my server", "browser.navigate"), "my_server__browser_navigate");
        assert!(exposed_name(&"a".repeat(50), &"b".repeat(50)).len() <= 64);
    }

    #[test]
    fn renders_results() {
        let r = json!({"content": [{"type": "text", "text": "hello"}, {"type": "image", "mimeType": "image/png"}]});
        assert_eq!(render_result(&r), "hello\n[image image/png]");
        assert_eq!(render_result(&json!({"content": []})), "(no output)");
    }

    /// End to end against a tiny stdio server written in Python.
    #[test]
    fn talks_to_a_stdio_server() {
        if resolve("python3", &child_path()).is_none() {
            return;
        }
        let script = r#"
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m: continue
    if m["method"] == "initialize":
        r = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "t", "version": "1"}}
    elif m["method"] == "tools/list":
        r = {"tools": [{"name": "echo", "description": "Echo", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}]}
    elif m["method"] == "tools/call":
        r = {"content": [{"type": "text", "text": "echo: " + m["params"]["arguments"]["text"]}]}
    else:
        r = {}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#;
        let cfg = McpServerConfig {
            name: "test".into(),
            command: Some("python3".into()),
            args: vec!["-I".into(), "-c".into(), script.into()],
            ..Default::default()
        };
        let (client, tools) = connect(&cfg).expect("connect");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].exposed, "test__echo");
        let r = client
            .request("tools/call", json!({"name": "echo", "arguments": {"text": "hi"}}), Duration::from_secs(10))
            .unwrap();
        assert_eq!(render_result(&r), "echo: hi");
    }
}
