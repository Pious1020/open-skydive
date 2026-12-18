---
name: forms
description: Fill in web and app forms accurately — sign-ups, applications, checkouts, government and booking forms — field by field, with verification, and never submitting payments or final applications without approval.
---

# Forms

## Before you start
- Scroll through the whole form once (or take a browser snapshot) to see
  every field, required markers (*) and how many steps there are.
- Collect what you need: use details the user gave you. For anything missing
  that's required — personal data, choices with consequences — ask once with
  a single `ask_user` that lists all missing items, instead of asking one by
  one.
- Never invent personal data, IDs, addresses or answers to legal questions.

## Filling
- With browser tools connected, `browser__browser_fill_form` (or
  `browser__browser_type` per field from a snapshot) is the most reliable.
- On screen: click the first field, `type_text`, then `tab` to the next field.
  Check the frame every few fields: did the text land in the right box?
- **Dropdowns:** click to open, then type the first letters of the option and
  press `enter`; or click the option. Verify the shown value.
- **Autocomplete fields** (address, city, airport, company): type a few
  characters, `wait` 1 s, click the right suggestion — don't just press tab.
- **Dates:** prefer typing in the field's format (look at the placeholder,
  e.g. MM/DD/YYYY). With a date picker, navigate months with its arrows.
- **Radio buttons and checkboxes:** click the label text; confirm the state.
- **Phone and card fields** often auto-format; type digits only.
- **File uploads:** click the upload button, then `cmd+shift+g` in the file
  dialog to type the path.

## Verify
- Before each "Next" or "Continue", scroll the step and check every field
  against what the user said. Look for red error messages and fix them.
- If the site shows a review page, read it fully.

## Submitting
- Submitting a form is sensitive when it sends data to someone, creates an
  account, applies for something or commits the user. Mark the final submit
  `"sensitive": true` with a reason ("Submit the rental application to
  Oakwood Apartments").
- **Payments:** never click Pay / Place order / Confirm purchase without the
  user's explicit approval in this conversation, and always mark it sensitive
  with the amount ("Pay $84.20 to …"). Never type card numbers the user didn't
  provide; saved cards in the browser need their go-ahead too.
- CAPTCHAs, 2FA codes and identity checks: hand over to the user.

## Finish
- After submitting, wait for the confirmation page and report any
  confirmation number. If something failed, say exactly what the error was.
