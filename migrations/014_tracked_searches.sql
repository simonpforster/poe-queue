-- Which tracker search stands for a link (ADR 0018). The tracker's id is a
-- hash of its own canonical query, so it is kept rather than worked out. It
-- is an id, never a price: the prices stay in the tracker.
-- `kind` is 'link' now; gems get 'gem' with their name as the subject.

CREATE TABLE tracked_searches (
    kind          TEXT NOT NULL,
    league        TEXT NOT NULL,
    subject       TEXT NOT NULL,
    tracker_id    TEXT NOT NULL,
    registered_at TEXT NOT NULL,
    PRIMARY KEY (kind, league, subject)
);

-- Forgetting an id the tracker no longer knows finds the rows by it.
CREATE INDEX idx_tracked_searches_tracker_id ON tracked_searches(tracker_id);
