-- Every rebuilt day writes these two tables, and most of that time went into constraints and indexes.
-- The step sample a row belongs to already references the source instance.
ALTER TABLE canonical_step_samples DROP CONSTRAINT canonical_step_samples_source_instance_id_fkey;
ALTER TABLE canonical_step_day_bucket_contributions
    DROP CONSTRAINT canonical_step_day_bucket_contributions_source_instance_id_fkey;

-- The unique keys start with the date, and a source has too large a share of the rows to be worth an index.
DROP INDEX canonical_step_samples_date_start_idx;
DROP INDEX canonical_step_samples_source_date_idx;
DROP INDEX canonical_step_bucket_contributions_version_date_idx;
DROP INDEX canonical_step_bucket_contributions_source_date_idx;
