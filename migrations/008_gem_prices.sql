-- Cached trade searches for 21/20 gems, per league (ADR 0011). The trade
-- site's rate limits are strict, so a search is reused for a while.
-- `gem` is the lowercase key; `name` the trade site's spelling.

CREATE TABLE IF NOT EXISTS gem_prices (
    league        TEXT NOT NULL,
    gem           TEXT NOT NULL,
    name          TEXT NOT NULL,
    known         INTEGER NOT NULL,
    kind          TEXT CHECK (kind IN ('skill', 'spirit')),
    price_exalted REAL,
    listings      INTEGER NOT NULL,
    search_url    TEXT NOT NULL,
    fetched_at    TEXT NOT NULL,
    PRIMARY KEY (league, gem)
);
