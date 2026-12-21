CREATE TABLE IF NOT EXISTS poe_items (
    id                  TEXT PRIMARY KEY NOT NULL,
    api_id              TEXT NOT NULL UNIQUE,
    name                TEXT NOT NULL,
    base_type           TEXT,
    category            TEXT NOT NULL,
    icon_url            TEXT NOT NULL,
    current_price       REAL,
    price_currency      TEXT,
    is_currency         INTEGER NOT NULL DEFAULT 0,
    last_price_update   TEXT,
    cached_at           TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_poe_items_api_id ON poe_items(api_id);
CREATE INDEX IF NOT EXISTS idx_poe_items_name ON poe_items(name COLLATE NOCASE);
