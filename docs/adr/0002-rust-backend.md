# ADR 0002: Rust backend

Date: 2026-12-23
Status: Accepted. ADR 0003 replaces decisions 3 to 5

## Context

The server runs on demand: systemd starts it on the first connection and it exits when it has nothing to
do. The Kotlin server paid for JVM startup on every wake and kept several hundred megabytes while it ran.
The event log, the projections and the HTTP API from ADR 0001 were sound and stay as they are.

## Decision

1. **The server is a Cargo workspace on axum, sqlx and utoipa.** `CONTRIBUTING.md` lists the crates. A
   crate only depends on crates above it in that list, so `core` cannot reach the database and `providers`
   knows nothing of storage. SQL belongs in `storage` and `queries`; `api` and `services` only call them.
2. **SQL is written by hand and checked at compile time.** Static statements use `query!`, which checks
   them against the metadata in `.sqlx`. Only lists with optional sorting and paging build their text at
   runtime. There is no ORM, because most of the work is set-based statements and views.
3. **Writes are sets.** A batch reaches each table as one statement, whose rows come from arrays or from the
   event log, and a rebuilt day only writes the rows that differ.
4. **The API contract stays.** Paths, parameters, error codes, field names and configuration variables are
   the ones of the Kotlin server, so the CLI and existing deployments work unchanged.
5. **sqlx takes over the migrations.** Their numbers continue Flyway's. The first start on a database that
   Flyway created marks the versions in `flyway_schema_history` as applied and leaves that table alone.

## Consequences

- A build never needs a database, but a changed statement does: `cargo sqlx prepare --workspace` runs it
  against PostgreSQL and updates `.sqlx`.
- A query that joins the canonical views or runs right after a bulk insert can get a bad plan, because
  PostgreSQL has no statistics for the new rows yet. The statements that hit this force the lookup with
  `LATERAL … OFFSET 0` or a scalar subquery and say so in a comment.
- Commits of work that can be repeated (replays, derived rebuilds) do not wait for the disk.
- Migrations 0057 and 0058 only change indexes and foreign keys, so the last Kotlin image still runs on an
  upgraded database. Any later migration can end that.
