# Security Policy & Threat Model

## Local-First Architecture

ContactsCraft is a strictly local-first pure-Rust desktop application and CLI. It operates **zero** hosted backend servers, cloud relays, analytics, or telemetry endpoints.

- **Credential Storage (OS Keychain First):** OAuth refresh tokens, access tokens, and CardDAV app-specific passwords are stored in your operating system's native secret store via the Rust `keyring` crate (**macOS Keychain**, **Windows Credential Manager**, or **Linux Secret Service**). Legacy `credentials.json` files are migrated automatically on launch. On headless systems without an OS secret service, ContactsCraft falls back to an atomic, cross-process-locked owner-only (`0600`) file.
- **Local Contact Database:** Canonical contacts, groups, sync baselines, 90-day Trash tombstones, and redacted activity logs are stored locally in a WAL-mode SQLite database (`rusqlite` bundled SQLite `>= 3.54.1`) with owner-only (`0600`) file permissions on Unix.
- **Automatic Local Backups & Logs:** Pre-sync, pre-merge, and pre-bulk-edit `.vcf` snapshots and rotating runtime logs stay strictly on your local disk under your user application data directory, with owner-only permissions on Unix (`0700` directories, `0600` files).
- **Sandboxed MCP Automation:** `contactscraft-cli mcp` refuses to start unless both `--automation-read-root` and `--automation-write-root` are explicitly supplied, and rejects any file access outside those roots.

---

## 1-Page Threat Model

### Assets Protected
1. **Provider Credentials:** Google/Microsoft OAuth tokens and Apple iCloud app-specific passwords.
2. **Personal Contact Data:** Names, emails, phone numbers, postal addresses, notes, and photos.
3. **Remote Address Books:** Preventing accidental mass deletions or silent field overwrites during multi-provider sync.

### Trust Boundaries & Mitigations
| Boundary | Risk | Mitigation |
| :--- | :--- | :--- |
| **Local Disk / Multi-User Host** | Another local user or process reads stored tokens, contacts, backups, or logs. | Tokens live in OS Keychain / Credential Manager / Secret Service (never inside SQLite or logs). Data/backup/log directories enforce `0700`, and SQLite DB, `.vcf` snapshots, runtime logs, and fallback credential files enforce `0600` permissions on Unix. |
| **Remote Transport (CardDAV / Nextcloud)** | Accidental plaintext HTTP sending Basic Auth credentials or app passwords over a network. | Remote CardDAV and Nextcloud URLs require `https://` (`rustls`). Plaintext `http://` is permitted only for loopback hosts (`localhost`, `127.0.0.1`, `::1`) during local testing. |
| **OAuth Loopback Callback** | Local port interception or CSRF during browser sign-in. | OAuth 2.0 Authorization Code flow with **PKCE (`S256`)**, per-request random `state` validation, ephemeral `127.0.0.1` loopback listener, and automatic shutdown after callback. |
| **Provider Sync & Deletions** | Stale remote state, echo loops, or bulk remote wipes. | 3-way baseline sync (`etag`, `content_hash`, `avatar_hash`), single-flight cross-process SQLite lease, `MASS_DELETE_THRESHOLD` (`> 25`) guard, 90-day Trash retention, and automatic GFS `.vcf` snapshots. |
| **Logs & Diagnostics** | Sensitive tokens or personal details leaked in Activity Log, runtime log files, or exported diagnostics. | All Activity Log field diffs, runtime file logs (`contactscraft.log`), and diagnostics exports pass through `redact_secrets()` before persistence/export; credential structs redact secrets in `Debug`; modal secrets clear on `Esc`/cancel. |
| **Outbound HTTP & Redirects** | SSRF, DNS rebinding, or token leakage via redirects or untrusted URLs in CardDAV, M365, Nextcloud, enrichment, local LLM, or updater requests. | Derived/followed URLs validate scheme and origin before attaching auth headers; custom redirect policies block HTTPS downgrades, cross-origin credential leaks, and redirects on enrichment/local LLM clients; untrusted image decoding enforces `image::Limits`. |
| **Exports & Codec Inputs** | Spreadsheet formula injection in CSV exports or CRLF injection in `.ics` UIDs. | CSV export neutralizes formula-leading cells (`=`, `@`, `\t`, `\r`, non-phone `+`/`-`); `.ics` export strips `\r`/`\n` from UIDs and validates calendar dates. |
| **MCP / External Automation** | Unintended file exfiltration, writes outside allowed paths, or browser CSRF / DNS rebinding against loopback HTTP `/mcp`. | Mandatory `--automation-read-root` and `--automation-write-root` canonicalized path containment checks (rejecting `write_root` itself and `"."`); loopback HTTP `/mcp` validates `Host`, rejects cross-origin `Origin`, requires `Content-Type: application/json`, and enforces request timeouts and concurrency caps. |

### Exact Outbound Network Endpoints
ContactsCraft initiates outbound HTTPS (`rustls`) connections **only** to providers you explicitly configure and enable:
- **Google Contacts:** `https://accounts.google.com`, `https://oauth2.googleapis.com`, `https://people.googleapis.com`
- **Microsoft 365 / Outlook.com:** `https://login.microsoftonline.com`, `https://graph.microsoft.com`
- **Apple iCloud CardDAV:** `https://contacts.icloud.com` (and Apple-returned partition hosts `*.icloud.com`)
- **Yahoo:** `https://carddav.address.yahoo.com`
- **Nextcloud:** User-configured HTTPS Nextcloud server (`/index.php/login/v2`, CardDAV endpoint, and `/ocs/v2.php/core/apppassword` on disconnect)
- **Other CardDAV Servers:** User-configured HTTPS endpoints (`carddav.fastmail.com`, `contacts.infomaniak.com`, `dav.mailbox.org`, `posteo.de:8843`, or custom HTTPS URL)
- **Local macOS Contacts:** No network traffic — communicates locally via macOS `Contacts.framework`.
- **Optional Update Check & Downloads:** `https://api.github.com/repos/TheronSmash/ContactsCraft/releases/latest` (startup check toggleable in Help → About, or manual trigger) and user-initiated GitHub Release asset downloads with SHA-256 verification when a checksum manifest is published
- **Optional Enrichment (Manual Trigger Only):** `https://gravatar.com/<sha256_email>.json`, corporate work-domain homepage (`https://<domain>`, 128 KB cap, 30-day SQLite cache), and opt-in user-supplied BYOK search APIs (`https://api.search.brave.com`, `https://api.tinysearch.dev`, or user-configured SearXNG URL)
- **Opt-In Local-Only Interfaces:** Loopback-only HTTP probes for Ollama (`127.0.0.1:11434`), LM Studio (`127.0.0.1:1234`), or Microsoft Foundry Local (`127.0.0.1:5272`) when enabled, and loopback-only MCP Streamable HTTP (`contactscraft-cli mcp --http-bind 127.0.0.1:<port>`, requiring both `--automation-read-root` and `--automation-write-root`)

No other outbound connections are made.

---

## Contributor & Issue Hygiene

Before opening a pull request, issue, or discussion, verify that you are **not** sharing or committing any personal or sensitive files:

- Never commit `.env`, `.env.*`, `credentials.json`, `token.json`, `m365_token_cache.json`, or `*.db` / `*.sqlite*`.
- Never commit personal `.vcf` exports, LinkedIn or provider `.csv` exports, or unredacted diagnostic logs.
- All automated tests and fixtures MUST use 100% synthetic contact data and isolated temporary directories.
- Redact OAuth client secrets (such as `GOCSPX-...`), access/refresh tokens, email addresses, phone numbers, and real contact names before pasting logs into GitHub issues.

---

## Reporting a Vulnerability

If you discover a security vulnerability in ContactsCraft (such as credential leakage, unsafe file permissions, OAuth redirect/state flaws, or path-sandbox bypasses), **please do not report it in a public GitHub issue**.

Instead, report it privately using **GitHub Security Advisories** (**Security → Advisories → Report a vulnerability** on this repository).

Please include:
1. A clear description of the vulnerability and its potential impact.
2. Minimal steps to reproduce the issue (using synthetic or redacted data only).
3. Affected files, crates, or commit SHA (if known).
4. Any suggested remediation or mitigation, if you have one.

Reports will be acknowledged and triaged promptly. Once a fix is verified, details will be disclosed responsibly alongside the patched release.
