<p align="center">
  <img src="assets/app-icon/hicolor/64x64/apps/contactscraft.png" alt="ContactsCraft Icon" width="64" height="64" />
</p>

<h1 align="center">ContactsCraft</h1>

<p align="center">
  <strong>Stop juggling scattered address books. Unify your contacts in one clean, private hub.</strong><br/>
  Free, open-source contact management &amp; sync for Google, Microsoft 365, Apple iCloud, Yahoo, Nextcloud, CardDAV, and macOS — no subscriptions, no cloud relays, and no vendor lock-in.
</p>

<p align="center">
  <a href="https://github.com/TheronSmash/ContactsCraft/actions/workflows/ci.yml"><img src="https://github.com/TheronSmash/ContactsCraft/actions/workflows/ci.yml/badge.svg" alt="CI Status" /></a>
  <a href="https://github.com/TheronSmash/ContactsCraft/releases/latest"><img src="https://img.shields.io/github/v/release/TheronSmash/ContactsCraft?display_name=tag&sort=semver" alt="Latest Release" /></a>
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-blue" alt="License: MIT / Apache-2.0" /></a>
  <a href="https://github.com/sponsors/TheronSmash"><img src="https://img.shields.io/badge/Sponsor-GitHub%20Sponsors-ea4aaa?logo=githubsponsors&amp;logoColor=white" alt="Sponsor ContactsCraft on GitHub" /></a>
  <img src="https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux-slate" alt="Platforms: macOS, Windows, Linux" />
</p>

<p align="center">
  <a href="https://contactscraft.app"><strong>Website</strong></a> &nbsp;&middot;&nbsp;
  <a href="#getting-started"><strong>Download Desktop App</strong></a> &nbsp;&middot;&nbsp;
  <a href="#screenshots"><strong>Screenshots</strong></a> &nbsp;&middot;&nbsp;
  <a href="#why-free-open-source--local-first"><strong>Compare</strong></a> &nbsp;&middot;&nbsp;
  <a href="docs/USER_GUIDE.md"><strong>User Guide</strong></a>
</p>

<p align="center">
  <img src="docs/images/contactscraft-demo.gif" alt="ContactsCraft Walkthrough" width="880" />
</p>

---

## Your Whole Network, Unified &amp; Always in Sync

Most people have contacts fragmented across work email, personal Gmail, iCloud, and an old phone backup—with half-updated phone numbers, duplicate cards, and mismatched lists. **ContactsCraft** brings every account together into **one unified source of truth** right on your computer:

- **Unify Every Account into One Master List** — Bring together up to 5 accounts each from **Google Contacts**, **Microsoft 365 / Outlook.com**, **Apple iCloud**, **Yahoo**, **Nextcloud** (1-click Login Flow v2), and generic **CardDAV** servers (`Fastmail`, `Infomaniak`, `Mailbox.org`, `Posteo`, `Custom`) — plus **Local macOS Contacts** — without switching tabs or losing track of where someone lives.
- **Keep Work &amp; Personal Strictly Separate** — Tag any mix of accounts and contacts as **Work**, **Personal**, or **Shared**, and scope syncs to specific **Groups &amp; Lists** so corporate directories never leak into personal address books (or vice versa).
- **Edit Once, Stay Updated Everywhere** — Update a phone number, job title, photo, or group once and let ContactsCraft keep your connected accounts in sync—with **Two-Way**, **Download Only**, or **Upload Only** control per account.
- **90-Day Trash &amp; Mass-Deletion Guards** — Recover deleted contacts for up to **90 days** in **Trash**, with an automatic **Mass-Deletion Guard** review modal (`> 25` contacts), multi-account bulk-delete warnings, and an expandable **Activity Log** with local timestamps, **Changes only** filtering, and redacted field-level diffs.
- **Eliminate Duplicates &amp; Messy Formatting** — Automatically find exact and look-alike duplicates, preview merged results side-by-side, batch-merge exact matches in one click, and clean up formatting from the dedicated **Hygiene Fixes** view.
- **Never Lose a Contact Again** — Every sync, merge, and bulk edit is protected by automatic per-source and unified `.vcf` snapshots with Grandfather–Father–Son retention (3 days all, 30 days daily, 12 months monthly) and one-click restore.
- **100% Private, Native Rust Desktop App** — Built in pure Rust with cross-process-safe SQLite WAL storage and OS keyring credentials. Your contacts, photos, and backups never pass through third-party servers.

---

## Power-User Tools Included

- **Inline Editing, Undo/Redo &amp; Bulk Field Editing** — Edit text fields directly in the table, undo/redo edits (`⌘Z` / `⇧⌘Z`), or select multiple contacts to batch-update Company, Title, Workspace Separation, Pin status, Groups, or Notes in one action—with an automatic `.vcf` backup saved before changes apply.
- **3-Way Conflict Resolution &amp; Per-Contact Sync Health** — Resolve simultaneous local/remote edits side-by-side (**Keep Local**, **Keep Remote**, or **Pick Field-by-Field**) and inspect linked providers, status pills, and 1-click single-contact **Re-sync** right in the inspector.
- **Rich Contact Cards, Quick Actions &amp; vCard QR Codes** — Store nicknames, pronouns, phonetic names, birthdays/anniversaries, relationships, URLs, and custom fields; trigger 1-click email, call, SMS, FaceTime, Maps, or **Find on LinkedIn** actions; and share any contact offline via a scannable **vCard QR code**.
- **Menu Bar / System Tray &amp; Quick Add** — Keep ContactsCraft running quietly in your macOS Menu Bar or Windows/Linux System Tray with per-account scheduled background sync, one-click **Sync Now**, and **Quick Add** via Smart Fill.
- **Unified Groups, Custom Smart Filters &amp; Flexible Exports** — Sync groups across Apple Lists, Google Labels, and Microsoft Categories; build rule-based **Smart Views**; and export `.vcf`, `.csv`, **`.ics` birthday/anniversary calendars**, **printable contact lists**, or **3-column mailing labels**.
- **Smart Fill &amp; Guided Imports** — Paste raw email signatures or text into **Smart Fill** (available from **+ New** or the Menu Bar) to extract fields, or import `.vcf` (including vCard 3.0 `LABEL` addresses), `.csv` (with spreadsheet formula neutralization on export), and LinkedIn `Connections.csv` files without dropping similarly named contacts that have distinct emails or phones.
- **Customizable Table &amp; Density** — Drag-to-reorder, sortable, filterable, and resizable columns, **Comfy** and **Compact** row spacing, and an A–Z jump bar.
- **Keyboard-First, Themeable &amp; AI/MCP Ready** — Instant search (`⌘K` / `/`), quick-create (`n`), **Light / Dark / Auto** themes, and a companion headless CLI + sandboxed **40-tool MCP server** (`contactscraft-cli mcp` over `stdio` or hardened loopback HTTP `--http-bind 127.0.0.1:<port>`) with standard tool safety annotations.

---

## Screenshots

| All Contacts & Inspector | Merge & Fix (Duplicates & Cleanup) |
| :---: | :---: |
| <img src="docs/images/contacts-workspace.png" alt="ContactsCraft Workspace & Inspector" width="430" /> | <img src="docs/images/merge-and-fix.png" alt="ContactsCraft Merge & Fix Modal" width="430" /> |

| Dashboard & Data Hygiene | Sync Sources |
| :---: | :---: |
| <img src="docs/images/dashboard.png" alt="ContactsCraft Dashboard" width="430" /> | <img src="docs/images/sync-sources.png" alt="ContactsCraft Sync Sources" width="430" /> |

---

## Supported Accounts

| Provider | Sync Modes | Highlights |
| :--- | :--- | :--- |
| **Google Contacts** | Two-Way, Download Only, Upload Only | Direct browser sign-in, photos, labels, multi-account (up to 5) |
| **Microsoft 365 / Outlook.com** | Two-Way, Download Only, Upload Only | Direct browser sign-in, photos, categories, multi-account (up to 5) |
| **Apple iCloud** | Two-Way, Download Only, Upload Only | Direct iCloud sync with app-specific password, photos, groups |
| **Yahoo** | Two-Way, Download Only, Upload Only | Dedicated Yahoo card &amp; App Password setup, automatic retry on transient `5xx` errors |
| **Nextcloud** | Two-Way, Download Only, Upload Only | 1-click Login Flow v2 browser sign-in, prefers writable addressbooks, revokes app password on disconnect |
| **Other Email / Server (CardDAV)** | Two-Way, Download Only, Upload Only | Presets for **Fastmail**, **Infomaniak (kSuite)**, **Mailbox.org**, **Posteo**, and **Custom Server** (`/.well-known/carddav`, `CATEGORIES` groups, read-only privilege guard) |
| **Local macOS Contacts** | Two-Way (iCloud / On My Mac), Pull-Only (mirrored accounts) | Native `Contacts.framework` integration; automatically skips mirrored Google, Exchange, and iCloud containers when direct cloud connectors are active |

> **Tip for First-Time Sync:** Start new accounts in **Download Only** mode if you want to inspect your imported contacts and backups before enabling **Two-Way Sync**.

> **Google & Microsoft 365 OAuth Note:** Shared public OAuth app verification is still in progress. In standalone builds, expand **Advanced: Custom OAuth App Config** when connecting Google or Microsoft 365 to enter your own Client ID (and Client Secret for Google), or place a `.env` file in your app data folder (`~/Library/Application Support/ContactsCraft/.env` on macOS).

---

## Why Free, Open-Source & Local-First?

Most multi-account contact sync tools and personal CRM apps lock basic features behind recurring SaaS subscriptions, upload your entire address book to third-party servers, or limit you to a single desktop OS. **ContactsCraft** gives you full control for free under `MIT` / `Apache-2.0`:

| Capability | ContactsCraft (Free & Open Source) | Typical Paid Contact SaaS / Desktop Tools |
| :--- | :--- | :--- |
| **Pricing & Licensing** | **100% Free** (`MIT OR Apache-2.0`), no subscriptions or feature paywalls | Recurring monthly/annual subscription or paid per-version license |
| **Data Privacy** | **Local-only** — contacts, photos, and `.vcf` backups stay on your machine | Often routed through or stored on vendor cloud servers |
| **Multi-Account Sync** | Up to **5 accounts each** for Google, Microsoft 365, iCloud, Yahoo, Nextcloud, and CardDAV + Local macOS | Often capped on free tiers or locked to one platform |
| **Work / Personal Isolation &amp; Scoping** | **Included** — Work/Personal/Shared profiles &amp; per-account group scoping | Rarely supported; accounts often mix together |
| **Bulk Editing** | **Included** — Batch-edit Company, Title, Profile, Pin, Groups &amp; Notes with auto-backup | Often limited or missing on web/desktop clients |
| **Merge &amp; Fix** | **Included** — exact &amp; fuzzy matching, field-level preview, batch Merge All, hygiene cleanup | Often gated behind paid tiers or manual-only |
| **Safe Sync Guards &amp; 90-Day Trash** | **Included** — Mass-deletion guard (`> 25`), grouped Activity Log diffs &amp; **90-day Trash** | Rare; deletions often apply silently |
| **Menu Bar / Tray Background Sync** | **Included** — Cross-platform Menu Bar / System Tray with scheduled sync &amp; Quick Add | Often paid or single-OS only |
| **Groups, Filters &amp; Views** | Unified Groups/Labels/Categories, Smart Views, re-orderable columns, Comfy/Compact density | Varies; full customization usually requires paid plan |
| **Backups &amp; Audit Trail** | Automatic GFS `.vcf` snapshots (per-source + unified), 1-click restore, grouped collapsible Activity Log | Limited export or paid-tier undo history |
| **Platforms** | **macOS, Windows & Linux** desktop builds | Often macOS-only or web-only |
| **Cloud Enrichment / Mobile App** | **Not included by design** (no third-party scraping; phones update via iCloud/Google/M365 sync) | Often bundled on paid SaaS plans |

---

## Getting Started

### Download Desktop Releases (macOS, Windows & Linux)
ContactsCraft ships as a standalone native Rust desktop app with zero runtime dependencies—download the latest release directly:

- [**Download Latest Release**](https://github.com/TheronSmash/ContactsCraft/releases/latest)
  - **macOS (`*-macos.zip` / `*-macos.dmg`):** Extract or open the release, move `ContactsCraft.app` to **Applications**, and grant **Contacts** permission when prompted.
  - **Windows (`*-windows.zip`):** Extract the zip and double-click `ContactsCraft.exe`.
  - **Linux (`*-linux.tar.gz`):** Extract the archive and run `./contactscraft`.

### Run from Source (Rust)
```bash
cargo run --release -p contactscraft
```
For headless CLI and sandboxed MCP automation:
```bash
cargo run --release -p contactscraft-cli -- --help
```

> **First-Time Launch Note:** **Windows** builds are not yet signed with an Authenticode certificate—click **More info → Run anyway** if Windows SmartScreen prompts on first launch. On **macOS**, if launching a locally packaged ad-hoc build, right-click `ContactsCraft.app` → **Open** on first run.

*(Developer? See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for running from source, running tests, and building installers.)*

---

## Support ContactsCraft

ContactsCraft is 100% free and open-source with no subscriptions or feature paywalls. If it saves you time or helps keep your address books clean, consider supporting ongoing development, code-signing certificates, and cross-platform maintenance via [**GitHub Sponsors**](https://github.com/sponsors/TheronSmash).

---

## Project & Community

- **Sponsor:** [GitHub Sponsors](https://github.com/sponsors/TheronSmash)
- **User Guide:** [docs/USER_GUIDE.md](docs/USER_GUIDE.md)
- **MCP Automation Setup:** [docs/MCP.md](docs/MCP.md)
- **Architecture, Dev Setup & Tests:** [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- **Roadmap:** [ROADMAP.md](ROADMAP.md)
- **Licenses & Attributions:** Dual-licensed under [LICENSE-MIT](LICENSE-MIT) or [LICENSE-APACHE](LICENSE-APACHE); see [NOTICE](NOTICE).
