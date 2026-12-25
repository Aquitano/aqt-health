# Contributing

## Commits

Commit messages and pull request titles follow [Conventional Commits](https://www.conventionalcommits.org/): `<type>(<scope>): <summary>`, with the summary in the imperative. A breaking change adds `!` after the scope, as in `refactor(api)!: give each quantity one name in read responses`.

Types: `feat`, `fix`, `refactor`, `perf`, `test`, `docs`, `build`, `ci` and `chore`.

Scopes in use:

- `api` for routes, OpenAPI, authentication and request validation
- `cli` for the `aqt-health` client in `cli/`
- `android` for the phone app in `android/`
- `db` for the schema and connection setup
- `deploy` for the image, compose files, systemd units and backups
- `deps` for dependency updates
- `metrics` for the catalog of metrics and the rules for overlaps
- `provider` for what all providers share, and `google`, `withings` or `hevy` for one of them
- `records` for what clients push
- `sync` for schedules and running syncs

Leave the scope out when a change spans several of these. Documentation commits use plain `docs:`.

## Terms

| Term | Meaning |
|---|---|
| Source | One account of a provider, or one client that pushes |
| Stream | One kind of data of a source, such as Google's heart rate. It has its own progress and failures |
| Batch | One raw answer of a provider, or one push, stored as it came |
| Fact | What a batch says: a sample, an interval, a daily value or a document such as a workout |
| Origin | What facts are replaced by as a whole: a UTC day of a stream, or one record |
| Bucket | What counts of a metric in 15 minutes, after overlaps between sources are resolved |

[ADR 0003](docs/adr/0003-facts-from-raw-answers.md) explains why it works this way.

## Code layout

The server is one Cargo workspace. A crate only uses crates above it in this table.

| Crate | Contents |
|---|---|
| `core` | Facts, the catalog of metrics, documents, the rules for overlaps, time zones. No I/O |
| `storage` | The schema, and every statement that writes |
| `providers` | One module per service, and the shared HTTP client in `api.rs` and `oauth.rs`. No database |
| `services` | Syncs, pushes, accounts, keys and reading the log again |
| `queries` | What the API reads. One module per resource with its types and SQL |
| `api` | Routes, authentication, errors and the OpenAPI document |
| `server` | The binary: configuration, telemetry, start and stop |

What happens to an answer: `services::syncs` asks `Provider::fetch` for pages, `Provider::normalize` turns them into facts, and `storage` writes the batch, the difference in facts and the changed buckets in one transaction. A push takes the same path from `normalize` on.

## Common changes

**A metric.** Add its code and its entry to `METRICS` in `crates/core/src/metrics.rs`. Storage, reads and the API follow from it. Then let a provider or a client send it.

**A data type of a provider.** For Google, add an entry to the table in `crates/providers/src/google/types.rs`, and a function in `read.rs` if none fits. For the others, add a stream and a branch in `normalize`. Existing accounts get the new stream with the next start.

**A provider.** Add a module that implements the `Provider` trait, and construct it in `crates/server/src/server.rs`. `hevy.rs` is the shortest example. Use `providers::api` for requests, so pacing, retries, paging and errors work like everywhere else. Record a real answer without personal data and test `normalize` with it.

**A fix in how answers are read.** Raise `NORMALIZER_VERSION` in `crates/providers/src/lib.rs`. The server then reads every stored answer again after the update. A change to the rules for overlaps in `crates/core/src/resolve.rs` needs a higher `VERSION` there.

**An endpoint.** Add a query in `queries` and a handler in `crates/api/src/routes`. The group it is listed in decides which roles may use it.

**The schema.** Add a migration to `crates/storage/migrations`. Never edit one that was released, because the server refuses to start when an applied one changed.

## Checks

`mise run check` starts PostgreSQL, checks formatting and types, and runs all tests. CI also checks the generated files and the dependencies. Without mise, set `DATABASE_URL` to a server where the user may create databases, and run the commands in [mise.toml](mise.toml) yourself. A test that needs a database is a `#[sqlx::test]` and gets its own.

The compiler checks every `query!` against the metadata in `.sqlx`, so a build needs no database. After changing a query, the schema or the API, run `mise run generate` and commit what it wrote to `.sqlx` and `openapi.json`. CI fails when they are out of date.

`mise run smoke` builds the image and uses it through the CLI.

List the checks you ran, and any manual verification, in the pull request description.
