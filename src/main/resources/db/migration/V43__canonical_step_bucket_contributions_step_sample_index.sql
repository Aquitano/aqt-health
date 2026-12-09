-- Deleting a step sample cascades to its bucket contributions. No index led with step_sample_id,
-- so PostgreSQL scanned the whole contributions table once per deleted sample. A replay wipe deletes
-- a day of samples at a time: on three years of data that took 3.2 to 3.5 s per day before this
-- index and 33 ms after.
CREATE INDEX canonical_step_bucket_contributions_step_sample_idx
    ON canonical_step_day_bucket_contributions (step_sample_id);
