# ContactsCraft — Architecture & Developer Guide

This document covers the internal architecture, multi-provider sync design, local development setup, packaging, and testing for contributors.

## Architecture Overview

ContactsCraft is a pure-Rust (`edition = "2024"`, `resolver = "3"`), local-first desktop application and sync hub with zero cloud relay servers:

- **`crates/contactscraft-vcard`:** Zero-workspace-dependency vCard 3.0/4.0 codec, CardDAV XML/group vCard helpers, CSV & LinkedIn CSV codec, and deterministic Smart Fill signature parser.
- **`crates/contactscraft-core`:** Canonical contact/group models, Work/Personal/Shared isolation, E.164 phone normalization, SHA-256 content hashing, Union-Find deduplication & hygiene detection, Smart Filters, Dry-Run planner, Mass-Deletion guard (`> 25`), 90-day Trash retention, content-deduplicated GFS `.vcf` snapshots, and redacted audit diffs.
- **`crates/contactscraft-sync`:** Async provider adapters (Google People API, Apple iCloud CardDAV, Microsoft 365 Graph API), loopback OAuth2 PKCE listener, and 3-way baseline `HubSyncEngine` with single-flight locking.
- **`crates/contactscraft-macos`:** Isolated macOS-only `Contacts.framework` bridge (`bridge.rs` is the sole module permitted to use `unsafe`, with `// SAFETY:` comments on every block). Skips mirrored cloud containers when direct cloud connectors are enabled.
- **`crates/contactscraft-engine`:** Command-first application engine, SQLite WAL persistence (`hub.db`), OS keyring credential storage, `craft-settings` preferences, and `AutomationRoots` path sandboxing.
- **`crates/contactscraft-ui`:** Native `egui` / `craft-ui` desktop views using `craft-theme` tokens and `craft-i18n` localization keys (`locales/en.tsv`). All state mutations dispatch through `contactscraft-engine` commands.
- **`apps/contactscraft`:** Desktop GUI binary with menu bar / system tray integration and background sync scheduler.
- **`apps/contactscraft-cli`:** Headless CLI and sandboxed MCP server (`contactscraft-cli mcp --automation-read-root <DIR> --automation-write-root <DIR>`).
- **`xtask/`:** Workspace layer checks, lint rules, and full CI gate runner (`cargo xtask ci`).

## Local Persistence

ContactsCraft stores canonical contacts, groups, tombstones, sync tokens, and activity logs in SQLite (`hub.db`), preferences via `craft-settings`, credentials in the OS keyring (or `0600` local fallback), logs under `logs/`, and `.vcf` snapshots under `backups/`:

- **macOS:** `~/Library/Application Support/ContactsCraft`
- **Windows:** `%LOCALAPPDATA%\ContactsCraft`
- **Linux:** `${XDG_DATA_HOME:-~/.local/share}/ContactsCraft`

---

## Multi-Provider Expansion Architecture

### Core Sync Guardrails & Invariants
All current and planned connectors must preserve these invariants:
- **Local-First, Zero Cloud Relay:** All provider traffic flows directly from the user's machine to the provider's official endpoint; credentials stay local.
- **3-Way Baseline State (`source_links`):** Each linked account record stores `remote_id`, `etag`, `content_hash` (`last_synced_hash`), and `avatar_hash` (`last_synced_avatar_hash`). Pulls never overwrite local fields when the remote `etag` or normalized content hash matches the stored baseline; pushes immediately persist updated hashes on success.
- **Single-Flight Sync Lock:** Concurrent UI/background/CLI sync triggers serialize through the SQLite lease so two syncs cannot race on the same baseline.
- **Uniform Sync Modes:** Every account supports `Two-Way`, `Download Only`, and `Upload Only`, with **Download Only** as the safe first-sync default for newly added sources.
- **Naming Hygiene:** Never mention commercial contact manager brand names in code, comments, UI copy, or documentation.

### Connector Onboarding UI (`Sync Sources → + Add Source`)
Account onboarding is standardized into **three reusable UI flows** driven by a single preset registry:

1. **Flow A — Browser OAuth (Existing):**
   - Used for **Google Contacts**, **Microsoft 365**, and optionally **Fastmail (JMAP)**.
   - Runs PKCE (S256) over an ephemeral loopback listener (`http://localhost:<port>/callback` for Google, `http://localhost:<port>` for Microsoft Entra ID).
2. **Flow B — Nextcloud Login Flow v2 (1-Click Browser Sign-In):**
   - User enters only their Nextcloud base URL (e.g., `https://cloud.example.com`).
   - Backend calls `POST {server}/index.php/login/v2`, launches the returned `login` URL in the system browser, and polls `POST /index.php/login/v2/poll` (up to 20 minutes) until HTTP `200` returns `{ server, loginName, appPassword }`.
   - UI shows a *"Waiting for browser approval…"* state, runs CardDAV discovery, and lets the user choose which address books to sync.
   - On account disconnect, backend revokes the scoped app password via `DELETE /ocs/v2.php/core/apppassword`.
3. **Flow C — Preset-Driven CardDAV Modal (Generalizes Apple iCloud):**
   - Shared modal powering **Apple iCloud**, **Yahoo**, **Infomaniak (kSuite)**, **Fastmail**, **Mailbox.org**, **Posteo**, and **Custom CardDAV** (covering Radicale, Baïkal, SOGo, Synology, ownCloud, etc.).
   - Pre-fills and hides the discovery URL behind an *"Advanced: Server URL"* toggle for named presets (visible by default for Custom CardDAV).
   - Displays provider-specific username hints (e.g., `"Yahoo Email"` vs. `"Infomaniak ID (e.g., AB12345)"`) alongside a direct deep-link button and 2-step checklist to the provider's App Password page.
   - Runs a **Test & Discover** step before saving: enumerates address books, auto-flags non-writable collections as **Pull-Only**, and defaults new accounts to **Download Only** on first sync.

### Generic CardDAV Engine Design (`CardDavPreset` & Protocol Invariants)
Rather than maintaining separate proprietary connectors per CardDAV provider, the Apple iCloud connector will be refactored into a shared RFC 6352 CardDAV engine in `contactscraft-sync` (extractable to `craft-dav` / `contactscraft-vcard` where reusable):

- **Provider Preset Configuration (`CardDavPreset`):**
  - `id`: `"icloud"`, `"yahoo"`, `"nextcloud"`, `"infomaniak"`, `"fastmail"`, `"mailbox_org"`, `"posteo"`, `"custom_carddav"`
  - `display_name`: Human-readable provider label
  - `discovery_url`: Default base or `/.well-known/carddav` URL
  - `auth_flow`: `AppPassword | NextcloudLoginV2 | Basic`
  - `group_mode`: `VCardGroup | Categories | None`
  - `supports_sync_collection`: Whether RFC 6578 `REPORT sync-collection` is enabled by default
  - `app_password_help_url`: Deep-link URL to the provider's app-password management page
  - `username_placeholder`: Provider-specific login hint
- **Dual Group Model Support (`GroupMode`):**
  - `VCardGroup`: Separate group vCards using `KIND:group` / `X-ADDRESSBOOKSERVER-KIND:group` and `X-ADDRESSBOOKSERVER-MEMBER` (Apple iCloud).
  - `Categories`: Per-contact `CATEGORIES` tag property inside each person's vCard (Nextcloud, SabreDAV, Infomaniak, Fastmail, Mailbox.org, Posteo).
  - `None`: Contacts-only sync for servers with unreliable group sync (Yahoo default).
- **Discovery Cascade & Read-Only Privilege Detection:**
  - Resolve `/.well-known/carddav` → `PROPFIND` `current-user-principal` → `addressbook-home-set` → enumerate address books.
  - Inspect DAV `current-user-privilege-set` on every discovered collection and automatically mark non-writable collections (e.g., Nextcloud 27+ System Address Book) as **Pull-Only** so push cycles never enter error loops.
- **Delta Sync with ETag Fallback:**
  - Prefer RFC 6578 `REPORT sync-collection` (`sync-token`) where supported.
  - Gracefully fall back to full `PROPFIND` + ETag diffing when a server does not support `sync-collection` or returns `403`/`412` on an expired sync token.
- **Lossless vCard Round-Tripping & Conflict Safety:**
  - Preserve unrecognized `X-*` properties and original vCard UIDs on `source_links` and re-emit them on `PUT` updates.
  - Send `If-Match: "<etag>"` on `PUT` updates so concurrent remote edits surface cleanly as conflicts rather than silent overwrites.
- **Yahoo-Specific Hardening:**
  - Guard against malformed `/.well-known/carddav` redirects on `carddav.address.yahoo.com`.
  - Default `group_mode` to `None`.
  - Apply exponential backoff on transient `5xx` responses.

### Future Native Protocols (Post-CardDAV)
- **JMAP for Contacts (RFC 9610 / JSContact RFC 9553):** Planned native JSON connector in `contactscraft-sync` for **Fastmail** and **Stalwart Mail Server** using batched JMAP calls and state-token delta sync.
- **Proton Contacts (Decoupled Research Track):** Kept separate from CardDAV/JMAP due to proprietary E2EE and local OpenPGP decryption/signature requirements; will be evaluated as either an isolated local bridge/sidecar or a direct Rust OpenPGP adapter.

---

## Contact Enrichment & MCP Integration Architecture

### Guardrails & Non-Destructive Suggestion Store
- **Zero-Cost, Local-First Constraint:** Enrichment never depends on paid B2B APIs (Apollo, Clearbit, People Data Labs), unauthenticated SERP scraping, bundled GGUF model weights (`mistralrs` / `llama-cpp-2`), or OS-specific AI FFI bridges (Apple `FoundationModels`, Windows `Phi Silica`).
- **Separate `enrichment_suggestions` Table:** Enriched attributes are written to a dedicated SQLite table in `hub.db` rather than mutating canonical contacts directly:
  - Columns: `id`, `contact_id`, `field`, `suggested_value`, `source`, `confidence`, `fetched_at`, `status` (`pending | accepted | dismissed`).
  - Pending suggestions render as inline ghost suggestions in the contacts table and inspector; accepting a suggestion dispatches a normal `UpdateContact` command so audit diffs and 3-way sync baselines stay intact.
- **30-Day SQLite Lookup Caches:** Corporate domain metadata/favicons and Gravatar public JSON lookups (`https://gravatar.com/<sha256_lowercase_email>.json`) cache both hits and `404` misses in SQLite for 30 days with short HTTP timeouts.

### Enrichment Sources & Delegation Layers
1. **Deterministic Local Inference (`contactscraft-core`):** Cross-contact email domain propagation (excluding consumer domains like `gmail.com`, `icloud.com`, `outlook.com`, `yahoo.com`) to infer missing `Company`, `Work Address`, or phone formatting, alongside E.164 normalization and `> 0.90` fuzzy duplicate flagging.
2. **Public Metadata Lookups:** On-demand corporate domain `<title>` / OpenGraph / favicon fetch and Gravatar SHA-256 JSON lookup.
3. **MCP Tool Delegation (`contactscraft-cli`):** Extend the existing sandboxed `stdio` MCP server (and add an opt-in local Streamable HTTP `/mcp` endpoint) exposing `search_contacts`, `get_contact`, `create_contact`, `update_contact`, `add_to_group`, `get_enrichment_context`, and destructive-annotated `delete_contact` while strictly preserving `--automation-read-root` and `--automation-write-root` enforcement.
4. **Opt-In Local HTTP LLM & BYOK Search (Phase 2):**
   - Non-blocking startup probe for local OpenAI-compatible HTTP runtimes (Ollama `:11434`, LM Studio `:1234`, Microsoft Foundry Local) using strict JSON-schema structured output (`temperature: 0`) for messy signature parsing and borderline duplicate adjudication (`0.65–0.85`).
   - Optional user-supplied free-tier search keys (TinySearch, Brave Search API) or self-hosted SearXNG URL for manually triggered `(Title, Company)` autosuggest queries (`"<Full Name>" "<Company Domain>" site:linkedin.com/in`).

---

## Data Origin, Provider Capabilities & Egress Architecture (Planned)

*Design notes for Milestones 3, 4, 7, and 8 in [ROADMAP.md](../ROADMAP.md). Nothing in this section is shipped yet.*

### Origin Tags (Milestone 3)
- **Record level:** each contact stores an origin class (extending the existing Work/Personal/Shared isolation in `contactscraft-core`) plus the set of source accounts that contributed to it.
- **Field level:** a `field_origins` table (`contact_id`, `field_path`, `source_account_id`, `origin_class`, `first_seen_at`) records where each value came from.
- **Merge rule:** a merged contact takes, per field, the strictest origin of the values it keeps; its record-level origin is the strictest of its fields. Union-Find merges, `merge_all_exact`, conflict resolution, and accepted proposals all go through this rule in `contactscraft-core`, so no merge path can move a restricted value into an unrestricted contact.

### Provider Capability Model (Milestone 3)
Each connector declares `ProviderCapabilities { read: bool, write: Full | ProposeOnly | None, can_export: bool }`:
- `Full` — today's two-way connectors (Google, iCloud, Microsoft 365, Local macOS Contacts, CardDAV presets).
- `ProposeOnly` — reference providers (Milestone 8): pulls are normal; outbound changes become `proposals` rows that the user reviews before anything is sent. Delete is never offered.
- `None` — read-only directory providers (Milestone 6).

The `HubSyncEngine` planner, Dry-Run Preview, and inspector read these capabilities instead of provider-specific checks. Data from an account whose `can_export` is false is never planned for push to any other account.

### Egress Gate (Milestone 3)
A single `contactscraft-engine` function decides every outbound move of contact data:

```text
egress_check(action, contacts, fields, policy) -> Allow | AllowRedacted(fields) | Deny(reason)
action ∈ { SyncPush(account), Export(format), Print, Qr, Clipboard, Mcp(tool) }
```

- Inputs are the record/field origins, the target's capabilities, user settings, and (Milestone 7) managed policy.
- `Deny` reasons are translated, shown in the GUI, and returned as structured errors in CLI and MCP results—never a silent drop.
- An `xtask lint-rules` check flags exporter, clipboard, and push calls made outside the gate.

### Proposals Queue (Milestone 4)
`proposals` replaces the planned `enrichment_suggestions` table: `id`, `contact_id`, `target_account_id` (null for local-only suggestions), `kind` (`enrich | update | invalidate | create`), `field`, `base_value_hash`, `proposed_value`, `source`, `confidence`, `created_at`, `status` (`pending | accepted | dismissed | sent | rejected`). Accepting a local suggestion dispatches a normal `UpdateContact` command; accepting a `ProposeOnly` proposal sends it to the target and records the response in Activity. `base_value_hash` lets the engine drop a proposal whose underlying value changed since it was made.

### Retention & Secure Purge (Milestone 3)
- Optional SQLCipher encryption of `hub.db`, keyed from the OS keyring.
- Snapshot sets are kept per origin class with their own GFS schedules; restricted-origin data is excluded from Unified snapshots.
- `purge_origin` removes an origin's contacts, field values, Trash entries, Activity diffs, and snapshots, then runs `secure_delete` + `VACUUM`. Per-origin snapshot files are encrypted with their own key, which the purge destroys (crypto-shredding), because overwriting files is not reliable on SSDs.

### Managed Policy (Milestone 7)
- Sources: macOS managed preferences, Windows Group Policy / registry, Linux root-owned policy file. Policy is read at startup and on change.
- Effective setting = the stricter of managed policy and user setting, computed in one place in `contactscraft-engine` and fed to the egress gate.
- Managed keys cover export/print/QR/clipboard, personal-account sign-in, MCP mode, network enrichment, allowed tenants and account domains, offline-expiry window, updater channel, and audit-export path.

---

## Development Setup

### Prerequisites
- **Rust 1.95+** (`rustup`)
- **macOS Xcode Command Line Tools** (for `contactscraft-macos` `Contacts.framework` bindings on macOS)

### Run & Verify

```bash
# Run the full workspace CI gate (layer-check, lint-rules, fmt, check, clippy -D warnings, tests)
cargo xtask ci

# Run the desktop app in dev mode
cargo run --bin contactscraft

# Run the headless CLI / MCP server
cargo run --bin contactscraft-cli -- --help
```

All integration tests (`tests/it/main.rs` per crate) use 100% synthetic contact fixtures and isolated temporary directories.

### Local QA & Testing Tools (`dev/`)

For hands-on UI/UX testing and end-to-end CardDAV verification without touching real accounts:

```bash
# Launch ContactsCraft with an isolated /tmp/cc-demo hub (20 synthetic contacts,
# 3 duplicate clusters, hygiene fixtures, groups, avatars, and backup snapshot)
./dev/run-demo.sh

# Start a local Radicale CardDAV test server on http://127.0.0.1:5232 (demo / demo)
./dev/carddav/run-local.sh
# (Or with Docker: docker compose -f dev/carddav/docker-compose.yml up -d --build)

# Seed synthetic contacts (supports --stress <N> and --conflict for live QA)
./dev/carddav/seed.sh

# Run the 7-stage live CardDAV two-way sync smoke test (pull, idempotency, photo,
# KIND:group, 3-way conflict, mass-deletion guard >25, and cleanup)
CONTACTSCRAFT_CARDDAV_BASE_URL=http://127.0.0.1:5232 \
  cargo run -p contactscraft-engine --example carddav_smoke

# Capture 16 Light & Dark 1280x840 UI snapshots into /tmp/cc-snapshots
./dev/take-snapshots.sh
```

See [dev/carddav/README.md](../dev/carddav/README.md) for full local CardDAV setup details.

### Packaging & Signing macOS Builds

For local development (signs with an installed Developer ID / Apple Development identity if available, or ad-hoc `-`):

```bash
./scripts/package-macos.sh
```

For signed and Apple-notarized release artifacts (enforced by `.github/workflows/release.yml` on `v*` tags):

```bash
./packaging/macos/package.sh --require-developer-id 0.3.1
./packaging/macos/dmg.sh --require-notarized 0.3.1
./packaging/macos/verify.sh --require-notarized 0.3.1
```

On tagged release builds, CI **fails fast** if any of the 6 required Apple secrets (`MACOS_CERT_P12`, `MACOS_CERT_PASSWORD`, `APPLE_SIGN_IDENTITY`, `APPLE_ID`, `APPLE_APP_SPECIFIC_PASSWORD`, `APPLE_TEAM_ID`) are missing, signs inside-out with Hardened Runtime + timestamps + `packaging/macos/entitlements.plist`, notarizes and staples **both** `ContactsCraft.app` and the `.dmg`, and runs strict `codesign`, `stapler validate`, and `spctl` checks before uploading release assets.
