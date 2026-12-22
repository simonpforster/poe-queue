-- Price history (ADR 0016): one point each time a search is priced. Series
-- are interned because search ids are long and points are many. No CHECK on
-- source or outcome: SQLite can't change one without rebuilding the table,
-- and the Rust side rejects unknown values.

CREATE TABLE price_series (
    id      INTEGER PRIMARY KEY,
    source  TEXT NOT NULL,
    league  TEXT NOT NULL,
    subject TEXT NOT NULL,
    UNIQUE (source, league, subject)
);

-- `asks` is 'amount currency;amount currency', the listings the median came
-- from, as the sellers priced them.
CREATE TABLE price_points (
    series_id        INTEGER NOT NULL REFERENCES price_series(id),
    recorded_at      INTEGER NOT NULL,
    outcome          TEXT NOT NULL,
    median_exalted   REAL,
    cheapest_exalted REAL,
    total            INTEGER NOT NULL,
    divine_exalted   REAL,
    asks             TEXT,
    PRIMARY KEY (series_id, recorded_at)
) WITHOUT ROWID;
