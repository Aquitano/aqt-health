# Contributing

## Commits

Commit messages and pull request titles follow [Conventional Commits](https://www.conventionalcommits.org/): `<type>(<scope>): <summary>`, with the summary in the imperative. A breaking change adds `!` after the scope, as in `refactor(api)!: give each quantity one name in read responses`.

Types: `feat`, `fix`, `refactor`, `perf`, `test`, `docs`, `build`, `ci` and `chore`.

Scopes in use:

- `api` for routes, OpenAPI, authentication and request validation
- `cli` for the `aqt-health` client in `cli/`
- `db` for migrations, schema and connection setup
- `deploy` for the Dockerfile and compose files
- `deps` for dependency updates
- `ingestion` for batch ingestion and record mapping
- `metrics` for metric reads, writes, canonical derivations and trends
- `provider` for OAuth, accounts and discovery shared by all providers
- `google` and `withings` for one provider's client, normalizer or sync
- `sleep` for sleep sessions, stages and nights
- `sync` for sync jobs and scheduled syncs
- `test` for shared test helpers

Leave the scope out when a change spans several of these. Documentation commits use plain `docs:`.

## Verifying a change

```bash
mise run check       # only the checks your change affects
mise run check:all   # everything
```

Both cover the server (`./gradlew check`) and the CLI (`bun run typecheck` and `bun test` in `cli/`).

`check` leaves the choice to Gradle. A Gradle task runs again when one of its inputs changed: compiled classes, resources, dependencies, the JDK, the build files or a workflow. Otherwise Gradle reuses the last passing result. Most PostgreSQL tests start the whole app, so any change to server code runs all of them. A change to the docs or to `cli/` runs no server tests.

Pull requests use the same Gradle selection, starting from the build that the last run on `main` saved. If nothing was saved, everything runs. The CLI checks take a few seconds and always run. Every push to `main` runs everything. A newer push to a pull request cancels its older run.

Gradle cannot see everything. A newer `postgres:17-alpine` image or a changed machine setting does not rerun a test. Run `check:all` when you suspect one of those. If a test reads an environment variable or a file outside the classpath, declare it as an input in `build.gradle.kts`.

`./gradlew test` runs only the unit tests. A test that needs PostgreSQL extends `PostgresIntegrationTest`. That base class puts the test in the JUnit category the `integrationTest` task runs, and it closes the pools the test opens with `openDatabase`. See the README for running the integration tests without Docker.

List the checks you ran, and any manual verification, in the pull request description.
