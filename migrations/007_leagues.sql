-- Groups price their items in one league, and prices are kept per league
-- (ADR 0010). Rows that predate leagues get '' here; on its first start the
-- app assigns them the default league (the one their prices came from).

ALTER TABLE groups ADD COLUMN league TEXT NOT NULL DEFAULT '';

-- Leagues reported by the price source, in its order.
CREATE TABLE IF NOT EXISTS leagues (
    name        TEXT PRIMARY KEY NOT NULL,
    is_current  INTEGER NOT NULL,
    is_hardcore INTEGER NOT NULL,
    position    INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS item_prices (
    poe_item_id   TEXT NOT NULL REFERENCES poe_items(id) ON DELETE CASCADE,
    league        TEXT NOT NULL,
    price_exalted REAL NOT NULL,
    updated_at    TEXT NOT NULL,
    PRIMARY KEY (poe_item_id, league)
);

CREATE INDEX IF NOT EXISTS idx_item_prices_league_updated ON item_prices(league, updated_at);

INSERT INTO item_prices (poe_item_id, league, price_exalted, updated_at)
SELECT id, '', current_price, last_price_update
FROM poe_items
WHERE current_price IS NOT NULL AND last_price_update IS NOT NULL;

-- Prices now live in item_prices; poe_items describes the item only.
ALTER TABLE poe_items DROP COLUMN current_price;
ALTER TABLE poe_items DROP COLUMN price_currency;
ALTER TABLE poe_items DROP COLUMN last_price_update;
