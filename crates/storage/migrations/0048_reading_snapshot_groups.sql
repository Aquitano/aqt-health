ALTER TABLE ingestion_records
    ADD COLUMN snapshot_group TEXT,
    ADD COLUMN snapshot_group_complete BOOLEAN;

CREATE INDEX ingestion_records_snapshot_group_idx
    ON ingestion_records (snapshot_group, record_type, id DESC)
    WHERE snapshot_group IS NOT NULL;
