-- RePoE's gem names (ADR 0019), kept so a restart neither loses them nor
-- downloads them again. One row.
CREATE TABLE repoe_gem_names (
    id           INTEGER PRIMARY KEY CHECK (id = 1),
    -- Unix seconds of the last attempt to load them, and failures since a success.
    attempted_at INTEGER NOT NULL,
    failures     INTEGER NOT NULL,
    -- RePoE's game version for the names, and a JSON array of them; null until loaded.
    version      TEXT,
    names        TEXT
);
