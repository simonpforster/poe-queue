-- The item's image from the cheapest trade listing that has one, kept with
-- each cached search (ADR 0011, ADR 0012), so pages show it without
-- searching. Only `https://web.poecdn.com/` URLs are stored. Rows cached
-- before this have none until their next refresh.
-- `unique_name` is the unique's name when a trade link lists a unique item.

ALTER TABLE gem_prices ADD COLUMN icon_url TEXT;
ALTER TABLE trade_link_prices ADD COLUMN icon_url TEXT;
ALTER TABLE trade_link_prices ADD COLUMN unique_name TEXT;
