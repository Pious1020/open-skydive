---
name: calendar
description: Check availability and create, move or cancel events in Google Calendar (web) or Apple Calendar, including invites and time zones. Use for scheduling, "what's on my calendar", and meeting changes.
---

# Calendar

## Open it
- Google Calendar: `open_url "https://calendar.google.com"`.
- Apple Calendar: `open_app "Calendar"`.
- Use whichever the user named or already has open.

## Reading the schedule
- Google: `d` day, `w` week, `m` month, `t` today, `j` / `k` next / previous
  period, `/` search. Apple: `cmd+1` day, `cmd+2` week, `cmd+3` month,
  `cmd+t` today, `cmd+left` / `cmd+right` previous / next.
- Answer "am I free…" by reading the exact slot and naming any conflicts
  with their times. Mention all-day events and travel time if shown.
- Today's date is in the system prompt; resolve "next Tuesday" to an actual
  date and say it back ("Tuesday the 14th").

## Creating an event
1. Google: press `c` (or click Create). Apple: `cmd+n` or double-click the
   slot. Prefer the full editor ("More options" in Google) when you need
   guests, location or a description.
2. Fill: title, date, start and end time, time zone if it differs, location
   or video link, description.
3. Guests: type each email, pick the right suggestion, check the address.
4. Repeats and reminders only if the user asked.
5. Save. If guests are added, saving sends invitations: set
   `"sensitive": true` with a reason like "Send invite to 3 people for
   Thu 3 pm". Without guests, saving is not sensitive.

## Changing or cancelling
- Open the event and edit the fields; drag only when precise slots are
  visible. Recurring events ask "this event / all events": pick what the
  user meant, ask if unclear.
- Deleting an event with guests sends a cancellation — sensitive; confirm.

## Time zones
- When the user says a time "in London" or for someone elsewhere, convert
  carefully and say both times back ("3 pm London = 10 am New York").
- Check the calendar's own time zone (Google: Settings ▸ Time zone; Apple:
  Settings ▸ Advanced ▸ time zone support).

## Finding a time with others
- Google: add guests in the full editor and use "Find a time" to see their
  free/busy. Suggest two or three options rather than picking silently.

## Finish
- `done` with the event title, day, date, time and who was invited.
