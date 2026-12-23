-- canonical_sleep_summaries looks for overlapping summaries, which compares both bounds.
CREATE INDEX sleep_summaries_start_end_idx ON sleep_summaries (start_at, end_at);
DROP INDEX sleep_summaries_start_idx;
