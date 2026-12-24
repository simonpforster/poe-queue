# ADR 0012: Pricing Queue Entries from Their Trade Link

## Status

Superseded by ADR 0018 for where the price comes from: the tracker prices a trade link, not poe-queue's own search of the site. What stands: the entry value order, the link parsing and the notes. Extends ADR 0011, which added the trade site as a price source, and changes the order of an entry's value sources.

## Context

A queue entry can carry a trade link, and for rares and other items without a catalogue price it's often the only thing that says what the item costs. People paste the URL of a search on the official trade site, for example `https://www.pathofexile.com/trade2/search/poe2/<League>/<searchId>`. We want to price such an entry the way 21/20 gems are priced (ADR 0011): the median of the 5 cheapest instant buyout listings of that search.

### What the trade site does with a search id (checked December 2026)

Three requests against the live site, with the client's User-Agent, reading the rate-limit headers:

1. `POST /api/trade2/search/poe2/Standard` with `{"query":{"status":{"option":"online"},"type":"Divine Orb"}}` returned the id `H4sIAAAAAAAAA6tWKi5JLCktVrKqVsovKMnMz1OyUsrPy8nMS1Wq1VEqqSxIBQq4ZJYBBRT8i5KUagEn-4_fMgAAAA`.
   - `H4sI` is base64 for a gzip header. The id is the `query` object itself (without `sort`), gzipped and base64url-encoded without padding. Decoding it locally gives back `{"status":{"option":"online"},"type":"Divine Orb"}`.
2. `GET /api/trade2/search/poe2/Standard/<that id>` returned **404** `{"error":{"code":1,"message":"Resource not found"}}`. There is no saved-search lookup on trade2's API.
3. The website page `/trade2/search/poe2/Standard/<id>` returned **403**, a Cloudflare challenge, so scraping the query out of the page isn't an option either.

PoE1's trade site used short, opaque ids (e.g. `Ab3LSL5Fq`) stored on the server. If trade2 still hands those out in some cases, we have no way to read them.

## Decision

### Turning a link into a search

- **Parsing** (domain, `TradeSearchLink` in `crates/domain/src/trade.rs`) accepts `http(s)://[*.]pathofexile.com/trade2/search/poe2/{league}/{id}`, with an optional `/live`, query string or fragment. The league is percent-decoded from the path; the id must be URL-safe base64 characters. Anything else is "not a trade search".
- **Decoding** (adapter, `PoeTradeClient::link_listings`): the id is decoded from base64url and gunzipped, capped at 64 KiB, and must be a JSON object. That object is the saved query.
- **Instant buyout only**: the query's `status` is replaced with `{"option": "securable"}`, whatever it was saved with, so in-person listings are left out. This is the same rule as PR #23 for gems.
- The query is sent again with `"sort": {"price": "asc"}` to `POST /api/trade2/search/poe2/{league}`, and the first 10 results are fetched, exactly as for gems. It goes through the same client, so it obeys the same rate-limit headers, minimum interval and User-Agent.
- Listings in other currencies are converted with PoE2 Scout prices **in the link's league**. If we have no catalogue prices for that league, the price is "unavailable" rather than a guess, even when some listings are in exalted.

### Outcomes and the "no price" states

Each search ends in one of four outcomes, stored in `trade_link_prices` (migration 009):

| Outcome | When | Entry shows |
|---------|------|-------------|
| `priced` | at least one listing converts | the median, with hover text naming the source |
| `no_listings` | the search finds no instant buyout listings | "no instant buyout listings" |
| `expired` | the id doesn't decode, or the site rejects the query with 400 (e.g. a stat that no longer exists) | "search expired or unreadable: no price" |
| `no_rates` | listings exist, but there are no currency prices in that league | "no {league} currency prices to convert listings: no price" |

Two more states come from outside the cache:

- A link that isn't a trade2 search shows "not a trade site search, so not priced" and is never searched.
- A link that hasn't been searched yet shows "price pending". Rate limits and outages aren't stored, so the next refresh tries again.

None of these is an error page: the board renders from whatever is cached.

### Cache and when to search

These follow ADR 0011 exactly:

- Results are cached per league and search id for 15 minutes in their own table, `trade_link_prices`. It isn't merged into `gem_prices`, whose key is a gem name and whose columns (kind, known) mean nothing here.
- A search runs in the background:
  - when an entry is added with a link;
  - when an entry is edited (a fresh cached link is not searched again, so in practice that means when the link changes);
  - in the scheduled price refresh, for stale links of queued and staged entries. Gems go first, then links, one at a time; the refresh stops at the rate limit.
- A finished search publishes `PricesRefreshed`, so open boards (ADR 0008) re-render. Rendering a board only reads the cache and never searches.
- `/live` and plain links to the same search share one cache row.

### Image and name (issue #26)

The fetched listings carry each item's `icon`, `name` and `rarity`. The cheapest listing with an icon on `web.poecdn.com` gives the entry's image, and when the cheapest listing is a unique its name is kept too. Both are stored with the cached search (migration 010), so they cost no extra request and pages never search to show them.

- The image is used only when the entry has no catalogue item: the catalogue's icon wins. A trade link's image comes before a 21/20 gem's, in the same order as the value.
- The unique's name is shown dimmed beside a custom name that doesn't already contain it, as the catalogue name is beside a custom name. Rare names are random, so they are never shown.
- Icons are validated as in ADR 0011. Rows cached before migration 010 have no image until their next refresh.
- Since [ADR 0013](0013-durable-entry-images.md), a search without an image keeps the one already cached, and the entry stores the last image found.

### Value order

`EntryValue::of` now picks the first of:

1. **Trade link**: the median of the 5 cheapest instant buyout listings of the linked search.
2. **Catalogue**: the item's PoE2 Scout price.
3. **21/20 gem market price**: as ADR 0011.
4. **21/20 craft cost**: as ADR 0011.

The trade link comes first because it is the most specific thing the user gave us. A catalogue price is for the base unique, but a link can pin the rolls, links, corruption or quality the group actually wants. Someone who bothered to paste a search wants it to count. If the link has no price (any of the states above), the entry falls back to the next source, so adding a bad link never loses a price the entry already had.

The value in divine uses the group league's divine rate, like every other value on the board.

## Consequences

- Rares and specific rolls, which the catalogue can't price, get a value and count towards the queue total.
- We depend on an undocumented id format. If GGG changes it, links will show "search expired or unreadable" rather than wrong prices, and searches stop being spent on them. Opaque ids from PoE1-style saved searches can't be priced.
- Every distinct link costs a search plus a fetch per 15 minutes while it is open. A group-sized app stays within the shared limit of about 30 searches per 5 minutes; a server with many busy groups would need a longer cache or a queue of searches.
- The saved search's own price filters and other filters are kept; only status and sort are changed. A link that filters too narrowly can still end up with "no instant buyout listings".

## Not yet done

- Showing which listings set the price, or a link to the instant buyout version of the search.
- Letting the user pick a different statistic than the median of 5 (e.g. the cheapest), per entry.
