-- Old syncs could leave secondary IDs behind. Heart rate also keys the plain ID by motion context.
-- Only a future complete refresh can retire a missing member.
UPDATE ingestion_records r
SET snapshot_group = split_part(r.provider_record_id, ':none', 1) || ':none',
    snapshot_group_complete = FALSE
FROM ingestion_batches b
WHERE b.id = r.batch_id
  AND starts_with(b.sync_window_key, 'google_health:')
  AND b.status = 'processed'
  AND r.snapshot_group IS NULL
  AND r.record_type IN ('scalar', 'data_point')
  AND (r.provider_record_id LIKE '%:none:%' OR r.provider_record_id LIKE 'heart-rate:%:none')
  AND split_part(r.provider_record_id, ':', 1) IN (
      'heart-rate', 'weight', 'body-fat', 'heart-rate-variability', 'respiratory-rate-sleep-summary',
      'height', 'oxygen-saturation', 'blood-glucose', 'core-body-temperature', 'vo2-max', 'run-vo2-max'
  );
