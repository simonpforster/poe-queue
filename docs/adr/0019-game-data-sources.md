# ADR 0019: Game Data Sources, and Where Gem Kinds Come From

## Status

**Accepted** (2026-12-24, by the owner). Supersedes the kind part of ADR 0011 ("a gem's kind is learnt from its `Reservation` property") and the gem-kind step of ADR 0018.

## Context

A 21/20 gem is cut from an Uncut Skill Gem or an Uncut Spirit Gem, and the craft cost (ADR 0011) prices whichever it is. Nothing poe-queue already talks to says which. ADR 0018 first read a `Reservation` property off the cheapest trade listing (`GET /searches/{id}` on the tracker). Two things were wrong with that:

- **The rule is wrong.** Some gems reserve Spirit but are cut from Uncut Skill Gems. The skeletal minions (Skeletal Brute, Cleric, Arsonist, Frost Mage, Reaver, Sniper, Storm Mage) are the known cases. They would be costed as spirit gems.
- **It adds demand nobody created.** On the tracker, `GET /searches/{id}` and `/listings` count as a view. A background read of every gem would make anonymous demand for gems nobody opened, against the view model of ADR 0018.

This ADR also records every source looked at, so a similar question later (which gems are X, what does Y cost, what is Z called) can start here and not from scratch.

## Decision

A gem's kind comes from **poe2db's Spirit Gems page**, `https://poe2db.tw/us/Spirit_Gems`, the list of gems cut from Uncut Spirit Gems. poe-queue fetches it about once a day and makes no other request to poe2db.

- A gem **named on the list** is `spirit`.
- A gem **RePoE's gem names know** and that is **not on a successfully loaded list** is `skill`. A complete list makes this a deduction, not a guess.
- With **no list loaded** (first run with poe2db down), the stored `gem_kinds` stay, and a gem with none shows "Craft cost unknown".
- Results are stored in `gem_kinds`, so restarts and poe2db outages keep them. A later list overwrites a stored kind that disagrees (the earlier `Reservation` rule's mistakes mend themselves).
- The fetch is one request with a generic `poe-queue/<version>` User-Agent and no personal details, made in a task of its own so a sync pass never waits on poe2db (the first pass after a start may run before the list is there; the next one has it). A failure keeps the previous list, is waited out for 30 minutes, doubling up to 12 hours, and only the first failure is logged until a fetch works.
- **Absence from the list means skill**, so a broken page must not be believed. A page that yields fewer than 20 names is a failure, and so is a list more than 25% smaller than the last good one: the old list stays and the failure is logged once. A genuine shrink that large is rejected for good; an operator clears `spirit_gem_list` to accept it. Only anchors with exactly the class `gemitem`, `gem_red`, `gem_green` or `gem_blue` count, and an anchor's text is read with any inline markup stripped.
- The list and when poe2db was last asked are kept in `spirit_gem_list` (migration 016), so a restart brings the list back and doesn't ask before it is due; a restart loop can't hammer poe2db.
- Names are matched with typographic apostrophes straightened. When a loaded list turns a stored spirit gem into a skill gem, that is logged.
- Kinds are learnt by the tracker sync, which is off without `TRACKER_URL`: then no gem is priced and none shows a craft cost beyond the kinds already stored ("Craft cost unknown").
- The names are read out of the page's HTML (below). `POE2DB_URL` (default `https://poe2db.tw`) sets the address, so the e2e suite and the tests use a stand-in and never reach poe2db.
- poe-queue makes no view-counting read of the tracker at all: `GET /searches/{id}` is not called.

### Gem names from RePoE

The tracker retired `/item-types`, which only mirrored GGG's item list, so **RePoE is the only source of gem names** and poe-queue no longer calls that endpoint. The names only spell a gem the way the trade site wants it in a gem query (`outbound/gem_names.rs`); kinds stay on poe2db.

- `skill_gems.min.json` (about 1.25 MB, 132 KB gzipped, which is asked for), the `base_item.display_name` of every gem whose `base_item.release_state` is `released`. RePoE lists about 1,410 names and the trade site about 1,000; the extras (ascendancy, default-attack and triggered gems) are harmless in a spelling map. All 1,003 names in Exiled-Exchange-2's list, taken from the trade site, match RePoE's spelling exactly.
- `version.txt` is polled about hourly and the gem file is downloaded again only when the version changes; RePoE follows game patches within hours. `REPOE_URL` (default `https://repoe-fork.github.io/poe2`, `off` for none) sets the address; `off` leaves gem names unavailable. The e2e suite and the integration tests point it at a small stand-in.
- The fetch runs in a task of its own, one polite request pair an hour with the generic `poe-queue/<version>` User-Agent and no personal details. A failure is waited out for 5 minutes, doubling up to an hour, and only the first is logged. A list of fewer than 500 names, or one more than 25% smaller than the last good one, is a failure and the old list stays.
- The list and its version are kept in `repoe_gem_names` (migration 018), so a restart neither loses them nor downloads again.
- A lookup never waits on RePoE. With no list yet (a fresh database and RePoE unreachable) or with `REPOE_URL=off`, it answers "gem names unavailable", never "unknown gem".
- RePoE also names gems the trade site doesn't list (ascendancy, default-attack and triggered gems). They resolve as found and are registered with the tracker, where they sit pending.
- **Step 2 result (2026-12-24):** RePoE 1.0.1.2.2 (1,410 names) against the tracker's `/item-types` (1,050 entries, a copy of the trade site's list): all 1,005 named trade gems match a RePoE name exactly, case included. The 45 entries RePoE lacks are the generic "Uncut Skill/Spirit/Support Gem" bases, which aren't named gems. RePoE has 405 names the trade site doesn't, and no simple field separates the tradable ones (filtering on `crafting_types` or `is_lineage` drops 136 to 226 real gems), so the list stays unfiltered. The owner then approved the switch.
- Terms: the data is MIT-licensed code with game data owned by Grinding Gear Games; the test fixture is a small excerpt.

## Sources examined

1. **The `Reservation` property on the cheapest listing** (ADR 0011's rule). The tracker 1.7.0 serves it only on `GET /searches/{id}` and `/listings`, both counted as views. Rejected: wrong for skeletal minions (above), and view-counting.
2. **RePoE for PoE2** (`https://repoe-fork.github.io/poe2/`, `skill_gems.json`, about 1.8 MB, labelled with a game version, no date). MIT-licensed code, game data owned by Grinding Gear Games.
   - `gem_type` is `active`, `spirit` or `support`, but `spirit` marks mostly meta gems (Cast on X, Blasphemy); heralds, Archmage and Grim Feast are `active`.
   - The tag `persistent` approximates "reserves Spirit". The rule "gem_type spirit or tag persistent" flags 77 craftable gems against about 35 on poe2db's list: it measures reservation, not the uncut gem.
   - `crafting_types` lists weapon-class crafting groups (Mace, Primal), not the uncut gem. No field states it.
   - Good for: names (`base_item.display_name`, in the trade site's spelling), tags, release state, icons. Not for kinds.
3. **poe2db** (`https://poe2db.tw/us/`). Chosen.
   - `/us/Spirit_Gems` lists the gems cut from Uncut Spirit Gems ("An Uncut Spirit Gem ... can be used to engrave a persistent buff skill"), with counters "Spirit Gems /60" and "Spirit Gems Gemcutting /30". `/us/Skill_Gems` is the skill list. A gem's own page shows "Reservation: 30 Spirit" and a "From" line naming the uncut gem; its Class field says "Skill Gems" for both kinds, so Class is no use.
   - HTML only: no API, JSON or export. `robots.txt` disallows only `/*/marked` and `/*/markdown_history`. Content is CC BY-NC-SA 3.0 (`/us/General_disclaimer`); nothing there on automated access, so poe-queue stays at one small request a day. No patch label on the list pages, so freshness is whatever the site last updated.
   - **Pitfall:** a naive regex for gem links missed War Banner, Herald of Ice and Ghost Dance. Gem links carry a class (`gemitem` in the class tables, `gem_red`, `gem_green` and `gem_blue` elsewhere, and look-alikes such as `gem_tags` exist), and the address is written both as `/us/Name` and as a bare `Name`. The parser (`outbound/poe2db.rs`) therefore takes every `<a>` with an exact gem class, strips inline markup from its text, decodes HTML entities (`&#39;`), and is tested against a trimmed copy of the page (`crates/adapter/tests/data/poe2db-spirit-gems.html`, an excerpt with the 60 names of 2026-12-24). If poe2db changes its markup the list shrinks below the sanity floor and the fetch counts as failed, which keeps the stored kinds.
4. **poe-trade-tracker** (ADR 0018): prices, history and the cheapest listing's image, name and rarity (`/latest`). Not the uncut gem. Its properties (`GET /searches/{id}`) are view-counted.
5. **PoE2 Scout** (ADR 0003): catalogue prices, including Uncut Gems by level, which price the craft inputs, and their hourly price history, read when a chart opens and not stored (ADR 0020: `GET /poe2/Leagues/{league}/Items/{ItemId}/History?logCount=N`, by the catalogue's integer `ItemId`, newest first, in exalted). Not gem kinds.

## Consequences

- Skeletal minions and the like are costed from Uncut Skill Gems.
- A new spirit gem is a skill gem until poe2db lists it, at most a day after it does. A gem poe2db lists but the trade site doesn't is still marked spirit, which only matters once it can be priced.
- poe-queue depends on a fan-run site's page layout. The sanity floor and the stored kinds make a change of layout a stale list, not a wrong one.
- To add a data source: record it here with what it gives, its terms, its freshness and its pitfalls, keep it behind a port in `crates/application/src/port/outbound/`, make its address a setting, and give the tests and e2e suite a stand-in.
