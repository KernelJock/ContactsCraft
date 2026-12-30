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
  5. **Origin is sticky**—every record and field remembers which account it came from, and that origin's restrictions follow it through merges, edits, exports, backups, and automation.
  6. **One door out**—every path that moves contact data off the hub (sync push, export, print, QR, clipboard, MCP) passes through a single engine egress gate, so a restriction added once applies everywhere.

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

### v0.3 — Desktop Polish, Mass-Deletion Guard UX, Website (`contactscraft.app`) & Local QA Tooling (Current)
- **Public Website & Release Distribution:** Launched [contactscraft.app](https://contactscraft.app) on custom domain HTTPS with updated Light-mode product screenshots and GitHub Sponsors integration.
- **Typography, Layout & Copy Polish:** Native medium-weight typography, refined radii/spacing, simplified non-technical provider onboarding copy, dedicated **♥ Sponsor** tab in Help, and **Check for Updates** in Help → About.
- **Activity Log & Mass-Deletion Guard UX:** Full-row expandable Activity Log with **Expand/Collapse All**, **Changes only** filter, local timestamps, and pill diffs; auto-opened Mass-Deletion Guard sync review modal and multi-account bulk-delete impact warnings.
- **Local Dev & QA Suite:** One-command synthetic demo launcher (`dev/run-demo.sh`), local Radicale CardDAV dev server + 7-stage live sync smoke test (`dev/carddav/`), and automated 16-screen Light/Dark UI snapshot runner (`dev/take-snapshots.sh`).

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
   - [x] Pin `rusqlite >= 0.44` (`libsqlite3-sys >= 0.41` / SQLite `>= 3.54`) with owner-only (`0600`) database permissions; database-at-rest encryption (SQLCipher) moved to Milestone 3 as a prerequisite for per-origin secure purge.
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

## Milestone 3: Generic CardDAV Engine, Golden-File Suite, Nextcloud & Data-Origin Foundations *(Next)*

*Unlock the broader privacy and self-hosted ecosystem with one reusable RFC 6352 engine backed by automated protocol fixtures (see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the full design).*

1. **vCard 3.0/4.0 & Provider Golden-File Test Suite (Build First)**
   - Add automated integration fixtures covering CJK/RTL names, multi-line international addresses, E.164 phones, emojis in notes, Apple `X-ABLabel` groupings, unrecognized `X-*` preservation, and 224 KB iCloud photo limits.
2. **Generic CardDAV Engine (RFC 6352) + Provider Presets**
   - Refactor the Apple iCloud connector in `contactscraft-sync` into a shared RFC 6352 engine featuring:
     - `CardDavPreset` registry and dual `GroupMode` support (`VCardGroup` for Apple, `Categories` for SabreDAV/Nextcloud/EU providers, `None` for Yahoo).
     - Discovery cascade (`/.well-known/carddav` → `current-user-principal` → `addressbook-home-set`) and `current-user-privilege-set` automatic read-only (**Pull-Only**) collection detection.
     - RFC 6578 `REPORT sync-collection` delta sync with automatic `PROPFIND` + ETag fallback on unsupported servers or expired tokens (`403`/`412`).
     - Lossless `X-*` vCard round-tripping, original UID preservation on `source_links`, and `If-Match: "<etag>"` conflict safety.
     - Yahoo-specific hardening (malformed `.well-known/carddav` redirect guard on `carddav.address.yahoo.com`, `GroupMode::None` default, exponential backoff on transient `5xx`).
   - Ship the unified **Flow C — Preset-Driven CardDAV Modal** in `Sync Sources → + Add Source` for **Apple iCloud**, **Yahoo**, **Infomaniak (kSuite)**, **Fastmail**, **Mailbox.org**, **Posteo**, and **Custom CardDAV** (Radicale, Baïkal, SOGo, Synology, ownCloud).
3. **Flow B — Nextcloud Login Flow v2 (Sovereign 1-Click Onboarding)**
   - User enters only their Nextcloud base URL; backend calls `POST /index.php/login/v2`, opens the system browser, polls `/index.php/login/v2/poll` (up to 20 minutes), runs discovery, auto-flags non-writable collections (e.g., Nextcloud 27+ System Address Book) as **Pull-Only**, and revokes credentials via `DELETE /ocs/v2.php/core/apppassword` on disconnect.
4. **Data Origin & Provider Capability Model (Schema First)**
   - Record-level and field-level **origin tags** (source account + origin class, extending today's Work/Personal/Shared isolation) persisted in `hub.db`; merges keep the strictest origin per field so a merge can never launder a restricted value into an unrestricted contact.
   - **Provider capability model** declared per connector: `read`, `write` (`Full | ProposeOnly | None`), and `can_export`. Existing connectors declare `Full`; the sync planner, Dry-Run Preview, and UI read capabilities instead of hard-coding provider checks.
5. **Single Engine Egress Gate**
   - One `contactscraft-engine` gate that every outbound path calls—sync push, `.vcf`/`.csv`/`.ics` export, print and mailing labels, vCard QR, clipboard copy, and every MCP tool result—returning *allow*, *allow with redacted fields*, or *deny with a user-visible reason*. Add an `xtask lint-rules` check so new egress paths cannot bypass it.
6. **Database Encryption, Per-Origin Retention & Secure Purge**
   - Optional SQLCipher database-at-rest encryption (pulled forward from Milestone 1) with the key held in the OS keyring.
   - Per-origin backup retention (separate snapshot sets per origin class, each with its own GFS schedule) and a **secure purge** command that removes one origin's records, fields, Trash entries, Activity diffs, and snapshots in one step (crypto-shredding per-origin snapshot keys where possible).
7. **Microsoft 365 Delta Sync & Scale Hardening**
   - Graph delta queries across multiple contact folders, `429`/`Retry-After` throttling with backoff, and synthetic scale tests (10,000+ contacts, multiple folders, throttled responses) gated in `cargo xtask ci`.

---

## Milestone 4: Zero-Cost Enrichment & Local MCP Expansion

*Guardrail: Store all enriched values and outbound change requests in one `proposals` SQLite table (`id`, `contact_id`, `target_account_id`, `kind` (`enrich | update | invalidate | create`), `field`, `base_value_hash`, `proposed_value`, `source`, `confidence`, `created_at`, `status`) and render as inline ghost chips—never mutate synced fields without user approval. This generalizes the earlier `enrichment_suggestions` design so local enrichment and propose-only providers share one review queue.*

1. **V1 — Deterministic Core & MCP Delegation**
   - **Cross-Contact Domain Propagation & Hygiene (`contactscraft-core`):** Standardize E.164 phones (`phonenumber`), normalize casing/company suffixes, flag `> 0.90` fuzzy duplicates (`rapidfuzz`), and infer missing `Company` / `Work Address` from existing contacts sharing non-consumer email domains (excluding `gmail.com`, `icloud.com`, `outlook.com`, `yahoo.com`, etc.).
   - **Work Domain Metadata & Icon Fetcher (`reqwest`, HTML metadata extraction):** Fetch corporate `<title>`, OpenGraph metadata, and favicons/logos on view with a short timeout and 30-day SQLite domain cache.
   - **Gravatar Public JSON Lookup (`sha2`, `reqwest`):** Query `https://gravatar.com/<sha256_lowercase_email>.json` for avatars, display names, job titles, and social URLs with 30-day hit and `404` caching.
   - **Local MCP Server Expansion (`contactscraft-cli` — `rmcp` v3.x + `schemars`):** [x] Sandboxed `stdio` server with 40 annotated tools (v0.3.1, see [docs/MCP.md](docs/MCP.md)). [ ] Add an opt-in local Streamable HTTP (`/mcp`) endpoint, a ranked `search_contacts` tool, and `get_enrichment_context` so users can delegate signature parsing, meeting prep, and cleanup to local or desktop AI assistants at $0 cost.
   - **MCP Redaction & Policy Hooks:** Route every MCP tool result through the egress gate (Milestone 3) so restricted fields are redacted or the call is refused with a clear reason; per-origin MCP modes (`off | read-only | redacted | full`) ready for Milestone 7 policy.
   - **Account Grouping by Email Domain:** Group contacts into organizations by shared non-consumer email domain (reusing domain propagation), with per-organization views, counts, and last-touched dates.
   - **Job-Change Flags:** Flag likely role or employer changes (new email domain in a parsed signature, a work address that stops matching, a provider marking an address invalid) as `proposals` for review, never as silent edits.
   - **Reference CSV Import & Gap Report (Read-Only):** Import a CSV exported from another system as a *reference list* that is never merged into synced data, then report contacts missing from the address book, missing from the reference list, or out of date between the two.
2. **V2 — Opt-In Local Runtime & BYOK Search**
   - **Local HTTP LLM Auto-Detection (`reqwest`):** Non-blocking startup probe for existing local OpenAI-compatible runtimes (**Ollama** `:11434`, **LM Studio** `:1234`, **Microsoft Foundry Local**) using strict JSON-schema structured output (`temperature: 0`) to parse pasted signatures/notes and adjudicate borderline duplicates (`0.65–0.85` score).
   - **Opt-In BYOK Free Search API:** Optional Settings fields for user-supplied **TinySearch**, **Brave Search API**, or self-hosted **SearXNG** URLs to autosuggest `(Title, Company)` on manual trigger.

---

## Milestone 5: Cross-Platform Packaging, Auto-Updates & Distribution

1. **Trusted Cross-Platform Installers & Auto-Updater**
   - Signed and notarized macOS `.dmg`, Windows Authenticode code signing (eliminating SmartScreen warnings), Linux **AppImage** and **Flatpak** builds, and an in-app auto-updater wired to GitHub Releases.
   - Signed builds and a verifiable updater are prerequisites for managed deployments (Milestone 7); the updater must honor a managed setting that disables it or pins a release channel.
2. **Package Managers & Launch Distribution**
   - Publish to **Homebrew Cask** (`brew install --cask contactscraft`), **Winget**, and **Flathub**, positioning ContactsCraft clearly as the desktop command center that keeps iPhone and Android address books clean automatically via cloud sync.

---

## Milestone 6: Next-Gen Protocols & Research Tracks (Post-`v1.0`)

1. **JMAP for Contacts (RFC 9610 / JSContact RFC 9553)**
   - Native Rust JSON JMAP connector in `contactscraft-sync` for **Fastmail** (API Token / OAuth) and **Stalwart Mail Server** with native batching (`ContactCard/get`, `ContactCard/set`, `ContactCard/changes`) and state-token delta sync.
2. **Proton Contacts (Separate Research Track)**
   - Keep Proton Contacts strictly decoupled from standard CardDAV/JMAP due to its proprietary E2EE API and local OpenPGP decryption/signature requirements (`.vcf` import/export remains supported today); evaluate an isolated local sidecar/bridge versus a direct Rust OpenPGP adapter.
3. **Optional Browser / Webmail Helper**
   - Lightweight companion extension to save or look up contacts directly from webmail without leaving the page.
4. **Read-Only Organization Directory Provider (Microsoft Entra ID)**
   - Pull-only connector for the signed-in user's work directory (names, titles, departments, managers, phones) via Microsoft Graph, declared `write: None` and `can_export: false` by default, so colleagues are searchable locally without copying the directory into personal accounts.

---

## Milestone 7: Managed Mode

*Let an organization deploy ContactsCraft on work machines with settings it controls—using the operating system's own device-management channels, with no ContactsCraft server.*

1. **OS-Native Managed Policy**
   - Read policy from macOS managed preferences (configuration profiles), Windows Group Policy / registry (with an ADMX template), and a root-owned Linux policy file.
   - **Stricter only:** managed policy can only narrow what the user may do; a user setting can tighten but never loosen it. Policy covers export, print, QR, and clipboard; whether personal accounts may be added; MCP mode; and network enrichment lookups.
   - Managed settings show as locked with a *"Managed by your organization"* explanation in the GUI, and the same reason in CLI and MCP results.
2. **Tenant & Account Pinning**
   - Restrict work accounts to approved directory tenants and approved account domains; refuse sign-in to anything else.
3. **Offline Expiry**
   - Hide and then purge restricted-origin data when the device has not re-authenticated with that origin's provider within a policy-defined window.
4. **Local Audit Export**
   - Export the Activity Log (sign-ins, syncs, proposals, exports, policy denials) as signed JSON Lines to a path the organization chooses. Nothing is sent anywhere by ContactsCraft itself.

---

## Milestone 8: Reference Providers

*Read contacts from an organization's system of record so a user's address book can be checked against it—without ContactsCraft becoming that system. Reference providers are read-only sources with reviewed, one-way proposals; they are never two-way synced.*

1. **Phase 1 — Read-Only Pull & Gap Report**
   - Pull only the records the signed-in user can already see, using the user's own login so the source system's sharing and field-level permissions apply unchanged.
   - Reference-origin data is tagged at record and field level, excluded from sync to personal or external accounts, and kept under its own retention and secure-purge rules (Milestone 3).
   - Reuse the Milestone 4 gap report against the live source instead of a CSV export.
2. **Phase 2 — Reviewed Proposals (Update & Invalidate)**
   - Send individually reviewed corrections (a changed phone or title, an email marked invalid) one way to the source as proposals, with a Dry-Run Preview and an Activity record. Never delete, never overwrite without review, never push back automatically.
3. **Phase 3 — Reviewed Create Proposals**
   - Propose new records for contacts that exist locally but not in the source, with duplicate checks against the source before anything is sent.

---

## Explicit Non-Goals (Out of Scope)

- **CRM bloat:** Sales pipelines, deals, email campaigns, task trackers, or document storage. Reference providers (Milestone 8) read contacts and propose reviewed contact corrections only; ContactsCraft never manages another system's pipeline, activities, or deals, and never two-way syncs or deletes there.
- **Central management server or telemetry:** Managed mode (Milestone 7) uses the operating system's own device-management channels and local audit export; there is no ContactsCraft admin console and nothing phones home.
- **Cloud infrastructure:** Cloud relay servers, ContactsCraft user accounts, or paid subscriptions.
- **Closed / gated providers:** **Tuta (Tutanota)** (no CardDAV or third-party sync API without an official local bridge) and **Yahoo confidential OAuth app registration** (use guided Yahoo App Passwords over CardDAV instead).
- **Unauthenticated web/SERP scraping:** DuckDuckGo HTML/Lite, Google, Bing, or LinkedIn DOM scraping due to bot/CAPTCHA fragility.
- **Embedded in-app LLM engines:** Bundled GGUF weight downloads (`mistralrs`, `llama-cpp-2`) to avoid binary bloat, GPU build fragmentation, and high RAM overhead.
- **Platform-fragmented OS AI bridges:** Apple `FoundationModels` Swift FFI, Windows `Phi Silica` WinRT, or native Siri/App Intents wrappers.
- **Paid B2B data broker APIs:** Apollo, Clearbit, People Data Labs.
