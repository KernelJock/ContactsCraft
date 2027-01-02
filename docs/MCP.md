# ContactsCraft MCP Server Setup Guide

ContactsCraft includes a local, sandboxed **Model Context Protocol (MCP)** server (`contactscraft-cli mcp`) over `stdio`. It lets AI assistants such as **Claude Desktop**, **Cursor**, **VS Code**, and **Antigravity** search, organize, deduplicate, parse signatures into, and export your local contacts without uploading your address book to third-party servers.

---

## Security & Sandboxing

- **Explicit File Roots Required:** `contactscraft-cli mcp` **refuses to start** unless both `--automation-read-root` and `--automation-write-root` are provided.
- **No Escape Outside Roots:** `import_file` only reads inside `--automation-read-root`, and `export_file` only writes inside `--automation-write-root` (symlinks escaping the roots, `write_root` itself, and `"."` are rejected).
- **Hardened Loopback HTTP Mode:** When `--http-bind 127.0.0.1:<port>` is enabled, the server rejects non-loopback `Host` headers (`403`), cross-origin `Origin` headers (`403`), and non-`application/json` `Content-Type` headers (`415`), and enforces timeouts and connection limits.
- **Local-First & Safe Mutations:** Destructive tools enforce the same **90-day Trash** and **Mass-Deletion Guard (`> 25` contacts)** invariants as the desktop app, and every activity log entry redacts secrets.
- **MCP Tool Safety Annotations:** Every tool publishes standard MCP `annotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`) so MCP clients can auto-approve read-only queries and prompt before destructive or network-sync actions.

---

## Quick Setup (Copy-Paste Config)

Create two dedicated folders for sandboxed file imports/exports (for example, `~/ContactsCraft-Import` and `~/ContactsCraft-Export`), then add the `contactscraft` entry to your MCP client's configuration file:

### macOS (Desktop App Release)

```json
{
  "mcpServers": {
    "contactscraft": {
      "command": "/Applications/ContactsCraft.app/Contents/MacOS/contactscraft-cli",
      "args": [
        "mcp",
        "--automation-read-root",
        "/Users/YOUR_USERNAME/ContactsCraft-Import",
        "--automation-write-root",
        "/Users/YOUR_USERNAME/ContactsCraft-Export"
      ]
    }
  }
}
```

### Windows (Desktop Release Zip)

```json
{
  "mcpServers": {
    "contactscraft": {
      "command": "C:\\Program Files\\ContactsCraft\\contactscraft-cli.exe",
      "args": [
        "mcp",
        "--automation-read-root",
        "C:\\Users\\YOUR_USERNAME\\ContactsCraft-Import",
        "--automation-write-root",
        "C:\\Users\\YOUR_USERNAME\\ContactsCraft-Export"
      ]
    }
  }
}
```

### Linux (Desktop Release Tarball)

```json
{
  "mcpServers": {
    "contactscraft": {
      "command": "/path/to/contactscraft-cli",
      "args": [
        "mcp",
        "--automation-read-root",
        "/home/YOUR_USERNAME/ContactsCraft-Import",
        "--automation-write-root",
        "/home/YOUR_USERNAME/ContactsCraft-Export"
      ]
    }
  }
}
```

### Optional Flags

- `--db <PATH>` — Point the MCP server at a specific SQLite hub database (defaults to the same OS app data directory used by the ContactsCraft desktop app).
- `--backup-dir <PATH>` — Override the `.vcf` backup snapshot directory.
- `--no-keychain` — Store credentials in an owner-only (`0600`) local `credentials.json` file instead of the OS Keychain (useful for headless or unsigned dev environments).
- `--http-bind <ADDR>` — Optional loopback-only Streamable HTTP `/mcp` listener (e.g., `127.0.0.1:8787`), enforcing `Host`, `Origin`, and `Content-Type: application/json` validation.

---

## Where to Put the Config

- **Claude Desktop (macOS):** `~/Library/Application Support/Claude/claude_desktop_config.json`
- **Claude Desktop (Windows):** `%APPDATA%\Claude\claude_desktop_config.json`
- **Cursor:** `~/.cursor/mcp.json` (or `.cursor/mcp.json` per workspace)
- **VS Code / GitHub Copilot:** `.vscode/mcp.json`
- **Antigravity:** Settings → MCP Servers → Add Custom Server

> **Tip:** You can also copy a pre-filled config directly inside the desktop app under **Help (`?`) → Safety & Shortcuts → AI & Automation (MCP)**.

---

## Available MCP Tools (40)

| Category | Tools |
| :--- | :--- |
| **Health & Activity** | `health`, `list_activity` |
| **Contacts** | `list_contacts`, `get_contact`, `create_contact`, `update_contact`, `patch_contact`, `bulk_update_contacts`, `delete_contact`, `bulk_delete_contacts`, `set_contact_avatar`, `parse_signature` |
| **Groups & Smart Filters** | `list_groups`, `create_group`, `update_group`, `delete_group`, `list_smart_filters`, `save_smart_filter`, `delete_smart_filter`, `evaluate_smart_filter` |
| **Deduplication & Hygiene** | `scan_duplicates`, `merge_contacts`, `merge_all_exact`, `ignore_duplicate_pair`, `scan_hygiene`, `apply_hygiene_fix` |
| **Sync & Conflicts** | `list_accounts`, `sync_preview`, `sync_run`, `list_conflicts`, `resolve_conflict`, `resync_contact` |
| **Trash (90d)** | `list_trash`, `restore_trash`, `purge_trash` |
| **Backups & Files** | `list_backups`, `create_backup`, `restore_backup`, `import_file`, `export_file` |

### Export Formats (`export_file`)

`export_file` writes inside `--automation-write-root` and supports all 5 desktop formats (optionally scoped with `contact_ids`):

- `vcf` — vCard 3.0/4.0 address book
- `csv` — Spreadsheet CSV
- `ics` — Birthday & anniversary calendar events (`.ics`)
- `printable_list_html` — Clean printable contact directory (`.html`)
- `mailing_labels_html` — 3-column printable mailing labels (`.html`)
