---
name: recovering
description: What to do when a step failed — a click missed or did nothing, text didn't land, a popup is in the way, the wrong window is in front — or when you're unsure the task worked. Use before trying the same thing again.
---

# Recovering from a failed step

The tool result says what really happened. Believe it over what you
expected, and never tell the user something worked unless the newest frame
shows it.

## First: look
- Read the newest frame before acting again. Find what changed and what
  didn't.
- Name the problem before fixing it. The usual causes are below, roughly in
  order of how often they happen.

## A click did nothing
1. **Still loading.** Spinners, grey placeholders, a half-drawn page: `wait`
   1–2 s, then look again. Don't click again while it loads.
2. **Something is on top.** A cookie banner, modal, menu, tooltip or
   permission dialog takes the click. Close it first (`escape`, or its close or
   "Accept"/"Not now" button), then retry.
3. **Wrong element.** Read the label in the result ("clicked link “Help”"). If
   it isn't what you meant, give the exact visible label in `target`. Never
   give a description or a guess.
4. **Disabled.** A greyed-out button needs something first: a required field,
   a selection, a checkbox. Find and do that.
5. **Out of view.** The element is below the fold or in a scrolled panel:
   `scroll` that panel, then click.
6. **Needs hover.** Some controls appear only on hover (row actions in
   Gmail, toolbars). Use `move_mouse` over the row first.

Never repeat the identical click a third time. After two misses, change the
approach:
- Use the **keyboard**: `tab` to it and `enter`/`space`, or the app's
  shortcut (Gmail: `c` compose, `r` reply, `cmd+enter` send; most apps:
  `cmd+n`, `cmd+s`, `cmd+w`, `cmd+f`).
- Use the **menu bar**: the item is usually in File/Edit/View with its
  shortcut shown.
- **Go there directly**: `open_url` to the exact page, or `open_app` for an
  app.
- **Search**: the page's or app's search field, or Spotlight (`cmd+space`).

## Typed text didn't land
- `type_text` says where text went. "No text field had focus": click the
  field (by its label or placeholder), then type again.
- "Went somewhere else": the wrong field had focus. Click the right one. To
  replace what's there, `cmd+a` first.
- Autocomplete (recipients, search boxes) needs a moment and often an `enter`
  or a click on the suggestion. Check the frame for the chip or result.

## Wrong window or app
- The frame shows a different app in front: `open_app` the right one. Don't
  type into whatever happens to be focused.
- A new tab or window opened: the newest frame is the truth. Continue there,
  or `cmd+w` to close a stray one.
- If the app isn't visible at all, it may be minimised or on another Space:
  `open_app` brings it forward.

## Not sure it worked
- Look for the evidence: the sent message in the thread, "Saved", the new
  item in the list, the page title, a toast or confirmation.
- No evidence yet: `wait` a second and look again. Still none: assume it
  didn't happen and fix it.
- Only call `done` when the frame shows the result.

## Still stuck
- After two different approaches have failed, stop guessing. If `think` is
  available, call it with the exact question. Otherwise `ask_user` one
  specific question ("I can't find a Send button in this window. Is the draft
  open somewhere else?"), not a status report.
- Never invent success, and never take a risky shortcut (deleting, sending,
  paying) to get past a stuck step.
