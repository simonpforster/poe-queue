-- Allow custom queue entries (e.g. rares) that reference no catalogue item:
-- poe_item_id becomes nullable, but an entry needs an item or a custom name.
-- SQLite can't relax NOT NULL in place, so rebuild the table. Nothing
-- references queue_items, so dropping it is safe with foreign keys on.

CREATE TABLE queue_items_new (
    id              TEXT PRIMARY KEY NOT NULL,
    group_id        TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    poe_item_id     TEXT REFERENCES poe_items(id),
    custom_name     TEXT,
    trade_link      TEXT,
    position        INTEGER,
    status          TEXT NOT NULL CHECK(status IN ('staged', 'queued', 'purchased')),
    added_by        TEXT NOT NULL REFERENCES users(id),
    notes           TEXT,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now')),
    CHECK (poe_item_id IS NOT NULL OR custom_name IS NOT NULL)
);

INSERT INTO queue_items_new
    (id, group_id, poe_item_id, custom_name, trade_link, position, status, added_by, notes, created_at, updated_at)
SELECT id, group_id, poe_item_id, custom_name, trade_link, position, status, added_by, notes, created_at, updated_at
FROM queue_items;

DROP TABLE queue_items;
ALTER TABLE queue_items_new RENAME TO queue_items;

CREATE INDEX IF NOT EXISTS idx_queue_items_group_status ON queue_items(group_id, status);
CREATE INDEX IF NOT EXISTS idx_queue_items_group_position ON queue_items(group_id, position)
    WHERE status = 'queued';
