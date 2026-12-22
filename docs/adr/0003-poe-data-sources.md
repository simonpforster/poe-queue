# ADR 0003: PoE 2 Data Sources for Pricing and Items

## Status

Accepted

## Context

The application needs item prices, item metadata (names, icons, categories), and optionally trade links for Path of Exile 2 items. Multiple data sources exist with varying completeness, rate limits, and reliability.

## Decision

### Primary: PoE2 Scout API (`api.poe2scout.com`)

- Fully documented public API with Swagger/OpenAPI spec
- No authentication required
- Rate limit: 2 requests/second, burst of 5
- Provides: leagues, item categories, currency prices, unique item prices, price history (OHLC)
- Returns `web.poecdn.com` icon URLs
- Open source (MIT) — we can inspect the data model

### Complement: poe.ninja API

- Covers more item types with exchange and stash endpoints
- Returns icon URLs from `web.poecdn.com`
- No authentication required
- Used as fallback and for broader item type coverage

### Anti-corruption layer

External API responses are translated to domain types (`ExternalPricedItem`) at the adapter boundary via the `PricingService` port. The domain never sees raw API shapes.

### Caching strategy

- Item data cached in SQLite `poe_items` table
- Price staleness tracked via `last_price_update` timestamp
- Prices refresh on a timer for the whole catalogue (see the update below)
- Requests are spaced to respect the API's rate limit

## Update (Phase 3 implementation, December 2026)

The live API differs from the assumptions above:

- The base URL is `https://api.poe2scout.com`, with the OpenAPI spec at `/openapi/v1.json`. Endpoints are scoped by realm and league: `/{realm}/Leagues/{league}/...`, with realm `poe2`.
- `GET /poe2/Leagues/{league}/Items` returns every priced item in the league (about 1,400 uniques, currency, runes, gems and so on) in one response. Prices are in Exalted Orbs.
- Because one request covers the whole catalogue, the app refreshes on a timer (default every 30 minutes) instead of fetching per item. A `governor` rate limiter isn't needed: the client spaces its requests at least 500ms apart, which stays inside 2 req/s.
- Each group prices in its own league (ADR 0010). The default comes from `POE_LEAGUE`, or else the current softcore league reported by `/poe2/Leagues`.
- Item keys (`poe_items.api_id`): stackable items use the API's `ApiId` (e.g. `divine`); uniques have no `ApiId` and use `unique/<full name>` (e.g. `unique/Headhunter Heavy Belt`). Upserts keep the row's own id stable, so queue entries stay valid across refreshes.
- The translation to `ExternalPricedItem` lives in `crates/adapter/src/outbound/pricing/poe2scout.rs`; the port is `PricingService` in the application crate.
- poe.ninja isn't integrated yet; PoE2 Scout already covers every category the app needs.

## Update (21/20 gems, December 2026)

Neither PoE2 Scout nor poe.ninja prices cut gems by level, quality, sockets or corruption. For the craft-versus-buy comparison the app now also searches the official trade site, on demand and cached, within its rate limits. See [ADR 0011](0011-gem-craft-vs-buy.md).

## Consequences

- Catalogue prices don't depend on the official GGG trade API (stricter limits, risk of access revocation). The app does call the trade site, sparingly and cached, for gem and trade-link prices (ADR 0011, ADR 0012)
- Price accuracy depends on PoE2 Scout's data quality (community-driven)
- If PoE2 Scout goes down, the app still works with cached prices — just won't update
- Adding new data sources is an adapter-only change thanks to the `PricingService` port
