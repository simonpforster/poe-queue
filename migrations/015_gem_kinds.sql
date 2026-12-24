-- Whether a gem is a skill or a spirit gem (ADR 0018). It was learnt from
-- trade listings and now comes from poe2db's list of spirit gems (ADR 0019); gems
-- already known keep their kind until it is read. `gem` is `GemTarget::key`.
CREATE TABLE gem_kinds (
    gem  TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('skill', 'spirit'))
);

INSERT INTO gem_kinds (gem, kind)
SELECT gem, MAX(kind) FROM gem_prices WHERE kind IS NOT NULL GROUP BY gem;

-- Nothing reads or writes these any more: prices, images and names come from
-- the tracker. price_points and price_series stay until the history is
-- re-sourced.
DROP TABLE gem_prices;
DROP TABLE trade_link_prices;
