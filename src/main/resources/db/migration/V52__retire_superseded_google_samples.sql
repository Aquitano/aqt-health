-- V40 removed the hash from every log ID but only from the latest sample for each
-- reading. The older samples no longer match their log IDs and survive corrections.
CREATE TEMP TABLE retired_google_body_metrics AS
WITH retired AS (
    DELETE FROM scalar_samples stale
    USING ingestion_records r
        JOIN ingestion_batches b ON b.id = r.batch_id
        JOIN source_instances si ON si.id = b.source_instance_id
        JOIN sources src ON src.id = si.source_id
    WHERE src.code = 'google_health' AND b.status = 'processed'
      AND r.record_type = 'scalar' AND stale.ingestion_record_id = r.id
      AND stale.source_instance_id = b.source_instance_id
      AND stale.provider_record_id LIKE '%:none:%'
      AND stale.provider_record_id <> r.provider_record_id
      AND regexp_replace(stale.provider_record_id, ':[0-9a-f]{64}$', '') = r.provider_record_id
      AND EXISTS (
          SELECT 1 FROM scalar_samples newer
          WHERE newer.source_instance_id = stale.source_instance_id
            AND newer.provider_record_id = r.provider_record_id
            AND newer.ingestion_record_id > r.id
            AND newer.measured_at = stale.measured_at
            AND newer.metric_type = stale.metric_type
            AND COALESCE(newer.context, '') = COALESCE(stale.context, '')
            AND COALESCE(newer.segment, '') = COALESCE(stale.segment, '')
      )
    RETURNING stale.metric_type
)
SELECT DISTINCT metric_type FROM retired WHERE metric_type IN ('weight', 'body_fat');

-- The replacement occupies the same time and context. Only shifted body measurements
-- that matched the old value can become visible again under the canonical rule.
UPDATE scalar_samples s
SET canonical = TRUE
WHERE NOT s.canonical
  AND s.metric_type IN (SELECT metric_type FROM retired_google_body_metrics)
  AND EXISTS (SELECT 1 FROM scalar_canonical_rule r WHERE r.id = s.id);

DROP TABLE retired_google_body_metrics;
