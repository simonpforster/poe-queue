-- These repeat the indexes SQLite already keeps for the columns' UNIQUE
-- constraints.
DROP INDEX IF EXISTS idx_users_email;
DROP INDEX IF EXISTS idx_groups_invite_code;
DROP INDEX IF EXISTS idx_poe_items_api_id;

-- Login looks emails up with COLLATE NOCASE, which the constraint's
-- case-sensitive index can't serve. Not unique: accounts from before emails
-- were lowercased may differ only by case.
CREATE INDEX idx_users_email_nocase ON users(email COLLATE NOCASE);
