-- See docs/adr/0003-facts-from-raw-answers.md.

-- An account of a provider, or a client that pushes.
CREATE TABLE sources (
    id               smallint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    provider         text        NOT NULL,
    account          text        NOT NULL,
    status           text        NOT NULL CHECK (status IN ('connected', 'needs_reauth', 'disconnected')),
    credentials      text, -- encrypted tokens
    token_expires_at timestamptz,
    scope            text,
    sync_enabled     boolean     NOT NULL DEFAULT TRUE,
    cadence_minutes  integer     NOT NULL DEFAULT 360 CHECK (cadence_minutes > 0),
    lookback_days    integer     NOT NULL DEFAULT 7 CHECK (lookback_days > 0),
    created_at       timestamptz NOT NULL,
    connected_at     timestamptz,
    UNIQUE (provider, account)
);

-- One kind of data of a source.
CREATE TABLE streams (
    id              smallint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    source_id       smallint NOT NULL REFERENCES sources,
    code            text     NOT NULL,
    enabled         boolean  NOT NULL DEFAULT TRUE,
    synced_until    timestamptz,
    next_run_at     timestamptz,
    last_success_at timestamptz,
    failures        integer  NOT NULL DEFAULT 0,
    last_error      text,
    UNIQUE (source_id, code)
);

-- The log: what providers answered and clients pushed, as it came.
CREATE TABLE batches (
    id                 bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    stream_id          smallint    NOT NULL REFERENCES streams,
    request            jsonb       NOT NULL,
    received_at        timestamptz NOT NULL,
    content_hash       bytea       NOT NULL,
    normalizer_version integer     NOT NULL,
    raw                bytea       NOT NULL -- zstd
);
CREATE INDEX batches_stream_idx ON batches (stream_id, id);
ALTER TABLE batches ALTER COLUMN raw SET STORAGE EXTERNAL;

-- What facts are replaced by: a UTC day of a stream, or a single record.
CREATE TABLE origins (
    id              integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    stream_id       smallint    NOT NULL REFERENCES streams,
    key             text        NOT NULL,
    batch_id        bigint      NOT NULL REFERENCES batches, -- the newest one that could be read, if any
    unread_batch_id bigint      REFERENCES batches,          -- the newest one, if that could not be read
    checked_at      timestamptz NOT NULL,
    emptied         boolean     NOT NULL DEFAULT FALSE,      -- the last answer had nothing, and waits for a second one
    UNIQUE (stream_id, key)
);
CREATE INDEX origins_batch_idx ON origins (batch_id);
CREATE INDEX origins_unread_batch_idx ON origins (unread_batch_id) WHERE unread_batch_id IS NOT NULL;

-- One metric of a stream. The rank is a copy of the catalog's.
CREATE TABLE series (
    id        integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    stream_id smallint NOT NULL REFERENCES streams,
    metric    text     NOT NULL,
    context   text,
    segment   text,
    rank      smallint NOT NULL,
    UNIQUE NULLS NOT DISTINCT (stream_id, metric, context, segment)
);
CREATE INDEX series_metric_idx ON series (metric);

-- Samples, intervals and buckets are written by the thousand, and checking a foreign key for each row would take
-- a third of the time. So these three tables go without.
CREATE TABLE samples (
    series_id integer          NOT NULL,
    origin_id integer          NOT NULL,
    at        timestamptz      NOT NULL,
    value     double precision NOT NULL
);
CREATE INDEX samples_series_idx ON samples (series_id, at);
CREATE INDEX samples_origin_idx ON samples (origin_id);

CREATE TABLE intervals (
    series_id integer          NOT NULL,
    origin_id integer          NOT NULL,
    start_at  timestamptz      NOT NULL,
    end_at    timestamptz      NOT NULL CHECK (start_at < end_at),
    value     double precision NOT NULL
);
CREATE INDEX intervals_series_idx ON intervals (series_id, start_at);
CREATE INDEX intervals_origin_idx ON intervals (origin_id);

CREATE TABLE daily (
    series_id integer          NOT NULL REFERENCES series,
    date      date             NOT NULL,
    origin_id integer          NOT NULL REFERENCES origins,
    value     double precision NOT NULL,
    PRIMARY KEY (series_id, date)
);
CREATE INDEX daily_origin_idx ON daily (origin_id);

CREATE TABLE documents (
    id        uuid PRIMARY KEY, -- derived from source, kind and key
    stream_id smallint    NOT NULL REFERENCES streams,
    origin_id integer     NOT NULL REFERENCES origins,
    kind      text        NOT NULL,
    key       text        NOT NULL,
    start_at  timestamptz NOT NULL,
    end_at    timestamptz,
    data      jsonb       NOT NULL,
    UNIQUE (stream_id, kind, key)
);
CREATE INDEX documents_kind_idx ON documents (kind, start_at);
CREATE INDEX documents_origin_idx ON documents (origin_id);

-- What counts of samples and intervals per quarter hour, after overlapping sources are resolved.
CREATE TABLE buckets (
    series_id integer          NOT NULL,
    at        timestamptz      NOT NULL,
    count     integer          NOT NULL,
    sum       double precision NOT NULL,
    min       double precision NOT NULL,
    max       double precision NOT NULL,
    PRIMARY KEY (series_id, at)
);

CREATE TABLE syncs (
    id          integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    source_id   smallint    NOT NULL REFERENCES sources,
    trigger     text        NOT NULL CHECK (trigger IN ('schedule', 'manual')),
    streams     text[]      NOT NULL,
    first_day   date, -- without days, each stream continues where it was
    last_day    date,
    status      text        NOT NULL CHECK (status IN ('queued', 'running', 'succeeded', 'partial', 'failed')),
    planned     integer     NOT NULL DEFAULT 0,
    completed   integer     NOT NULL DEFAULT 0,
    attempts    integer     NOT NULL DEFAULT 0, -- starts since the last progress
    report      jsonb       NOT NULL DEFAULT '[]',
    created_at  timestamptz NOT NULL,
    started_at  timestamptz,
    finished_at timestamptz
);
CREATE INDEX syncs_open_idx ON syncs (id) WHERE status IN ('queued', 'running');
CREATE INDEX syncs_source_idx ON syncs (source_id, id);

CREATE TABLE api_keys (
    id           integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name         text        NOT NULL UNIQUE,
    role         text        NOT NULL CHECK (role IN ('owner', 'reader', 'ingest')),
    hash         bytea       NOT NULL UNIQUE,
    created_at   timestamptz NOT NULL,
    last_used_at timestamptz
);

CREATE TABLE oauth_states (
    state      text PRIMARY KEY,
    provider   text        NOT NULL,
    expires_at timestamptz NOT NULL
);

-- Versions of rules whose results are stored, such as `resolve`.
CREATE TABLE derived_versions (
    name    text PRIMARY KEY,
    version integer NOT NULL
);
