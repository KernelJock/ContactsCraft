# ContactsCraft Roadmap

## Product Vision & Guardrails

- **Goal:** Become the best free, open-source, local-first, cross-platform (macOS, Windows, Linux) contact manager and multi-provider sync hub—zero cloud relays, zero subscriptions, zero CRM bloat.
- **Architecture:** Pure Rust core (`contactscraft-core`, `contactscraft-vcard`, `contactscraft-sync`, `contactscraft-engine`, `contactscraft-ui`), command-first mutations shared across GUI, CLI, and MCP, and strict sync safety (Dry-Run Preview, field-level Activity diffs, 90-day Trash, GFS `.vcf` snapshots, mass-deletion guards, 3-way baseline sync state, and **Download Only** first-sync defaults).
- **Zero-Cost, Local-First Constraint:** No paid enrichment APIs, no bundled multi-gigabyte LLM weights, no OS-specific AI FFI bridges, and no unauthenticated search-engine scraping.
- **Development Approach:**
  1. **Parallelize external approvals** (Google OAuth & Microsoft MPN verification) from day one so multi-week review queues never block engineering.
  2. **Ship daily-driver UX & schema foundations before protocol refactors**—adding extended vCard fields and golden-file tests *before* refactoring CardDAV avoids touching the vCard codec and `source_links` schema twice.
  3. **Test-first protocol hardening**—every sync refactor is gated by synthetic golden-file fixtures and `cargo xtask ci`.
  4. **Never mutate synced fields silently**—conflict resolution and enrichment suggestions always require explicit user approval.

---

## Completed Milestones

### v0.1 — Local Hub, Multi-Account Sync & Desktop Releases (Python/React Foundation)
- Local-first React + TypeScript SPA backed by a local FastAPI bridge (`v1.0-python-final`).
- Initial connectors for Local macOS Contacts, Apple iCloud CardDAV, Google Contacts, and Microsoft 365, plus Union-Find deduplication, 90-day Trash, and `.vcf` snapshots.

### v0.2 — Pure-Rust Native Desktop, Hardened Multi-Provider Sync, GFS Backups & MCP Automation
- **Pure-Rust Workspace:** Native `egui` / `craft-ui` desktop app (`apps/contactscraft`), headless CLI & sandboxed `stdio` MCP server (`apps/contactscraft-cli`), SQLite WAL persistence, and OS keyring credential storage.
- **Multi-Provider Two-Way Sync:** Google Contacts (People API with `batchUpdateContacts` / `people:batchGet` ETag resolution and rate-limit-aware photo uploads), Apple iCloud CardDAV, Microsoft 365 Graph API, and native Local macOS Contacts (`Contacts.framework` with mirrored cloud container skipping on pull, push, and delete).
- **Backup & Audit Hub:** Per-source + Unified content-deduplicated `.vcf` snapshots with Grandfather–Father–Son retention (3 days all, 30 days daily, 12 months monthly), grouped collapsible Activity Log with per-account breakdowns and redacted field diffs, and Dry-Run Preview with mass-deletion guards (`> 25`).
- **Desktop UX:** Re-orderable columns, inline cell editing across text fields, resizable contact inspector with sticky Save bar, Smart Fill signature parser (including menu bar Quick Add), and dedicated `Hygiene Fixes` navigation.

### v0.3 — Desktop Polish, Mass-Deletion Guard UX, Website (`contactscraft.app`) & Local QA Tooling
- **Public Website & Release Distribution:** Launched [contactscraft.app](https://contactscraft.app) on custom domain HTTPS with updated Light-mode product screenshots and GitHub Sponsors integration.
- **Typography, Layout & Copy Polish:** Native medium-weight typography, refined radii/spacing, simplified non-technical provider onboarding copy, dedicated **♥ Sponsor** tab in Help, and **Check for Updates** in Help → About.
- **Activity Log & Mass-Deletion Guard UX:** Full-row expandable Activity Log with **Expand/Collapse All**, **Changes only** filter, local timestamps, and pill diffs; auto-opened Mass-Deletion Guard sync review modal and multi-account bulk-delete impact warnings.
- **Local Dev & QA Suite:** One-command synthetic demo launcher (`dev/run-demo.sh`), local Radicale CardDAV dev server + 7-stage live sync smoke test (`dev/carddav/`), and automated 16-screen Light/Dark UI snapshot runner (`dev/take-snapshots.sh`).

### v0.4 — Generic CardDAV Engine, Yahoo, Nextcloud Login Flow v2 & Desktop UX Polish
- **vCard & CardDAV Golden-File Suite:** Synthetic integration fixtures for CJK/RTL names, multi-line addresses, Apple `X-ABLabel` groupings, ZWJ emoji notes, unrecognized `X-*` round-tripping, RFC 6578 `sync-collection`, and 224 KB iCloud photo ceilings.
- **Generic RFC 6352 CardDAV Engine:** `GenericCardDavConnector` with `CardDavPreset`, `/.well-known/carddav` discovery, `current-user-privilege-set` read-only detection, `VCardGroup` / `Categories` / `None` group modes, original UID preservation, and `If-Match` conflict safety.
- **First-Class Yahoo & Nextcloud Providers:** Dedicated purple **`Y!`** Yahoo card (zero CardDAV jargon, App Password flow, transient `5xx` retries) and blue three-ring **Nextcloud** card (1-click Login Flow v2 browser authorization, writable addressbook preference, app-password revocation on disconnect), plus repeatable `dev/nextcloud/` Docker environment.
- **Streamlined UI Polish:** 2-step **Add Sync Source** modal, compact hover icon actions without email/phone clipping, consistent phone display formatting, native macOS `⌘K` shortcut hint, left-aligned modal headers, brighter A–Z rail/status bar typography, and initials-only demo avatars.

### v0.5 — Security, Concurrency, Sync Correctness & Performance Hardening (Current)
- **Full Code-Review Remediation (67/67 Findings Across 8 Waves):**
  - **Safety, FFI & Crash Hardening:** Fixed hostile-input UTF-8 slicing panic in `.ics` parsing, added Objective-C autorelease pools on Tokio `spawn_blocking` threads and nullable `defaultContainerIdentifier` handling in `contactscraft-macos`, fixed Google `batchCreateContacts` index shifts and `batchUpdateContacts` per-item status handling, unified `HubSyncEngine` mass-deletion counting, prevented destructive inline `Notes`/`Address` edits, and preserved `PullOnly` in the First-Run Safety Wizard.
  - **Concurrency & Cross-Process Persistence:** Atomic `BEGIN IMMEDIATE` compare-and-merge saves, `load_workspace_with_version()` deferred snapshot+version reads, `retry_on_busy` for concurrent fresh-DB `WAL` initialization (eliminating lost updates across parallel CLI/GUI processes), PID/heartbeat sync leases with RAII `Drop` release, undo stack invalidation on external reload, coordinated credential vault access with `--no-keychain` CLI support, panic-safe logger, and off-thread photo transcoding with `image::Limits`.
  - **Security & Secret Hygiene:** Hardened loopback MCP Streamable HTTP (`Host`, `Origin`, and `Content-Type: application/json` checks, timeouts, and connection limits), rejected `write_root` itself and `"."` in `AutomationRoots`, blocked SSRF and HTTPS-downgrade/cross-origin auth-leak redirects across CardDAV/M365/Nextcloud/enrichment/local LLM/updater, enforced secret redaction in runtime logs and diagnostics plus `Debug` redaction on credential structs, cleared modal secrets on `Esc`, and added CSV formula neutralization and `.ics` CRLF sanitization.
  - **3-Way Sync, Codecs & UI Correctness:** Conflict-safe `409`/`412` remote fetch-and-compare, field clear propagation, incremental pre-create dedupe lookups, Google photo re-upload loop fix and paginated group updates, M365 `PATCH` field clears, CardDAV chunked multiget & malformed-vCard resilience, OAuth loopback stray-request resilience, updater streaming timeout & `.part` cleanup, extended-field hashing/merging/conflict resolution, non-transitive `merge_all_exact`, provider-scoped backup restore, persisted backup prefs, vCard 3.0 `LABEL` & `ADR;LABEL=` parsing, email/phone-aware `import_file` deduplication (no longer dropping similarly named contacts with distinct emails/phones), and Inspector/keyboard-focus/modal layering fixes.
  - **Performance Optimizations:** Index-only table sorting with precomputed keys, 30fps spinner repaint throttle, bounded 512-entry LRU `AvatarCache` with SHA-256 byte fallback, batched `run_command_list` refreshes, zero-alloc nested `Catalog::tr_ctx`, lightweight `HubStore::load_accounts()`, capped `activity_log` (500 rows) and undo history (25), bounded concurrent M365 photo downloads and local LLM probing, CardDAV `O(N+M)` multiget merge, lightweight macOS dedup key scans, and `O(1)`/`O(L)` core dedupe/notes/smart-filter paths.
- **Automated E2E Verification:** Verified against 143 Rust workspace tests plus 17/17 isolated synthetic CLI/MCP HTTP E2E checks (including 5,000-contact `.vcf` import/dedupe/export, parallel CLI creates, file permissions, and HTTP CSRF/sandbox guards).

---

## Parallel Track (Start Immediately): Auth Verification & Launch Ops

*Runs alongside Milestones 1–2 because external vendor review queues take 2–6 weeks.*

1. **Google OAuth Sensitive-Scope Verification (`https://www.googleapis.com/auth/contacts`)**
   - Publish a dedicated public homepage and privacy policy (independent domain, not a raw repo link) disclosing local-only data handling.
   - Record and submit the required English YouTube verification video showing the OAuth consent screen (App Name, OAuth client ID in browser address bar, requested scopes) and end-to-end sync usage.
   - Inject production desktop OAuth credentials at CI build time (PKCE + loopback `127.0.0.1`) while preserving the **Advanced: Custom OAuth App Config** fallback for self-builders.
2. **Microsoft 365 (Entra ID) Publisher Verification**
   - Complete Microsoft Partner Network (MPN) publisher verification on the Azure app registration so work/school accounts connect without an "Unverified Publisher" warning.

---

## Milestone 1: Trust, Security Hardening & First-Run Experience *(v0.2.x)*

*Make ContactsCraft rock-solid, self-explanatory, and safe for first-time users before public launch.*

1. **OS Keychain & Database Security Hardening**
   - [x] Native OS keyring integration across macOS Keychain, Windows Credential Manager, and Linux Secret Service (`keyring` crate) with automatic legacy `credentials.json` migration and owner-only (`0600`) fallback where OS keyrings are unavailable.
   - [x] Pin `rusqlite >= 0.44` (`libsqlite3-sys >= 0.41` / SQLite `>= 3.54`) with owner-only (`0600`) database permissions *(opt-in at-rest encryption moved to Milestone 6 — see evaluation below)*.
   - [x] Expand [SECURITY.md](SECURITY.md) with a concise 1-page **Threat Model** covering token storage, local DB security, and exact outbound network endpoints.
2. **Guided First-Run Safety Wizard**
   - [x] 3-step First-Run Wizard that defaults new accounts to **Download Only**, takes an initial `.vcf` snapshot, previews discovered contacts, and prompts explicitly before enabling **Two-Way Sync**.
3. **Interactive Conflict Resolution & Per-Contact Sync Inspector**
   - [x] Side-by-side **Keep Local / Keep Remote / Pick Field-by-Field** modal when a contact changes on two providers between syncs.
   - [x] Per-contact **Sync Health & Sources** card in the inspector (linked providers, status pills, last pushed time, truncated ETag, read-only reason, and single-contact re-sync).
4. **Repository & Launch Assets**
   - [x] Update [README.md](README.md), [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), [docs/USER_GUIDE.md](docs/USER_GUIDE.md), and [CONTRIBUTING.md](CONTRIBUTING.md) for the pure-Rust workspace layout and retire outdated Python/TypeScript references.
   - [x] Populate updated README screenshot slots (light/dark high-DPI screenshots in `docs/images/` and `website/assets/`).
   - [x] Clarify LinkedIn `Connections.csv` export limitations (name + profile URL matching) in docs.

---

## Milestone 2: Daily-Driver UX, Extended Schema & Popular Needs *(v0.2.x — Implemented)*

*High-ROI everyday features that make ContactsCraft a true daily replacement for stock address books, while establishing the extended vCard schema ahead of the CardDAV refactor.*

1. **One-Click Daily-Driver Quick Actions**
   - [x] Hover and inspector quick actions: `mailto:`, `tel:`, `sms:`, FaceTime, one-click copy email/phone, open address in Maps, and a zero-config **"Find on LinkedIn"** search deep link.
2. **Bulk Edit, Multi-Select Actions & Local Undo/Redo**
   - [x] Multi-select toolbar to assign/remove groups, normalize phone country codes, set company, export selected, or move to Trash in one command.
   - [x] In-session Undo/Redo (`Cmd+Z` / `Ctrl+Z`, `Cmd+Shift+Z` / `Ctrl+Y`) for local edits and merges, complementing 90-day Trash and `.vcf` snapshots.
3. **Filtered Export, Print Polish & vCard QR Handoff**
   - [x] Export any filtered view, group, or selection to `.csv` or `.vcf`, plus printable contact lists and 3-column mailing label sheets (`.html`).
   - [x] One-click **vCard QR Code** modal on any contact for instant desktop-to-phone sharing without a mobile app.
4. **Extended Contact Schema & Smart Groups**
   - [x] Custom key-value fields, relationships (spouse, assistant, manager), birthdays/anniversaries, nicknames, pronouns, phonetic names, and website/social URLs (preserved locally and via lossless `X-*` vCard round-tripping).
   - [x] Local `.ics` Birthday & Anniversary calendar export.
   - [x] User-defined **Smart Groups** with one-click presets (*"Google, not iCloud"*, *"Has Birthday"*, *"Missing Email"*) and extended field rules.

---

## Milestone 3: Generic CardDAV Engine, Golden-File Suite & Nextcloud *(Completed)*

*Unlock the broader privacy and self-hosted ecosystem with one reusable RFC 6352 engine backed by automated protocol fixtures (see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the full design).*

1. **vCard 3.0/4.0 & Provider Golden-File Test Suite (Build First)**
   - [x] Add automated integration fixtures covering CJK/RTL names, multi-line international addresses, E.164 phones, emojis in notes, Apple `X-ABLabel` groupings, unrecognized `X-*` preservation, and 224 KB iCloud photo limits.
2. **Generic CardDAV Engine (RFC 6352) + Provider Presets**
   - [x] Refactor the Apple iCloud connector in `contactscraft-sync` into a shared RFC 6352 engine (`GenericCardDavConnector`) with `CardDavPreset` registry, dual `GroupMode` support (`VCardGroup`, `Categories`, `None`), `/.well-known/carddav` discovery + `current-user-privilege-set` read-only detection, RFC 6578 `sync-collection` delta fallback, original UID preservation, `If-Match` conflict safety, and Yahoo hardening (skip `.well-known/carddav`, `GroupMode::None`, transient `5xx` exponential backoff).
   - [x] Ship the unified **Yahoo** card (purple `Y!` icon, zero CardDAV jargon) and **Other Email / Server** preset-driven modal (`Fastmail`, `Infomaniak (kSuite)`, `Mailbox.org`, `Posteo`, `Custom Server`) in `Sync Sources → + Add Source`.
3. **Flow B — Nextcloud Login Flow v2 (Sovereign 1-Click Onboarding)**
   - [x] User enters only their Nextcloud base URL; backend calls `POST /index.php/login/v2`, opens the system browser, polls `/index.php/login/v2/poll` (up to 20 minutes), runs discovery preferring writable addressbooks over read-only system collections, and revokes credentials via `DELETE /ocs/v2.php/core/apppassword` on disconnect.

---

## Milestone 4: Zero-Cost Enrichment & Local MCP Expansion *(Completed)*

*Guardrail: Store all enriched values in a separate `enrichment_suggestions` SQLite table (`id`, `contact_id`, `field`, `suggested_value`, `source`, `confidence`, `fetched_at`, `status`) and render as inline ghost chips—never mutate synced fields without user approval.*

1. **V1 — Deterministic Core, Public Metadata, BYOK Search & MCP Context**
   - [x] **Cross-Contact Domain Propagation & Hygiene (`contactscraft-core`):** Infer missing `Company` / `Work Address` from existing contacts sharing non-consumer email domains (excluding `gmail.com`, `icloud.com`, `outlook.com`, `yahoo.com`, etc.), alongside E.164 normalization and fuzzy duplicate flagging.
   - [x] **Work Domain Metadata & Icon Fetcher (`contactscraft-sync`):** Fetch corporate `<title>`, OpenGraph metadata, and favicons/logos on demand with a 5-second timeout, 128 KB body cap, and 30-day SQLite domain cache.
   - [x] **Gravatar Public JSON Lookup (`contactscraft-sync`):** Query `https://gravatar.com/<sha256_lowercase_email>.json` for avatars, display names, job titles, and social URLs with 30-day hit and `404` caching.
   - [x] **Opt-In BYOK Free Search API (`contactscraft-sync` + Settings UI):** User-supplied **Brave Search API**, **TinySearch**, or self-hosted **SearXNG** URLs stored in the OS keyring for manually triggered LinkedIn `(Title, Company, URL)` suggestions.
   - [x] **MCP Enrichment Context (`contactscraft-cli`):** Added read-only `get_enrichment_context` tool exposing contact summary, work domain, domain peers, and stored suggestions.
   - [x] **Local Streamable HTTP (`/mcp`) Endpoint:** Opt-in loopback-only HTTP transport (`--http-bind 127.0.0.1:<port>`) alongside existing `stdio` server, enforcing Rule 18 automation roots.
2. **V2 — Opt-In Local HTTP LLM Runtime**
   - [x] **Local HTTP LLM Auto-Detection (`contactscraft-sync` + Settings UI):** Opt-in non-blocking loopback probe for **Ollama** (`:11434`), **LM Studio** (`:1234`), and **Microsoft Foundry Local** (`:5272`) using strict JSON-schema structured output (`temperature: 0`) for signature parsing and advisory borderline duplicate adjudication.

---

## Milestone 5: Cross-Platform Packaging, Auto-Updates & Distribution

1. **Trusted Cross-Platform Installers & Auto-Updater**
   - [x] Fail-fast macOS Developer ID signing, notarization, and stapling verification in CI (`release.yml` + `packaging/macos/verify.sh --require-notarized`) so ad-hoc builds cannot ship on release tags.
   - [ ] Windows Authenticode code signing with fail-fast verification (`signtool verify /pa`) to eliminate SmartScreen warnings.
   - [ ] Linux **AppImage** and **Flatpak** builds alongside `.tar.gz` with SHA-256 release checksums.
   - [x] In-app auto-updater wired to GitHub Releases with platform asset selection, streaming SHA-256 verification (when a checksum manifest is published), header update pill, and native OS installer handoff (toggleable startup check in Help → About).
2. **Package Managers & Launch Distribution**
   - [ ] Publish to **Homebrew Cask** (`brew install --cask contactscraft`), **Winget**, and **Flathub**, positioning ContactsCraft clearly as the desktop command center that keeps iPhone and Android address books clean automatically via cloud sync.

---

## Milestone 6: Next-Gen Protocols & Research Tracks (Post-`v1.0`)

1. **JMAP for Contacts (RFC 9610 / JSContact RFC 9553)**
   - Native Rust JSON JMAP connector in `contactscraft-sync` for **Fastmail** (API Token / OAuth) and **Stalwart Mail Server** with native batching (`ContactCard/get`, `ContactCard/set`, `ContactCard/changes`) and state-token delta sync.
2. **Proton Contacts (Separate Research Track)**
   - Keep Proton Contacts strictly decoupled from standard CardDAV/JMAP due to its proprietary E2EE API and local OpenPGP decryption/signature requirements (`.vcf` import/export remains supported today); evaluate an isolated local sidecar/bridge versus a direct Rust OpenPGP adapter.
3. **Optional Browser / Webmail Helper**
   - Lightweight companion extension to save or look up contacts directly from webmail without leaving the page.
4. **Opt-In At-Rest Encryption (SQLCipher + Encrypted Backups)**
   - Optional user-enabled SQLCipher encryption for `hub.db` paired with encrypted `.vcf` snapshot archives *(deferred post-`v1.0`: OS full-disk encryption — FileVault, BitLocker, LUKS — covers standard threat models, and encrypting `hub.db` alone while `.vcf` snapshots remain plaintext would leave an incomplete boundary)*.
5. **Managed Policy / MDM DLP Controls (Zero Vendor SDKs)**
   - Optional read-only IT policy file pushed via standard MDMs (Jamf Pro, Intune, Kandji, GPO) — macOS `/Library/Managed Preferences/com.contactscraft.app.plist` or `/Library/Application Support/ContactsCraft/policy.json`, Windows `%ProgramData%\ContactsCraft\policy.json` (or `HKLM\SOFTWARE\Policies\ContactsCraft`), Linux `/etc/contactscraft/policy.json`. Enforced centrally in `contactscraft-engine` across GUI, CLI, and MCP: sync direction locks (e.g., force `PullOnly`), provider allowlists, export locks (`allow_export = false`), external enrichment locks, and auto-update locks (`allow_auto_update = false`). No Jamf or Intune SDK dependencies required.

---

## Explicit Non-Goals (Out of Scope)

- **CRM bloat:** Sales pipelines, email campaigns, task trackers, or document storage.
- **Cloud infrastructure:** Cloud relay servers, ContactsCraft user accounts, or paid subscriptions.
- **Closed / gated providers:** **Tuta (Tutanota)** (no CardDAV or third-party sync API without an official local bridge) and **Yahoo confidential OAuth app registration** (use guided Yahoo App Passwords over CardDAV instead).
- **Unauthenticated web/SERP scraping:** DuckDuckGo HTML/Lite, Google, Bing, or LinkedIn DOM scraping due to bot/CAPTCHA fragility.
- **Embedded in-app LLM engines:** Bundled GGUF weight downloads (`mistralrs`, `llama-cpp-2`) to avoid binary bloat, GPU build fragmentation, and high RAM overhead.
- **Platform-fragmented OS AI bridges:** Apple `FoundationModels` Swift FFI, Windows `Phi Silica` WinRT, or native Siri/App Intents wrappers.
- **Paid B2B data broker APIs:** Apollo, Clearbit, People Data Labs.
