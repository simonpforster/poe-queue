-- Cached searches of queue entries' trade links (ADR 0012), per league and
-- trade site search id. Kept apart from `gem_prices`: a link is priced from
-- the user's own search, not a gem name.
-- `outcome` is how the last search ended; `price_exalted` is set only when
-- it is 'priced'.

CREATE TABLE IF NOT EXISTS trade_link_prices (
    league        TEXT NOT NULL,
    search_id     TEXT NOT NULL,
    outcome       TEXT NOT NULL
                  CHECK (outcome IN ('priced', 'no_listings', 'expired', 'no_rates')),
    price_exalted REAL,
    listings      INTEGER NOT NULL,
    fetched_at    TEXT NOT NULL,
    PRIMARY KEY (league, search_id)
);
