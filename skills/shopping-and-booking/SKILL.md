---
name: shopping-and-booking
description: Find, compare and prepare purchases and bookings — products, flights, hotels, restaurants, tickets, rides — up to the final step, never buying or booking without the user's explicit confirmation.
---

# Shopping and booking

## Understand the request
- Pin down what matters before searching: budget, dates and times, number
  of people, sizes/variants, location, preferred stores or airlines, and
  deal-breakers. If an essential detail is missing (e.g. travel dates),
  ask once, listing everything you need.

## Search efficiently
- Go straight to search URLs:
  - Products: `amazon.com/s?k=…`, `google.com/search?tbm=shop&q=…`, or the
    store the user named.
  - Flights: `google.com/travel/flights` (type route and dates), or the
    airline's own site.
  - Hotels: `google.com/travel/hotels`, booking.com, or the hotel's site.
  - Restaurants: OpenTable, Resy, or Google Maps (`maps.google.com/?q=…`).
- Apply filters (price, rating, stops, dates, free cancellation) rather than
  scrolling through everything. Sort by what the user cares about.
- Ignore "Sponsored" placements unless they're genuinely the best match.

## Compare honestly
- Shortlist 2–4 options. For each: total price (including shipping, taxes,
  fees, baggage), key specs or times, rating and review count, seller,
  delivery date or cancellation policy.
- Present them compactly with `say` (or a small table in chat) and give a
  recommendation tied to the user's priorities.
- Watch for traps: third-party sellers with few reviews, prices that jump at
  checkout, pre-ticked add-ons (insurance, seat selection, subscriptions),
  non-refundable fares, "basic economy" restrictions, different dates or
  airports than asked.

## Preparing the order or booking
- Add to cart / select the fare, choose the exact variant (size, colour,
  quantity, seat, room type), and go through checkout steps that don't
  commit anything.
- Use saved addresses and details only as the user wants; ask if several
  exist. Fill traveller names exactly as the user gave them.
- Untick add-ons the user didn't ask for.

## The final step (always confirm)
- Stop at the page with the final "Place order", "Pay", "Book", "Reserve"
  or "Confirm" button. Tell the user the total and the key details and ask
  for a clear yes (`ask_user`), unless they already explicitly approved this
  exact purchase in this conversation.
- When you do click it, set `"sensitive": true` with the amount and item
  ("Place order: Sony WH-1000XM5, $328.00 incl. tax, arriving Thu").
- Never enter new card details the user didn't provide. 3-D Secure, bank
  approvals and CAPTCHAs are for the user to complete.

## After
- Wait for the confirmation page; report the order/booking number, total,
  and dates. Leave the confirmation on screen.
