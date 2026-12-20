CREATE TABLE IF NOT EXISTS queue_items (
    id              TEXT PRIMARY KEY NOT NULL,
    group_id        TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    poe_item_id     TEXT NOT NULL REFERENCES poe_items(id),
    custom_name     TEXT,
    trade_link      TEXT,
    position        INTEGER,
    status          TEXT NOT NULL CHECK(status IN ('staged', 'queued', 'purchased')),
    added_by        TEXT NOT NULL REFERENCES users(id),
    notes           TEXT,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS idx_queue_items_group_status ON queue_items(group_id, status);
CREATE INDEX IF NOT EXISTS idx_queue_items_group_position ON queue_items(group_id, position)
    WHERE status = 'queued';
