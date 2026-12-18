---
name: browser
description: Fast, reliable web navigation in Safari, Chrome, Arc or Firefox — opening sites, searching, switching tabs, finding text on a page, getting past cookie banners and logins. Use for any task that happens on a website.
---

# Browser

## Pick the fastest route
1. **Structured browser tools first.** If tools named `browser__…` are available
   (the Playwright browser server), prefer them for reading and operating pages:
   `browser__browser_navigate` to open a URL, `browser__browser_snapshot` to read the
   page as an accessibility tree, then `browser__browser_click` / `browser__browser_type` /
   `browser__browser_fill_form` using the element refs from the snapshot. They act on
   the page structure, so they don't miss-click and don't need scrolling.
   - That browser is a separate window with its own profile: the user is NOT
     logged in there. For anything behind the user's own logins (their email,
     bank, socials) use their normal browser on screen instead.
2. **Otherwise drive the on-screen browser.** Go straight to the address:
   `open_url` with the full URL, or `key cmd+l`, `type_text "url\n"`.
   - Search directly: `open_url "https://www.google.com/search?q=…"` (URL-encode
     spaces as `+`) rather than opening the homepage and typing.
   - Many sites have direct URLs: `youtube.com/results?search_query=…`,
     `en.wikipedia.org/wiki/Topic`, `maps.google.com/?q=…`, `amazon.com/s?k=…`.

## Keyboard shortcuts (macOS)
- `cmd+l` focus address bar · `cmd+t` new tab · `cmd+w` close tab
- `cmd+shift+]` / `cmd+shift+[` next / previous tab · `cmd+1…9` jump to tab
- `cmd+f` find on page (type the text, `enter` for next match, `esc` to close)
- `cmd+[` back · `cmd+]` forward · `cmd+r` reload
- `space` / `shift+space` page down / up · `cmd+down` / `cmd+up` bottom / top
- `cmd+click` opens a link in a background tab — good for comparing results.

## Waiting for pages
- After navigating, `wait` 1–2 s, then check the next frame. Look for the
  page's real content, not just the address bar change.
- If a spinner or skeleton is still showing, wait again (up to ~8 s total)
  before trying anything else. Don't click while the layout is still shifting.

## Obstacles
- **Cookie / consent banners:** click "Reject all", "Necessary only" or
  "Accept" — prefer the least-permissive option that closes it. Close
  newsletter popups with their ✕ or `esc`.
- **Logins:** never guess or invent credentials. If the browser autofills a
  saved password, you may use it. Otherwise `ask_user` to log in, then wait for
  them to say they're done.
- **CAPTCHAs and 2FA codes:** ask the user to complete them.
- **Ads and "Sponsored" results:** skip them; pick organic results from the
  official site (e.g. the company's own domain).
- **Paywalls or "open in app" prompts:** dismiss, or try another source.

## Reading a page
- To find something specific, use `cmd+f` instead of scrolling and scanning.
- With browser tools, a `browser__browser_snapshot` gives the text and links
  without screenshots — use it to read long pages.
- Scroll in steps of 5–10 and check each frame; stop once you have the answer.

## Downloads and new windows
- Downloads go to ~/Downloads; confirm the file name in the browser's
  download bar or list.
- If a link opens a new tab, you're now on that tab; switch back with
  `cmd+shift+[` when done.

## Finish
- Tell the user what you found with `say`, including the page title or URL
  when useful. Leave the page open so they can see it.
