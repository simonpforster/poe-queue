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
- Background refresh for items in active queues (not yet implemented)
- Respects rate limits via `governor` rate limiter in the API client adapter

## Consequences

- No dependency on official GGG trade API (stricter limits, authentication required, risk of access revocation)
- Price accuracy depends on PoE2 Scout's data quality (community-driven)
- If PoE2 Scout goes down, the app still works with cached prices — just won't update
- Adding new data sources is an adapter-only change thanks to the `PricingService` port
