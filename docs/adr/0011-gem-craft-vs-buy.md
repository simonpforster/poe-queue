# ADR 0011: Craft versus Buy for 21/20 Gems, and the Trade Site as a Price Source

## Status

Partly superseded. ADR 0018 replaces the trade site as the source of gem prices and names (the tracker serves both, and poe-queue sends the trade site no request); ADR 0019 replaces the way a gem's kind is learnt (below) with poe2db's list of spirit gems. The craft model and the comparison stand. ADR 0012 puts an entry's trade-link price ahead of the sources below. ADR 0014 describes how the code is organised, and how to add another process; the file paths below predate it.

## Context

Issue #19 asks whether it is cheaper to craft a 21/20 skill gem yourself or to buy one on trade. The comparison needs two kinds of price:

- **Craft inputs**: uncut skill and spirit gems by level, Gemcutter's Prisms, Perfect Jeweller's Orbs and Vaal Orbs. PoE2 Scout's catalogue (ADR 0003) already has all of them, per league (`uncut-skill-gem-18`, `gcp`, `perfect-jewellers-orb`, `vaal`, …).
- **The finished gem**: neither PoE2 Scout nor poe.ninja prices cut gems by name, level, quality, sockets or corruption. Only the official trade site lists them.

ADR 0003 avoided the official trade API because of its strict limits. Tested in December 2026, its search works without logging in. It allowed 5 searches per 10s, 15 per minute and 30 per 5 minutes per IP, and locks out clients that exceed those limits. Fetching listing details has its own, looser limits. The limits come back in `X-Rate-Limit-*` headers on every response.

## Decision

### The model

The recipe was agreed with the project owner. GGG doesn't publish corruption odds, so the odds are an input rather than derived. `CorruptionRecipe::LEVEL_21` in `crates/domain/src/crafting/gem.rs` (ADR 0014) holds it:

1. Start each attempt from an uncut **level 18** gem (cheap), cut to the skill.
2. Apply **4 Gemcutter's Prisms** (20% quality) and a **Perfect Jeweller's Orb** (5 support sockets) before corrupting. A corrupted gem can't be changed.
3. Corrupt with a **Vaal Orb**: **1 in 8** gives +1 level. Failures count as worthless for now.
4. Use an uncut **level 20** gem only on the success. Corrupted gems can still be levelled and keep the +1, so the result is 21/20.

Attempts are independent and cost the same, so the number needed follows a geometric distribution:

- expected cost = attempt cost × 8 + level 20 gem
- the **unlucky case** is the number of attempts that 9 in 10 crafts need fewer than: 18 at 1 in 8

The **buy price** is the median of the 5 cheapest instant buyout listings of the gem (trade status `securable`; in-person listings are left out, since their sellers may not answer and their prices are often bait): corrupted, level 21 or more, quality 20% or more, 5 sockets. That matches what the craft makes, and the median keeps one bait listing from setting the price. Listings in other currencies are converted with the catalogue's prices in the league.

Spirit gems are cut from uncut spirit gems, which are priced separately. ~~The trade listings tell the two apart: spirit gems carry a `Reservation` property. So a target's kind is learnt from its first search, and is assumed to be skill until then.~~ Superseded by ADR 0019: the `Reservation` rule is wrong for skeletal minions, and a gem's kind is now unknown (no craft cost) until poe2db's list settles it.

### The trade site as a second price source

- `TradeSearch` is an outbound port in the application crate. `PoeTradeClient` (`crates/adapter/src/outbound/trade.rs`) implements it with one search plus one fetch of up to 10 listings.
- **Rate limits**: the client reads the limit headers of every response. When a window is full, or the site reports a restriction or a 429, it refuses further requests to that endpoint until the window passes, without sending them. It also waits at least 1s between requests.
- **Names**: gem names are case-sensitive on the site. The client loads the site's gem list (`/api/trade2/data/items`) once a day and matches names ignoring case, so unknown names are caught without spending a search. Lookups that need the list at the same time share one request, and a failure is remembered for 30 seconds.
- **Cache**: results are stored per league and gem in `gem_prices` (migration 008) and reused for 15 minutes. Unknown names are stored only for gems in queues, and deleted a day after their last search. The panel is open to anyone, so an unknown name typed there is never stored; the gem list catches it without a search.
- **Image** (issue #25): the fetched listings already carry the gem's `icon`, so the cheapest listing's icon is stored with the price (`icon_url`, migration 010). No extra request is made. Only `https` URLs on `web.poecdn.com` are kept (`ItemIcon`, checked when stored and again when read), so a listing can't put an arbitrary image on the page. Rows cached before migration 010 have no image until their next refresh.
- **When it searches**:
  - the price check panel searches when its cached price is stale;
  - adding or renaming a queue entry to a 21/20 gem searches in the background;
  - the scheduled price refresh searches stale targets in open queues, one at a time, and stops at the rate limit.

  Pages that re-render on every change (the live queue, ADR 0008) only read the cache. A finished search publishes `PricesRefreshed`, so open boards update.
- **User-Agent**: `poe-queue/<version>`, with `(contact: …)` appended from `TRADE_CONTACT`, as GGG asks of API clients.
- `TRADE_URL` points the client elsewhere. The browser tests point it at `e2e/stub-pricing.js`.

### Where it shows

- **Price check** (`/items`) gets a folded "Craft vs buy: 21/20 gem" panel. Type a gem name (with or without "21/20") and it shows:
  - the verdict, and how much cheaper it is on average;
  - the expected and unlucky craft cost;
  - the buy price, with a link to the listings on trade;
  - the average craft's shopping list.

  It uses the page's league select, and without JS it works as a plain form (`/items?gem=`). Once searched, the heading shows the gem's image.
- **Queue entries**: a queued or staged custom entry named `<gem> 21/20` (e.g. `Spark 21/20`) shows a one-line note, for example "21/20: craft ~7.85 · buy 5 → buy". The note links to the full comparison. The entry shows the gem's image from its cached search, where catalogue entries show the catalogue's icon.
- **Entry value**: such an entry is valued at its market (buy) price. When nobody is selling one, it falls back to the expected craft cost, shown with a `~`. That value is what the entry shows and what the queue total adds up. The market price comes first because it is what the group would actually pay now. The craft cost is an average over many attempts, so one craft can cost far more.

## Consequences

- People can see whether crafting pays before spending currency, in their group's league.
- The app now depends on an undocumented API that GGG can change or restrict. If it fails, the craft side still shows and the buy price says why it's missing. The comparison is an aid, not a guarantee.
- Asking prices aren't sale prices, and the cheapest listings may be gone. The median of five softens this, but doesn't remove it.
- One server shares one IP's trade limits. That's about 30 searches per 5 minutes, which the cache and on-demand searching keep well inside for a group-sized app. It wouldn't stretch to pricing every gem on a timer.
- The odds (1 in 8), the prism count and the levels are constants agreed in issue #19. They're easy to change, but not configurable at runtime.

## Not yet done

- **Crystallised Corruption** as a second method: corrupt a 20/20 (or 20/23) five-socket gem once, then use Crystallised Corruption to corrupt it again. Its odds of +1 level, and what it costs when it fails (it can destroy the gem), aren't known yet. It is priced in the catalogue (`crystallised-corruption`), so adding it is a second recipe once the odds are known.
- Counting failed attempts as worth something: a corrupted 18/20 five-socket gem can still sell.
- Other targets ("and potentially others" in the issue), e.g. 20/23 quality. The same geometric model applies with a different chance.
