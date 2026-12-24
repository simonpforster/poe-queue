-- The trade site's own price history (ADR 0016) is gone: charts read the
-- tracker's /history (ADR 0018), and nothing writes or reads these any more.
DROP TABLE price_points;
DROP TABLE price_series;
