# ADR 0003: Facts from raw answers

Date: 2026-12-23
Status: Accepted. Replaces ADR 0001, and decisions 3 to 5 of ADR 0002.

## Context

ADR 0001 keeps an event log of normalized records and builds projections from it. In practice:

- Every reading is stored three times: in the raw page, as a JSON record and as a projection row. A record is
  stored again whenever anything in its window changed.
- "Are these two rows the same record?" is answered by comparing JSON fields, with rules per record type and
  provider. Snapshot groups, content hashes, external batch IDs, accepted Google steps and deferred windows all
  exist to answer it.
- The log holds normalized records, so a fix in a normalizer cannot be replayed.
- A new metric or record type needs a migration, an insert, a wipe, a replay rule, a view and an endpoint.
- Sync state is spread over seven tables, and one failing data type holds up the other 48 of its account.

Nothing has to stay compatible: not the HTTP API, the schema, the stored IDs or the Kotlin server.

## Decision

### 1. The log holds raw answers, and facts are derived from them

A *stream* is one kind of data of one account, such as heart rate from Google. A *batch* is one raw answer of a
provider with its request, or one push of a client, compressed. A pure function turns a batch into *facts*:

| Fact | Examples | Table |
|---|---|---|
| Sample: a value at a time | heart rate, weight, blood pressure | `samples` |
| Interval: an amount over a stretch of time | steps, distance, floors | `intervals` |
| Daily: a value the provider gives for a date | resting heart rate, a day's active minutes | `daily` |
| Document: something with structure | workout, sleep, meal, ECG | `documents` |

Facts are replaced, never merged. An *origin* is what gets replaced as a whole:

- one UTC day of a stream that is fetched by days. The answer is everything the stream has on that day, so what
  is missing from it is gone. That holds only for the days the request asked for. Some requests have to reach
  further, and what they return beyond those days is dropped;
- one record of a stream that sends changes, such as a Hevy workout or a record a client pushes. A record
  without facts is deleted.

The facts of an origin are compared as sets, and only the difference is written. A fact belongs to the day of its
start, sleep to the day of its end. There are no versions, change times or IDs for readings that have none. A
document with an ID of its provider exists once per stream and belongs to the newest batch that has it, so a
workout moved to another day leaves the old one.

Three rules protect against bad answers, because a missing fact is a deleted one. An answer with items of which
none can be read is refused. An answer that would empty a day that had facts is applied only when the next one
is empty too. And a document stays when the answer has it but it cannot be read. A value that its metric does not
allow is not such a case, because devices do measure them. It is left out.

`batches.normalizer_version` holds the `NORMALIZER_VERSION` a batch was read with. When the code has a newer one, the server
reads the batches again in the background, one transaction per batch. Unchanged facts write nothing. A batch that
no origin refers to any more is deleted after 30 days, if it answered a request for days or for the current
state. Pushes and changes are kept, because nobody can send them again. One that changes nothing is dropped.
A record that cannot be read keeps its facts and the batch they came from, and also points to the newest batch
that has it, so that a later version, which may read it, knows whether it still counts.

### 2. Metrics are data, not tables

`core::metrics` is the catalog: code, unit, valid range, contexts, whether a day adds up or averages, and which
provider wins. A new metric is one line there. Samples, intervals and daily values share it, so steps can come
as intervals from a watch and as a daily total from a scale vendor. A new kind of document needs no migration.

### 3. Overlaps are resolved in one place

For any stretch of time one source counts, whatever situation each of them names for it:

- of samples within the same 30 seconds, those of the best source. A body measurement also loses to an equal one
  of a better source that is off by a multiple of 15 minutes up to 14 hours, which is a time zone mistake;
- an interval loses when an interval of a better source overlaps it, whether or not that one counts itself. Within
  one source the shorter counts, then the denser, then the earlier, and a longer one keeps what they leave
  unexplained: 3,000 steps in an hour and 5 in one of its minutes are 3,000. Food, drink and zone minutes are the
  exception: at the same time they are different things, and those of one source add up;
- of daily values and day totals, those of the best source that has any;
- of overlapping nights and workouts, that of the best source.

Of two sources with the same rank, such as two apps in Health Connect, the one that was added first counts.

`buckets` holds what counts of samples and intervals per series and 15 minutes. It is derived from both tables in
the transaction that changes them, by pure functions in `core::resolve`. Hours, local days and longer periods are
sums over buckets, because every time zone is offset by a multiple of 15 minutes. Daily values and documents are
few, so queries resolve them.

All writes take one advisory lock. This is one person's server.

### 4. A provider is a client and a pure function

`fetch` returns pages, and `normalize` turns pages into facts. Everything about talking to a service sits in
`providers::api`: authorization, pacing, retries with `Retry-After`, following pages and naming refusals. OAuth is
one implementation with the differences as data. A provider supplies its streams, its endpoints and `normalize`,
which is tested with recorded pages.

### 5. The stream is the unit of syncing

Each stream has its own progress, next run and failures. A scheduled run covers the days since the last one plus
the lookback. How many days one request covers is a property of the stream, up to 31 where the provider sets no
limit, so the first year of an account takes minutes. Refused credentials stop a source. So does a provider that
cannot be reached or limits the rate, once two streams in a row fail because of it. Manual and scheduled syncs
are rows of `syncs` and take the same path, and an interrupted one continues where it stopped.

### 6. A small API without a version in its path

`/days`, `/metrics`, `/sleep`, `/workouts`, `/exercises`, `/documents` and `/brief` read. `/records` takes pushes.
`/sources`, `/syncs`, `/connections` and `/keys` manage. Keys have a role: `owner`, `reader` or `ingest`. The
dashboard, trends, health day, summary and per-type endpoints are gone, because `/days` and `/metrics` answer
their questions with one shape.

## Consequences

- An answer that is silently incomplete removes what it leaves out until the next fetch.
- The offsets a provider sends with a time are kept in documents and batches, not with samples.
- The old database does not move over. The new server fetches the history from the providers again, and the phone
  sends everything Health Connect has. Daily totals have to be compared before switching. `deploy/kotlin` has the
  steps.
- The CLI and the Android app move with this change.
