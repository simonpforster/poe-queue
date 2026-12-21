-- The last image found for an entry (ADR 0013). Written only when a lookup
-- finds one, so sold-out searches, league changes and edits never clear it.
-- Only `https://web.poecdn.com/` URLs are stored. Existing entries get theirs
-- from the cached lookups on the next start.

ALTER TABLE queue_items ADD COLUMN icon_url TEXT;
