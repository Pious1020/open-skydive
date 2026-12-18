"""Measure decode speed and draft acceptance of a llama-server on several prompt kinds."""
import json
import sys
import urllib.request

URL = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:18080"
LABEL = sys.argv[2] if len(sys.argv) > 2 else "run"

PROMPTS = {
    "action_json": (
        "You control a Mac. The screen shows Safari with a search box at (640, 88) and a "
        "'Weather' link at (210, 400). Task: find the weather in Lisbon. Reply with only a JSON "
        "array of the next 3 actions, each {\"action\": ..., \"x\": ..., \"y\": ..., \"text\": ...}."
    ),
    "code": "Write a Python function that parses an ISO 8601 duration string like P3DT4H5M into seconds. Code only.",
    "prose": "Explain in about 200 words why the sky is blue.",
}


def run(name, prompt):
    body = {
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": 256,
        "temperature": 0.0,
        "chat_template_kwargs": {"enable_thinking": False},
    }
    req = urllib.request.Request(
        URL + "/v1/chat/completions",
        data=json.dumps(body).encode(),
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=600) as resp:
        out = json.load(resp)
    t = out.get("timings", {})
    drafted = t.get("draft_n", 0)
    accepted = t.get("draft_n_accepted", 0)
    rate = (accepted / drafted) if drafted else 0.0
    print(
        f"{LABEL:14s} {name:12s} gen={t.get('predicted_n')} "
        f"tg={t.get('predicted_per_second', 0):6.1f} tok/s "
        f"pp={t.get('prompt_per_second', 0):6.1f} tok/s "
        f"draft={drafted} acc={accepted} ({rate:.0%})",
        flush=True,
    )


if __name__ == "__main__":
    for name, prompt in PROMPTS.items():
        run(name, prompt)
