ALTER TABLE ingestion_records DROP CONSTRAINT ingestion_records_record_type_check;
ALTER TABLE ingestion_records ADD CONSTRAINT ingestion_records_record_type_check
    CHECK (record_type IN ('step_interval', 'sleep_session', 'activity_summary', 'sleep_summary',
                           'blood_pressure', 'scalar', 'daily_metric', 'workout', 'data_point'));

-- Keep a short index into the latest log records. Exercise sets and provider-specific
-- payloads can be large and already live in normalized_record_json.
CREATE TABLE record_details
(
    id                  SERIAL PRIMARY KEY,
    source_instance_id  INTEGER     NOT NULL REFERENCES source_instances (id),
    ingestion_record_id INTEGER     NOT NULL UNIQUE REFERENCES ingestion_records (id),
    provider_record_id  TEXT        NOT NULL,
    record_type         TEXT        NOT NULL,
    data_type           TEXT        NOT NULL,
    start_at            TIMESTAMPTZ NOT NULL,
    end_at              TIMESTAMPTZ,
    UNIQUE (source_instance_id, provider_record_id, record_type, data_type)
);

CREATE INDEX record_details_time_idx ON record_details (record_type, start_at, id);
CREATE INDEX record_details_data_type_idx ON record_details (data_type, start_at, id);

CREATE VIEW workout_exercises AS
SELECT d.id AS workout_id, d.start_at, d.source_instance_id, exercise->>'title' AS title,
       exercise->>'exerciseTemplateId' AS template_id, exercise->'sets' AS sets
FROM record_details d
         JOIN ingestion_records r ON r.id = d.ingestion_record_id
         CROSS JOIN LATERAL jsonb_array_elements(r.normalized_record_json->'exercises') exercise
WHERE d.record_type = 'workout';

CREATE VIEW workout_sets AS
SELECT e.workout_id, e.start_at, e.source_instance_id, e.title, e.template_id,
       s.reps, CASE WHEN s."weightKg" >= 0 THEN s."weightKg" END AS weight_kg,
       CASE WHEN s."weightKg" >= 0 THEN s.reps * s."weightKg" END AS volume_kg
FROM workout_exercises e
         CROSS JOIN LATERAL jsonb_to_recordset(e.sets) AS s(reps bigint, "weightKg" double precision);
