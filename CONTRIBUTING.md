# Contributing

## Commits

Commit messages and pull request titles follow [Conventional Commits](https://www.conventionalcommits.org/): `<type>(<scope>): <summary>`, with the summary in the imperative. A breaking change adds `!` after the scope, as in `refactor(api)!: give each quantity one name in read responses`.

Types: `feat`, `fix`, `refactor`, `perf`, `test`, `docs`, `build`, `ci` and `chore`.

Scopes in use:

- `api` for routes, OpenAPI, authentication and request validation
- `cli` for the `aqt-health` client in `cli/`
- `db` for migrations, schema and connection setup
- `deploy` for the Dockerfile, compose files and systemd units
- `deps` for dependency updates
- `ingestion` for batch ingestion and record mapping
- `metrics` for metric reads, writes, canonical derivations and trends
- `provider` for OAuth, accounts and discovery shared by all providers
- `google` and `withings` for one provider's client, normalizer or sync
- `sleep` for sleep sessions, stages and nights
- `sync` for sync jobs and scheduled syncs
- `test` for shared test helpers

Leave the scope out when a change spans several of these. Documentation commits use plain `docs:`.

## Code layout

The server is one Cargo workspace. A crate only uses crates above it in this table.

| Crate | Contents |
|---|---|
| `core` | Health records and their validation, the metric registry, step derivation, times and cursors. It does no I/O. |
| `storage` | The connection pool, the migrations and every statement that writes: the event log, the projections and the job tables. |
| `queries` | The read models of the API. Each module holds the criteria, the response types and the SQL of one resource. |
| `providers` | The Google Health, Withings and Hevy clients. Each fetches a time window and turns it into records of `core`. |
| `services` | Everything that spans several statements or runs in the background: ingestion, syncs, schedules, replays and API keys. |
| `api` | Routes, authentication, parameters, errors and the OpenAPI document. |
| `server` | The binary: configuration, telemetry, startup and shutdown. |

A new read endpoint is a module in `queries` and a handler in `api`. A new provider implements the `Provider` trait and is added to the list in `crates/server/src/server.rs`. A new record type is a variant of `Record` in `crates/core/src/record/wire.rs`, and the compiler then names every place that has to handle it.

## Verifying a change

CI runs these on every pull request:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                         # needs DATABASE_URL, see the README
cd cli && bun run typecheck && bun test        # CLI
```

A test that needs PostgreSQL is written as `#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]` and receives a pool to its own migrated database.

The `query!` macros check SQL at compile time against the metadata in `.sqlx`, never against `DATABASE_URL`. After changing a query or adding a migration, regenerate it with [sqlx-cli](https://crates.io/crates/sqlx-cli) and commit the result:

```bash
cargo sqlx migrate run --source crates/storage/migrations
cargo sqlx prepare --workspace
```

CI fails when `.sqlx` is out of date. Never edit a migration that has been released, because the server refuses to start when the checksum of an applied one differs.

List the checks you ran, and any manual verification, in the pull request description.
