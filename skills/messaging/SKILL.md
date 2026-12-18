---
name: messaging
description: Read and send chat messages in Slack, WhatsApp (web or app), Messages (iMessage/SMS), Telegram, Discord or Teams, always confirming the exact recipient or channel before sending.
---

# Messaging

## Open the right place
- Prefer the desktop app when installed (`open_app "Slack"`, `"WhatsApp"`,
  `"Messages"`, `"Telegram"`, `"Discord"`, `"Microsoft Teams"`), else the web
  version (`web.whatsapp.com`, `app.slack.com`, `web.telegram.org`).
- If a login or QR code appears, `ask_user` to sign in.

## Find the conversation
- Slack: `cmd+k` (quick switcher), type the person or channel name, check the
  highlighted row (workspace, #channel vs. DM, full name), `enter`.
- WhatsApp: click the search box at the top of the chat list (or `cmd+f` in
  the app), type the name, click the right chat.
- Messages: `cmd+n` for a new message and type the name in To:, or click the
  conversation in the sidebar. Search with `cmd+f`.
- Discord: `cmd+k`. Teams: `cmd+e` search. Telegram: `cmd+f` / search box.

## Confirm the recipient (always)
- Read the conversation header after opening it: the name (and number, or
  workspace and channel) must match who the user meant. People often share
  first names; group chats can look like DMs.
- If there are two plausible matches, `ask_user` which one.
- A channel post reaches many people — mention the channel and its size in
  the review reason when you can see it.

## Writing
- Click into the message box at the bottom and `type_text`.
- New lines: in Slack, WhatsApp and Teams `enter` sends — use `shift+enter`
  for a line break. In Messages `enter` sends too; use `option+enter` for a
  new line. So type multi-line messages line by line with the right key.
- Match the user's tone; keep it short. Don't add emoji or sign-offs they
  didn't ask for. Mentions in Slack: type `@name` and pick the suggestion.

## Sending
- The key or click that sends is sensitive: set `"sensitive": true` with a
  reason naming the recipient and gist ("Send 'running 10 min late' to Priya
  on WhatsApp").
- If the user only asked to draft, leave the text in the box and say so.

## Reading and catching up
- Summarise unread conversations: who, what they need, anything urgent. In
  Slack, the "Unreads" or "Activity" views are quickest.
- Don't react, mark as read or reply on the user's behalf unless asked.

## Finish
- `done` with who it went to and what it said (one line).
