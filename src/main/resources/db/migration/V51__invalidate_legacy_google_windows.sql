-- Before V32 these three Google measurements used the same manual IDs without a window key.
-- Release those IDs once so a later deferred refresh can invalidate the replacement by key.
UPDATE ingestion_batches
SET batch_external_id = batch_external_id || '#legacy:' || id, updated_at = now()
WHERE sync_window_key IS NULL AND status = 'processed'
  AND batch_external_id ~ '^google_health:.+:(heart-rate|weight|body-fat):[0-9T:.-]+Z:[0-9T:.-]+Z$';

-- An unchanged response still needs to establish the first complete group after V50.
-- A newer batch in the same window may already omit the missing member.
WITH affected AS (
    SELECT DISTINCT b.source_instance_id, b.sync_window_key
    FROM ingestion_batches b
    JOIN ingestion_records r ON r.batch_id = b.id
    WHERE starts_with(b.sync_window_key, 'google_health:')
      AND b.status = 'processed'
      AND r.snapshot_group_complete IS FALSE
)
UPDATE ingestion_batches b
SET batch_external_id = CASE WHEN b.batch_external_id LIKE '%Z' THEN b.batch_external_id || '#legacy:' || b.id
                             ELSE b.batch_external_id END,
    sync_window_key = NULL,
    sync_content_hash = NULL,
    updated_at = now()
FROM affected a
WHERE b.source_instance_id = a.source_instance_id
  AND b.sync_window_key = a.sync_window_key
  AND b.status = 'processed';
