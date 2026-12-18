# Live calls: how they work

A live call is a voice and video call with your Mac. You talk, it watches your
screen (one frame a second by default), and it acts while you talk. This page
describes what happens on each step, and why. The measurements behind each
choice are in [benchmarks.md](benchmarks.md).

- [Setting one up](#setting-one-up)
- [What the model can do](#what-the-model-can-do)
- [Quiet while it works](#quiet-while-it-works)
- [Keep scrolling](#keep-scrolling)
- [Checked clicks](#checked-clicks)
- [The aim check](#the-aim-check)
- [Not repeating itself](#not-repeating-itself)
- [When it is stuck: the advisor](#when-it-is-stuck-the-advisor)
- [Learning from its mistakes](#learning-from-its-mistakes)
- [What to expect](#what-to-expect)

## Setting one up

```toml
[realtime]
enabled = true
provider = "gemini"         # gemini | openai
# model = "gemini-4-live"
api_key_file = "~/.config/open-skydive/gemini.key"
frames_per_second = 1.0

# Optional: a stronger model to ask when the call is stuck (any vision chat model).
# Without it, the main [model] is used if it can see images.
[advisor]
provider = "openai"
base_url = "https://openrouter.ai/api/v1"
api_key_env = "OPENROUTER_API_KEY"
name = "qwen/qwen3-vl-235b-a22b-instruct"
vision = true
```

Click the mic, or start with `--listen`. Talk over it at any time;
headphones make interrupting instant.

## What the model can do

| Tool | What it does |
|---|---|
| `click` | clicks a point and names what it means to click (`target`, such as “Send” or “e4”); checked before the mouse moves |
| `point` | asks where a named element really is, without clicking |
| `move_mouse`, `drag`, `scroll` | hovers (at a point or over a named element), drags, scrolls; “keep scrolling” scrolls by itself until you speak |
| `type_text`, `key` | types, then reads the focused field to report whether the text landed; presses keys and shortcuts |
| `open_url`, `open_app`, `quit_app` | opens a page in the browser in front (or the one you named), opens or quits an app |
| `compose_email` | opens a new email with the fields filled in |
| `reflex` | hands a fast perception → action loop to the local reflex engine |
| `wait`, `ask_user` | waits for the screen, or asks you a question |
| `think` | asks the advisor model for the next step |
| `done` | finishes a task silently |
| skills, MCP tools | the same skills and MCP servers as the chat agent |

Only the main display is used. A control on another display is not clicked,
and the model is told so.

## Quiet while it works

The call acts without announcing each step. It finishes a task with `done`,
which is answered silently. After that it says at most one short line, and
anything more is dropped until you speak again or it acts again. Your
microphone keeps streaming while the call waits for the screen after an
action, so you can interrupt in the middle of a task.

## Keep scrolling

“Keep scrolling till I say stop” starts a scroll that goes on by itself, about
ten small steps a second. It stops as soon as you say anything, when the model
does something else, when you move the mouse, when you press Stop, or after
90 s. Say “faster” or “slower” and it starts again at the new speed.

## Checked clicks

Vision models name things well but point at them badly. In our probes Gemini
Live named the right button every time and aimed 240–440 pt away from it.
So every click carries a point *and* the label it means, and macOS
Accessibility checks the point before the mouse moves:

- **On target:** the element under the point carries that label. The click goes
  ahead.
- **A little off:** the best-named element within 160 pt gets the click at its
  centre, and the model is told where the click really went.
- **Far off:** the click jumps only to the one element in the window whose name
  matches the target exactly. A second, merely similar match far away doesn't
  count.
- **On something else:** the click is refused once, and the model is told what
  is really there. The same click again goes ahead.
- **A chess square:** when the target names a square (“e2”, “pawn at e7”) and
  nothing confirms the point, the click goes to the square's centre. That is
  worked out from the board's file and rank labels, so it is right from
  either side of the board.
- **Unknown:** no Accessibility information (canvases, games). On
  a screen that hasn't been checked yet, the [aim check](#the-aim-check) runs
  first. On a checked screen, the click goes where it was aimed and the result
  says it couldn't be confirmed.

A control's name is the start of its label, up to the first comma. After a
click, the call waits up to 2.5 s for the screen to react. A text box taking
focus counts as a reaction. If nothing changed, the model is told so, and its
next `done` is held until it has looked again.

## Finding things by name

Before clicking anything with a label, the live model calls `find` with that
label and clicks at the x, y it returns. Pointing is the weak part, so `find`
reads the position from Accessibility instead of from the frame:

- **One control with the label:** its exact centre.
- **Several with the label** (“View job” on every job card, “Reply” under each
  comment). The middle of the screen says nothing about which one is meant,
  so `find` never picks by that. It goes:
  - by **position**, if the target has one: “second View job” or “last Reply”
    counts the same-named controls top to bottom, left to right. A label that
    really says “First name” is not a position.
  - by **kind**, if the target names one: “the Share button” or “the Search
    field” keeps the button or the field when a link also says “Share”.
  - by **aim**, if the model passed `x, y` with `find`: the one nearest that
    point.
  - by **the task**, with a decider configured: Jev picks one of exactly those
    controls, given the request.
  - otherwise it **lists** their positions, and the model calls `find` again
    with the x, y of the one it means.
- **No such control:** with a decider, Jev looks for it on the newest frame.
  Otherwise the model is told to scroll, or to aim from the frame.

Clicks by name without a point never guess among duplicates either: the
model is asked for x and y.

### Reading the page (optional, faster in browsers)

With **Settings → Find buttons on web pages by reading the page** on, `find`
first asks the browser itself. A short script runs in the visible tab: it
only reads the page and changes nothing. It returns the boxes of the visible
controls that have every word of the label and aren't covered by a dialog.
This takes tens of milliseconds and gives exact positions where the
Accessibility tree is slow or thin. The page is placed on screen through its
Accessibility web area, so zoomed pages land right too.

It is used only when it gives one clear answer: the one control labelled
exactly so, or the only control with those words. Duplicates, no match, or a
browser that can't run page scripts all fall back to the steps above.

- Works in Chrome, Brave, Edge, Vivaldi and Safari, not Firefox or Arc.
- The browser must allow it: **Chrome → View → Developer → Allow JavaScript
  from Apple Events**; in **Safari**, the same item in the Develop menu.
- The first time, macOS asks whether Open Skydive may control the browser
  (System Settings → Privacy & Security → Automation).
- The log says what happened, for example `page: "Apply" is "Apply" at
  (512,340) in Google Chrome, read from the page in 41 ms`, or why it fell
  back.

## Optional: a decision model (Jev) for unsure clicks and done

TypeSafe's [Jev](https://docs.typesafe.ai/introduction) is a decision model. It answers typed questions with probabilities in about a tenth of a second (a little more with a screenshot), so it can sit inside a live call. With a key set, the app asks it in three places. Its answer is used only when it is sure. Otherwise, after 1.5 s without an answer, or without a key, the rules above decide as before.

1. **Which element a click means.** The app asks when the name rules are unsure: the point is off its target, the thing under it has another name, or nothing there can be read. Jev picks from the named controls near the point, nearest first, or "none of these: click where it aimed". It sees your request and the name the model gave, and its pick counts at a confidence of 0.7 or more. Clicks already on their target never ask.
2. **Where the target is on the screen.** When nothing at the point can be read (icons, canvases, unnamed buttons), the same question also carries the newest screenshot. Jev says whether the target is on it (used at 0.7+) and boxes it (used at 0.5+, and only if the box is control-sized). The click then goes to the box's centre. TypeSafe calls image questions experimental. Screenshots are sent only for these clicks.
3. **Whether it's really done.** After a click that couldn't be confirmed, or one that changed nothing, the model's `done` waits for Jev to look at the screen:
   - at 0.8 or more that it's done, it goes through without the slower advisor;
   - at 0.3 or less, the model is told the screen doesn't show it and to finish or fix it;
   - anything in between goes to the rule above (hold once).

   Each `done` is checked once.

It is off unless a key is set. The easy way is **Settings → Decision model (Jev)**: tick the box, paste the key, press *Save key*, then *Save*. *Check connection* sends one tiny question and shows how long Jev took to answer, or why it failed. Or in the config:

```toml
[decider]
api_key_file = "~/.config/open-skydive/typesafe.key"   # or api_key_env = "TYPESAFE_API_KEY"
# Through OpenRouter instead (element picks only: images reach Jev only through TypeSafe's API):
# base_url = "https://openrouter.ai/api"
# model = "~typesafe/jev-latest"
# api_key_env = "OPENROUTER_API_KEY"
```

Optional: `min_confidence` (0.7) and `timeout_ms` (1500).

Measure it on your own key:

- `TYPESAFE_API_KEY=… cargo test --release jev_probe -- --ignored --nocapture` replays clicks that went wrong in real calls.
- `PROBE_FRAME=shot.jpg PROBE_TARGET=Like PROBE_SPOT=0.33,0.52 cargo test --release jev_box_probe -- --ignored --nocapture` boxes a target on a screenshot and says whether the right spot is inside the box.

Every answer is in the log: `decider: "Close": Answer { … } -> Some(Pick(Aim)) in 104ms`, `decider: done "Liked the post": 0.12 in 310ms`.

## The aim check

On a screen with no Accessibility names, nothing can correct a click, so
everything depends on the model's aim. Its first points on a new screen are
often hundreds of pixels off. After it has pointed at two named things on that
same screen, it lands within a few pixels. So the first unconfirmed click on
each new screen is held:

1. The click is held, and the model is told it hasn't been clicked yet.
2. Two short, unique texts on the screen are picked from Accessibility: the one
   nearest the aim, and one at least 150 pt away, so both axes are covered.
3. In two turns of their own, the model is asked to `point` at each one. After
   each, it is told where the text really is (“you pointed 22 right and 0
   above of it”). It says nothing during this, and anything it does say is
   dropped.
4. It is asked to click its target again, and the screen (app plus window
   title) is marked as checked.

The check costs about 1.8 s per new screen. On the plain chess board it raised
hits from 50% to 91% (benchmarks.md has the details). If you speak, the check
is cancelled, and it gives up after 20 s.

## Not repeating itself

- After a click that changed the screen, the same click on the same target is
  held once if it comes again within 2.5 s. The model is told to look at the
  newest frame first and click again only if the first click didn't work.
- Pages open in the browser in front, unless you named another one.
- Advice from the advisor never carries pixel coordinates, so the model can't
  copy a stale point.

## When it is stuck: the advisor

A refused click, clicks that change nothing, or a `done` that hasn't been
proved are signs the call is stuck. The advisor, a stronger chat model, then
gets the screenshot, your request and the last 8 steps, and answers with the
next step in words. The model can also ask it with `think`. Each consultation
takes several seconds, so it happens at most twice per request, plus once more
when the model asks.

## Learning from its mistakes

Mistakes the checks catch are written to `lessons.json` next to the config: a
click that changed nothing, a click that missed, and a `done` that hadn't been
proved. The 8 most recent go into the next call's prompt, and the file keeps
60. Delete it to start over.

There is also a bundled skill, [`recovering`](../skills/recovering/SKILL.md).
It tells the model what to do when an action didn't work: look again, try
another way, and don't repeat what failed.

## Away from the Mac: staying awake, lid closed

While a task or a live call runs, the app keeps the Mac from sleeping (`caffeinate`, tied to the app so it can't outlive it). It lets go a minute after the work ends. Settings → Behavior → *Keep the Mac awake while it works* turns this off.

A closed lid puts a Mac to sleep whatever an app holds. **Settings → Behavior → Keep working with the lid closed** turns system sleep off (`pmset -a disablesleep 1`). macOS asks for your admin password; the app never changes this by itself. While it is on:

- the Mac doesn't sleep at all, even closed in a bag, until you switch it off: keep it on power;
- if the Mac locks when the display turns off (System Settings → Lock Screen), the agent can't get past the lock screen.

## Long calls: keeping the request in view

A live model has a fixed context window. Every screen frame costs it a few
hundred tokens, so a call fills the window within minutes. Gemini then drops
the oldest turns, and the request you made at the start goes with them. Left
alone, the model carries on without knowing what it was asked to do.

- **Unchanged screens aren't re-sent.** A frame goes out when the screen
  changes, after each action, and at least every 10 seconds. An idle screen
  no longer uses up the window.
- **The request comes back after a trim.** When the context shrinks by a
  quarter or more, the oldest turns were dropped. The next tool result then
  carries a reminder: your request and the last four steps.
- **A reset doesn't lose the task.** If the connection has to start a fresh
  session in the middle of a request, the new session is told the request and
  the steps already done, and carries on. It doesn't ask you to repeat it.
- **The log shows it:**
  - `gemini: context at 30000 tokens (VIDEO 26000, AUDIO 3200, TEXT 800)` at
    every 10k;
  - `gemini: context full, oldest turns dropped (…)` when old turns are cut;
  - `realtime: sent N screen frames, held back M unchanged ones` at the end.

## What to expect

- Named controls in browsers and Mac apps (buttons, links, menus) are found by
  name, and wrong clicks are refused.
- Unlabelled surfaces such as boards, canvases and maps depend on the model's
  aim. The aim check makes the first click on each screen reliable in most
  sessions, but not all: the worst session in our runs still missed 2 of 8.
- Experimental: OpenAI Realtime gets the same tools and checks, but most
  measurements here are on Gemini Live.
