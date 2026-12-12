-- Before V32 the manual ID was the window key followed by the requested end time.
WITH unkeyed AS (
    SELECT b.id, b.source_instance_id, regexp_replace(b.batch_external_id, ':[0-9T:.-]+Z$', '') AS window_key
    FROM ingestion_batches b
    JOIN source_instances si ON si.id = b.source_instance_id
    JOIN sources s ON s.id = si.source_id
    WHERE s.code = 'google_health' AND b.status = 'processed' AND b.sync_window_key IS NULL
      AND b.batch_external_id ~ '^google_health:.+:(heart-rate|weight|body-fat):[0-9T:.-]+Z:[0-9T:.-]+Z$'
), backfilled AS (
    UPDATE ingestion_records r
    SET snapshot_group = split_part(r.provider_record_id, ':none', 1) || ':none',
        snapshot_group_complete = FALSE
    FROM unkeyed u
    WHERE r.batch_id = u.id AND r.snapshot_group IS NULL AND r.record_type = 'scalar'
      AND split_part(r.provider_record_id, ':', 1) IN ('heart-rate', 'weight', 'body-fat')
      AND (r.provider_record_id LIKE '%:none:%' OR r.provider_record_id LIKE 'heart-rate:%:none')
    RETURNING u.source_instance_id, u.window_key
), affected AS (
    -- A newer snapshot in the same window may already omit an old member.
    SELECT source_instance_id, window_key FROM backfilled
    UNION
    SELECT b.source_instance_id, b.sync_window_key
    FROM ingestion_batches b
    JOIN ingestion_records r ON r.batch_id = b.id
    WHERE starts_with(b.sync_window_key, 'google_health:')
      AND b.status = 'processed'
      AND r.snapshot_group_complete IS FALSE
), expired AS (
    SELECT id FROM unkeyed
    UNION ALL
    SELECT b.id FROM ingestion_batches b
    JOIN affected a ON a.source_instance_id = b.source_instance_id AND a.window_key = b.sync_window_key
    WHERE b.status = 'processed'
)
UPDATE ingestion_batches b
SET batch_external_id = CASE WHEN b.batch_external_id LIKE '%Z' THEN b.batch_external_id || '#legacy:' || b.id
                             ELSE b.batch_external_id END,
    sync_window_key = NULL,
    sync_content_hash = NULL,
    updated_at = now()
FROM expired
WHERE b.id = expired.id;
