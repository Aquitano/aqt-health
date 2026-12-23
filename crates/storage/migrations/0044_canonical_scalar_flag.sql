-- canonical_scalar_samples (V37) decided canonical membership at read time with a correlated
-- NOT EXISTS probe for every sample whose provider is not rank 0. Health Connect heart rate is
-- one such sample per minute, so 90 days of heart rate ran 129,660 probes (2.9 s against 0.23 s
-- on the raw table) and a year took over 7 s.
--
-- The rule moves unchanged into scalar_canonical_rule, and scalar_samples.canonical stores its
-- answer. CanonicalScalarFlags recomputes the flag from this view for every range a write,
-- delete, replay wipe or rank change touches, so the view stays the only definition of the rule.
-- canonical_scalar_samples keeps its name and columns and becomes a filter on the flag.

CREATE VIEW scalar_canonical_rule AS
SELECT s.id,
       s.source_instance_id,
       s.ingestion_record_id,
       s.provider_record_id,
       s.measured_at,
       s.metric_type,
       s.value,
       mc.unit,
       s.context,
       s.segment,
       s.created_at
FROM scalar_samples s
         JOIN source_instances si ON si.id = s.source_instance_id
         JOIN sources src ON src.id = si.source_id
         JOIN metric_catalog mc ON mc.metric_type = s.metric_type
         LEFT JOIN provider_ranks pr
                   ON pr.provider_code = src.code
                       AND pr.family = CASE
                                           WHEN s.metric_type = 'heart_rate' AND s.context = 'sleep'
                                               THEN 'sleep'
                                           ELSE mc.family
                                       END
WHERE CASE
          WHEN pr.rank = 0 THEN TRUE
          ELSE NOT EXISTS (SELECT 1
                           FROM scalar_samples s2
                                    JOIN source_instances si2 ON si2.id = s2.source_instance_id
                                    JOIN sources src2 ON src2.id = si2.source_id
                                    LEFT JOIN provider_ranks pr2
                                              ON pr2.provider_code = src2.code
                                                  AND pr2.family = CASE
                                                                       WHEN s2.metric_type = 'heart_rate' AND s2.context = 'sleep'
                                                                           THEN 'sleep'
                                                                       ELSE mc.family
                                                                   END
                           WHERE s2.metric_type = s.metric_type
                             AND s2.measured_at >= date_bin('30 seconds', s.measured_at, TIMESTAMPTZ 'epoch')
                             AND s2.measured_at < date_bin('30 seconds', s.measured_at, TIMESTAMPTZ 'epoch')
                               + INTERVAL '30 seconds'
                             AND COALESCE(s2.context, '') = COALESCE(s.context, '')
                             AND COALESCE(s2.segment, '') = COALESCE(s.segment, '')
                             AND COALESCE(pr2.rank, 10000) < COALESCE(pr.rank, 10000))
              AND (mc.family <> 'body_measurement'
                  OR NOT EXISTS (SELECT 1
                                 FROM scalar_samples s3
                                          JOIN source_instances si3 ON si3.id = s3.source_instance_id
                                          JOIN sources src3 ON src3.id = si3.source_id
                                          LEFT JOIN provider_ranks pr3
                                                    ON pr3.provider_code = src3.code
                                                        AND pr3.family = mc.family
                                 WHERE s3.metric_type = s.metric_type
                                   AND s3.measured_at >= s.measured_at - INTERVAL '14 hours'
                                   AND s3.measured_at <= s.measured_at + INTERVAL '14 hours'
                                   AND s3.measured_at <> s.measured_at
                                   AND EXTRACT(EPOCH FROM s3.measured_at - s.measured_at) % 900 = 0
                                   AND round(s3.value::numeric, 2) = round(s.value::numeric, 2)
                                   AND COALESCE(s3.segment, '') = COALESCE(s.segment, '')
                                   AND COALESCE(pr3.rank, 10000) < COALESCE(pr.rank, 10000)))
          END;

ALTER TABLE scalar_samples
    ADD COLUMN canonical BOOLEAN NOT NULL DEFAULT TRUE;

UPDATE scalar_samples s
SET canonical = FALSE
WHERE NOT EXISTS (SELECT 1 FROM scalar_canonical_rule r WHERE r.id = s.id);

-- Covers the summary and daily reads (metric type, time range, value, source filter) as an
-- index-only scan; id keeps the keyset order of the list read.
CREATE INDEX scalar_samples_canonical_metric_measured_idx
    ON scalar_samples (metric_type, measured_at, id) INCLUDE (value, source_instance_id)
    WHERE canonical;

CREATE OR REPLACE VIEW canonical_scalar_samples AS
SELECT s.id,
       s.source_instance_id,
       s.ingestion_record_id,
       s.provider_record_id,
       s.measured_at,
       s.metric_type,
       s.value,
       mc.unit,
       s.context,
       s.segment,
       s.created_at
FROM scalar_samples s
         JOIN metric_catalog mc ON mc.metric_type = s.metric_type
WHERE s.canonical;
