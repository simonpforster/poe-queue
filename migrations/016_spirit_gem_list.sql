-- poe2db's list of spirit gems (ADR 0019), kept so a restart neither loses it
-- nor asks poe2db again before it is due. One row.
CREATE TABLE spirit_gem_list (
    id           INTEGER PRIMARY KEY CHECK (id = 1),
    -- Unix seconds of the last attempt to load it, and failures since a success.
    attempted_at INTEGER NOT NULL,
    failures     INTEGER NOT NULL,
    -- JSON array of names, null until one was loaded.
    names        TEXT
);
