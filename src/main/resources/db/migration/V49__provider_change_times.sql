ALTER TABLE ingestion_records ADD COLUMN provider_changed_at TIMESTAMPTZ;

-- Earlier syncs kept the first event for each workout in Hevy's newest-first pages.
WITH events AS (
    SELECT DISTINCT ON (b.id, provider_record_id)
        b.id AS batch_id,
        COALESCE(event #>> '{workout,id}', event ->> 'id') AS provider_record_id,
        COALESCE(event #>> '{workout,updated_at}', event ->> 'deleted_at') AS changed_at
    FROM ingestion_batches b
    CROSS JOIN LATERAL jsonb_array_elements(b.source_payload_json -> 'pages') WITH ORDINALITY AS pages(page, page_index)
    CROSS JOIN LATERAL jsonb_array_elements(page -> 'events') WITH ORDINALITY AS items(event, event_index)
    WHERE b.sync_window_key LIKE 'hevy:%'
    ORDER BY b.id, provider_record_id, page_index, event_index
)
UPDATE ingestion_records r
SET provider_changed_at = events.changed_at::timestamptz
FROM events
WHERE r.batch_id = events.batch_id AND r.provider_record_id = events.provider_record_id
  AND r.record_type = 'workout';
