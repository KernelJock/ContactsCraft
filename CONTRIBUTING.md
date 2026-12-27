# Contributing to ContactsCraft

Thank you for your interest in contributing to **ContactsCraft**!

## License & Project Conventions
- ContactsCraft is dual-licensed under **MIT** ([LICENSE-MIT](LICENSE-MIT)) or **Apache-2.0** ([LICENSE-APACHE](LICENSE-APACHE)), at your option.
- By submitting a contribution, you agree that your work will be licensed under the same dual license.
- Please review [AGENTS.md](AGENTS.md), [PRIVACY.md](PRIVACY.md), and [SECURITY.md](SECURITY.md) before opening a pull request.

## Local Development Setup

ContactsCraft is a pure-Rust workspace (`edition = "2024"`, `resolver = "3"`). Install a current stable Rust toolchain via [rustup](https://rustup.rs/).

### Run the Desktop App
```bash
cargo run -p contactscraft
```

### Run the Headless CLI / MCP Server
```bash
cargo run -p contactscraft-cli -- --help
```

### Workspace Layout
- `crates/contactscraft-vcard` — vCard 3.0/4.0, CardDAV XML/group, CSV & LinkedIn CSV codecs, deterministic Smart Fill parser.
- `crates/contactscraft-core` — Canonical models, E.164 normalization, Union-Find dedup & hygiene, Smart Views, mass-deletion guard (`> 25`), 90-day Trash, GFS `.vcf` snapshots, redacted audit diffs.
- `crates/contactscraft-sync` — Async provider adapters (Google People API, Apple iCloud CardDAV, Microsoft 365 Graph) and 3-way baseline `HubSyncEngine`.
- `crates/contactscraft-macos` — Isolated macOS-only `Contacts.framework` adapter.
- `crates/contactscraft-engine` — Command-first engine, SQLite WAL persistence, OS keyring credentials, and sandboxed automation roots.
- `crates/contactscraft-ui` — Native `egui` / `craft-ui` desktop views.
- `apps/contactscraft` — Desktop GUI binary.
- `apps/contactscraft-cli` — Headless CLI and sandboxed MCP server.
- `xtask/` — Architectural checks and CI gate runner.

## Running Checks & Tests

Before opening a pull request, run the full workspace verification gate:

```bash
cargo xtask ci
```

This runs `layer-check`, `lint-rules`, `cargo fmt --all -- --check`, `cargo check --workspace --all-targets`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace`.

## Contribution Guidelines
1. **Synthetic Data Only:** All tests, fixtures, and screenshots MUST use 100% synthetic/fake contact data and isolated temporary directories—never real contacts, live OS address books, or local app state.
2. **Never Commit Secrets:** Never commit `.env`, `credentials.json`, `token.json`, `m365_token_cache.json`, or personal `.vcf`/`.csv` exports.
3. **Keep PRs Focused:** Keep changes scoped to a single bug or feature with clear commit messages and updated integration tests (`tests/it/main.rs`) where applicable.
4. **Sync Safety:** Preserve 3-way baseline echo suppression, single-flight sync locking, mass-deletion guards (`> 25`), 90-day Trash retention, and automatic `.vcf` backup snapshots.
