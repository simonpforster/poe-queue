-- PoE2 Scout's own id for a catalogue item (ADR 0020), which its price history
-- is read by. Filled by the catalogue refresh; null until then, and the same in
-- every league.
ALTER TABLE poe_items ADD COLUMN catalogue_id INTEGER;
