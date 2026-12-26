# ADR 0010: A League per Group

## Status

Accepted

## Context

Prices in Path of Exile 2 differ wildly between leagues: the running challenge league, its hardcore twin, and the permanent Standard and Hardcore leagues each have their own economy. Until now the whole app priced items in one league (`POE_LEAGUE`, or else the current softcore league), so a group playing hardcore saw softcore prices.

## Decision

Each group has a league, and prices are stored per league.

- `Group` gets a `League` value. New groups take the default league unless the creator picks another. The default is `POE_LEAGUE` if set, else the current softcore league reported by the price source, else Standard.
- Only the owner changes it (the same rule as visibility, ADR 0006). The change is audited (`group_league_changed`) and published as `GroupSettingsChanged`. The league is part of the live page layout (ADR 0008), so open pages reload.
- **Selectable leagues**: the running challenge leagues (softcore and hardcore), then Standard and Hardcore, then the default if it isn't among them. Ended challenge leagues aren't offered, but a group already in one keeps it: its select lists it as "(ended)", and saving it again is allowed.
- **Storage**: `poe_items` now describes items only. Prices move to `item_prices(poe_item_id, league, price_exalted, updated_at)`. The league list from the source goes in `leagues`. Repository lookups take a league and join its prices.
- **Refresh**: the scheduled job fetches the league list, then one catalogue per league for the default league and every league a group uses, usually one or two requests every 30 minutes, inside PoE2 Scout's limits (ADR 0003). The startup freshness check looks at the same leagues. Any other league is priced on demand, by `ensure_prices`: when a group is created in it or switches to it, and when price check asks for it. It fetches when the league has no prices or they are older than the staleness limit, and concurrent calls for one league share one fetch. A league that only price check uses is therefore refreshed only while someone looks at it.
- **Price check** gets a league select too, limited to the selectable leagues.

### Upgrading

Migration 007 gives existing groups and prices the league `''`. Before serving, the app fetches the league list if it has none stored (so a fresh install also starts with the right default). It then gives every `''` row the default league, since that's the league those prices came from. If the default isn't known yet (no `POE_LEAGUE` and the source is down), it waits and assigns after the next successful refresh rather than guess Standard. In the meantime those groups show as Standard.

## Consequences

- Hardcore and Standard groups see their own economy.
- The catalogue is fetched once per priced league instead of once. Item rows are shared, so only the price rows multiply.
- If the source is down on first start, the default is `POE_LEAGUE` or Standard until the next successful refresh. Groups created in that window keep the league they were given; the owner can change it.
