-- V54 restored a workout only when its GPS track also needed repair.
WITH latest_workouts AS (
    SELECT DISTINCT ON (b.source_instance_id, r.provider_record_id)
        b.source_instance_id, r.id, r.provider_record_id, r.record_start_at, r.record_end_at
    FROM ingestion_records r
    JOIN ingestion_batches b ON b.id = r.batch_id
    WHERE b.status = 'processed' AND starts_with(b.sync_window_key, 'google_health:')
      AND r.record_type = 'workout' AND r.provider_changed_at IS NOT NULL
    ORDER BY b.source_instance_id, r.provider_record_id, r.provider_changed_at DESC, r.id DESC
)
INSERT INTO record_details (source_instance_id, ingestion_record_id, provider_record_id, record_type, data_type, start_at, end_at)
SELECT source_instance_id, id, provider_record_id, 'workout', 'workout', record_start_at, record_end_at
FROM latest_workouts w
WHERE NOT EXISTS (SELECT 1 FROM record_details d WHERE d.ingestion_record_id = w.id)
ON CONFLICT (source_instance_id, provider_record_id, record_type, data_type) DO UPDATE
SET ingestion_record_id = excluded.ingestion_record_id, start_at = excluded.start_at, end_at = excluded.end_at;
