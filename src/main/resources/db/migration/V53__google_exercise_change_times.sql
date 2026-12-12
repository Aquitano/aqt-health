WITH exercises AS (
    UPDATE ingestion_records r
    SET provider_changed_at = (r.normalized_record_json #>> '{details,updateTime}')::timestamptz
    FROM ingestion_batches b
    WHERE b.id = r.batch_id AND b.status = 'processed'
      AND starts_with(b.sync_window_key, 'google_health:')
      AND r.record_type = 'workout' AND r.provider_changed_at IS NULL
      AND r.normalized_record_json #>> '{details,updateTime}' IS NOT NULL
    RETURNING b.source_instance_id, r.provider_record_id, r.record_start_at, r.record_end_at, r.provider_changed_at
), current_tracks AS (
    -- Older tracks lack edit times. Dating a historical track alone could make it win on replay.
    SELECT d.ingestion_record_id, max(e.provider_changed_at) AS changed_at
    FROM exercises e
    JOIN record_details d ON d.source_instance_id = e.source_instance_id
        AND d.provider_record_id = e.provider_record_id
        AND d.start_at = e.record_start_at AND d.end_at = e.record_end_at
    WHERE d.record_type = 'data_point' AND d.data_type = 'exercise-tcx'
    GROUP BY d.ingestion_record_id
)
UPDATE ingestion_records track
SET provider_changed_at = current_tracks.changed_at
FROM current_tracks, ingestion_batches b
WHERE track.id = current_tracks.ingestion_record_id AND track.provider_changed_at IS NULL
  AND track.batch_id = b.id AND b.status = 'processed'
  AND starts_with(b.sync_window_key, 'google_health:');
