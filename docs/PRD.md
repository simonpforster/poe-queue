# Product Requirements Document: poe-queue

## Overview

**poe-queue** is a collaborative item purchase queue manager for Path of Exile 2. Users create or join groups and collaboratively manage a prioritized queue of items to purchase, with live prices pulled from PoE2 Scout. The app is designed to be fast (14KB first-paint rule), real-time (WebSocket sync between group members), and usable on both desktop and mobile.

## Problem Statement

Path of Exile 2 players — especially those playing in groups or guilds — need a shared, organized way to track which items to buy next. Currently this coordination happens via spreadsheets, Discord messages, or mental notes, all of which are error-prone and lack real-time visibility. Players need:

- A prioritized queue everyone can see and reorder
- Current market prices so the group can make informed purchasing decisions
- A staging area for items under consideration but not yet committed to the queue
- Accountability via audit logs showing who changed what

## Target Users

- **Solo players** managing their own purchase priority list with live pricing
- **Group players** (2-6 people) coordinating purchases to avoid duplicates and prioritize efficiently
- **Guild leaders** sharing a public purchase queue visible to guild members or stream viewers

## Core Features

### F1: User Authentication

- Email + password registration and login
- Session-based auth (HTTP-only cookies, 7-day expiry)
- Argon2 password hashing

### F2: Groups

- Create a group (creator becomes owner)
- Join a group via 8-character invite code
- Leave a group (owner cannot leave while members remain)
- Owner can regenerate invite code
- Owner can kick members
- **Visibility**: Private (default) or Public
  - Private: only members can view
  - Public: anyone can view read-only; only members can modify
- Group deletion (owner only, cascades to all data)

### F3: Item Search + PoE2 Scout Integration

- Search for PoE 2 items by name (autocomplete/partial match)
- Display item icon (from `web.poecdn.com`), name, base type, category
- Display current price estimate from PoE2 Scout API
- Cache item data and prices in SQLite
- Respect PoE2 Scout rate limits (2 req/s)
- Support both unique items and currency items

### F9: Craft versus Buy for 21/20 Gems

- On price check, compare the expected cost of crafting a corrupted 21/20 five-socket gem with buying one on trade, in the chosen league
- Show the expected and unlucky (9 in 10) craft cost, the buy price with a link to the listings, and which is cheaper
- Show the same comparison on queue entries named like `Spark 21/20`
- Model and data sources in [ADR 0011](adr/0011-gem-craft-vs-buy.md)

### F4: Purchase Queue

- Ordered list of items the group intends to purchase
- Each queue entry has:
  - Item reference (icon, name, price)
  - An image, always: the item's own, else the last one found, else an icon for its category, else a placeholder ([ADR 0013](adr/0013-durable-entry-images.md))
  - Custom name (for rares — user enters their own name)
  - Optional trade link (URL to trade site listing); a trade2 search link prices the entry at the median of its 5 cheapest instant buyout listings, as the price tracker reads it ([ADR 0012](adr/0012-trade-link-prices.md), [ADR 0018](adr/0018-price-from-trade-tracker.md))
  - Optional notes
  - Position (integer, contiguous)
  - Status: Queued or Purchased
  - Added-by user reference
- **Drag-and-drop** via Dragula: reorder the queue, or drag an entry by its image (press and hold on touch screens) between the queue, staging and purchased (dropped at a chosen queue position; staging and purchased are unordered, see ADR 0007)
- Mark items as purchased (visual strikethrough, moved to bottom)
- Remove items from queue

### F5: Staging Area

- Holding area for items not yet committed to the purchase queue
- Same item data as queue entries but no position/ordering
- Promote items from staging to queue (appends to end or specific position)
- Demote items from queue back to staging
- Remove items from staging

### F6: Real-time Sync

- WebSocket connection per group per user
- Server pushes rendered HTML fragments when any member modifies the queue or staging area
- Clients swap HTML into the DOM — no client-side data parsing
- Auto-reconnect with exponential backoff
- Events: queue updates, staging updates, member join/leave, price updates

### F10: Stream Overlay

- A page at `/overlay/<token>` for OBS or Streamlabs, opened by the group's secret overlay token alone (owner-managed, works for private groups)
- Shows the next queued items in queue order, up to a depth of 1 to 10, as compact image tiles (no names) with optionally a price badge in divine; horizontal or vertical
- Updates over the real-time socket; a regenerated or disabled link stops showing data immediately
- The token never appears in logs

### F7: Audit Log

- Append-only log of all actions within a group
- Tracks: who (actor), what (action enum), when (timestamp), details (optional context)
- Actions logged: item added/removed/promoted/demoted/purchased/updated, queue reordered, member joined/left/kicked, group created, visibility changed, invite code regenerated
- Displayed on group page, most recent first
- Visible on public groups to unauthenticated users

### F8: Dark/Light Mode

- Defaults to system preference via `prefers-color-scheme`
- Manual toggle persists to localStorage
- No flash of wrong theme on load (inline script runs before paint)
- CSS custom properties for all theme-dependent colors

## Non-Functional Requirements

### Performance

- **14KB first-paint rule**: Initial HTML + inline CSS + inline JS must be under 14KB compressed (gzip/brotli). Currently ~5-7KB compressed.
- Interactive JS (fixi.js, dragula, WebSocket client) lazy-loaded after first paint via double-rAF pattern.
- Server response time under 50ms for page renders (Rust + SQLite).

### Deployment

- Single binary + static assets + SQLite file
- Docker container for local dev and production
- Multi-stage Dockerfile (Rust builder + distroless runtime)
- docker-compose for local stack
- Target: GCP Cloud Run (or similar)
- SQLite for initial deployment; hexagonal architecture enables PostgreSQL swap if needed

### Security

- Argon2 password hashing
- HTTP-only, SameSite=Lax session cookies
- CSRF protection: cross-origin requests are rejected (ADR 0009)
- Input validation at domain boundary
- SQL injection prevented by parameterized queries (sqlx)
- Rate limiting on login and register (ADR 0009)

## Architecture

See [ADR 0001](adr/0001-hexagonal-architecture.md) for details. Summary:

- **Domain-Driven Design** with Ports & Adapters (Hexagonal Architecture)
- Three Cargo workspace crates: `domain`, `application`, `adapter`
- Dependencies point inward: adapter → application → domain

## Data Sources

See [ADR 0003](adr/0003-poe-data-sources.md) for details. Summary:

- **PoE2 Scout** (`api.poe2scout.com`) — primary pricing API, no auth, 2 req/s
- **poe.ninja** — complement for broader item coverage and icon URLs
- **poe-trade-tracker** — prices, price history, names and images of trade searches (21/20 gems and entries' trade links); poe-queue sends the official trade site no request ([ADR 0018](adr/0018-price-from-trade-tracker.md))
- **poe2db** — its Spirit Gems page, once a day, says which gems are cut from an Uncut Spirit Gem; [ADR 0019](adr/0019-game-data-sources.md) records every game data source looked at
- Prices cached in SQLite with staleness tracking

## Implementation Status

### Phase 1: Foundation (COMPLETE)

- [x] Cargo workspace with hexagonal architecture (domain / application / adapter)
- [x] Domain model: User, Group (with Visibility), QueueItem, PoeItem, AuditEntry
- [x] Auth use case (register, login) with Argon2 hashing
- [x] SQLite persistence: user repository, migrations (users, groups, items, queue, audit_log)
- [x] HTTP handlers: login, register, logout, dashboard
- [x] Session middleware (tower-sessions + SQLite store)
- [x] Server-rendered templates (Askama) with inline critical CSS
- [x] Dark/light mode with system preference detection
- [x] Zero clippy warnings, compiles on stable Rust

### Phase 2: Groups (COMPLETE)

- [x] Group CRUD: create, join via invite code, leave (last member leaving deletes the group)
- [x] Group repository (SQLite adapter with member join queries)
- [x] Group page template (members, invite code, settings, activity log)
- [x] Membership authorization: `auth_optional` middleware + domain `Access` level (None / Viewer / Member / Owner); private groups return 404 to non-members
- [x] Invite code display (members only) and regeneration (owner only)
- [x] Visibility toggle (owner only)
- [x] Kick member and delete group (owner only)
- [x] Audit repository; group actions written to the audit log and shown on the group page
- [x] Unit tests for the Group aggregate and group use case

### Phase 3: Items + Pricing (COMPLETE)

- [x] PoE2 Scout API client adapter: fetches the whole league catalogue in one request, requests spaced 500ms apart (see ADR 0003)
- [x] Item repository (SQLite): case-insensitive substring search on name and base type, prefix matches first. At ~1,400 items a `LIKE` scan is instant and, unlike FTS prefix queries, finds matches mid-word
- [x] Item search use case and HTTP handler (`GET /items?q=`, full page or fixi fragment)
- [x] Item search UI with search-as-you-type (fixi.js, lazy-loaded after first paint; works without JS)
- [x] Price caching and staleness tracking: background refresh on startup and every `PRICE_REFRESH_INTERVAL`; prices older than two intervals are marked stale
- [x] Prices shown in Divine Orbs once an item is worth at least one, otherwise Exalted Orbs

### Phase 4: Queue + Staging (COMPLETE)

- [x] `GroupQueue` aggregate keeping positions contiguous (see ADR 0007)
- [x] Queue and staging use cases with membership checks, activity log entries and a per-group lock
- [x] Queue repository with batch position updates (whole-aggregate save in one transaction)
- [x] Queue and staging HTTP handlers: add, promote, demote, purchase, remove, move, edit
- [x] Board partial (queue, staging, purchased) with a priced queue total
- [x] Add items from search on the group page, or as custom entries (e.g. rares; migration 006)
- [x] Drag-and-drop reordering (Dragula, lazy-loaded) with up/down buttons as the no-JS fallback
- [x] Drag-and-drop between the queue, staging and purchased: one `move` endpoint taking a target list and index, audited like the matching button (#17)
- [x] fixi.js integration: actions swap the board in place; every form also works without JS

### Phase 5: Real-time Sync (COMPLETE)

- [x] WebSocket broadcaster: one `tokio::sync::broadcast` channel per watched group (see ADR 0008)
- [x] WebSocket upgrade handler behind optional auth, with an Origin check; viewers without access get a 404
- [x] ws.js client: reconnects with exponential backoff, holds updates while the user is typing or dragging, keeps open `<details>`
- [x] Server-side HTML fragment rendering per viewer (board, invite code, members, activity); reload when access or layout changes
- [x] Domain events published by every queue and group mutation and by the price refresh

### Phase 6: Polish + Docker (COMPLETE)

- [x] Dockerfile (multi-stage build onto a distroless non-root image; CI builds it on every PR)
- [x] docker-compose.yml with a named volume for the database
- [x] Brotli + Gzip compression (negotiated per request)
- [x] 14KB budget verification: every page under 14KB compressed; the group page up to ~65 entries (measurements in ADR 0004)
- [x] Error pages (404, 500 and other errors) for browser requests, unknown routes and panics; fixi requests show the message in place
- [x] CSRF protection: cross-origin form posts are refused by `Sec-Fetch-Site` / `Origin` (see ADR 0009)
- [x] Rate limiting on login (per address and per email) and register (per address)
- [x] Integration tests: a real server and SQLite database per test, over HTTP and WebSocket (`crates/adapter/tests/`)

## Backlog

Follow-ups after Phase 6, roughly in priority order.

- [x] **Invite links.** `/invite/{code}` shows the group and a join button; visitors without a session log in or register and come straight back to it (`next` accepts invite paths only). The group page shows the link with a copy button.

- [x] **A league per group.** New groups start in the current softcore league (or `POE_LEAGUE`); the owner can switch to the hardcore league, Standard or Hardcore. Prices are stored per league, and price check has a league select too (see ADR 0010).

- [x] **Hide internal errors on the auth pages.** Login and register render `AuthError::Internal` verbatim, which can show raw database messages (e.g. "no such table: users"). Show a generic message and log the details, as the other handlers do.
- [x] **Craft versus buy for 21/20 gems** (issue #19). Price check panel and queue-entry note comparing a Vaal-corrupted craft (level 18 base, 4 prisms, Perfect Jeweller's Orb, 1 in 8 for +1 level, level 20 gem on the success) with trade listings (see ADR 0011).
- [x] **Price entries from their trade link.** The median of the 5 cheapest instant buyout listings of the linked search, ahead of the catalogue price; clear notes for bad, expired or empty searches (see ADR 0012).
- [x] **Item images from trade listings** (issues #25, #26). 21/20 gem entries, the craft-versus-buy panel and trade-linked custom entries show the item's image from their cached trade search; trade-linked entries also name the unique they list (see ADR 0011, ADR 0012).
- [x] **Every entry has an image, and keeps it.** Entries store the last image a lookup found, custom names borrow a matching catalogue item's, and anything else shows a category icon or a placeholder (see ADR 0013).
- [x] ~~**A queue for trade site requests.**~~ Superseded: poe-queue sends the trade site no request now (ADR 0018).
- [x] **Price history of trade searches** (ADR 0016, superseded by ADR 0018). The entry card charts the tracker's history of the search .
- [x] **Stream overlay** (ADR 0021). The owner turns on a secret overlay link in group settings (shown once, only its hash stored), and sets depth, layout and prices, with a preview. `/overlay/<token>` is a transparent page for an OBS or Streamlabs browser source that shows the next queued items and updates live; replacing the link closes it at once.
- [x] **Prices from poe-trade-tracker.** Trade links and 21/20 gems are priced, charted and named by the tracker; gem kinds come from poe2db (see ADR 0018, ADR 0019).
- [x] **UI refresh.** Staging and purchased fold into rails, phone tabs and a sticky bar, items are added from a search in the top bar, and the group menu opens in a drawer (#82, #84).
- [x] **Configurable register rate limit.** `REGISTER_LIMIT` sets the registrations allowed per address in an hour (default 10; see ADR 0009, #83).
- [ ] **Crystallised Corruption as a second 21/20 method.** Corrupt a 20/20 (or 20/23) five-socket gem once, then corrupt it again with Crystallised Corruption. Needs its odds of +1 level and what failure costs before it can be modelled (ADR 0011).
- [x] **Browser QA pass.** Playwright tests in `e2e/` cover drag-and-drop (mouse and touch), in-place board swaps, live updates between two members, a phone layout and the no-JavaScript flows. Left: a manual check on real touch devices.
- [ ] **Deployment.** Target: Google Cloud Run. Done: Cloud Run detection (bind address, proxy hops), graceful shutdown on SIGTERM, `/healthz`, plain-text logs, deploy steps in the README. Left: persistent storage for the SQLite database, then deploy. Original notes: pick a host and deploy. The app must run as a single instance: the per-group queue lock and the live-update broadcaster are in-process, and SQLite is a local file. That means one instance with a persistent disk (e.g. Cloud Run with a mounted volume and max instances = 1, or a small VM). Needs HTTPS in front, so `COOKIE_SECURE` stays on; set `TRUSTED_PROXY_HOPS` to match the proxy.
- [ ] **poe.ninja as a second price source** (optional). ADR 0003 lists it as a complement; only worth adding if PoE2 Scout's coverage turns out to have gaps.
