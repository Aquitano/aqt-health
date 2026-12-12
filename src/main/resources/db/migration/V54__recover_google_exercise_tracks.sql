-- A late response could have replaced the visible track before V53 dated it.
-- All edits determine the current workout interval. Only pre-v2 edits on
-- that interval can establish the time of a legacy track.
WITH latest_workouts AS (
    SELECT DISTINCT ON (b.source_instance_id, r.provider_record_id)
        b.source_instance_id, r.provider_record_id, r.id AS workout_id,
        r.record_start_at, r.record_end_at,
        max(r.provider_changed_at) FILTER (WHERE b.sync_window_key NOT LIKE '%:exercise:v2:%')
            OVER (PARTITION BY b.source_instance_id, r.provider_record_id, r.record_start_at, r.record_end_at) AS track_changed_at
    FROM ingestion_records r
    JOIN ingestion_batches b ON b.id = r.batch_id
    WHERE b.status = 'processed' AND starts_with(b.sync_window_key, 'google_health:')
      AND r.record_type = 'workout' AND r.provider_changed_at IS NOT NULL
    ORDER BY b.source_instance_id, r.provider_record_id, r.provider_changed_at DESC, r.id DESC
), matching_tracks AS (
    SELECT DISTINCT ON (d.id) w.*, t.id AS track_id, d.id AS detail_id
    FROM latest_workouts w
    JOIN record_details d ON d.source_instance_id = w.source_instance_id
        AND d.provider_record_id = w.provider_record_id
        AND d.record_type = 'data_point' AND d.data_type = 'exercise-tcx'
    JOIN ingestion_records visible ON visible.id = d.ingestion_record_id
    JOIN ingestion_records t ON t.provider_record_id = w.provider_record_id
        AND t.record_type = 'data_point' AND t.normalized_record_json ->> 'dataType' = 'exercise-tcx'
        AND t.record_start_at = w.record_start_at AND t.record_end_at = w.record_end_at
    JOIN ingestion_batches b ON b.id = t.batch_id AND b.source_instance_id = w.source_instance_id
    WHERE b.status = 'processed' AND starts_with(b.sync_window_key, 'google_health:')
      AND b.sync_window_key NOT LIKE '%:exercise-tcx:v2:%'
      AND t.provider_changed_at IS NULL AND visible.provider_changed_at < w.track_changed_at
      AND (d.start_at, d.end_at) <> (w.record_start_at, w.record_end_at)
    ORDER BY d.id, t.id DESC
), recovered AS (
    UPDATE ingestion_records t
    SET provider_changed_at = m.track_changed_at
    FROM matching_tracks m
    WHERE t.id = m.track_id
    RETURNING m.*
), repaired_tracks AS (
    UPDATE record_details d
    SET ingestion_record_id = r.track_id, start_at = r.record_start_at, end_at = r.record_end_at
    FROM recovered r
    WHERE d.id = r.detail_id
    RETURNING r.*
)
-- Replaying only the old day can leave the workout absent until its new day is rebuilt.
INSERT INTO record_details (source_instance_id, ingestion_record_id, provider_record_id, record_type, data_type, start_at, end_at)
SELECT source_instance_id, workout_id, provider_record_id, 'workout', 'workout', record_start_at, record_end_at
FROM repaired_tracks
ON CONFLICT (source_instance_id, provider_record_id, record_type, data_type) DO UPDATE
SET ingestion_record_id = excluded.ingestion_record_id, start_at = excluded.start_at, end_at = excluded.end_at
WHERE record_details.ingestion_record_id <> excluded.ingestion_record_id;
