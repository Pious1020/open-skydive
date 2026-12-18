---
name: email
description: Compose, reply to, forward, search and tidy email in Gmail (web) or Apple Mail. Use whenever the task involves reading or sending email; always shows the draft for review before sending.
---

# Email

## Which client
- If the user names one, use it. Otherwise look at what's open: a Gmail tab
  means Gmail; otherwise `open_app "Mail"` if Apple Mail is set up, else
  `open_url "https://mail.google.com"`.
- Never log in with guessed credentials. If a login page appears, `ask_user`.

## Gmail (web) shortcuts
Keyboard shortcuts work when the setting is on; if a key does nothing, click
the button instead.
- `c` compose · `/` search · `r` reply · `a` reply all · `f` forward
- `e` archive · `#` delete · `u` back to the list · `j` / `k` next / previous
- In compose: `cmd+enter` sends — only after review (see below).
- Search operators: `from:dana`, `to:me`, `subject:invoice`, `has:attachment`,
  `after:2025/01/01`, `is:unread`, `label:work`, `"exact phrase"`.

## Apple Mail shortcuts
- `cmd+n` new message · `cmd+r` reply · `cmd+shift+r` reply all ·
  `cmd+shift+f` forward · `cmd+option+f` search mailbox
- `cmd+shift+d` sends — only after review.
- `delete` moves the selected message to Trash; `ctrl+cmd+a` archives.

## Composing
**Use `compose_email`** with `to`, `subject` and `body` (and `client: "mail"`
for Apple Mail). It opens a new message with every field filled in, so
there's nothing to click or tab through. Then look at the frame: check the
address, subject and body, and fix anything wrong by clicking that field.

Only if `compose_email` can't be used (a reply or forward, or another web
mail):
1. Open a new message and fill **To** first. Type the name, wait for the
   suggestion list, and pick the right contact — check the email address
   shown, not just the name. If several people match, `ask_user`.
2. Press `tab` to reach Subject, then `tab` to the body.
3. Write in the user's voice: short, clear, polite. Use what they told you;
   don't invent facts, dates, prices or promises. Leave a placeholder like
   [time] and ask if something essential is missing.
4. For replies, read the thread first so the answer fits; keep the quoted
   text the client adds.
5. Attachments: click the paperclip, then use the file dialog
   (`cmd+shift+g` to type a path). Wait for the upload to finish.

## Review before sending (always)
- Before the action that sends, check To/Cc, Subject and body in the frame.
- Send with `"sensitive": true` and a reason like "Send email to Dana about
  Friday's meeting" so the user can review. If the user asked only for a
  draft, stop at the draft and say so.

## Reading and triage
- To summarise, open each message (or use the preview), then `say` a compact
  summary: sender, subject, what they need, any deadline.
- Archive rather than delete unless asked. Bulk deletes need confirmation.
- Unsubscribing: use the "Unsubscribe" link next to the sender; confirm with
  the user first if it's more than a couple.

## Finish
- `done` with what was sent or drafted and to whom.
