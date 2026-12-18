"""Send a screenshot plus click/type tools to the local server; report latency, tool calls, timings."""
import base64
import json
import subprocess
import sys
import tempfile
import time
import urllib.request

URL = "http://127.0.0.1:18080/v1/chat/completions"
IMG = sys.argv[1]
ASK = sys.argv[2] if len(sys.argv) > 2 else "Click the model picker at the top of the chat window."
WIDTH = int(sys.argv[3]) if len(sys.argv) > 3 else 1280
THINK = len(sys.argv) > 4 and sys.argv[4] == "think"

FRAME = tempfile.mkdtemp(prefix="skyfast-") + "/frame.jpg"  # private dir, not a fixed /tmp name
# Scale like a live frame and encode as JPEG with the built-in macOS tool.
subprocess.run(["sips", "-s", "format", "jpeg", "-s", "formatOptions", "70", "--resampleWidth", str(WIDTH),
                IMG, "--out", FRAME], check=True, capture_output=True)
b64 = base64.b64encode(open(FRAME, "rb").read()).decode()

tools = [
    {"type": "function", "function": {
        "name": "click", "description": "Click at a point on the screen. Coordinates are 0-1000 relative to the image (x from left, y from top).",
        "parameters": {"type": "object", "properties": {"x": {"type": "integer"}, "y": {"type": "integer"}},
                       "required": ["x", "y"]}}},
    {"type": "function", "function": {
        "name": "type_text", "description": "Type text into the focused field.",
        "parameters": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}}},
]
body = {
    "messages": [
        {"role": "system", "content": "You operate a Mac by calling tools. Look at the screenshot and act. Be brief."},
        {"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": "data:image/jpeg;base64," + b64}},
            {"type": "text", "text": ASK},
        ]},
    ],
    "tools": tools,
    "stream": True,
    "temperature": 0.0,
    "max_tokens": 300,
    "chat_template_kwargs": {"thinking_mode": "thinking" if THINK else "chat", "reasoning_effort": "low"},
}
req = urllib.request.Request(URL, data=json.dumps(body).encode(), headers={"Content-Type": "application/json"})
t0 = time.time()
first = None
text, reasoning, calls = "", "", {}
timings = None
with urllib.request.urlopen(req, timeout=600) as resp:
    for raw in resp:
        line = raw.decode().strip()
        if not line.startswith("data: ") or line == "data: [DONE]":
            continue
        ev = json.loads(line[6:])
        if "timings" in ev:
            timings = ev["timings"]
        for ch in ev.get("choices", []):
            d = ch.get("delta", {})
            if first is None and (d.get("content") or d.get("tool_calls") or d.get("reasoning_content")):
                first = time.time() - t0
            text += d.get("content") or ""
            reasoning += d.get("reasoning_content") or ""
            for tc in d.get("tool_calls") or []:
                c = calls.setdefault(tc["index"], {"name": "", "args": ""})
                c["name"] += tc.get("function", {}).get("name") or ""
                c["args"] += tc.get("function", {}).get("arguments") or ""
total = time.time() - t0
print(f"width={WIDTH} first_token={first:.2f}s total={total:.2f}s")
if timings:
    print(f"prompt_n={timings.get('prompt_n')} prompt_ms={timings.get('prompt_ms'):.0f} "
          f"cache_n={timings.get('cache_n')} gen_n={timings.get('predicted_n')} "
          f"tg={timings.get('predicted_per_second', 0):.1f} tok/s draft_acc={timings.get('draft_n_accepted')}/{timings.get('draft_n')}")
if reasoning:
    print("reasoning:", reasoning[:300].replace("\n", " "))
print("text:", text[:300].replace("\n", " "))
for c in calls.values():
    print("call:", c["name"], c["args"])
