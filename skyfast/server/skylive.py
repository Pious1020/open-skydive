"""skylive: a session layer in front of llama-server for live, interleaved computer use.

The client (Open Skydive on another Mac, over a slow link) sends only what is new: screen
frames, user speech or text, and tool results. This process keeps the whole conversation,
frames included, and replays it to llama-server on the same host, where the KV cache makes
the repeated prefix nearly free. The model's reply streams back as server-sent events.

A turn can be cut short: when the client closes the stream (new speech, a new screen), the
partial reply (its reasoning, words and the tool calls that had finished) is kept in the
history, and the next turn continues from there with the new input appended. That is the
interleaving: perception, thought and action share one growing context.

Endpoints (JSON):
  POST /session            {"system", "tools", "thinking"}         -> {"id"}
  POST /session/<id>/turn  {"events": [...], "max_tokens"}         -> text/event-stream
       event: {"type": "frame", "jpeg": base64} | {"type": "text", "text"}
            | {"type": "tool_result", "id", "name", "output"}
       stream: {"type": "reasoning"|"text", "delta"} | {"type": "tool_call", "id", "name", "args"}
            | {"type": "done", "finish", "timings"} | {"type": "error", "message"}
  DELETE /session/<id>

Tick sessions (the interleaved loop; the client decides when to tick):
  POST /tick_session                {}                                     -> {"id"}
  POST /tick_session/<id>/tick      {"header", "jpeg"?, "drop_last"?}      -> {"line", "timings", ...}
       One tick = one user turn holding a one-line state header (and a frame when the screen
       changed), answered by at most one command line (n_predict 36, stops at a newline).
       The prompt is raw text on slot 0, append-only, so only the new tick is prefilled.

Usage: python3 -I skylive.py [--port 18081] [--upstream http://127.0.0.1:18080]
"""

import argparse
import http.client
import json
import logging
import os
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse

log = logging.getLogger("skylive")

# Realtime "dsl" sessions: one command per line instead of JSON tool calls, so the first
# action is a handful of tokens and the client can act on each line as it arrives.
DSL_PROMPT = """You operate a Mac in real time from live screenshots. Coordinates are 0-1000 \
across the newest frame (x from the left, y from the top).
Reply ONLY with commands, one per line, no markdown, no other words:
CLICK x y "label"
DOUBLE_CLICK x y "label"
TYPE text
KEY combo
SCROLL dy
SPEAK short phrase
WAIT
"label" is the element's text as shown on screen (or a short name for an icon): always give
it, it is used to land exactly on the element. KEY combos look like cmd+l, return, esc, cmd+shift+t. SCROLL dy > 0 scrolls up, < 0 down.
SPEAK is said aloud to the user: keep it under ten words. WAIT when you need a new frame or are done.

Examples:
user: Open the address bar and go to apple.com
CLICK 512 62 "address bar"
TYPE apple.com
KEY return
user: What's on screen?
SPEAK A chat window with two messages.
WAIT
user: Scroll down a bit
SCROLL -5
user: Open the second file
DOUBLE_CLICK 236 318 "report.pdf"
"""

# Frames kept as images in the context. Older frames become a short text note, which
# changes the prefix once per trim, so trims happen in batches rather than every frame.
MAX_FRAMES = 40
TRIM_TO = 8


class Session:
    def __init__(self, system, tools, thinking, mode="json"):
        self.id = uuid.uuid4().hex[:12]
        self.dsl = mode == "dsl"
        # DSL sessions: our command prompt, no tools, and never reasoning (the template then
        # pre-fills an empty think block, so the first token is the command).
        self.system = DSL_PROMPT if self.dsl else system
        self.tools = [] if self.dsl else tools
        self.thinking = "chat" if self.dsl else thinking
        self.messages = [{"role": "system", "content": self.system}]
        self.lock = threading.Lock()
        self.n_calls = 0

    def append_events(self, events):
        """Turn client events into messages: tool results first, then one user message."""
        parts = []
        for ev in events:
            kind = ev.get("type")
            if kind == "tool_result" and self.dsl:
                # no tool_calls in a DSL history: results go back as text
                parts.append({"type": "text", "text": f"[{ev.get('name') or 'action'}: {ev.get('output', '')}]"})
            elif kind == "tool_result":
                self.messages.append({"role": "tool", "tool_call_id": ev.get("id", ""),
                                      "content": str(ev.get("output", ""))})
            elif kind == "frame":
                parts.append({"type": "image_url", "image_url": {"url": "data:image/jpeg;base64," + ev["jpeg"]}})
            elif kind == "text":
                parts.append({"type": "text", "text": ev["text"]})
        if parts:
            self.messages.append({"role": "user", "content": parts})
        self.trim_frames()

    def trim_frames(self):
        """Keep at most MAX_FRAMES images; when over, replace the oldest down to TRIM_TO."""
        slots = [(i, j) for i, m in enumerate(self.messages) if isinstance(m.get("content"), list)
                 for j, p in enumerate(m["content"]) if p.get("type") == "image_url"]
        if len(slots) <= MAX_FRAMES:
            return
        for i, j in slots[: len(slots) - TRIM_TO]:
            self.messages[i]["content"][j] = {"type": "text", "text": "[an earlier view of the screen]"}
        log.info("session %s: trimmed %d old frames", self.id, len(slots) - TRIM_TO)

    def record_reply(self, reasoning, text, calls):
        msg = {"role": "assistant", "content": text}
        if reasoning:
            msg["reasoning_content"] = reasoning
        if calls:
            msg["tool_calls"] = [{"id": c["id"], "type": "function",
                                  "function": {"name": c["name"], "arguments": c["args"]}} for c in calls]
        self.messages.append(msg)


# ---------------------------------------------------------------------------
# Tick sessions

TICK_PROMPT = """You operate a Mac in real time. Every message from the system is one tick: a \
state header, and a screenshot when the screen changed. Answer each tick with exactly ONE line:
CLICK x y "label"        click (0-1000 across the newest screenshot, x from the left)
FIND "label"             the app finds the element with that name on screen and reports its exact x y
DOUBLE_CLICK x y "label"
DRAG x1 y1 x2 y2
TYPE text                type into the focused field
KEY combo                e.g. cmd+l, return, esc, cmd+shift+t
SCROLL dy [x y]          dy > 0 up, < 0 down (3-10 notches); at x y if given, else mid-screen
OPEN_APP name
OPEN_URL url
SPEAK short phrase       said aloud to the user, under ten words
THINK short note         a one-line plan; you get the next tick right away
WAIT                     nothing to do until something changes
DONE short summary       the request is finished
"label" is the element's exact text as it reads on screen (a headline, a button's words; for \
an icon a short name), never a description like "top story" or "first result"; always give it. \
Never type a URL you have not seen on screen (no guessed article or product links): go to a \
site's home page and navigate by clicking.
When you are not sure exactly where a labelled element is (small text, a busy web page), FIND it \
first, then CLICK the x y it reports.

The header: t = seconds since the call began; rtt = network round trip; goal = the user's \
request you are working on (keep working until it is done, then DONE); plan = your current \
plan; landed = your last \
action that has run, with when and its result; pending = an action still running; \
user = what the user said or typed since the last tick (it may be partial while they speak); \
screen = new when a screenshot is attached, same when nothing changed; \
elements (after a screenshot) = the named controls on screen as role "label" x,y: when the \
element you want is listed, CLICK exactly its x,y with its label (do not guess positions); \
"Sponsored" or "Ad" in a label means an ad; \
[USER_OVERRIDE] = the user took the mouse or keyboard: stop and WAIT until they ask again; \
[note: ...] = something the app noticed (a click that changed nothing, a stall): act on it, \
do not repeat what it says failed.

Rules: you are the hands on this computer; the user is not going to click for you. Never ask \
the user to do something themselves and never say you cannot see: if an element is small or \
blurry, CLICK your best estimate of its centre with its label, and the app lands it exactly on \
the element with that label. Never repeat an action that already landed; if the screen has not \
caught up, WAIT. If a click changed nothing or was refused, never click the same spot again: FIND \
the element, try another one, scroll, or use KEY. Permission prompts (location, notifications, \
camera, microphone, passwords): never allow; click "Don't Allow" or "Not Now", or close them. \
Human checks (CAPTCHA, "I am human", "I'm not a robot"): never \
click them; SPEAK asking the user to complete it, then WAIT. TYPE types its text literally: \
press keys with KEY (TYPE apple.com, then KEY return; never TYPE apple.com return). \
Never click ads: anything marked Sponsored, Ad, Advertisement or Promoted, and banner offers. \
On a web page, "search the site" means the search box in the page itself, not the browser's \
address bar: FIND it with a label like "Search Amazon" or "search box". Shopping: place the order \
or pay only when the user's request asks you to buy or order it; otherwise stop on the \
checkout page and say DONE. To find text on a long page, use KEY cmd+f, \
TYPE the text, KEY return (then esc), rather than scrolling blind; scroll the page itself (the \
middle of the screen), not a side panel, unless the side panel is what you need. Act as soon as you know what to do, even on a partial request. One line, no markdown. \
Some ticks let you think first: then briefly (a few sentences) work out the remaining steps \
toward the goal from the screenshot and elements, and end your thinking with a line \
"PLAN: step; step; step". If an approach failed twice, choose a different one. \
On long pages: KEY cmd+up / cmd+down jump to the top / bottom, KEY space pages down, and \
SCROLL can take large values (SCROLL -30).

Example ticks:
[t=3.1s rtt=120ms landed=none pending=none user="open safari and go to apple.com" screen=new]
OPEN_APP Safari
[t=4.0s rtt=118ms landed=(OPEN_APP Safari @3.4s: ok) pending=none user="" screen=same]
WAIT
[t=5.2s rtt=121ms landed=(OPEN_APP Safari @3.4s: ok) pending=none user="" screen=new]
THINK address bar, then type the site, then return
[t=5.6s rtt=119ms landed=(OPEN_APP Safari @3.4s: ok) pending=none user="" screen=same]
FIND "address bar"
[t=5.8s rtt=119ms landed=(FIND "address bar" @5.6s: found text field “Address and search” at (512, 62)) pending=none user="" screen=same]
CLICK 512 62 "address bar"
[t=6.1s rtt=122ms landed=(CLICK 512 62 "address bar" @5.9s: ok) pending=none user="" screen=new]
TYPE apple.com
[t=6.9s rtt=120ms landed=(TYPE apple.com @6.6s: ok) pending=none user="" screen=new]
KEY return
[t=8.0s rtt=124ms landed=(KEY return @7.2s: ok) pending=none user="" screen=new]
DONE Opened apple.com in Safari.
[t=20.4s rtt=130ms landed=none pending=none user="what's the weath" screen=same]
OPEN_URL https://weather.com
"""

# Every tick's answer is held to the command language, so the model cannot drift into chat
# ("I can't see that clearly...") or markdown. GBNF, enforced while sampling.
TICK_GRAMMAR = r"""
root   ::= click | dclick | find | drag | type | key | scroll | app | url | speak | think | wait | done
num    ::= [0-9] | [0-9] [0-9] | [0-9] [0-9] [0-9] | "1000"
int    ::= "-"? [0-9] [0-9]?
label  ::= "\"" [^"\n]+ "\""
text   ::= [^\n]+
click  ::= "CLICK " num " " num " " label
dclick ::= "DOUBLE_CLICK " num " " num " " label
find   ::= "FIND " label
drag   ::= "DRAG " num " " num " " num " " num
type   ::= "TYPE " text
key    ::= "KEY " [a-zA-Z0-9+]+
scroll ::= "SCROLL " int (" " num " " num)?
app    ::= "OPEN_APP " text
url    ::= "OPEN_URL " [^ \n]+
speak  ::= "SPEAK " text
think  ::= "THINK " text
wait   ::= "WAIT"
done   ::= "DONE" (" " text)?
"""

# Raw chat format of the model (as its template renders a non-reasoning chat). The server adds
# the begin-of-sentence token itself. Images are marked with the server's media marker, which
# it randomises at start-up and reports in /props.
SYS, USER, ASSIST, EOS = "<｜System｜>", "<｜User｜>", "<｜Assistant｜></think>", "<｜end▁of▁sentence｜>"
ASSIST_THINK = "<｜Assistant｜><think>"


def plain(text):
    """Text from the client (window titles, control names off a web page) as plain words: no
    chat-template markers, so a page cannot forge a turn or close the model's thinking."""
    return text.replace("<｜", "<|").replace("｜>", "|>").replace("<think>", "<think >").replace("</think>", "</think >")
# Compaction: past this many screenshots, keep only the newest few and the recent ticks. It
# changes the prompt once (one re-prefill); otherwise the prompt only grows at the end.
TICK_MAX_FRAMES = 30
TICK_KEEP_FRAMES = 2
TICK_KEEP_TICKS = 8


class TickSession:
    def __init__(self, media_marker):
        self.id = uuid.uuid4().hex[:12]
        self.marker = media_marker
        self.ticks = []  # dicts: header, jpeg (or None), line (or None while running)
        self.lock = threading.Lock()
        self.dropped = 0  # ticks folded away by compaction

    def compact(self):
        frames = [i for i, t in enumerate(self.ticks) if t["jpeg"]]
        if len(frames) <= TICK_MAX_FRAMES:
            return False
        keep_from = min(frames[-TICK_KEEP_FRAMES], len(self.ticks) - TICK_KEEP_TICKS)
        keep_from = max(keep_from, 0)
        self.dropped += keep_from
        self.ticks = self.ticks[keep_from:]
        seen = 0
        for t in reversed(self.ticks):
            if t["jpeg"]:
                seen += 1
                if seen > TICK_KEEP_FRAMES:
                    t["jpeg"] = None
                    t["header"] = t["header"].replace("screen=new", "screen=new (not kept)")
        return True

    def prompt(self):
        parts = [SYS, TICK_PROMPT]
        if self.dropped:
            parts.append(f"\n({self.dropped} earlier ticks are not shown.)")
        media = []
        for t in self.ticks:
            # screenshot first, then the header: the model reads images best before the text
            parts.append(USER)
            if t["jpeg"]:
                parts.append(self.marker + "\n")
                media.append(t["jpeg"])
            parts.append(plain(t["header"]))
            if t["jpeg"] and t.get("elements"):
                parts.append("\nelements: " + plain(t["elements"]))
            if t.get("think") is not None:
                parts.append(ASSIST_THINK + t["think"])
                if t["line"] is not None or t.get("thought"):
                    parts.append("</think>")
            else:
                parts.append(ASSIST)
            if t["line"] is not None:
                parts.append(t["line"] + EOS)
        return "".join(parts), media


# SKYLIVE_LOG_ELEMENTS=1: append each tick's on-screen control names to elements.log (debugging;
# they can hold whatever is on screen, so it is off by default)
LOG_ELEMENTS = os.environ.get("SKYLIVE_LOG_ELEMENTS") == "1"

TICK_SESSIONS = {}
TICK_SESSIONS_KEPT = 4

SESSIONS = {}
SESSIONS_LOCK = threading.Lock()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    upstream: tuple = ("127.0.0.1", 18080)  # (host, port)

    def log_message(self, format, *args):  # noqa: A002 (base class name)
        log.debug(format, *args)

    def from_browser(self):
        """A request a web page made (it carries an Origin, or is not JSON). The client never
        sends those; refusing them keeps a page in a local browser from driving a session."""
        if self.headers.get("Origin") is not None:
            return True
        return self.command == "POST" and not self.headers.get("Content-Type", "").startswith("application/json")

    def body(self):
        n = int(self.headers.get("Content-Length", "0"))
        return json.loads(self.rfile.read(n) or b"{}")

    def reply_json(self, code, obj):
        data = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def tick(self, s, b):
        with s.lock:
            # the client cut that tick short and never acted on it (it may already be gone)
            if b.get("drop") is not None and s.ticks and s.ticks[-1].get("n") == b["drop"]:
                s.ticks.pop()
            s.ticks.append({"header": b.get("header", ""), "jpeg": b.get("jpeg"), "line": None, "n": b.get("n"),
                            "elements": b.get("elements") if b.get("jpeg") else None,
                            "think": "" if b.get("think") else None})
            if b.get("jpeg") and b.get("elements") and LOG_ELEMENTS:
                with open("elements.log", "a") as f:
                    f.write(f"{time.strftime('%H:%M:%S')} {s.id} n={b.get('n')} {b['elements']}\n")
            compacted = s.compact()
            plan = None
            t_think = 0.0
            if b.get("think"):
                # a planning tick: reason freely first (no grammar), up to the end of the thought
                prompt, media = s.prompt()
                treq = {"prompt": {"prompt_string": prompt, "multimodal_data": media} if media else prompt,
                        "id_slot": 0, "cache_prompt": True, "n_predict": 350, "stop": ["</think>", EOS],
                        "temperature": 0.6}
                t1 = time.time()
                conn = http.client.HTTPConnection(*self.upstream, timeout=120)
                try:
                    conn.request("POST", "/completion", body=json.dumps(treq), headers={"Content-Type": "application/json"})
                    tout = json.loads(conn.getresponse().read() or b"{}")
                finally:
                    conn.close()
                thought = (tout.get("content") or "").strip()
                s.ticks[-1]["think"] = thought
                s.ticks[-1]["thought"] = True
                t_think = time.time() - t1
                for ln in reversed(thought.splitlines()):
                    if ln.strip().upper().startswith("PLAN:"):
                        plan = ln.strip()[5:].strip()
                        break
                if plan is None and thought:
                    plan = thought.splitlines()[-1].strip()[:240]
            prompt, media = s.prompt()
            req = {
                "prompt": {"prompt_string": prompt, "multimodal_data": media} if media else prompt,
                "id_slot": 0,
                "cache_prompt": True,
                "n_predict": int(b.get("n_predict", 36)),
                "stop": ["\n", EOS],
                "temperature": float(b.get("temperature", 0.3)),
            }
            if not b.get("free"):
                # after a planning thought, act: no further THINK
                req["grammar"] = TICK_GRAMMAR.replace(" | think |", " |") if b.get("think") else TICK_GRAMMAR
            t0 = time.time()
            avoid = set(b.get("avoid") or [])
            redraws = 0
            while True:
                conn = http.client.HTTPConnection(*self.upstream, timeout=120)
                try:
                    conn.request("POST", "/completion", body=json.dumps(req), headers={"Content-Type": "application/json"})
                    resp = conn.getresponse()
                    out = json.loads(resp.read() or b"{}")
                finally:
                    conn.close()
                if resp.status != 200:
                    s.ticks.pop()
                    return self.reply_json(502, {"error": str(out)[:500]})
                line = (out.get("content") or "").strip().splitlines()[0:1]
                line = line[0].strip() if line else "WAIT"
                # a line the client knows does not work here: draw again, hotter (the prompt
                # is cached, so a redraw costs only the few generated tokens)
                if line not in avoid or redraws >= 3:
                    break
                redraws += 1
                req["temperature"] = 1.0
                req["seed"] = int(time.time() * 1000) % 2**31 + redraws
            s.ticks[-1]["line"] = line
            t = out.get("timings") or {}
            reply = {"line": line, "seconds": round(time.time() - t0 + t_think, 3), "compacted": compacted, "redraws": redraws,
                     "plan": plan, "think_seconds": round(t_think, 2),
                     "frames": sum(1 for x in s.ticks if x["jpeg"]), "ticks": len(s.ticks),
                     "timings": {k: t.get(k) for k in ("prompt_n", "prompt_ms", "cache_n", "predicted_n", "predicted_ms")}}
            log.info("tick %s: %.2fs prompt %s (%s ms) cached %s gen %s%s%s%s -> %s", s.id, reply["seconds"],
                     t.get("prompt_n"), round(t.get("prompt_ms") or 0), t.get("cache_n"), t.get("predicted_n"),
                     " +frame" if b.get("jpeg") else "", " COMPACTED" if compacted else "",
                     f" redrawn x{redraws}" if redraws else "", line[:60])
            if plan:
                log.info("tick %s: thought %.1fs, plan: %s", s.id, t_think, plan[:200])
            try:
                return self.reply_json(200, reply)
            except (BrokenPipeError, ConnectionResetError):
                # the client gave up on this tick (the user took over): forget it
                s.ticks.pop()

    def do_POST(self):
        if self.from_browser():
            return self.reply_json(403, {"error": "browser requests are refused"})
        path = self.path.rstrip("/")
        if path == "/session":
            b = self.body()
            s = Session(b.get("system", ""), b.get("tools") or [], b.get("thinking", "chat"), b.get("mode", "json"))
            with SESSIONS_LOCK:
                SESSIONS[s.id] = s
            log.info("session %s: new (%s, %d tools, thinking=%s)", s.id, "dsl" if s.dsl else "json",
                     len(s.tools), s.thinking)
            return self.reply_json(200, {"id": s.id})
        if path == "/tick_session":
            b = self.body()
            conn = http.client.HTTPConnection(*self.upstream, timeout=10)
            try:
                conn.request("GET", "/props")
                marker = json.loads(conn.getresponse().read())["media_marker"]
            finally:
                conn.close()
            with SESSIONS_LOCK:
                s = TICK_SESSIONS.get(b.get("resume") or "")
                if s:
                    # a follow-up after the app closed its call: same context. The server
                    # may have restarted since, with a new media marker.
                    with s.lock:
                        s.marker = marker
                    log.info("tick session %s: resumed (%d ticks)", s.id, len(s.ticks))
                    return self.reply_json(200, {"id": s.id, "resumed": True})
                s = TickSession(marker)
                TICK_SESSIONS[s.id] = s
                # sessions are kept for resuming: hold only the newest few
                while len(TICK_SESSIONS) > TICK_SESSIONS_KEPT:
                    TICK_SESSIONS.pop(next(iter(TICK_SESSIONS)))
            log.info("tick session %s: new", s.id)
            return self.reply_json(200, {"id": s.id, "resumed": False})
        if path.startswith("/tick_session/") and path.endswith("/tick"):
            with SESSIONS_LOCK:
                s = TICK_SESSIONS.get(path.split("/")[2])
            if not s:
                return self.reply_json(404, {"error": "no such session"})
            b = self.body()
            try:
                return self.tick(s, b)
            except Exception as e:  # noqa: BLE001 (any failure must reach the client, not vanish)
                log.exception("tick %s: failed", s.id)
                with s.lock:
                    # forget the unanswered tick, so the next prompt is well formed
                    if s.ticks and s.ticks[-1]["line"] is None:
                        s.ticks.pop()
                try:
                    return self.reply_json(502, {"error": f"{type(e).__name__}: {e}"[:500]})
                except OSError:
                    return None
        if path.startswith("/session/") and path.endswith("/turn"):
            sid = path.split("/")[2]
            with SESSIONS_LOCK:
                s = SESSIONS.get(sid)
            if not s:
                return self.reply_json(404, {"error": "no such session"})
            return self.turn(s, self.body())
        return self.reply_json(404, {"error": "not found"})

    def do_DELETE(self):
        if self.from_browser():
            return self.reply_json(403, {"error": "browser requests are refused"})
        sid = self.path.rstrip("/").split("/")[-1]
        with SESSIONS_LOCK:
            SESSIONS.pop(sid, None)
            TICK_SESSIONS.pop(sid, None)
        self.reply_json(200, {})

    def send_event(self, obj):
        data = ("data: " + json.dumps(obj) + "\n\n").encode()
        self.wfile.write(b"%x\r\n%s\r\n" % (len(data), data))
        self.wfile.flush()

    def turn(self, s, b):
        # One turn at a time per session: a new turn waits for the previous one to record.
        with s.lock:
            s.append_events(b.get("events") or [])
            req = {
                "messages": s.messages,
                "tools": s.tools or None,
                "stream": True,
                "temperature": b.get("temperature", 0.6),
                "max_tokens": 200 if s.dsl else b.get("max_tokens", 1024),
                "chat_template_kwargs": {"thinking_mode": "thinking" if s.thinking != "chat" else "chat",
                                         "reasoning_effort": s.thinking if s.thinking in ("low", "medium", "high") else "low"},
            }
            if not req["tools"]:
                del req["tools"]
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("Cache-Control", "no-cache")
            self.end_headers()

            reasoning, text, calls, finish, timings = "", "", {}, None, None
            done_ids = set()
            cut = False
            t0 = time.time()
            conn = http.client.HTTPConnection(*self.upstream, timeout=600)
            try:
                conn.request("POST", "/v1/chat/completions", body=json.dumps(req),
                             headers={"Content-Type": "application/json"})
                resp = conn.getresponse()
                if resp.status != 200:
                    self.send_event({"type": "error", "message": resp.read().decode(errors="replace")[:500]})
                    return self.end_stream()
                for raw in resp:
                    line = raw.decode().strip()
                    if not line.startswith("data: ") or line == "data: [DONE]":
                        continue
                    ev = json.loads(line[6:])
                    timings = ev.get("timings", timings)
                    for ch in ev.get("choices", []):
                        d = ch.get("delta", {})
                        finish = ch.get("finish_reason") or finish
                        if d.get("reasoning_content"):
                            reasoning += d["reasoning_content"]
                            self.send_event({"type": "reasoning", "delta": d["reasoning_content"]})
                        if d.get("content"):
                            text += d["content"]
                            self.send_event({"type": "text", "delta": d["content"]})
                        for tc in d.get("tool_calls") or []:
                            idx = tc["index"]
                            # A new call index means every earlier call is complete: send them now,
                            # so the client acts while the model is still writing.
                            for k in sorted(calls):
                                if k < idx and k not in done_ids:
                                    self.emit_call(s, calls[k], done_ids, k)
                            c = calls.setdefault(idx, {"id": "", "name": "", "args": ""})
                            c["id"] = tc.get("id") or c["id"]
                            fn = tc.get("function") or {}
                            c["name"] += fn.get("name") or ""
                            c["args"] += fn.get("arguments") or ""
                for k in sorted(calls):
                    if k not in done_ids:
                        self.emit_call(s, calls[k], done_ids, k)
                self.send_event({"type": "done", "finish": finish, "timings": timings,
                                 "seconds": round(time.time() - t0, 3)})
            except (BrokenPipeError, ConnectionResetError):
                # The client cut the turn short to give the model something new.
                cut = True
            finally:
                conn.close()
                # Only finished calls are part of the history: the client may have run them.
                finished = [calls[k] for k in sorted(done_ids)]
                s.record_reply(reasoning, text, finished)
                log.info("session %s: turn %s in %.2fs (%d chars, %d calls)%s", s.id,
                         "cut" if cut else (finish or "?"), time.time() - t0, len(text), len(finished),
                         "" if not timings else f" prompt {timings.get('prompt_n')} cached {timings.get('cache_n')}"
                                                f" gen {timings.get('predicted_n')} @ {timings.get('predicted_per_second', 0):.0f} tok/s")
            if not cut:
                self.end_stream()

    def emit_call(self, s, c, done_ids, k):
        if not c["id"]:
            s.n_calls += 1
            c["id"] = f"call_{s.n_calls}"
        try:
            args = json.loads(c["args"] or "{}")
        except json.JSONDecodeError:
            args = {"_raw": c["args"]}
        done_ids.add(k)
        self.send_event({"type": "tool_call", "id": c["id"], "name": c["name"], "args": args})

    def end_stream(self):
        try:
            self.wfile.write(b"0\r\n\r\n")
            self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=18081)
    ap.add_argument("--upstream", default="http://127.0.0.1:18080")
    a = ap.parse_args()
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(message)s")
    u = urlparse(a.upstream)
    Handler.upstream = (u.hostname, u.port or 80)
    srv = ThreadingHTTPServer(("127.0.0.1", a.port), Handler)
    log.info("skylive on 127.0.0.1:%d -> %s", a.port, a.upstream)
    srv.serve_forever()


if __name__ == "__main__":
    main()
