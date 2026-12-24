# ADR 0015: A FIFO Queue for Trade Site Requests

## Status

Superseded by ADR 0018: poe-queue sends the trade site no request, so there is no queue for it; the tracker keeps to the site's limits. Builds on ADR 0011 (trade site as a price source) and ADR 0012 (trade link prices). Replaces the client's global minimum interval.

## Context

Every trade request today goes straight from its caller to `PoeTradeClient::send` (`crates/adapter/src/outbound/trade.rs`). Callers are the add/edit handlers (`spawn_link_lookup`, one `tokio::spawn` per save), the price check panel (`compare`, searching inside the HTTP request), and the refresh job (`refresh_stale`, one search at a time per use case).

What `send` does now (read from the code, not measured against the live site):

- **Ordering.** A tokio `Mutex` around `last_request` enforces a gap of at least `TRADE_MIN_INTERVAL` (1s when this was written; see the README for the current default) between request *starts*. Tokio's mutex is fair, so waiters are served in order, but the lock is released before the request is sent. Requests can overlap, and a slow response doesn't hold up the next one.
- **Limits are learnt after the fact.** Each response's `X-Rate-Limit-*` headers are read, and an endpoint is paused only when a window is already full or a restriction is active (`wait_for_limits`). Nothing spaces requests to fit a window ahead of time. With limits of `5:10`, `15:60` and `30:300`, a burst fills the 10s window in five requests, then the client sends up to 30 requests in 30s and is paused for the rest of the 300s window. Overlapping requests can also start before the headers of an earlier one are read.
- **No waiting for a paused endpoint.** A paused endpoint returns `TradeError::RateLimited` at once. Callers drop the work: `refresh_stale` stops its run, `spawn_link_lookup` logs and gives up, and the panel shows "rate limited". The entry shows "price pending" until the next refresh tick (`PRICE_REFRESH_INTERVAL`).
- **No dedup.** Two entries added with the same link, or an add racing the refresh job, each pass the `is_fresh` check and each search. The per-key `KeyedLocks` guard group state, not searches.
- **A restart loses nothing durable.** "Pending" is implicit (no `trade_link_prices` row, or a stale one), and the startup refresh finds those again. It does so late, after the price catalogue refresh, and only for stale links of open queues.
- **Limits are tracked per endpoint, not per policy.** Search and fetch are separate pauses, and a search can succeed and its fetch then be refused, wasting the search.

### What GGG asks

Checked 2026-12-22. The first source is GGG's page; the rest are community and weaker.

- [Developer docs](https://www.pathofexile.com/developer/docs): limits "are dynamic and can change at any time", so clients must parse and follow the `X-Rate-Limit-Policy`, `-Rules`, `-{Rule}` (`max:period:penalty`) and `-{Rule}-State` (`hits:period:restriction`) headers on every response. `429` carries `Retry-After`. Too many invalid requests (any 4xx, including 429) get an application restricted, "reasonable attempts must be made" to avoid that, and frequent violations get access revoked.
- User-Agent must be `OAuth {clientId}/{version} (contact: {contact}) ...`. We send `poe-queue/<version> (contact: <TRADE_CONTACT>)`, with the contact optional. It lacks the `OAuth` prefix and a client id. The page also says new applications can't currently be registered, so we can't get an id.
- **The trade endpoints aren't in the docs.** The docs say other website endpoints "will be denied" and call reverse-engineering endpoints outside the docs a Terms of Use breach (section 7i). We use `/api/trade2/*` anyway (ADR 0011), so we depend on tolerance, not permission. This is the main reason to be conservative: a ban takes out the whole server's IP, and everyone's prices with it. The project owner has accepted this risk; the queue and a conservative margin reduce it, they can't remove it.
- Community sources: [a fetch takes at most 10 ids](https://poedb.tw/tr/API%3ATrade) (we send 10); limits are per IP when not logged in; the trade policy is shared by search and exchange. I **could not confirm** that fetch has limits separate from search (ADR 0011 recorded this from a live test, which still stands as the only evidence), the numbers for trade2 today, or that the current User-Agent is accepted without an `OAuth` prefix. The design therefore trusts only the headers.

## Decision

Put one FIFO queue in front of the trade site, in-process, with a single worker that owns all rate-limit state. Callers submit a request and await the result. Nothing is persisted: what is pending is already derivable from the price cache.

### Why in-process rather than persisted

Options considered:

| | (a) In-process mpsc + worker | (b) SQLite-persisted queue | (c) Hybrid |
|---|---|---|---|
| Survives restart | No, but pending work is re-derived at startup from stale or missing cache rows | Yes | Yes |
| Visible state | Logs and an in-memory snapshot | Table, queryable | Both |
| Cost | One module, no migration | Migration, repo, claim/ack, crash recovery, cleanup of orphans | Most of both |
| Failure modes | Lost on crash, which is fine | Stale rows after deploys, poison requests, double-processing if two instances run | Same as (b) |
| Fit | The price cache is already the durable record (`trade_link_prices`, `gem_prices`); a queue row would duplicate it | Worth it only if requests had value of their own (e.g. user-submitted work that must not be lost) | |

Recommendation: **(a)**. A request is cheap to recreate, and the cache is the source of truth for "what needs pricing". The restart gap is closed by running the existing stale-refresh once at startup *through the queue*, so pending entries are re-enqueued in order. The app is a single instance (SQLite), so cross-process coordination isn't needed. If we ever run several instances against one IP, (b) wouldn't fix it either; that needs a shared limiter.

### Where it lives in the hexagon

- **Domain:** a `TradeRequest` value (`Gem { league, target }` / `Link(TradeSearchLink)`) used as the dedup key. It needs nothing beyond what the domain already has.
- **Application:** the `TradeSearch` port stays as the use cases' view. The queue sits *behind* it, so `crafting.rs`, `trade_link.rs`, `trade_pricing.rs` and `jobs.rs` don't change shape. One small addition: a `Priority` argument (see below) and a `TradeError::Queued`/`QueueFull` variant for "not now".
- **Adapter:** `QueuedTradeSearch` implements `TradeSearch` by sending `(TradeRequest, Priority, oneshot::Sender)` to the worker. The worker owns `PoeTradeClient`'s HTTP calls and a `RateLimiter` (the successor of `limits.rs`). The composition root wires `QueuedTradeSearch` where `PoeTradeClient` is wired now.

I rejected a separate application-level `PricingQueue` port: callers don't care how requests are scheduled, and a second port would make every use case thread through queue concepts. Scheduling is an infrastructure detail of talking to a rate-limited site.

### Worker behaviour

- **One request in flight**, always. Search and its fetch are one job holding the slot, so a fetch is never starved or refused after a search was spent.
- **Limiter** (`RateLimiter`; the safety margin is configurable, `TRADE_RATE_MARGIN`, default one request or 10% of each window): keeps, per policy, each rule's windows. After each response it stores `(max, period, penalty)` and the state, plus the send times of our own recent requests. Before sending it computes the earliest time at which sending would leave every window under its max, **with a safety margin** (e.g. one request or 10% of each window, whichever is larger, never to be filled). It sleeps until then. It also reads headers from a request whose result we discard. Unknown policy (first request): send one, then learn. The request is mapped to its policy by the `X-Rate-Limit-Policy` header, not by our endpoint enum, so shared limits are shared.
- **Restriction** (`state` third value > 0, or a 429): hold the whole queue until the restriction ends, plus jitter. Never retry during it. 429 means we already missed; it is logged at `warn`.
- **FIFO with dedup**: pending requests are keyed by `TradeRequest`. A duplicate joins the existing waiters (all get the same result) and doesn't change its position. Completed requests aren't cached here; the use case's cache stays the only cache.
- **Priority** (decided): two lanes, `Interactive` ahead of `Background`, FIFO within each lane. Interactive is anything a user just did: the price check panel (a request waits on it) and add/edit lookups of an entry's trade link (detached, but the user is looking at "price pending" on their board). Background is only the refresh job and the gem name list. Without the second lane a user could wait behind the whole refresh. A background request someone then asks for moves up to the interactive lane.
- **Bounds**: the queue holds at most N requests (default 200, config). Background requests may fill only three quarters of it, so people always find room. When full, submits fail at once with `QueueFull` (the refresh job stops, as it does on a rate limit today); interactive ones replace nothing and fail the same way. A request that waited longer than `max_wait` (default 2 minutes, `TRADE_PAGE_WAIT`; for requests a page is waiting on, the price check panel only) completes with `TradeError::RateLimited { retry_after_secs }` set to the ETA, so existing UI paths ("rate limited, try in Ns") still apply. Detached interactive requests (add/edit lookups) and background ones have no `max_wait`: the first wait in the interactive lane and fail only on `QueueFull`.
- **Cancellation**: dropping the caller's future drops its oneshot receiver. The worker skips jobs whose waiters have all gone before sending. Entry deletion needs nothing more, because the lookup task is detached and a deleted entry's link may still be wanted by another entry; the refresh job only enqueues links of open entries, so an unwanted one stops being refreshed.
- **Errors**: a 5xx or no answer is sent again up to 2 times with exponential backoff and jitter (2s, 8s), per HTTP request inside the client, so a failed fetch doesn't repeat a search that worked. Retries still obey the limiter. 4xx other than 429 are never retried, since GGG counts them against us. A 400 on a link maps to `SearchExpired` as today. A 429 or restriction of up to 2 minutes holds the whole queue (the job is tried again after it, up to 3 times); a longer one is reported to the caller at once, who tries again later.
- **The existing 1s minimum gap goes away.** The limiter subsumes it. Keep a small floor (default 250ms, `TRADE_MIN_INTERVAL` still overrides, e2e sets 0) as a guard against a limiter bug.
- **Gem name list** (`/api/trade2/data/items`, daily) goes through the queue as a background request, instead of a side path.

### What users see

"Price pending" stays the state for any entry without a row. Optionally later, the board shows "price pending (queued, ~Ns)" from an in-memory snapshot of queue position times the limiter's pace. The price check panel shows "waiting for the trade site" and fails to its existing rate limited message after `max_wait`. A finished request still publishes `PricesRefreshed` (ADR 0008), unchanged.

### Observability

Required, not optional. Each is covered by a test that captures the logs and asserts they fire.

- **WARN, structured**, whenever a request is refused because the queue is full, or times out waiting. Fields: `lane`, `queue_depth`, `oldest_age_ms` (oldest pending request), `rule` and `rule_state` (the active limit rule and its state, e.g. `ip` `15:60:0`), and `reason`: `full`, `max_wait`, or `paused` (a 429 or restriction, with `paused_for_secs` remaining).
- **INFO** when the queue starts or stops being paused by a limit, with the rule, state and duration.
- **DEBUG**, periodic: queue depth per lane and wait-time stats (p50/max of `waited_ms` since the last report).
- Each request also logs `waited_ms`, `lane` and `policy`, and `warn` for every 429 or restriction.

A debug route is left to PR 5.

### Configuration

- `TRADE_CONTACT` stays the way to set the contact. Don't hard-code a person's address. The User-Agent stays as it is. Whether to get an OAuth client id and send the `OAuth {id}/{version} (contact: {contact})` form is undecided ("we will see"); it is listed under future work. Also configurable: `TRADE_RATE_MARGIN`, the queue size (default 200), the interactive wait (default 2 minutes) and the price cache window.

## Testing

- **Limiter unit tests** from recorded header sets (real captures from ADR 0011's live checks, stored as fixtures), including multiple rules, a restriction, unknown policy and a lowered limit. Pure functions of `(state, now)` so they need no I/O.
- **Deterministic time**: `tokio::time::pause()` and `advance()` for the worker. Assert order, spacing, and that no window is ever exceeded, by replaying a send log against the advertised rules.
- **Queue tests**: FIFO, dedup fan-out, lanes, full queue, `max_wait`, cancellation of a waiting caller, retry with jitter (jitter seeded).
- **Integration** in `crates/adapter/tests/`: the real server against a stub trade site that *enforces* the headers it emits, answering 429 with `Retry-After` when a window is exceeded. A test passes only if the stub never has to say 429.
- **e2e**: `e2e/stub-pricing.js` keeps its current headers (`5:10:60`), and e2e keeps the floor at 0. Raise the stub's limits so browser tests aren't slowed; add one e2e that adds several links and sees "price pending" resolve in order.

## Migration path

1. **ADR 0015** (this document), once accepted.
2. **PR 1, limiter:** replace `limits.rs` and `blocked_until` with `RateLimiter` (pure, tested with fixtures), still called from `send`. Space requests proactively with the margin. Behaviour change is small, risk low.
3. **PR 2, queue and worker:** `QueuedTradeSearch`, FIFO plus dedup, one in flight, bounds, retries, `TradeRequest` in the domain; wire it in `lib.rs`; delete the min-interval mutex and `last_request`. Includes the full-queue and pause logs from Observability, with tests asserting they fire. Depends on PR 1.
4. **PR 3, lanes and timeouts:** `Priority`, `max_wait`, `QueueFull` handled in `crafting.rs` and `trade_link.rs` callers, with the `max_wait` WARN and its test. Depends on PR 2.
5. **PR 4, startup and refresh:** run the stale refresh through the queue at startup, and let `refresh_stale` enqueue its searches (16 at a time, in the background lane) instead of waiting for each, oldest first with a capped sweep (`TRADE_REFRESH_LIMIT`) and a configurable cache window (`TRADE_CACHE_TTL`). Each finished search is announced at once, not at the end of the pass. The queue now waits out ordinary limits itself, so a limit that still reaches the refresh is a penalty of minutes or a full queue, and ends the pass: the searches left would be refused too. Depends on PR 2.
6. **PR 5, visibility:** queue snapshot on the board ("queued, ~Ns"), and a debug view. Optional.

Delete along the way: `DEFAULT_MIN_REQUEST_INTERVAL` as a gap (kept as a floor), `blocked_until`, the "stop at the first rate limit" branch in `refresh_stale`.

## Consequences

- No more than one trade request in flight, so we stay under the limits by construction rather than by reacting to them. Bursts become a steady stream: adding 20 links takes about as long as the windows need (the 30 per 300s rule gives roughly one search per 10s once a burst is spent; that figure is derived from the limits the site advertised when ADR 0011 was tested, not published GGG guidance, and the limiter always follows the live headers), and the board says "price pending" meanwhile.
- A crash loses the queue, not data. Entries get priced again from the next startup refresh.
- One more moving part with a long-lived task: it must shut down with the app, and must not panic. A panic would stall every price, so the worker restarts itself and fails the jobs it held.
- Using these endpoints stays a Terms of Use risk (see above). The queue lowers the chance of a ban; it doesn't change that.

## Decisions

Answered by the project owner:

1. **Lanes:** interactive first, background second, FIFO within each.
2. **Unofficial endpoints:** keep using them, with a conservative, configurable safety margin. The Terms of Use risk is accepted by the owner.
3. **OAuth client id and User-Agent:** undecided. `TRADE_CONTACT` stays as it is.
4. **Sweep:** refresh oldest first, cap the sweep, make the cache window configurable. At about one search per 10s, 300 open links take roughly 50 minutes per sweep at the 15 minute cache. The 10s figure is NOT published GGG guidance: it is derived from the limits the trade site advertised in its headers when ADR 0011 was tested (30 per 300s per IP). The limiter follows the live headers, so the pace adapts if GGG changes them.
5. **Queue limits:** 200 pending and a 2 minute interactive wait.
6. **Persistence:** none, as recommended above. Revisit only if we run more than one instance.

## Future work

- An OAuth client id and the `OAuth {id}/{version} (contact: {contact})` User-Agent form (optional `TRADE_USER_AGENT_ID`), if GGG reopens registrations and the owner wants one.
