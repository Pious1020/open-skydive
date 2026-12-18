---
name: linkedin
description: Use LinkedIn on the web — search people, companies and jobs, read profiles, save or apply to jobs, and draft connection requests or messages that are only sent with the user's confirmation.
---

# LinkedIn

## Getting there
- `open_url "https://www.linkedin.com/feed/"`. If the login page appears,
  `ask_user` to sign in — never type credentials you weren't given.
- LinkedIn is busy and loads lazily: `wait` 1–2 s after each navigation and
  scroll in small steps.

## Search
- Direct search URLs are fastest:
  - People: `linkedin.com/search/results/people/?keywords=…`
  - Jobs: `linkedin.com/jobs/search/?keywords=…&location=…`
  - Companies: `linkedin.com/search/results/companies/?keywords=…`
  (replace spaces with `%20`).
- Then use the filter bar (Connections 1st/2nd, Current company, Location;
  for jobs: Date posted, Experience level, Remote, Easy Apply).
- People with common names: confirm by headline, company, location and
  photo before acting. If unsure, show the user the candidates.

## Reading profiles and jobs
- Summarise a profile as: name, headline, current role and company,
  location, previous roles, education, mutual connections.
- For jobs: title, company, location/remote, posted date, applicants,
  salary if shown, key requirements, and whether it's Easy Apply.
- Use `cmd+f` to find a section ("Experience", "About") on long pages.

## Connecting and messaging (confirm first)
- Draft the note before sending: short (connection notes are limited to
  ~300 characters), specific, polite, in the user's voice. Mention the real
  reason they're connecting. Don't invent shared history.
- Connect: click "Connect" (it may be under "More" on the profile), choose
  "Add a note", paste/type the note. Clicking "Send" is sensitive —
  `"sensitive": true`, reason "Send connection request to Jane Doe (PM at
  Acme) with note".
- Messages: open "Message" on the profile, type, then the send click is
  sensitive with the recipient named.
- Never mass-connect or send the same message to many people without the
  user approving the list and the text.

## Jobs
- Save a job with "Save". Easy Apply: fill each step carefully (see the forms
  skill), upload the résumé the user specifies, review every answer, and
  mark the final "Submit application" as sensitive. External applications
  open the company site — continue there with the same care.

## Don'ts
- No likes, comments, posts, endorsements, follows or profile edits unless
  the user asked for exactly that. Posting publicly is always sensitive.

## Finish
- Report what you found or did (names, links to profiles/jobs) and `done`.
