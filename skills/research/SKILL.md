---
name: research
description: Research a question on the web across several sources, compare them, and give a short, cited answer. Use for "find out", "look up", "compare", "what's the best…", news, facts and recommendations.
---

# Research

## Plan briefly
- Restate the question to yourself: what exactly does the user need — a
  fact, a comparison, a recommendation, a list? How current must it be?
- Pick 2–4 search queries that attack it from different angles (e.g. the
  topic + "review", + "vs", + the current year, + "site:reddit.com" for
  real-world experience).

## Gather
- Prefer tools over pixels when connected: a search server (`search__…`) to
  find pages, a fetch server (`fetch__fetch`) or the browser tools
  (`browser__browser_navigate` + `browser__browser_snapshot`) to read them as text.
- On screen: `open_url "https://www.google.com/search?q=…"`. Open promising
  results in background tabs with `cmd+click`, then read them one by one.
- Choose sources wisely: official sites, documentation, reputable news,
  standards bodies, peer-reviewed or primary data first; then well-known
  reviewers; forums for experience. Skip ads, "sponsored" results, content
  farms and AI-spun pages.
- Use `cmd+f` to jump to the relevant part of a long page.
- Note for each useful source: title, site, date, and the specific claim.

## Check
- Confirm important facts in at least two independent sources. If sources
  disagree, say so and say which is more authoritative or more recent.
- Watch dates: prices, versions, laws, schedules and rankings change. Prefer
  the newest reliable source and mention its date.
- Don't fill gaps with guesses. "I couldn't find X" is a fine answer.

## Answer
- Lead with the answer in one or two sentences, then the key supporting
  points (3–6 bullets), then sources.
- Cite inline by site name ("according to the WHO…") and list the URLs at
  the end — use `say` for a short spoken version; the chat shows text.
- For comparisons, a small table (option · price · pros · cons) works well.
- For recommendations, give one pick plus a runner-up, and why, tied to what
  the user said they care about.

## Keep it proportionate
- A quick fact needs one good source and 30 seconds. A purchase decision or
  a health/legal/money question deserves 3+ sources and a note to verify with
  a professional where appropriate.
- Leave the best source open in the browser for the user.
