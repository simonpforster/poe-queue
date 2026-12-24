-- Stream overlay (ADR 0021). Only the SHA-256 of the link's secret is kept,
-- so a leaked database doesn't expose live links; NULL means no link.
ALTER TABLE groups ADD COLUMN overlay_token_hash TEXT;
ALTER TABLE groups ADD COLUMN overlay_depth INTEGER NOT NULL DEFAULT 3;
ALTER TABLE groups ADD COLUMN overlay_layout TEXT NOT NULL DEFAULT 'horizontal';
ALTER TABLE groups ADD COLUMN overlay_show_prices INTEGER NOT NULL DEFAULT 1;

CREATE UNIQUE INDEX IF NOT EXISTS idx_groups_overlay_token
    ON groups(overlay_token_hash) WHERE overlay_token_hash IS NOT NULL;
