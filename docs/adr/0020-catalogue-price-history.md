# ADR 0020: Catalogue Price History from PoE2 Scout

## Status

**Accepted** (2026-12-24, by the owner). Extends ADR 0018 (charts of trade link entries, from the tracker) to entries priced from the PoE2 Scout catalogue (ADR 0003). A draft ADR 0017 (price history for 21/20 gems and catalogue items) was never merged; this keeps only its catalogue part. Its gem part is obsolete: poe-queue stores no prices any more (migration 017), and gems are priced and charted by the tracker.

## Context

Catalogue entries (lineage support gems first, but also runes, omens, currency and uniques) show a price and no chart. PoE2 Scout already keeps their history.

### What PoE2 Scout offers (checked 2026-12-24)

- `GET /poe2/Leagues/{league}/Items/{itemId}/History?logCount=N` answers `{"PriceHistory": [{Price, Time, Quantity}, ...], "HasMore": bool}`, newest first, one point an hour, the price in exalted. The newest point equals the catalogue's `CurrentPrice`. `logCount=3000` is accepted.
- `itemId` is the integer `ItemId` of the catalogue row, not the `ApiId` string `poe_items` is keyed by. It is the same in every league. The catalogue response already carries it.

## Decision

### Which chart an entry gets

The chart shows the history of the price the entry shows: a trade link that is a trade search means the tracker's chart (ADR 0018), as before; otherwise an entry with a catalogue item gets PoE2 Scout's chart of it. The choice is made on the server, from the entry. The card's placeholder and `GET /groups/{id}/entries/{entry}/chart` stay as they are, and every catalogue entry has the placeholder. Visibility follows the group page, and charts are routed by entry, never by an item id.

### Read when the chart opens, store nothing

- **Port.** `CatalogueHistory` in the application crate: `history(league, catalogue_id, since)`. `Poe2ScoutClient` implements it beside `PricingService`, with the same one-request-per-500ms spacing and `poe-queue/<version>` User-Agent.
- **Item id.** A nullable column `poe_items.catalogue_id` (migration 019) keeps `ItemId`; the catalogue refresh fills it. An item without one, not refreshed since, shows the note "No price history for this item yet" and asks nothing.
- **Cache.** In memory, per league, item and range (card 8 days, page 120 days), for 30 minutes (the data is hourly and the catalogue refreshes every 30 minutes). One request in flight per key. A read is given up on after 60 seconds, which covers the client's 500 ms spacing between requests (a queue of them behind a burst of chart opens or a catalogue refresh) as well as its own 30 second request timeout. A failure is cached for 2 minutes, so an outage isn't asked about by every card that opens.
- **Failure.** An error, a timeout or an unreadable answer is a one-line note in the fragment; the card and the page stay whole.
- **Chart.** The existing chart is reused: its ranges, thinning, 24h and 7d changes and the switch to divine from 1 div. PoE2 Scout's `Quantity` is not shown, and the page's table has no result or listings columns for it.
- **Divine.** The history has no rate per point, so the league's current rate converts every point, and the chart's text alternative and caption say so.
- **No tracker views.** A catalogue chart is not a tracker search: it sends no view or keep-alive.

## Consequences

- Catalogue history costs nothing to store and goes back as far as PoE2 Scout keeps it. It depends on PoE2 Scout being up when a chart opens.
- `poe_items` gains a column, filled by the first catalogue refresh after the upgrade. Startup runs that refresh even when cached prices are fresh, if the catalogue has items and none has an id; items PoE2 Scout sends without one stay NULL and don't force a refresh.
- A refresh that fails keeps the points the cache had, as stale ones, and asks again after 2 minutes.
- `ItemId` is taken as stable and the same in every league (checked for two leagues on 2026-12-24); a refresh that lacks one keeps the stored id.
- The chart's unit comes from the newest history point, the card's from the item's current price; close to 1 div they can differ by a refresh.
- Charts of catalogue entries in divine are approximate for old points, by the change in the rate since.

## Not done

- Recording catalogue prices ourselves, or PoE2 Scout's daily statistics.
- Showing PoE2 Scout's quantity.
