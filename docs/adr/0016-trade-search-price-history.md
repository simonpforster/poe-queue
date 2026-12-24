# ADR 0016: Price History of Trade Searches

## Status

Superseded by ADR 0018: the history is the tracker's (`/history`), drawn by poe-queue; poe-queue records no points of its own and its `price_points` and `price_series` tables are dropped (migration 017). Builds on ADR 0012 (trade link prices) and ADR 0015 (the trade request queue). The decisions under "Decision" were made by the project owner.

## Context

`trade_link_prices` (migration 009) holds only the last result of each search: one row per league and search id, replaced on every search. Nobody can tell whether a price is rising, whether a search keeps coming back empty, or whether an item is worth waiting on. We want a small chart on the entry's detail card.

Facts about today's code that shape this ADR:

- The queue sweep (`refresh_queued`) only searches links of entries with status `queued` or `staged` (`open_trade_links`). Searches nobody is waiting on are therefore already skipped; this ADR keeps that rule and tests it.
- An `expired` search is retried by every sweep, once per cache window, although it can never succeed.
- `TradeLinkPriceRecord::listings` is filled from `SearchListings::total`, which the client copies from the site's `total`. So the stored count is already the search's total, not the number fetched (at most 10). It is `0` for `no_listings` and `expired`.
- The 5 cheapest listings the median is taken from are known only inside `asking_exalted` and `typical_buy_price`; neither keeps them.
- Search ids are long (a gzipped query in base64url, often 100 characters or more), so repeating league and id on every point would dominate its size.

### Does PoE2 Scout publish price history? (checked 2026-12-22)

Yes. Its OpenAPI spec (`https://api.poe2scout.com/openapi/v1.json`, see ADR 0003) has, per league:

- `GET /{realm}/Leagues/{league}/Items/{itemId}/History?logCount&endTime&referenceCurrency`, a list of price log entries `{Price, Time, Quantity}`.
- `GET /{realm}/Leagues/{league}/Items/{itemId}/DailyStatsHistory?dayCount&endDate`, daily statistics.
- `GET /{realm}/Leagues/{league}/Currencies/Pairs/{a}/{b}/History?limit&endEpoch`, price history of a currency pair.
- `GET /{realm}/Leagues/{league}/Items/PriceHistory`, `.../SnapshotHistory` and `.../ExchangeSnapshot`, which I did not examine.

So a catalogue price chart could be fed by reading Scout's own history on demand, or by recording our refreshes the way this ADR does for searches. Nothing is built here. The storage below is keyed by a source, so a catalogue source can be added without a new table.

## Decision

### Key

History belongs to the trade search: league plus search id, the key of `trade_link_prices`. Every entry and group using the same link shares it, and entries just point at it through their link. A league's history stays with that league.

### When a point is recorded

One point every time a search is priced, by the refresh sweep or by an interactive lookup (adding or editing an entry, the price check panel), including when the price is unchanged. Points are never compacted or deleted.

The recording sits in `TradeLinkPriceUseCase::search`, right after the outcome is decided and the cache row saved, so both paths record the same way and a point exists exactly when `trade_link_prices` was written.

### What a point holds

| Field | Meaning |
|-------|---------|
| series | the search (see Schema) |
| `recorded_at` | when the search ended |
| `outcome` | `priced`, `no_listings`, `expired` or `no_rates` |
| `median_exalted` | today's estimate: the median of the 5 cheapest instant buyout listings, in exalted |
| `cheapest_exalted` | the lowest of the converted asking prices |
| `total` | the search's total result count, as the site reports it |
| `divine_exalted` | the league's divine rate in exalted at that moment, so a chart can show either unit |
| `asks` | the 5 asking prices the median came from, as amount and currency as listed |

`asks` (a list of amount and currency, the same `TradeListing` the trade client returns) lets any point be converted again later, including `no_rates` points once rates exist. They are the 5 cheapest after conversion, the same set `typical_buy_price` uses. To get them, `asking_exalted` returns each converted price together with its listing, and the use case takes the 5 cheapest of those; the median is unchanged.

### By outcome

| Outcome | Recorded | Chart shows |
|---------|----------|-------------|
| `priced` | everything | the line |
| `no_listings` | outcome, `total` = 0, divine rate, no prices | a "none listed" stretch (market information) |
| `expired` | one point marking the end | an end marker; the line stops |
| `no_rates` | outcome, `total`, `asks`, no converted prices | a plain gap (our failure, not the market's) |
| transient errors (rate limited, queue full, timeout, 5xx) | nothing | nothing |

Transient errors already return before anything is saved in `search`, and keep doing so.

### Expired searches

When the site no longer knows a search id, the point marking the end is recorded once, with no prices and no divine rate. Whether a search was already expired is read from the series' newest point, not the cache row, so a link that expired before the history existed still gets its end point; if that lookup fails, the search is taken as not expired. The sweep skips searches whose cached row is `expired`. An interactive lookup of the link (an entry added or edited with it) still searches once, once its cache window has passed, which is what "re-resolving" means here. If it is still expired no new point is recorded; if not, the series continues from there.

### Untracked searches

When no entry with status `queued` or `staged` has the link (purchased and removed entries don't count), the sweep doesn't search it, but its history is kept. Adding the same link again continues the same series. This follows from `open_trade_links` today; PR 2 adds a test so it stays true.

### Schema (migration 013)

Two tables. Series are interned because search ids are long and points are many.

```sql
CREATE TABLE price_series (
    id      INTEGER PRIMARY KEY,
    source  TEXT NOT NULL,      -- 'trade_link'; later 'catalogue'
    league  TEXT NOT NULL,
    subject TEXT NOT NULL,      -- the search id; later a catalogue item's api id
    UNIQUE (source, league, subject)
);

CREATE TABLE price_points (
    series_id        INTEGER NOT NULL REFERENCES price_series(id),
    recorded_at      INTEGER NOT NULL,   -- unix seconds
    outcome          TEXT NOT NULL,
    median_exalted   REAL,
    cheapest_exalted REAL,
    total            INTEGER NOT NULL,
    divine_exalted   REAL,
    asks             TEXT,               -- 'amount currency;...', e.g. '60 chaos;3 divine'
    PRIMARY KEY (series_id, recorded_at)
) WITHOUT ROWID;
```

- No `CHECK` on `source` or `outcome`: SQLite can't change a `CHECK` without rebuilding the table, and a new source or outcome should not need that. The Rust side parses both and rejects unknown values, as `LinkSearchOutcome::parse` does.
- The primary key makes "the points of one series in time order" a single range scan. Two points in the same second (an interactive lookup racing the sweep) keep the first one, with `INSERT OR IGNORE`.
- `asks` is text because it is only ever read whole and converted again; amounts use the shortest exact form.
- `trade_link_prices` is unchanged. It stays the cache and the "latest" lookup; history is append-only beside it.

### Size

About 95 bytes a point with `asks`, about 50 without. At the default 15 minute cache, one search gives about 96 points a day, so 50 searches over a 4 month league (about 586,000 points) take roughly 30 MB without `asks` and 55 MB with them. This is above the 15 MB first estimated, which assumed fewer points; it is still under the 100 MB at which the keep-everything decision is revisited. The real cadence is lower than the cache window whenever the queue spaces searches further apart (ADR 0015).

### Repository port

A new outbound port in the application crate, `PriceHistoryRepository`, kept apart from `TradeLinkPriceRepository` because it is generic over the source:

- `record(&PricePoint)`: finds or creates the series and inserts the point.
- `latest(&SeriesKey) -> Option<PricePoint>`: the newest point, used to tell whether a search already ended.
- `series(&SeriesKey, since: Timestamp) -> Vec<PricePoint>`, in time order, for the chart.

`PricePoint`, `SeriesKey` and `PriceSource` live in the port's module (`price_history_repo.rs`), beside `LinkSearchOutcome` which they use, not in the domain crate. There is no separate ask type: the asks are the trade client's `TradeListing`. A batch `series_many`, one query for a board of entries, isn't built: the chart is loaded per entry, so nothing would call it. It is a small addition if tile sparklines ever need it. The SQLite adapter lives beside `trade_link_price_repo.rs`. The use case takes the port in its constructor, and records after `prices.save`; a failed write is logged and doesn't undo the price.

### Display

A small chart in the entry's detail card, as server-rendered inline SVG: no chart library, no script, nothing in the critical path. It lives in its own partial and the detail card includes it with one line. The 14 KB budget test (`group_page_fits_the_14kb_budget`, ADR 0004) covers the group page, which holds every card. An inline SVG per entry costs about 300 bytes gzipped, which across 60 entries would break it. So the chart is a fragment, loaded with fixi when a card is first opened and kept in the DOM until the next board swap. The card holds one placeholder element, with a text link to the detail view as the fallback without JavaScript.

- **Line:** `median_exalted` over time, or the same in divine using each point's own `divine_exalted`, following the group's display unit. Points are thinned at read time to about 100 per chart, by taking the median of each time bucket, so the stored data stays whole and the SVG stays small (a few hundred bytes of path).
- **Gaps and bands:** `no_rates` points break the line (a gap). `no_listings` stretches are a shaded band labelled "none listed". `expired` draws an end marker and the line stops.
- **Change:** 24h and 7d changes, each the latest priced median against the priced median nearest to that long ago, as a percentage. Shown only when a priced point exists within that window.
- **Access:** the chart and detail endpoints are routed by entry, not by search id, and apply the group page's access rules (a private group's entries are visible to its members only). The entry's link gives the series; a search id alone is never accepted, so searches can't be probed across groups.
- **Detail view:** a larger chart for the whole league on its own page, reached from the card, only if it is cheap: the same partial with larger dimensions and no thinning below one point a day.
- Colours come from the design tokens (ADR 0004 and the UI work); the chart's text alternative is a sentence ("median 12 ex, up 8% in 24h").

## Consequences

- Every priced search costs one more insert, in the same task and with no extra trade requests.
- The database grows for ever, by design. The owner revisits keeping everything past about 100 MB.
- Old searches have no history before the migration; the chart starts at the first point recorded after PR 2.
- Series rows are never deleted, even for searches nobody uses. They are small.
- Expired searches are no longer retried, so a link the site temporarily rejects with a 400 is never retried by the sweep. Re-adding or editing the link tries it again.

## Not done

- Feeding the chart for catalogue-priced entries from the PoE2 Scout history endpoints above, or from our own refreshes.
- Compaction or retention, including exporting old points.
- Alerts when a price moves.
