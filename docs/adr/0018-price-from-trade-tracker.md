# ADR 0018: Price Trade Searches from poe-trade-tracker

## Status

**Accepted** (2026-12-23); gem kinds moved to poe2db by ADR 0019 (2026-12-24). The owner has decided every open question, below. The tracker's API is agreed with its owners but not all built; see "As built / pending on the tracker".

**Decided by the owner (2026-12-23):**

- Scope: links, history **and gems** move to the tracker, and poe-queue's own trade client is deleted once the tracker serves item names (tracker step e).
- Freshness model: view forwarding, not pinning.
- Charts: keep poe-queue's SVG charts, fed from `/history`.
- Auth: service token, with no caps on a valid token (decided on the tracker side too).
- Images: category icons until the tracker's icons arrive (tracker step d).
- Freshness level: the tracker's to tune. Its tiers and thresholds decide how often a search refreshes, and poe-queue shows the age and state it is given.
- **No fallbacks** (owner, 2026-12-23): "we should not be setting up any fallbacks, rely only on external sources for pricing." A trade link is priced by the tracker and by nothing else. When the tracker's price isn't usable (pending, dormant, ended, stale, not in exalted, tracker down) or `TRACKER_URL` is unset, the entry shows no price and says why. Nothing reads a stored or trade-site price for a link.
- Where prices live: in memory with a startup sync; a last-known-price table can come later behind the same port (B below).

- Board keep-alive: yes (option 2 below). "Seeing it on the board should keep the price alive." A board load sends a keep-alive once per signed-in user per entry per day; it resets the dormancy clock without adding to the score. Chart and card opens are full views. Agreed with the tracker: items of `POST /views` take `"kind": "view" | "keepalive"` (default `view`); a keep-alive resets dormancy and wakes a dormant search within the wake limits, with no score.

**Answered by the tracker:** a token registration counts as the user's view; a demand-raised tier brings the next refresh forward (about a minute); a woken search is priced in about 1 to 2 minutes unless the budget is oversubscribed.

Written from a read-only look at `../poe-trade-tracker` (its CLAUDE.md, ADRs 0001 to 0003 and `openapi.json`, API version 1.0.0) and the live service at `http://armitage:8079` on 2026-12-23. Facts marked **observed** come from calls to the live API; **unverified** means neither the docs nor a call settled it.

This supersedes the trade-site parts of ADR 0011, ADR 0012, ADR 0015 and ADR 0016. ADR 0003 (PoE2 Scout) and ADR 0013 (entry images) stay, with small changes.

## Context

The owner asked poe-queue to use the tracker's API "instead of storing and recording our own prices". The tracker (poe-trade-tracker ADR 0001, decision 1) was designed to become the only client of the trade site: poe-queue registers its links and reads prices and history over REST. Its ADR 0003 defers the poe-queue integration (service token, pinned searches, reserved budget share), and none of that exists yet. The owner has since chosen view forwarding over pinning for freshness (below).

Today poe-queue prices things three ways and stores each result:

| # | Source | Stored in | Code |
|---|--------|-----------|------|
| 1 | Catalogue prices from PoE2 Scout (currency, uniques, ...) | `item_prices` (migration 008) | `Poe2ScoutClient`, `ItemUseCase`, `spawn_price_refresh` |
| 2 | Entries with a trade link, searched on the trade site (ADR 0012), history recorded (ADR 0016) | `trade_link_prices` (009, 010), `price_series` and `price_points` (013) | `TradeLinkPriceUseCase`, `PriceHistoryUseCase`, `price_chart.rs` |
| 3 | 21/20 gem buy prices from the trade site (ADR 0011) | `gem_prices` (008) | `GemCraftUseCase`, `PoeTradeClient::gem_listings` |

Sources 2 and 3 share one trade site client, FIFO request queue and rate limiter (ADR 0015), about 3,000 lines with tests (`outbound/trade.rs`, `trade/{codec,limits,listings,queue}.rs` and their tests).

### What the tracker serves today

Endpoints under `/api/v1`, all JSON, RFC 9457 problems with a stable `type`:

- `POST /searches` registers by `{"link": ...}` (PoE1 or PoE2 trade link) or `{"realm","league","query"}`. Idempotent: 201 new, 200 already tracked.
- `GET /latest?ids=a,b,...&unit=base|divine&spark=N`: up to 100 ids, in order asked, `not_found` lists unknown ids, ETag and 304. Does not count as a view.
- `GET /searches/{id}`: state, tier, interval, `latest`. Counts as a view.
- `GET /searches/{id}/history?from&to&resolution=15m|1h|6h|1d&unit`: buckets with `median`, `low`, `high`, `total`, `outcome`.
- `GET /searches/{id}/listings`: latest snapshot's listings (`rank`, `listed_amount`, `listed_currency`, `amount` in the unit, `listed_at`, `listing_id`); never a seller.
- `GET /leagues`: both realms with `running | ended | archived`.

The statistic is the same as poe-queue's: the median of the 5 cheapest instant buyout listings. The outcomes are the same four words (`priced`, `no_listings`, `expired`, `no_rates`), so the mapping is direct. `base` is exalted on PoE2 and chaos on PoE1; `unit=divine` converts with the rate frozen on the snapshot. No auth today; per-IP limits apply to registration.

Observed on 2026-12-23, with two registrations (the only POSTs I made, both PoE2 Standard):

1. By link: the Divine Orb search from ADR 0012. 201, `state: active`, `tier: 1h`, `latest` already filled (the interactive lane priced it before answering), `outcome: no_listings`.
2. By query: `{"status":{"option":"securable"},"type":"Exalted Orb"}`. Same result.

Both returned `no_listings`: currency is bought through the trade site's exchange, not item search, so **the tracker cannot price currency**. That matches its decision 11 ("don't duplicate what others already publish"; PoE2 Scout is its rates source too). Other observations: an unknown id gives 404 `search-not-found` on `GET /searches/{id}` and is listed in `not_found` on `/latest`; a malformed id gives 400 `invalid-search-id`; the league list holds the trade site's names (PoE2: Conquerors of Wraeclast, HC Conquerors of Wraeclast, Standard, Hardcore) and not the older leagues PoE2 Scout still lists.

## Source by source

| Source | Can the tracker serve it today? | Through | Unit | What is missing |
|--------|---|---|---|---|
| 1 Catalogue | **No**, by its own decision, and currency can't be searched at all (observed) | none | | Nothing to build on their side; keep PoE2 Scout |
| 2 Trade link price | **Yes**, for price, total, cheapest, outcome and asks | `POST /searches` by link, then `/latest` | `base` is exalted on PoE2; `divine` also available | Item image and unique name (ADR 0012, 0013); how often poe-queue's searches refresh, which depends on forwarded views (see Freshness); the link-to-id mapping must be kept by poe-queue |
| 2b Price history | **Yes** | `/searches/{id}/history` | `base` or `divine` | Points are buckets, not every refresh; no `asks` per point (use `/listings` for the latest only); data only from registration on |
| 3 21/20 gem buy price | **Partly**: any query can be registered, so poe-queue builds the same query it builds today and registers it | `POST /searches` by query, then `/latest` | exalted | Gem name resolution (today a trade-site call, `/api/trade2/data/items`, which poe-queue would still make from its own IP); a distinct error for "unknown base type"; the per-IP caps are far too low for it |
| Images (ADR 0013) | **No**: listings carry no `icon` or item name | none | | `icon` and `name` on the tracker's listings or `latest` |
| League list | Yes (`/leagues`), but poe-queue's list comes from PoE2 Scout and includes past leagues | | | Nothing needed: keep Scout (see questions) |

## What poe-queue removes

If sources 2 and 3 move (the recommendation), poe-queue stops talking to the trade site altogether.

**Deleted**

- Adapter: `outbound/trade.rs`, `trade/codec.rs`, `limits.rs`, `listings.rs`, `queue.rs` and their tests and fuzz tests (`fuzz_trade_site.rs`, the trade stub in `tests/support`, `trade_site.rs`), `persistence/{gem_price,trade_link_price,price_history}_repo.rs`.
- Ports: `TradeSearch` (and `TradePriority`, `GemListings`, `SearchListings`), `GemPriceRepository`, `TradeLinkPriceRepository`, `PriceHistoryRepository`. (All gone: `LinkSearchOutcome`, `TradeListing` and the history repository went in step 8.)
- Use cases: the search, cache and sweep logic of `TradeLinkPriceUseCase` and `GemCraftUseCase`'s fetching, the `CachedSearch` trait, `spawn_price_refresh`'s trade half (the catalogue half stays).
- Config: `TRADE_URL`, `TRADE_CONTACT`, `TRADE_MIN_INTERVAL`, `TRADE_RATE_MARGIN`, `TRADE_QUEUE_SIZE`, `TRADE_PAGE_WAIT`, `TRADE_CACHE_TTL`, `TRADE_REFRESH_LIMIT`, plus their legacy names, tests and the README and `.env.example` rows.
- Tables (a migration, SQLite `DROP TABLE`): `gem_prices`, `trade_link_prices`, `price_points`, `price_series`. Migration files 008 to 013 stay; a new migration drops what they made. `item_prices`, `leagues` and `queue_items.icon_url` stay.

**Kept**

- `PricingService`, `Poe2ScoutClient`, `item_prices`, the catalogue refresh and the divine rate that values every entry.
- `TradeSearchLink` parsing in the domain (the entry form still validates a pasted link), and `link_category`, which was to move from the adapter into the domain (it only decodes the id). It stayed in the adapter (`outbound/trade_query.rs`): decoding needs gzip and base64, which the domain keeps out.
- The price chart, fed from a new source (below), and `queue_items.icon_url`.

**Changed**

- A new mapping, `tracked_searches (kind, league, subject) -> tracker_id`, because the tracker's id is a hash of its own canonical query and poe-queue should not copy that code. It holds an id, not a price. `kind` is `link` or `gem`.
- `EntryValue::of` reads the tracker's latest instead of a cached row; the value order of ADR 0012 is unchanged.
- ADRs: 0011 and 0012 (source of the price, cache rules), 0015 (superseded; the queue lives in the tracker), 0016 (superseded; the history is the tracker's), 0013 (where a link's image comes from). `docs/PRD.md` and CLAUDE.md's key files.
- Tests: `trade_links.rs`, `crafting.rs`, `price_history.rs`, `entry_icons.rs`, `price_chart.rs`, `e2e/` (`stub-pricing.js` stubs the trade site today; it would stub the tracker's four endpoints instead, which is simpler), fuzz targets for the trade response.

**Lost:** at most about a day of recorded history (ADR 0016 and migration 013 date from 2026-12-22), and the exact asks of each past point. Not worth migrating: the tracker has no import endpoint.

## Freshness and budget

**What the tracker does with a search.** Refresh interval follows demand (its ADR 0003): tiers of 15 minutes, 1, 3, 6 and 24 hours from a score of distinct client-days in the last 7 days; dormant after 14 days without a view. A *view* is `GET /searches/{id}` or its listings, from one client, which today means one IP. `GET /latest` is explicitly not a view. poe-queue's server is **one client**, so reading through it alone scores at most 1 a day and 7 a week: the 24 hour tier at best, then dormancy after 14 days.

**Decided by the owner (2026-12-23): view forwarding, not pinning.** When someone in poe-queue looks at a search's price history, poe-queue tells the tracker, and the tracker treats that as demand for the search. A search stays active for as long as poe-queue's users still want to look at its stats, and no longer. There are no pinned searches and no reserved budget share: poe-queue's searches compete for the shared budget like any others, by the same demand rules, and a popular entry earns a short interval the way a popular public search does.

### Which reads report a view

| poe-queue read | Reports a view? | Why |
|---|---|---|
| Entry card chart (`GET /groups/{id}/entries/{entry}/chart`) | **Yes** | Someone is looking at the price history of that search |
| Entry history page (`GET /groups/{id}/entries/{entry}/history`) | **Yes** | Same |
| Board load (a signed-in user) | **Keep-alive only**, once per user per entry per day | A board shows every entry at once, so a view of each would be the inflation the tracker's rule against batch `/latest` views stops; a keep-alive resets dormancy without adding score |
| WebSocket pushes, the sync job's `/latest` reads | **No** | Not a person looking |
| Price check panel, gem craft page | **Yes, when it registers or shows a search's history**; **no** when it only reads a price | Same rule: only a history look counts |

Rules for the report:

- **One client per poe-queue user, not per server.** Each viewer is sent as an opaque client key: an HMAC of their user id under a secret kept in poe-queue, so the tracker can count distinct people without learning who they are. Two users looking at one search on one day are two client-days. A viewer without an account (public groups are readable, ADR 0006) reports no view in this ADR's proposal; the alternative is one key per group, which a public link could inflate.
- **At most once per user, per search, per day** on poe-queue's side (an in-memory set that resets on restart; the tracker counts a client once a day anyway, so a repeat costs only a request).
- **Never on the render path.** The report is sent after the response is built, as a spawned task, with a short timeout. A failure is logged and dropped: the chart renders from the last known history either way.
- **Only after the access check.** The report happens after `PriceHistoryUseCase::entry_history` has decided the viewer may see the entry, so a stranger can't keep a search alive by guessing ids.

### Where the hook lives

In the application layer, not the HTTP handlers: `PriceHistoryUseCase::entry_history` (`usecase/price_history.rs`) already resolves the group, the entry and the viewer, and both handlers (`price_chart::entry_chart` and `entry_history_page`) go through it. Once the access check has passed and it has the entry's tracker id (from `tracked_searches`), before it reads the history (a failed read is still a look), it hands the tracker id and the viewer to the `ViewReporter`, which the flush job sends in batches through the port's `report_views` (`POST /api/v1/views`). The HMAC, the once-a-day set and the one-minute batch flush live in a small `ViewReporter` in the application layer (the secret comes in through config, below), so the adapter stays a plain HTTP client.

### What this means for poe-queue's prices

- **An entry nobody opens the chart for earns no demand.** Its price still shows on the board, read from `/latest`, but the search is refreshed at the tracker's slowest tier and goes dormant 14 days after the last chart look. A long-waiting entry that people only glance at on the board will eventually show a frozen price, marked `dormant`. That is the owner's chosen trade-off; the board should show the price's age (`taken_at`) and the dormant state.
- **A first look wakes it.** A view of a dormant search wakes it, and a valid token has no wake limit. The only shared limit is the interactive first-snapshot lane (9 an hour); past it a search is `pending` until a background slot frees. More searches stretch every interval (`/status` `stretch_factor`), so the board should say when prices are slower than their tier.
- **Refresh rates now depend on how many people look**, so they are not comparable with today's flat 15 minutes. A busy group's entries could be as fresh as today; an unlooked-at entry refreshes daily or not at all.
- **A new link** shows "price pending" if the tracker's interactive lane (9 an hour, shared with the public) is used up.
- **Registration** by token has no per-IP or per-token limit. A rollout that registers every open entry goes through (the batch call keeps it cheap), but each new search's first snapshot competes for the 9 an hour interactive lane, and the rest are `pending`.
- The trade site's budget (about 90 searches an hour, for all callers) stays a hard limit on the whole idea, but poe-queue now spends only what its users' looks earn.

### The proposed tracker API

Agreed with the tracker's owners on 2026-12-23. Step (b) is API 1.2.0 (`feat/service-token`); `/status` (a) is API 1.1.0 (`feat/api-status`):

- **Views:** `POST /api/v1/views`, `Authorization: Bearer <secret>`, body `{"views":[{"id":"<32 hex>","client":"<32 hex HMAC of the user id>","kind":"view"|"keepalive"}]}`, `kind` defaulting to `view`, up to about 500 items a call, answered 202 with counts of accepted and unknown ids. No day field: the tracker uses its own clock. The client key is `HMAC(secret, user_id)` truncated to 16 bytes, in hex. Each `view` counts as one distinct visitor a day for that search; a `keepalive` resets dormancy and wakes a dormant search with no score. An unknown or malformed token gets 401 problem+json, never an anonymous fallback: poe-queue maps it to a clear config error and logs it. poe-queue batches and flushes about once a minute (the `ViewReporter`'s job). `/history` and `/latest` are never views, so nothing is counted twice.
- **Registration with the token:** exempt from every per-IP limit, and a valid token has **no caps** (no per-token, registration or wake limits). The body may carry `{"client": key}`, which counts as that user's view and wakes a dormant search. The first snapshot goes through the shared interactive lane (9 an hour); past that the search is `pending` until a background slot frees. `POST /searches/batch` (no immediate snapshot) is for rollout and restarts.
- **Dormant and ended searches:** 200 with `state` `dormant` or `ended`, `latest` the last snapshot, `next_refresh_at` null. In `/latest` they appear in `items`, never in `not_found`. Ended searches never wake.
- **`GET /api/v1/status`** (API 1.1.0, in review): `paused` and `paused_until` at the top, and `scheduler.stretch_factor` (above 1 when demand outruns the budget), so a board can show prices as degraded or slow.
- **Item name, type line, icon and rarity** of the cheapest listing, on `latest` and on listings (tracker step d). **Gem names** from `GET /api/v1/items/{realm}` (step e).
- **Tracker build order:** (a) status, (b) token, views and token registration, (c) batch registration, (d) icon and name, (e) item names.

**Typical freshness** (their tiers): one user looking daily gives the 24 hour tier; the 6 hour tier needs about 8 client-days a week and the 15 minute tier about 50.

**Tracker answers:** after step (b) a token registration counts as the user's view. When demand raises a search's tier, its next refresh is brought forward, so demand takes effect within about a minute. A woken search is priced within about 1 to 2 minutes when the budget isn't oversubscribed (the longest-overdue search goes first); `/status` `stretch_factor` above 1 means slower, and the board should say so. A valid token has no wake limit.

### Board keep-alive: decided, option 2

Without it, a board load is no view, and an entry whose chart nobody opens goes dormant 14 days after the last chart look.

1. **None.** Simplest, no extra tracker feature. Dormancy follows the owner's rule ("so long as users want to look at stats") exactly. Cost: an entry people only watch on the board freezes after 14 days, shown as `dormant`.
2. **Board keep-alive.** A board load resets the dormancy clock of the entries on it without adding to the demand score, so an entry on a board people still visit never goes dormant, yet doesn't earn a faster tier. Needs a tracker feature (a separate keep-alive call, or a flag on a view) and avoids the inflation that stops board loads counting as views. Cost: tracker work and a hook on the board path (once per user per day per entry, off the render path).

**Decided by the owner: option 2.** The hook sits where a signed-in user's board is built, off the render path, once per user per entry per day, through `ViewReporter` as a keep-alive (the port has both `report_view` and `report_keepalive`).

## Failure behaviour

- **Tracker down or slow.** The sync job keeps the latest `/latest` answer per search in memory, never on the render path, and reads time out after a few seconds. A price is shown only while the tracker has answered within 3 sync intervals; after that the entry shows "tracker unavailable: no price", not an old number. There is no fallback to another source (see Status). The entry value order of ADR 0012 falls through to the catalogue or gem sources only when a link has no price. Adding or editing an entry never waits for the tracker: it registers in the background and shows "price pending".
- **Unknown search id** (tracker lost its database, id never registered): `not_found` on `/latest`. poe-queue drops the mapping row and registers again on the next sync. Registration is idempotent, so a restored tracker converges.
- **League the tracker doesn't know.** The link carries its league, and `POST` refuses an unknown league with 400. poe-queue treats that like `expired` for display ("not tracked: league unknown to the price service") and retries registration at a slow rate, because the tracker polls its league list and learns new leagues. Gems use the group's league, which comes from PoE2 Scout, and Scout lists past leagues the tracker will refuse: a group on a past league gets no gem price, which is also true on the trade site now. Realm is always `poe2` for poe-queue.
- **First price pending.** `state: pending` with `latest: null` maps to today's "price pending". The sync job picks it up on the next pass and publishes `PricesRefreshed` (ADR 0008), so boards update without a reload.
- **`dormant` and `ended` states** show no price and say so ("price paused", "search ended on the tracker"). A dormant or ended search is registered again at most once a day, which wakes it. A snapshot older than two days is not shown either. The `expired` outcome shows "search expired or unreadable". When `/status` reports `paused`, the board will mark prices as degraded until `paused_until` (not built yet).
- **Rate limits.** 429 from the tracker (`Retry-After`) backs the sync off. poe-queue no longer sees the trade site's limits, which is the point.

## Configuration

Three settings, following `config.rs` conventions (there is no ADR on configuration; the rules live in `config.rs`, `.env.example` and the README table, which a test keeps in step with `SETTINGS`):

- `TRACKER_URL`: http or https address like the other URLs, validated by `env.url` (no credentials, query or fragment), trailing slash trimmed. Default `http://armitage:8079`, where the tracker runs for now (owner, 2026-12-23). `off` turns the tracker off: trade links are then unpriced, with a note and one startup warning. A blank value counts as unset and takes the default; an invalid one stops startup.
- `TRACKER_TOKEN` (optional): the service token, sent as a bearer token on view reports and registrations only, never on the public price reads, so a wrong or rotated token can't break them. Made of letters, digits and `- . _ ~ + / =` (the tracker's charset). It needs a tracker of API 1.2.0: the 1.0.0 registration body refuses a `client` field.
- `TRACKER_CLIENT_KEY_SECRET` (optional, at least 16 characters): the HMAC key for the per-user client keys.
- Both secrets are checked but never echoed, logged or shown in the settings summary or `Debug` output. Without them poe-queue still reads prices but reports no views. A token or secret without `TRACKER_URL`, or only one of the two, starts with a warning and does nothing.
- `AppConfig` gets `tracker: Tracker { url, token, client_key_secret }` beside `trade`. `Pricing` stays for Scout. A sync interval setting (`TRACKER_SYNC_INTERVAL`, default `5m`, how often open searches are re-read from `/latest`) comes with the sync job in PR 4, not before.

## Hexagonal fit

Dependencies still point inward.

- **New outbound port** `PriceTracker` in `application/port/outbound/tracker.rs`:
  - `register(&TrackerQuery, Option<&ClientKey>) -> TrackedSearch`: by link or by query; with a viewer and a token it also counts as that user's view.
  - `latest_many(&[TrackerId], PriceUnit) -> LatestPrices`.
  - `history(&TrackerId, from, to, Resolution, PriceUnit) -> History`.
  - `status() -> TrackerStatus` (`paused`, `paused_until`, `stretch_factor`).
  - `report_views(&[ViewReport]) -> u32` and `report_keepalives(&[ViewReport]) -> u32`: the count the tracker accepted; 0 and no request without a token.
  - Errors, seven: `Unavailable`, `InvalidResponse`, `RateLimited { retry_after_secs }`, `Rejected` (unreadable query, unknown league, a history range it can't serve), `NotFound` (only the tracker's `search-not-found`), `Unsupported` (`route-not-found`: an older tracker, so an endpoint missing is not an unknown search and no stored id is dropped), `Unauthorized` (the token was refused).
  - Types: `TrackerId` and `ClientKey` (32 lowercase hex; a key can be made from 16 bytes), `TrackedState`, `TrackedOutcome` (mapped onto the existing `LinkSearchOutcome`).
- **New adapter** `adapter/src/outbound/tracker.rs`, `HttpPriceTracker`: a reqwest client with a 10 second timeout per request, the chunks of a long call (100 ids, 500 views) sent one after another, and a switch on the problem `type`. A history range is widened to whole buckets and refused when empty or over 1,500 buckets. No `ETag` handling yet. One adapter implements the port; its tests run against a stand-in tracker written inline in `tests/tracker.rs`, and `e2e/` will stub the HTTP endpoints when something calls the client.
- **The views queue** (the once-a-day set, the HMAC and the minute flush) lives in the application layer as the `ViewReporter`, which calls `report_views` and `report_keepalives`, so the adapter stays a plain HTTP client. It arrives with PR 5.
- **Outbound ports that stay:** `PricingService`, `ItemRepository`, `QueueRepository`, `LeagueRepository`, `EventPublisher`. **Go:** `TradeSearch`, `GemPriceRepository`, `TradeLinkPriceRepository`, `PriceHistoryRepository`. **New:** `TrackedSearchRepository` for the id mapping.
- **Use cases:** `TradeLinkPriceUseCase` becomes a thin `TrackedPriceUseCase` (register on add and edit, `sync` re-reads and publishes); `GemCraftUseCase` keeps its craft maths and takes its market price from the port; `PriceHistoryUseCase` reads `history`. Inbound ports (`PriceTradeLinks`, `RefreshTradeLinkPrices`) keep their shape where they can, so handlers change little.

## Options where there is a real choice

**A. Scope of the move: decided, option 2**

1. **Links and history only; gems stay on the trade site client.** Smaller first step, but the trade client, queue and limiter all stay (nothing big is deleted), and two apps share one IP and one budget, which the tracker's ADR 0001 says must not happen.
2. **Links, history and gems; delete the trade client.** One gateway to the trade site. Needs gem name resolution (tracker step e) and registrations for hundreds of distinct gems, which stretch every interval as they grow in number. **Chosen by the owner**, in that order: links first, then gems. On 2026-12-23 the owner decided gems move without waiting for tracker step (e): the daily gem-name call (`GET /api/trade2/data/items`) stays on the trade client until (e) lands, because names are not a price fallback.
3. **Everything including the catalogue.** Not possible: the tracker doesn't price currency and has decided not to mirror catalogues.

**B. Where prices live in poe-queue: decided, option 1**

1. **In memory, refreshed by the sync job, no tables.** Matches "don't store our own prices". Every restart (frequent in development) leaves boards at "price pending" for the seconds the startup sync takes, or until the tracker answers if it is down then. The sync runs once at startup, before the first interval. *Recommended: simplest, and the tracker is the durable store.*
2. **A small last-known table** (one row per search). Boards survive a restart even with the tracker down. It is storing prices again, if only as a cache, plus a table, a repository and a migration to keep. Worth it only if the "price pending" gap after restarts proves a nuisance; it can be added later without changing the port.

**C. The price chart: decided, option 1**

1. **Keep poe-queue's SVG renderer, fed by `/history`.** Same UX; the points are buckets (the tracker's 15 minute to 1 day), so the renderer needs a pass. *Recommended.*
2. **Replace the chart with a link to the tracker's page** (`/s/{id}`). Deletes `price_chart.rs` (about 780 lines with tests) but needs a second, publicly reachable tracker URL setting and loses the inline chart.

**D. Item image of a link: decided, option 2 until (d) arrives, then option 1**

1. **Tracker adds `icon` and item `name` to its answers** (additive, minor API version). *Recommended.*
2. **poe-queue shows only the category icon** for link entries (ADR 0013's fallback exists), and entries keep any image they already have. The interim, chosen by the owner.

**E. Freshness model: decided.** The owner chose view forwarding (see "Freshness and budget") over pinned searches and a reserved budget share, plus a board keep-alive (see "Board keep-alive").

## Tracker-side changes needed (for the tracker's own session)

Nothing here is built, and I changed nothing in that repo. The API is the proposal above, in the tracker's order:

- **(a) `GET /api/v1/status`**: poe-queue shows degraded prices while paused.
- **(b) Service token, `POST /api/v1/views`, token registration** (no caps on a valid token, and the optional `client`; API 1.2.0, on the tracker's `feat/service-token`).
- **(c) `POST /searches/batch`**, for the rollout and restarts.
- **(d) Icon, name, type line and rarity** on `latest` and listings: ADR 0013's images for link entries.
- **(e) `GET /api/v1/item-types`**: gem names, so poe-queue never calls the trade site (API 1.7.0; it was planned as `/items/{realm}`).
- Board keep-alive: the `kind` field above, agreed.

Not needed: pinned searches and a reserved share, a rates endpoint (`unit=divine` covers display), webhooks (poe-queue polls `/latest` with ETags).

## PR plan

Each PR ships on its own and passes the hooks and CI.

1. **docs**: this ADR, accepted (done, with PR 3).
2. **refactor**: move `link_category` into the domain. Not needed yet: PR 4 reads a link's kind through a small `LinkCategories` port that the trade client implements; this goes with step 7.
3. **feat(adapter)**: the `PriceTracker` port, the HTTP adapter, `TRACKER_URL` and `TRACKER_SYNC_INTERVAL` in `AppConfig`, `.env.example` and README, tests against a stub of the tracker (also used by `e2e/`). Nothing calls it yet. **Can start now** from the proposed spec.
4. **feat**: the `tracked_searches` table (migration 014) and the sync job, which registers open links and reads `/latest`. Trade links are priced by the tracker only: the `TradeLinkPriceUseCase` sweep and its request-time searches are removed, and with `TRACKER_URL` unset links are unpriced. Needs tracker (b) and (c); (a) adds the degraded marker.
5. **feat** (done): the price chart reads `/history`; the history store stops recording. The `ViewReporter` and the view hook in `PriceHistoryUseCase::entry_history` land here, with `TRACKER_TOKEN` and `TRACKER_CLIENT_KEY_SECRET`. Needs (b). Icons from (d) follow as a small PR.
6. **feat**: gems are priced by the tracker only (before (e), owner 2026-12-23): the 21/20 query is registered by query, with the service token, one at a time and without `client`. The trade site is asked for gem names only.
7. **feat**: the tracker's items (steps d and e, API 1.7.0): gem names from `/item-types`, the trade client deleted, entry images and unique names from `cheapest_item`, a gem's kind from poe2db's list of spirit gems (ADR 0019, not the tracker) (done, PR 7, below; `link_category` stayed in the adapter, as `outbound/trade_query.rs`). Migration 015 replaces `gem_prices` with `gem_kinds` and drops `trade_link_prices`.
8. **chore**, with the docs (done: a follow-up, split from step 7 by agreement with the owner; migration 017): delete what the history leaves behind (`price_points`, `price_series`, `TradeListing`, `LinkSearchOutcome`), now that PR 5 has re-sourced the chart; mark ADRs 0011, 0012, 0015 and 0016 as superseded; update CLAUDE.md and `docs/PRD.md`.

Step 4 removes the trade site as a source for links, so it has no fallback to roll back to short of a revert. Gems kept the trade client for their names until step 7, which deleted it.

## As built / pending on the tracker

- **Built (PR 3):** the `PriceTracker` port and its HTTP client (`/latest`, `/searches/{id}/history`, `POST /searches`, `/status`, `POST /views`; the token goes only on the last two and on registrations), `TRACKER_URL`, `TRACKER_TOKEN` and `TRACKER_CLIENT_KEY_SECRET`.
- **Built (PR 4):** `tracked_searches` (migration 014; ids only, never prices), `TrackedLinkPrices` and the `TRACKER_SYNC_INTERVAL` job. Trade links are priced by the tracker and by nothing else (Status, no fallbacks). The trade site no longer prices, searches or reads stored prices for links: `TradeLinkPriceUseCase`, the `trade_link_prices` repository and the image and unique name it kept are gone. The `trade_link_prices` table and the `price_points` rows stay until step 7; nothing reads the first. Link entries show no price history, chart or change until PR 5 feeds them from `/history`; old points are not drawn. Gem history is unchanged.
  - **Sync job:** registers each open link once (single registrations, at most `TRADE_REFRESH_LIMIT` a pass; batch registration can replace them behind the same port), reads every open link's latest price in batches into memory, and forgets the ids of links no open entry has (bought, removed or edited away), by link key.
  - **Shown** means: the search is not `dormant` or `ended`, its latest price is in exalted and under two days old, and the tracker answered within 3 sync intervals. Otherwise the entry shows no price and one of: price pending, price paused, search ended, tracker unavailable, price too old, other currency, or not tracked (the tracker refused the link). A dormant or ended search is registered again at most once a day, which wakes it, until view forwarding (PR 5) keeps it awake. With `TRACKER_URL=off`, links are unpriced and a warning is logged once at startup.
  - **Pass order:** known ids are read first, then new links are registered within a third of the freshness window, so slow registrations never blank the boards. Live boards are told when a price goes stale or comes back, and when an outage starts or ends.
  - **Refused links:** a link the tracker rejects or doesn't know is left alone for an hour, and doesn't count against the registration limit again.
  - **Images:** a link entry shows its category icon, from the link itself through the `LinkCategories` port (the trade client's local decoder; nothing is sent to the site) until the tracker serves icons (step d). The listed unique's name is gone for now. Gem entries keep the image their gem searches stored.
  - **Price history (ADR 0016):** nothing records a point for links, and none is shown (no history link, chart or change on a link entry); PR 5 reads the history from the tracker.
  - **Client:** an item in a `/latest` answer that can't be read is skipped and logged, not the whole read.
- **Built (PR 5):** price history of link entries from the tracker, and view reporting.
  - **Charts:** the card chart (`GET /groups/{id}/entries/{entry}/chart`, fetched when a card opens, so the board never waits on the tracker), the history page and the 24h/7d change read `/searches/{id}/history` through `PriceTracker::history`. The card asks for 8 days in 1 hour buckets (192) and draws the last 7; the page asks for 120 days in 6 hour buckets (480). The unit is divine when the newest price is worth one, else exalted (a divine read first, then an exalted one when the price is under one). A read, failures included, is reused for a minute, and given up on after 8 seconds. poe-queue's SVG charts are kept (`inbound/http/price_chart.rs`).
  - **No history:** when the tracker is off, doesn't know the search, has no history, or doesn't answer, the card and the page say so in a note. Nothing else is drawn: the `price_points` rows are read by nothing, and nothing writes them (the store went with step 8).
  - **Views:** a signed-in user who opens a chart or a history page is a `view` of that search; a signed-in user's board load (the page, not WebSocket pushes or the sync reads) is a `keepalive` for each link on its queued and staged entries. `ViewReporter` (`usecase/view_reporter.rs`) keys users by an HMAC-SHA256 of the user id under `TRACKER_CLIENT_KEY_SECRET` (cut to 16 bytes), keeps one view and one keep-alive a day per user and search in memory, and `jobs::spawn_view_flush` sends the queue every minute through `report_views` and `report_keepalives` (500 to a call). Queuing never waits on the tracker; a failed send is logged and its day mark lifted so a later look sends again. A visitor without an account sends nothing. Without `TRACKER_TOKEN` and `TRACKER_CLIENT_KEY_SECRET` there is no reporter, and one line says so at startup.
  - **Tests:** the adapter tests and `e2e/stub-pricing.js` stand in for the tracker (`/history` and `/views` included); nothing reaches the real one.
- **Pending on the tracker** (its order): (b) the service token, `POST /views` and token registration (API 1.2.0, `feat/service-token`); (c) `POST /searches/batch`; (d) icon, name and rarity on `latest` and listings; (e) `GET /api/v1/items/{realm}`, gem names. `GET /api/v1/status` (a) is in review. PR 4 needs (b) and (c), PR 5 needs (b), PR 6 (gems) needs (e).
- **Built (PR 6, gems):** `TrackedGemPrices` and `GemCraftUseCase` price a 21/20 gem from the tracker only, sharing the `Tracked` engine with links (`tracked_searches.kind` = `gem`). The trade client shrank to the daily gem-name lookup; its queue, rate-limit state, listings, gem searches and the `TRADE_MIN_INTERVAL`, `TRADE_RATE_MARGIN`, `TRADE_QUEUE_SIZE`, `TRADE_PAGE_WAIT` and `TRADE_CACHE_TTL` settings are gone, and the old `TRADE_MIN_INTERVAL_MS`, `TRADE_PAGE_WAIT_SECS` and `TRADE_CACHE_MINUTES` names are ignored (ADR 0015 is superseded).
  - **Registering:** every registration, links and gems alike, goes through one gate: strictly one at a time, no `client`, 30 s timeout, and a tracker 429 is obeyed (its `retry_after_secs`, at most an hour) and is not an outage. A sync pass registers new searches with `POST /searches/batch` (API 1.4.0, up to 200 a call; it takes no snapshot and wakes nothing), falling back to single calls on a tracker that can't. A single call is kept for an entry just added (it gets a snapshot) and for the daily wake of a dormant search. A pass reads every kind's `/latest` first, then registers, so a backlog can't push a read toward the freshness window. `TRADE_REFRESH_LIMIT` caps registrations per kind per pass.
  - **Pages:** a price check page never waits on the tracker. It resolves the gem's name and keeps reading its price for an hour; the registration runs in the background, and at most 20 an hour are started by pages, for all visitors. Board gems are registered by passes, without that cap. A gem a page asked about but the tracker hasn't answered about shows "price service is still looking"; a failed load of the gem names shows "gem names unavailable".
  - **Bought entries:** a bought entry's link or gem stays wanted, so it keeps the tracker's current price under the same display rules (and says "price paused" once the tracker lets the search go dormant). Only an open entry has its search registered, and a dormant search is never woken for a bought entry. It is forgotten when the entry is deleted or its link or gem changes.
  - **Batch registrations** take no snapshot: a search registered in a batch has no price until the pass after the next read (up to one sync interval); a failed chunk (a refusal, say) marks every search in it refused. A page-started registration spends one of its 20 an hour only once it goes ahead, not while it waits or the tracker has asked for time.
  - **Unknown values:** a state or outcome the client doesn't know (a newer tracker) is read as unknown, not refused: no number and a neutral note, on a registration, a batch and `/latest` alike.
  - **Kind and image:** `gem_prices` is read only for the kind and image a gem already has, never for a price, and nothing writes it. A gem with no stored kind shows its buy price and no craft cost ("craft cost unknown") rather than a guessed skill gem, until poe2db's list settles it (PR 7, ADR 0019).
  - Expect most gems to sit `pending` for hours at first.
- **Built (PR 7, items):** the tracker serves the items, so the last calls to the trade site are gone.
  - **Gem names:** RePoE names them first (ADR 0019); the tracker's list is the fallback until the switch-over, for a gem RePoE has no name for or while it has no list. `GET /api/v1/item-types?realm=poe2&category=gem` (public), kept for an hour and asked again with its `ETag` (an unchanged list is a `304`). A refresh that fails, or a list with no gems, keeps the names already loaded; a first load that fails (`503 item-types-not-ready` until the tracker's first fetch) is shown as "gem names unavailable". A failure is waited out for 30 s, or for the `Retry-After` the tracker gives (up to an hour), and only the first one is logged until a load works. The trade client, `TradeError::RateLimited` and `TRADE_CONTACT` are gone; `TRADE_URL` only spells the links people browse. The gem query the tracker is given and the local decoding of a link's kind stay in `outbound/trade_query.rs`.
  - **Images and unique names:** `latest.cheapest_item` on `/latest` carries a listing's `icon`, `name`, `type_line` and `rarity`. The icon is checked again here (only an `https` URL on `web.poecdn.com`), `rarity` is an open set, and the name is shown as the unique's only when `rarity` is `unique`. Link and gem entries take the cheapest listing's image through the entry-image job, which also runs after every tracker sync; an entry keeps its last image (ADR 0013), and shows its category icon when it never had one. A snapshot from before the tracker kept items has `cheapest_item` null.
  - **Gem kind:** not read from the tracker. `properties` (a `Reservation`) are on `GET /searches/{id}` only, which counts as a view, and the rule is wrong for skeletal minions, so poe-queue makes no view-counting read at all. A gem's kind comes from poe2db's list of spirit gems (ADR 0019): on the list is spirit, a gem the tracker's names know that is off a loaded list is skill, otherwise unknown ("craft cost unknown"). Stored as the kind only (`gem_kinds`, migration 015, filled from the kinds `gem_prices` had; the list corrects any that were wrong).
  - **Tables:** migration 015 drops `gem_prices` and `trade_link_prices`; migration 017 drops `price_points` and `price_series` (step 8; the chart has read the tracker since step 5, and the old points were never shown).
  - Nothing is left unbuilt in poe-queue.

## Consequences

- poe-queue sends no request to the trade site: no rate limiter, queue or User-Agent contact to keep, and no budget conflict with the tracker.
- Pricing quality now depends on one more service, and on demand: an entry's price is as fresh as people's interest in its history earns, and an entry nobody looks at goes dormant after 14 days. A busy group sees fresh prices, but a flat 15 minutes for every entry is gone.
- A ban of the shared IP stops prices for both apps, as ADR 0001 of the tracker already notes.
- The catalogue stays on PoE2 Scout, so poe-queue still has a pricing adapter, a table and a refresh job. "No stored prices" is true for trade searches, not for the catalogue.
- Deleting about 3,000 lines of trade client and 1,000 of repositories and history storage, and their fuzz and e2e stubs, lowers the maintenance load.
