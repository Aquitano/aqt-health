CREATE TABLE ingestion_batch_aliases
(
    source_instance_id INTEGER NOT NULL REFERENCES source_instances (id),
    batch_external_id  TEXT    NOT NULL,
    batch_id           INTEGER NOT NULL REFERENCES ingestion_batches (id),
    PRIMARY KEY (source_instance_id, batch_external_id)
);
