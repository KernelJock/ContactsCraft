# ContactsCraft User Guide

Welcome to **ContactsCraft** — one clean, private address book for your Apple, Google, Microsoft, Yahoo, Nextcloud, and CardDAV contacts.

---

## 1. Getting Started & Connecting Accounts

Open **Sync Sources** in the left sidebar and click **Add Source** (a streamlined 2-step flow: pick your provider, then connect):

- **Google Contacts:** Click **Sign in with Google** and choose your Google account. You can connect up to **5** Google accounts (each appears with its own email address).
- **Microsoft 365 / Outlook.com:** Click **Sign in with Microsoft** and sign in with your Microsoft account (up to **5** accounts).
- **Apple iCloud:** Sign in at [account.apple.com](https://account.apple.com), go to **Sign-In and Security → App-Specific Passwords**, generate a password for ContactsCraft, and enter your Apple ID + that 16-character password.
- **Yahoo:** Generate a one-time **Yahoo App Password** in **Yahoo Account Security → Manage App Passwords**, then enter your Yahoo email and App Password.
- **Nextcloud:** Enter your **Nextcloud Server URL** (for example `https://cloud.example.com`) and click **Sign in with Nextcloud** to authorize automatically in your browser — no manual password needed. Disconnecting the source revokes the app password on Nextcloud automatically.
- **Other Email / Server (CardDAV):** Choose a preset (**Fastmail**, **Infomaniak (kSuite)**, **Mailbox.org**, **Posteo**) or **Custom Server**, then enter your server URL, username/email, and password or app password.
- **Local macOS Contacts (Mac only):** Connects directly to Apple Contacts on your Mac (`iCloud` and `On My Mac`).
  - *Note:* If you also connect Google, Microsoft 365, Apple iCloud, Yahoo, Nextcloud, or CardDAV directly, ContactsCraft automatically skips those mirrored containers inside Local macOS Contacts on pull, push, and delete so you don't get duplicates or conflicts.

---

## 2. Choosing Sync Modes

Each connected account has its own sync mode dropdown:

- **Two-Way Sync (Both ways):** Keeps contacts in sync in both directions.
- **Download Only (One-way pull):** Brings contacts into ContactsCraft without changing or deleting anything in that cloud account. Great when trying ContactsCraft for the first time.
- **Upload Only (One-way push):** Sends your organized ContactsCraft contacts out to that account without pulling changes back.

You can also use the **On/Off switch** on any card to temporarily pause syncing for that account without disconnecting it, or click the **pencil icon** next to an account name to rename it (for example, `Personal Google` or `Work Google`).

- **3-Way Sync Conflicts:** If the same contact changes both locally and in a cloud account between syncs, ContactsCraft never silently overwrites your data. Click the **Conflicts** banner or badge to open the **Conflict Resolution** modal and choose **Keep Local**, **Keep Remote**, or **Pick Field-by-Field** to combine changes cleanly.

---

## 3. Finding Duplicates & Running Hygiene Fixes

1. Click **Duplicates** under **Smart Views** in the left sidebar to review exact and look-alike matches side by side and choose which details to keep.
2. Click **Merge** to combine them cleanly—ContactsCraft automatically creates a `.vcf` backup snapshot before merging.
3. Click **Hygiene Fixes** in the left sidebar to standardize phone numbers, formatting, and incomplete fields in one place.

---

## 4. Inspector, Quick Actions, Smart Filters & Imports

- **Rich Contact Fields & Quick Actions:** Open any contact in the right-hand inspector to edit extended fields—including nicknames, pronouns, phonetic names, birthdays & anniversaries, relationships, website/social URLs, and custom key-value fields. Use 1-click quick actions to send email (`mailto:`), call (`tel:`), message (`sms:`), FaceTime, copy values, open addresses in Maps, or run a **Find on LinkedIn** lookup.
- **1-Click vCard QR Code Sharing:** Click the **QR Code** button in any contact's inspector to generate a scannable vCard QR code so someone can add your contact card straight to their phone camera—no internet required.
- **Per-Contact Sync Health:** Inspect the **Sync Health** card inside a contact's details panel to see every linked provider, live sync status pills, ETag metadata, and trigger a single-contact **Re-sync** on demand.
- **Groups & Custom Smart Filters:** Organize contacts into synced **Groups & Lists** (Google Labels, Microsoft Categories, Apple iCloud Lists) or create rule-based **Smart Filters** (Smart Views) in the left sidebar to dynamically slice contacts by company, profile, missing fields, or custom criteria.
- **Inline Editing & Undo / Redo:** Double-click text cells in the contacts table to edit values directly without opening the full inspector, and use **`⌘Z`** / **`⇧⌘Z`** (or **`Ctrl+Z`** / **`Ctrl+Shift+Z`**) for in-session Undo and Redo.
- **Smart Fill & Menu Bar Quick Add:** Open any contact, click **+ New**, or choose **Quick Add** from the Menu Bar icon, click **Smart Fill**, and paste an email signature or block of contact text to extract name, email, phone, company, and address automatically.
- **Import & Export:** Click **Import / Export** in the top bar to import `.vcf`, `.csv`, or LinkedIn `Connections.csv` files (matched by name and profile URL), or export as **vCard (`.vcf`)**, **CSV (`.csv`)**, **Birthday & Anniversary Calendar (`.ics`)**, **Printable Contact List (`.html`)**, or **3-Column Mailing Labels (`.html`)**.

---

## 5. Display Preferences & Keyboard Shortcuts

Click **Display** in the top bar to customize:
- **Appearance:** `Light`, `Dark`, or `Auto` (matches your system).
- **Name Format:** `First Last` or `Last, First`.
- **Row Spacing:** `Comfy` (with job title/company subtitle) or `Compact` (tight single-line rows to see more contacts at once).
- **Columns & Sort Order:** Drag to reorder columns, show/hide columns, and sort by Name, Company, or Recently Updated.

**Keyboard Shortcuts:**
- `⌘K` or `/` — Focus the search bar
- `n` — Create a new contact
- `⌘Z` / `⇧⌘Z` — Undo / Redo recent contact edits
- `Esc` — Close open dialogs or the contact details panel

---

## 6. Backups, Trash & Activity Log

ContactsCraft automatically saves per-source and unified `.vcf` snapshots before syncs, merges, and bulk edits using Grandfather–Father–Son retention (3 days all, 30 days daily, 12 months monthly).
- Open **Backups** in the left sidebar to browse, download, or restore any snapshot.
- Open **Trash (90d)** to recover deleted contacts for up to 90 days before permanent removal.
- Open **Activity Log** to inspect grouped, local-time sync runs and edits. Click any row with details to expand field-level diffs, use **Expand All / Collapse All**, or toggle **Changes only** to hide no-op syncs.
- Restoring recovers contacts into your local workspace first; your cloud accounts are only updated when you run **Sync**.
- If a bulk delete or sync ever affects more than 25 contacts at once, ContactsCraft's **Mass-Delete Guard** pauses and opens a confirmation review modal showing affected accounts before anything is removed.

---

## 7. AI & Automation (MCP), Updates & Sponsor

- **MCP Server (AI Assistants):** Connect Claude Desktop, Cursor, VS Code, or Antigravity to your local hub using the sandboxed `contactscraft-cli mcp` server. Copy a ready-to-paste config from **Help (`?`) → Safety & Shortcuts → AI & Automation (MCP)** or see [docs/MCP.md](MCP.md).
- **Check for Updates:** Open **Help (`?`) → About** and click **Check for Updates** to check GitHub Releases for a newer version.
- **Support ContactsCraft:** Open **Help (`?`) → ♥ Sponsor** if you'd like to support ongoing open-source development and code-signing costs via GitHub Sponsors.
