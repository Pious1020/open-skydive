<div align="center">

<img src="docs/hero.png" alt="Open Skydive: tell your computer what to do, watch it happen. The app's cursor parachutes above the clouds toward its command bar." width="100%">

<br>

**An open-source, real-time computer-use agent for macOS, written in Rust better than another version of skydive or freefall.**<br>
Talk or type. It sees your screen, moves the mouse, clicks, types, talks back, and shows you what it is doing.

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![Rust 1.85+](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](https://www.rust-lang.org)
[![Platform: macOS](https://img.shields.io/badge/platform-macOS%2012.3%2B-lightgrey.svg)](#permissions)
[![MCP](https://img.shields.io/badge/MCP-client-8A2BE2.svg)](#skills-and-mcp)

[Website](https://rikinshah787.github.io/open-skydive/) · [Quick start](#quick-start) · [Using it](#using-it) · [Models](#choose-a-model) · [Live calls](#live-calls) · [Skills and MCP](#skills-and-mcp) · [Benchmarks](#benchmarks) · [Under the hood](#under-the-hood)

<br>

<img src="docs/demo.gif" alt="Open Skydive teaching where Add layer mask is, then clicking Export, typing in a team chat and waiting for review before sending" width="820">

<sub>The real interface from <code>--demo</code>, shown over a mock desktop.</sub>

</div>

> **About this fork.** This repository builds on [Rikinshah787/open-skydive](https://github.com/Rikinshah787/open-skydive) (MIT OR Apache-2.0) and keeps its full history. It adds:
>
> - a `local` live-call provider ([`src/realtime/local.rs`](src/realtime/local.rs)) that talks to a model on your own hardware instead of Gemini Live or OpenAI Realtime;
> - [`skyfast/`](skyfast/README.md): the model-host side. A llama.cpp patch with a fused Metal kernel for DeepSeek-V4 hyper-connections, a dense-layer requant of DeepSeek-V4.1-Flash-1017, the `skylive` session server, launchd agents and benchmarks. About 99 tok/s on JSON actions on an M5 Ultra.

## What it does

1. **You ask.** Say it out loud or type it: *“send the edited photo to the design channel”*.
2. **It looks and acts.** It watches your screen, moves its own cursor, clicks and types. Ask it to *show* you instead, and it circles and labels where to click.
3. **You stay in charge.** Sensitive steps pause with a countdown you can cancel, and “stop” stops it.

| | |
|---|---|
| **Any model** | Ollama, LM Studio and vLLM on your own Mac, or OpenAI, Anthropic, OpenRouter and other OpenAI-compatible servers |
| **Live voice calls** | Talk with Gemini Live or OpenAI Realtime while it watches your screen; first spoken audio in 0.6–0.7 s with Gemini Live |
| **42 ms reflexes** | A local engine clicks coloured targets with no model in the loop |
| **Extensible** | 12 bundled skills, your own `SKILL.md` skills, and tools from any MCP server |
| **Private by default** | Screenshots, video and audio are never written to disk; with a local model, your screen stays on your Mac |

<table>
<tr>
<td width="62%"><img src="docs/chat.png" alt="The chat window: the conversation with every step the agent takes"></td>
<td width="38%"><img src="docs/review.png" alt="The bar with a review card: Send the photo to #design, Cancel or Continue"></td>
</tr>
<tr>
<td><sub><b>Chat window.</b> Every thought and action appears as it happens. Pick any model at the top, including local ones.</sub></td>
<td><sub><b>A pause before risky steps.</b> Sending messages, permanent deletes and purchases pause with a countdown: <i>Cancel</i> or Esc Esc stops it, <i>Continue</i> skips the wait.</sub></td>
</tr>
</table>

## Quick start

You need macOS 12.3 or later and Rust 1.85 or later ([rustup.rs](https://rustup.rs)).

**See it first.** The demo needs no model and no API key:

```sh
git clone https://github.com/Rikinshah787/open-skydive.git
cd open-skydive
cargo run --release -- --demo
```

**Run it for real.** The default setup is fully local, using [Ollama](https://ollama.com):

```sh
ollama pull qwen3-vl:8b      # with Ollama installed and running
cargo run --release
```

Press **⌘⇧Space** anywhere to show the bar, then type or click the mic. macOS asks for [permissions](#permissions) the first time each one is needed.

Prefer a hosted model? Open **Settings → Model** in the chat window and enter the server URL, model and API key, or start from an [example config](#choose-a-model).

### Install as a macOS app

Recommended for daily use. The app gets its own entries in System Settings instead of borrowing your terminal's permissions.

```sh
scripts/make-signing-cert.sh    # optional: stable local signature so permissions survive rebuilds
scripts/bundle-macos.sh
cp -R "target/Open Skydive.app" /Applications/
```

## Using it

Things to try:

- *“Open Safari and find the weather in Lisbon.”*
- *“Show me where to add a layer mask.”*
- *“Rename the screenshots on my desktop by date.”*

| To | Do this |
|---|---|
| Show the bar | **⌘⇧Space** |
| Speak | Click the mic and talk; pauses send what you have said so far |
| Steer mid-task | Type or say it; the newest instruction wins |
| Control it instantly | Say “stop”, “wait” or “go ahead” |
| Take over | Move the mouse, then choose **Resume** or **Stop**. In a live call, say “stop” instead |
| Stop | The stop button, **Esc Esc**, or **⌘⇧Space** |
| Start with a task | `cargo run --release -- --task "Open Safari and find the weather in Lisbon"` |
| Use a small floating orb | Set `compact = true` under `[behavior]` |

### Safety and privacy

- **Review before risky steps.** Sending messages, permanent deletes and purchases pause with a countdown. So does typing into a password, card-number, security-code or one-time-code field, judged from the field in focus, not from what the model says. Destructive commands are blocked.
- **What leaves your Mac.** With a local model, your screen stays on your Mac. With a hosted model, screenshots go to that provider, and live calls also send microphone audio.
- **What is saved.** Your settings, text transcripts and weekly active time, all on your Mac. Turn transcripts off in **Settings → Usage & privacy**.

These checks are a safety net, not a guarantee. Watch what it does, especially at first.

### Permissions

macOS asks the first time each permission is needed (**System Settings → Privacy & Security**):

| Permission | Why |
|---|---|
| Screen Recording | To see the screen |
| Accessibility | To move the mouse, click and type |
| Microphone | Voice input |
| Speech Recognition | On-device transcription |

## Choose a model

Most options are in the app's Settings page. They are stored in `~/Library/Application Support/open-skydive/config.toml`, created on first run. `--config-path` prints the location and `--print-config` prints the effective config.

To configure by file, start from an example:

| Example | Setup |
|---|---|
| [`ollama-local.toml`](examples/ollama-local.toml) | Fully local with Ollama. No API keys. |
| [`openai.toml`](examples/openai.toml) | OpenAI |
| [`anthropic.toml`](examples/anthropic.toml) | Anthropic Claude |
| [`openrouter.toml`](examples/openrouter.toml) | Any model on OpenRouter |
| [`lmstudio-vllm.toml`](examples/lmstudio-vllm.toml) | LM Studio, vLLM or llama.cpp server |
| [`hermes-with-eyes.toml`](examples/hermes-with-eyes.toml) | Text-only Hermes model paired with a vision model |
| [`local-whisper.toml`](examples/local-whisper.toml) | Voice through Groq or a local Whisper server |
| [`local-deepseek.toml`](examples/local-deepseek.toml) | Live calls with DeepSeek-V4.1 on your own Mac, through [skyfast](skyfast/README.md) |

To try a model without editing files:

```sh
OPEN_SKYDIVE_BASE_URL=https://openrouter.ai/api/v1 \
OPEN_SKYDIVE_MODEL=qwen/qwen3-vl-235b-a22b-instruct \
OPEN_SKYDIVE_API_KEY=$OPENROUTER_API_KEY \
cargo run --release
```

## Live calls

*Experimental.* A live call is like a video call with your computer: you talk, it watches your screen, answers out loud and acts while it talks. It needs a Gemini or OpenAI API key, or your own hardware: the `local` provider runs DeepSeek-V4.1 through llama.cpp on a big Mac (see [skyfast/README.md](skyfast/README.md)).

Turn it on in **Settings → Live**, or in the config file:

```toml
[realtime]
enabled = true
provider = "gemini"         # gemini | openai | local
# model = "gemini-4-live"   # defaults per provider
# api_key_env = "GEMINI_API_KEY"   # or api_key_file = "~/.config/open-skydive/gemini.key"
# language = "en-US"
frames_per_second = 1.0
```

Then click the mic, or launch straight into a call with `--listen`. You can talk over it at any time; headphones make interrupting instant.

What a call does on each step:
- **Every click is checked:** each click names its target, and Accessibility checks the point before the mouse moves.
- **Aim check:** on a screen with no names to check against (such as a chess board), the model's aim is checked once first.
- **Advisor:** a stronger model is asked when the call is stuck.
- **Decision model (optional):** with a [TypeSafe Jev](https://docs.typesafe.ai/introduction) key, unsure clicks are settled in about 0.1 s. Jev picks the element meant, or finds the target on the screenshot when nothing there can be read. It also checks the screen before an unconfirmed `done`.
- **Private mode:** in Settings › Privacy. Models see only the app in front and the menu bar; other apps' windows are blacked out in every frame sent out.
- **Links open only on the web:** `open_url` opens http, https and mailto links only. `file:`, `ssh:`, `smb:`, `javascript:` and other apps' schemes are refused, as are hosts with `user@` in them (`https://bank.com@evil.io`), so a page can't talk the model into launching another program.
- **Keys stay out of errors:** when a provider echoes a request back in an error (a `?key=` query, an `Authorization` header, a raw key), the app shows and logs `[redacted]` in its place. This covers every key it loaded and common token shapes (`sk-…`, `AIza…`, `Bearer …`, `user:pass@` in URLs).
- **MCP server:** other agents (Claude Code, Cursor) can give it tasks and see the screen with `open-skydive --mcp`, once turned on in Settings. See [docs/mcp-server.md](docs/mcp-server.md).
- **Guide mode:** turn it on in Settings › Behavior to learn a task. Each step is circled on screen and said in one line, and you do it; nothing is clicked, typed or opened.
- **Keeps your mouse:** a button or link that the click check confirms is pressed through Accessibility, so the pointer doesn't move (about 2 ms). Anything else, such as a text field, a canvas, a double or right click, or a second click on the same element, uses the pointer. Turn it off in Settings › Behavior.
- **Stays awake:** the Mac doesn't sleep while it works. An opt-in switch keeps it working with the lid closed.
- **Instant commands:** short phrases run at once, with no model call: "scroll down" (or "a little", "a page", "3 times"), "page up", "open Slack" (an installed app, matched by name), "press cmd shift t", "open github.com" (a web address with a real domain), "click" / "double click" / "right click" (at the pointer), "type Hello there", "next tab", "previous tab", "zoom in", "undo", and in a browser "go back", "reload", "new tab", "close tab", "reopen closed tab", "address bar", "find" and "scroll to the top". After one, "again", "more" and "a little more" repeat it for 15 s. Anything longer, such as "scroll down to the comments", goes to the model. They don't run during a live call, where the model is already acting.
- **Keys go to your app, not ours:** you type requests into Open Skydive, so it is often the app in front. Before any key or text (from the model or an instant command), the app you were in before comes back to the front. If it can't, nothing is typed and the model is told why.
- **Lessons:** past mistakes go into the next call's prompt.

It works in silence and says at most one line when it is done. The full guide is [docs/live-calls.md](docs/live-calls.md).

## Skills and MCP

**Skills** are folders with a `SKILL.md` (the same format as Claude skills: `name` and `description` frontmatter, then Markdown instructions). Only names and descriptions go into the prompt; the agent loads a skill's full instructions when a task calls for it. Open Skydive ships 12 in [`skills/`](skills/): browser, calendar, email, files, forms, LinkedIn, macOS, messaging, research, shopping and booking, spreadsheets, and writing. They are copied to `<config dir>/skills/` on first start; add your own there.

**MCP servers** add their tools next to the computer-use tools. Local commands (stdio) and remote URLs (streamable HTTP) both work:

```toml
[[mcp.servers]]
name = "filesystem"
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "/Users/you/Documents"]

[[mcp.servers]]
name = "remote-tools"
url = "https://example.com/mcp"
```

## Benchmarks

Every number here can be reproduced. Each benchmark's method, the ideas that did not help, and the commands to run them are in **[docs/benchmarks.md](docs/benchmarks.md)**.

**Click accuracy on an unlabelled chess board** ([`bench/chess.html?plain=1`](bench/chess.html), Gemini Live, 8 sessions × 8 squares, alternating runs). The page has no Accessibility names, like lichess, so only the model's aim decides where a click lands:

| | Squares hit | Worst session |
|---|---:|---:|
| Model's aim alone | 32/64 (50%) | 0/8 |
| **With the per-screen aim check** | **58/64 (91%)** | **6/8** |

**Clicks on named controls:** the model named “Polish” correctly 6/6 times but aimed 240–440 pt away. With checked clicks, 6/6 landed on Polish (0/6 before).

**Acting without narrating** (`live_probe`): it talked before acting in 0/15 runs (5/6 before), and said more than one line in 0/15 (6/6 before).

The numbers below were measured on an Apple M5 MacBook (macOS 27), release build.

**Reflex engine** on the built-in reaction test (a 16×16 grid, one square lights up at a time; 30 s run, counted by the test window itself):

| | Clicks / min | Avg reaction |
|---|---:|---:|
| Screenshot → model → click loop (published figure) | 12.1 | 4,507 ms |
| Skydive (published figure) | 213 | 271 ms |
| Skydive, fast (published figure) | 322 | 178 ms |
| **Open Skydive reflex** | **1,442** | **42 ms** (median 37, p90 51) |

721 hits, 0 misses. Capture at 60 fps, 0.22 ms detection per frame, 0.07 ms per input.

> **Not apples to apples.** The reflex engine runs entirely on your Mac with **no model in the loop**: the model hands it a goal and it perceives and clicks locally. The other rows are the published figures for model-driven agents. The point is the architecture: anything that needs a reaction should not wait for a model round trip.

**Live mode** against the Gemini Live API (`gemini-4-live`), with all agent tools loaded:

| | |
|---|---:|
| Session accepted | 270–430 ms |
| First spoken audio after a request | 600–700 ms |
| Tool call for *“open chrome and go to my linkedin messages”* | ~500 ms |

```sh
cargo run --release -- --bench-reflex --seconds 30                    # reflex engine (needs Screen Recording + Accessibility)
cargo test --release live_gemini -- --ignored --nocapture             # live mode (needs ~/.config/open-skydive/gemini.key)
```

## Under the hood

Open Skydive is one Rust binary built around a shared screen feed and a single action executor. Three engines sit on top of it, chosen by how fast the task needs to react:

| Engine | Reacts in | Use it for | Model |
|---|---|---|---|
| **Agent loop** | about a second per step | multi-step tasks: “reply to Sam”, “rename these files” | any chat model (vision or text + eyes) |
| **Live** *(experimental)* | conversational, full duplex | talking through a task while it watches and acts | Gemini Live or OpenAI Realtime |
| **Reflex** | milliseconds | anything that needs a reaction: games, “click it when it lights up” | none: runs locally |

<details>
<summary><b>Architecture diagram</b></summary>

```mermaid
flowchart LR
    subgraph Input
        MIC[Microphone]
        KB[Bar / chat window]
        SCR[Screen]
    end

    MIC --> VOICE[voice<br/>on-device STT, phrase cutting]
    VOICE --> INTENT{intent<br/>stop · wait · go ahead}
    INTENT -- instant command --> SHARED[(shared state)]
    INTENT -- new direction --> AGENT
    KB --> AGENT

    SCR --> CAP[capture<br/>live feed, settle detection]
    CAP --> AGENT[agent loop<br/>streams replies, runs tools as they arrive]
    CAP --> LIVE[live session<br/>audio + video over WebSocket]
    MIC -.-> LIVE
    AGENT <--> LLM[llm<br/>OpenAI-compatible · Anthropic]
    LIVE <--> RT[realtime<br/>Gemini Live · OpenAI Realtime]

    AGENT -- reflex tool --> REFLEX[reflex<br/>up to 120 fps capture, blob detection, direct clicks]
    AGENT --> EXEC
    LIVE --> EXEC
    SKILLS[skills · MCP tools] --> AGENT

    EXEC[tools executor] --> GUARD{guard<br/>allow · review · block}
    GUARD --> CTRL[control<br/>mouse and keyboard]
    GUARD --> OVL[overlay<br/>marks, captions, cursor]
    REFLEX --> CTRL

    WATCH[watch<br/>takeover, Esc Esc, hotkey] --> SHARED
    SHARED --> AGENT
```

</details>

<details>
<summary><b>The agent loop</b></summary>

Each turn is built from the newest instruction and the newest frames of the live feed (10 fps by default). The model's reply **streams**, and every tool call runs the moment its arguments are complete, while the model is still writing the rest. After each action the agent waits for the screen to settle before looking again. Models with native function calling use it; any other model can use Hermes-style `<tool_call>` tags, and text-only models can pair with a small vision model (“eyes”) that describes the screen.

Tools: `click`, `move_mouse`, `drag`, `scroll`, `type_text`, `key`, `open_app`, `open_url`, `wait`, `annotate`, `clear_overlay`, `set_overlay_style`, `say`, `ask_user`, `reflex`, `done`, plus `use_skill` and any tools from connected MCP servers.

</details>

<details>
<summary><b>Live mode</b></summary>

A full-duplex session with a speech-to-speech model over a WebSocket, like a video call with your computer. Microphone audio streams straight into the model as audio, and screen frames stream alongside it (1 fps by default). The model answers with spoken audio and calls tools while it talks, through the **same executor and safety checks** as the agent loop.

- **Talk over it.** While the model speaks, its own voice comes back through the speakers. Open Skydive holds the microphone back during playback (so the model never interrupts itself) and listens on the device for *your* words. Say “stop”, “wait” or anything new and its voice is cut and your words go through.
- **Noise-tolerant.** Voice detection is tuned so a fan or typing doesn't cancel what it is doing.
- **Your language.** Set `[realtime] language` (defaults to your voice language, else English) so an accent doesn't make it switch languages.
- **Nothing stored.** Audio and frames pass through memory on their way to the socket.

Supported: **Gemini Live** (`BidiGenerateContent`, default model `gemini-4-live`; tested against the live service) and **OpenAI Realtime** (default model `gpt-realtime`). Start it by turning on the microphone, or launch straight into a call with `--listen`.

</details>

<details>
<summary><b>Checked clicks</b></summary>

Vision models name things well but point at them badly: in our probes Gemini Live named the right button every time and aimed 240–440 pt away from it. So the model gives each click a `target` (the label it means, such as “Polish” or “Send”), and macOS Accessibility checks the point before the mouse moves:

- **On target:** the element under the point carries that label, so the click goes ahead.
- **A little off:** the best-named element within 160 pt gets the click at its centre. The model is told where the click really went.
- **Far off:** the click moves only to the one element in the front window whose name matches exactly. A control's name is its label up to the first comma.
- **On something else:** the click is refused once and the model is told what is really there. Clicking the same spot again goes ahead.
- **Unknown:** no Accessibility information (canvas, game, unlabelled icon). On a screen that hasn't been checked yet, the live call first runs an aim check: the model points at two named texts on that screen and is told where they really are. Otherwise the click goes where it was aimed, and the result says it couldn't be confirmed.

After a click the live call waits up to 2.5 s for the screen to react. A text box taking focus counts as a reaction. If nothing changed, the model is told so, and its next `done` is held until it has looked again. `type_text` reads the focused field afterwards and reports whether the text landed, went missing, or had no field to go to.

</details>

<details>
<summary><b>Reflexes</b></summary>

A model round trip takes a second or more, which is too slow for anything that needs a reaction. With the `reflex` tool the model hands a perception → action loop to a local engine: a raw capture stream at the display's refresh rate (up to 120 fps, no scaling or JPEG), colour-blob detection (about 1.4 ms for a full frame in a release build), tracking, and a direct click. When the loop ends, the model gets a summary with measured per-stage timings.

Measure it yourself with the built-in reaction benchmark, a 16×16 grid where one square lights up at a time:

```sh
cargo run --release -- --reaction-test --seconds 60   # play it yourself, or let the agent play
cargo run --release -- --bench-reflex --seconds 30    # the reflex engine plays it, no model
```

</details>

<details>
<summary><b>Voice</b></summary>

- **Speech to text:** on-device macOS Speech by default (no key, audio never leaves the Mac), or any OpenAI-compatible `/audio/transcriptions` server (OpenAI, Groq, a local Whisper).
- **Early start:** audio is cut into phrases at natural pauses, and each phrase goes to the agent as soon as it is transcribed, so work starts while you are still talking.
- **Instant intents:** short commands such as “stop”, “wait”, “go ahead” or “yes, send it” are recognised on the device and acted on immediately. Anything longer goes to the model as new direction.
- **Spoken replies:** the system voice (`say`), or any OpenAI-compatible `/audio/speech` server. Echo of its own voice is filtered out of the microphone.

</details>

<details>
<summary><b>Source layout</b></summary>

| Path | Role |
|---|---|
| `agent.rs`, `agent/live.rs` | Agent loop and live sessions |
| `realtime/` | Gemini Live and OpenAI Realtime clients, low-latency audio playback |
| `reflex.rs` | Local perception → action loops |
| `llm/` | Streaming OpenAI-compatible and Anthropic clients, Hermes tag parser |
| `capture.rs` | Live screen feed, frame history, settle detection, fast raw stream |
| `tools.rs`, `guard.rs` | Tool definitions and safety checks on every action |
| `control.rs`, `watch.rs` | Mouse and keyboard output; takeover and hotkey detection |
| `voice.rs`, `intent.rs`, `speech.rs` | Voice input, instant commands, spoken replies |
| `skills.rs`, `mcp.rs` | Skills loader and MCP client |
| `bench.rs` | Reaction benchmark |
| `ui/` | Bar, orb, chat window, settings and overlay (`egui`) |

</details>

## Limitations

- Built and tested on macOS only; Linux and Windows are untested.
- Live mode is experimental and needs a realtime API key. Gemini Live is tested against the live service; OpenAI Realtime only against its documented message format. There is no acoustic echo cancellation yet, so on laptop speakers interrupting can take a moment; headphones make it instant.
- Reflexes detect coloured targets; they are not general vision.
- Results depend heavily on the model: small local models handle simple tasks, while larger models are far more reliable.

## Contributing

Issues and pull requests are welcome, especially Linux and Windows support, acoustic echo cancellation for live mode, new skills, and benchmark results from other machines. Run `cargo test` and `cargo clippy --all-targets` before sending a change.

If Open Skydive is useful to you, a ⭐ helps other people find it.

```sh
cargo test                              # unit, protocol and streaming tests
cargo clippy --all-targets
RUST_LOG=open_skydive=debug cargo run   # verbose logs
scripts/render-hero.sh                  # re-render docs/hero.png from docs/src/hero.html (needs Chrome)
```

<details>
<summary><b>Test aids and model probes</b></summary>

Screen Recording and Accessibility are granted to the app bundle, not to your terminal. So run these through the built app with `open`, which hands the output back:

```sh
APP="target/Open Skydive.app"; OUT=/tmp/aid.out
open -n -g -W -a "$APP" --stdout $OUT --stderr $OUT --args --ax-at 700 500 "Polish"   # what's at a point, and where a click for "Polish" would go (no click)
open -n -g -W -a "$APP" --stdout $OUT --stderr $OUT --args --ax-click - - "Polish"    # click by name, then put the pointer back (clicks for real)
open -n -g -W -a "$APP" --stdout $OUT --stderr $OUT --args --ax-type "hello"          # type into the focused field and report where it went
open -n -g -W -a "$APP" --stdout $OUT --stderr $OUT --args --screenshot shot.jpg      # the main display, scaled like a live frame
cat $OUT
```

The app writes logs only to stderr, so a launch from Finder keeps none. To keep a log of a live call, start it the same way with `--stderr ~/Library/Logs/OpenSkydive/open-skydive.log --args --listen`.

Two ignored tests talk to the real Gemini Live model (they need the realtime key). Run one at a time, because the key's quota refuses parallel sessions:

```sh
PROBE_ROUNDS=5 cargo test --release live_probe -- --ignored --nocapture   # does it act without narrating, and say one line at the end?
PROBE_FRAME=shot.jpg PROBE_ASK="Click the Polish button." \
  cargo test --release click_probe -- --ignored --nocapture               # what it clicks on a given screenshot
```

Set `PROBE_TRACE=1` to print every round of `live_probe`, not just the failures.

`bench/chess.html` is a board for measuring click accuracy: you play white against a simple computer, by clicking a piece and then its square. `?plain=1` gives the squares no Accessibility names, like most chess sites, so only the model's aim decides where a click lands. `aim_probe` renders nothing itself: take a 1280×832 screenshot of the board (for example `chrome --headless --window-size=1280,832 --screenshot`) and run

```sh
PROBE_FRAME=chess.jpg PROBE_SQUARES="e2 e4 g1 f3" cargo test --release aim_probe -- --ignored --nocapture
```

It prints how far each click landed from the square it named, and the hit rate.

</details>

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.

<sub>Open Skydive is an independent open-source project. It is not affiliated with or endorsed by OpenAI or Google and shares no code or assets with their products.</sub>
