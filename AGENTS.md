A personal health data server: Rust workspace in `crates/`, Bun CLI in `cli/`. It has one user.

- Read [CONTRIBUTING.md](CONTRIBUTING.md) before changing code. It has the terms, the crates in order of dependency, and the steps for a new metric, provider, data type or endpoint.
- SQL belongs in `storage` (writes) and `queries` (reads). `core` and `providers::*::normalize` are pure.
- After changing a query, the schema or the API, run `mise run generate`. Never edit a released migration.
- Raise `NORMALIZER_VERSION` when an answer is read differently, and `resolve::VERSION` when overlaps are resolved differently.
- A missing fact deletes the stored one. An answer that may be incomplete has to be an error, not a shorter list.
- Never put a value, a note or a token of a user into a log line, an error message or a test. Tests use invented data.
- Never refresh a token of a real account outside the running server. Withings invalidates the old one.

When changing data-processing code, avoid hidden quadratic behavior and repeated expensive conversions.

- Store derived metadata on temporary objects instead of recomputing it.
- Keep transactions short and DB-focused.
