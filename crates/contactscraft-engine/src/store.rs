//! SQLite persistence layer (`rusqlite` bundled, WAL mode) plus read-only V1 `hub_state.json` import.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use contactscraft_core::{
    AccountConfig, CanonicalContact, ContactGroup, DeletedContactTombstone, DeletedGroupTombstone,
    EnrichmentField, EnrichmentSource, EnrichmentStatus, EnrichmentSuggestion, IgnoredPairs,
    SmartFilter,
};
use contactscraft_sync::{EnrichmentCacheEntry, HubState, SyncConflict};
use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::commands::{ActivityEvent, EngineError};

/// Summary returned by `HubStore::import_legacy_hub_state_json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyImportSummary {
    pub contacts_imported: usize,
    pub groups_imported: usize,
    pub accounts_imported: usize,
}

/// Persisted snapshot of all workspace data loaded into `Engine`.
#[derive(Debug, Clone, Default)]
pub struct LoadedWorkspace {
    pub hub: HubState,
    pub smart_filters: Vec<SmartFilter>,
    pub ignored_pairs: IgnoredPairs,
    pub activity_log: Vec<ActivityEvent>,
    pub enrichment_suggestions: Vec<EnrichmentSuggestion>,
}

/// SQLite-backed canonical storage engine.
pub struct HubStore {
    conn: Connection,
}

impl std::fmt::Debug for HubStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubStore").finish_non_exhaustive()
    }
}

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS contacts (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS groups (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS smart_filters (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS accounts (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS deleted_contacts (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS deleted_groups (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sync_tokens (
    account_id TEXT PRIMARY KEY,
    token TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS kv_meta (
    key TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS activity_log (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    timestamp TEXT NOT NULL,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sync_lease (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    owner TEXT NOT NULL,
    acquired_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sync_conflicts (
    id TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS enrichment_suggestions (
    id TEXT PRIMARY KEY,
    contact_id TEXT NOT NULL,
    field TEXT NOT NULL,
    suggested_value TEXT NOT NULL,
    source TEXT NOT NULL,
    confidence INTEGER NOT NULL,
    fetched_at TEXT NOT NULL,
    status TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_enrichment_contact ON enrichment_suggestions(contact_id);
CREATE TABLE IF NOT EXISTS enrichment_cache (
    cache_key TEXT PRIMARY KEY,
    payload_json TEXT,
    fetched_at TEXT NOT NULL
);
"#;

impl HubStore {
    /// Open or create a WAL-mode SQLite database at `path` with busy timeout and normal sync.
    pub fn open(path: &Path) -> Result<Self, EngineError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| EngineError::Storage(format!("failed creating db dir: {e}")))?;
        }
        let conn = Connection::open(path)
            .map_err(|e| EngineError::Storage(format!("failed opening sqlite db: {e}")))?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|e| EngineError::Storage(format!("failed setting busy_timeout: {e}")))?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| EngineError::Storage(format!("failed enabling WAL mode: {e}")))?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(|e| EngineError::Storage(format!("failed setting synchronous mode: {e}")))?;
        conn.execute_batch(SCHEMA_SQL)
            .map_err(|e| EngineError::Storage(format!("failed initializing schema: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
        Ok(Self { conn })
    }

    /// Return the bundled SQLite engine version string (e.g. `"3.54.1"`).
    #[must_use]
    pub fn sqlite_version() -> &'static str {
        rusqlite::version()
    }

    /// Return SQLite's monotonic `PRAGMA data_version` counter (increments on external commits).
    pub fn data_version(&self) -> Result<i64, EngineError> {
        self.conn
            .query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
            .map_err(|e| EngineError::Storage(e.to_string()))
    }

    /// Acquire the cross-process single-flight sync lease if unheld or stale.
    pub fn try_acquire_sync_lease(
        &mut self,
        owner: &str,
        now: DateTime<Utc>,
        stale_after_secs: i64,
    ) -> Result<bool, EngineError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        let existing: Option<(String, String)> = match tx.query_row(
            "SELECT owner, acquired_at FROM sync_lease WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ) {
            Ok(pair) => Some(pair),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(e) => return Err(EngineError::Storage(e.to_string())),
        };
        if let Some((cur_owner, cur_ts)) = existing
            && cur_owner != owner
        {
            let is_fresh = DateTime::parse_from_rfc3339(&cur_ts)
                .map(|dt| now.signed_duration_since(dt.to_utc()).num_seconds() < stale_after_secs)
                .unwrap_or(false);
            if is_fresh {
                return Ok(false);
            }
        }
        tx.execute(
            "INSERT INTO sync_lease (id, owner, acquired_at) VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET owner = excluded.owner, acquired_at = excluded.acquired_at",
            params![owner, now.to_rfc3339()],
        )
        .map_err(|e| EngineError::Storage(e.to_string()))?;
        tx.commit()
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(true)
    }

    /// Release the cross-process sync lease if held by `owner`.
    pub fn release_sync_lease(&mut self, owner: &str) -> Result<(), EngineError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        tx.execute(
            "DELETE FROM sync_lease WHERE id = 1 AND owner = ?1",
            params![owner],
        )
        .map_err(|e| EngineError::Storage(e.to_string()))?;
        tx.commit()
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Clear any leftover sync lease (used on desktop app startup after an unclean exit).
    pub fn clear_sync_lease(&mut self) -> Result<(), EngineError> {
        self.conn
            .execute("DELETE FROM sync_lease WHERE id = 1", [])
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Open an isolated in-memory SQLite database (used by tests and default GUI shell).
    pub fn open_in_memory() -> Result<Self, EngineError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| EngineError::Storage(format!("failed opening in-memory db: {e}")))?;
        conn.execute_batch(SCHEMA_SQL)
            .map_err(|e| EngineError::Storage(format!("failed initializing schema: {e}")))?;
        Ok(Self { conn })
    }

    fn load_json_rows<T: DeserializeOwned>(&self, table: &str) -> Result<Vec<T>, EngineError> {
        let sql = format!("SELECT json FROM {table}");
        let mut stmt = self
            .conn
            .prepare(&sql)
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            let text = row.map_err(|e| EngineError::Storage(e.to_string()))?;
            let val: T =
                serde_json::from_str(&text).map_err(|e| EngineError::Storage(e.to_string()))?;
            out.push(val);
        }
        Ok(out)
    }

    /// Load the entire workspace state from SQLite.
    pub fn load_workspace(&self) -> Result<LoadedWorkspace, EngineError> {
        let contacts: Vec<CanonicalContact> = self.load_json_rows("contacts")?;
        let groups: Vec<ContactGroup> = self.load_json_rows("groups")?;
        let accounts: Vec<AccountConfig> = self.load_json_rows("accounts")?;
        let deleted_contacts: Vec<DeletedContactTombstone> =
            self.load_json_rows("deleted_contacts")?;
        let deleted_groups: Vec<DeletedGroupTombstone> = self.load_json_rows("deleted_groups")?;
        let pending_conflicts: Vec<SyncConflict> = self.load_json_rows("sync_conflicts")?;
        let smart_filters: Vec<SmartFilter> = self.load_json_rows("smart_filters")?;

        let mut sync_tokens = BTreeMap::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT account_id, token FROM sync_tokens")
                .map_err(|e| EngineError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|e| EngineError::Storage(e.to_string()))?;
            for row in rows {
                let (k, v) = row.map_err(|e| EngineError::Storage(e.to_string()))?;
                sync_tokens.insert(k, v);
            }
        }

        let ignored_pairs: IgnoredPairs = match self.conn.query_row(
            "SELECT json FROM kv_meta WHERE key = 'ignored_pairs'",
            [],
            |row| row.get::<_, String>(0),
        ) {
            Ok(text) => {
                serde_json::from_str(&text).map_err(|e| EngineError::Storage(e.to_string()))?
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => IgnoredPairs::default(),
            Err(e) => return Err(EngineError::Storage(e.to_string())),
        };

        let mut activity_log = Vec::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT json FROM activity_log ORDER BY seq DESC LIMIT 500")
                .map_err(|e| EngineError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| EngineError::Storage(e.to_string()))?;
            for row in rows {
                let text = row.map_err(|e| EngineError::Storage(e.to_string()))?;
                let evt: ActivityEvent =
                    serde_json::from_str(&text).map_err(|e| EngineError::Storage(e.to_string()))?;
                activity_log.push(evt);
            }
        }

        let enrichment_suggestions = self.load_enrichment_suggestions()?;

        Ok(LoadedWorkspace {
            hub: HubState {
                contacts,
                groups,
                accounts,
                deleted_contacts,
                deleted_groups,
                sync_tokens,
                pending_conflicts,
            },
            smart_filters,
            ignored_pairs,
            activity_log,
            enrichment_suggestions,
        })
    }

    fn replace_json_table<T: Serialize>(
        tx: &rusqlite::Transaction<'_>,
        table: &str,
        items: impl Iterator<Item = (String, T)>,
    ) -> Result<(), EngineError> {
        let del_sql = format!("DELETE FROM {table}");
        tx.execute(&del_sql, [])
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        let ins_sql = format!("INSERT INTO {table} (id, json) VALUES (?1, ?2)");
        let mut stmt = tx
            .prepare(&ins_sql)
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        for (id, item) in items {
            let json =
                serde_json::to_string(&item).map_err(|e| EngineError::Storage(e.to_string()))?;
            stmt.execute(params![id, json])
                .map_err(|e| EngineError::Storage(e.to_string()))?;
        }
        Ok(())
    }

    /// Persist the entire workspace atomically inside a single `BEGIN IMMEDIATE` transaction.
    pub fn save_workspace(&mut self, ws: &LoadedWorkspace) -> Result<(), EngineError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| EngineError::Storage(e.to_string()))?;

        Self::replace_json_table(
            &tx,
            "contacts",
            ws.hub.contacts.iter().map(|c| (c.id.to_string(), c)),
        )?;
        Self::replace_json_table(
            &tx,
            "groups",
            ws.hub.groups.iter().map(|g| (g.id.to_string(), g)),
        )?;
        Self::replace_json_table(
            &tx,
            "accounts",
            ws.hub.accounts.iter().map(|a| (a.id.clone(), a)),
        )?;
        Self::replace_json_table(
            &tx,
            "deleted_contacts",
            ws.hub
                .deleted_contacts
                .iter()
                .map(|t| (t.contact_id.clone(), t)),
        )?;
        Self::replace_json_table(
            &tx,
            "deleted_groups",
            ws.hub
                .deleted_groups
                .iter()
                .map(|t| (t.group_id.clone(), t)),
        )?;
        Self::replace_json_table(
            &tx,
            "smart_filters",
            ws.smart_filters.iter().map(|f| (f.id.clone(), f)),
        )?;
        Self::replace_json_table(
            &tx,
            "sync_conflicts",
            ws.hub.pending_conflicts.iter().map(|c| (c.id.clone(), c)),
        )?;

        tx.execute("DELETE FROM sync_tokens", [])
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        for (acc_id, token) in &ws.hub.sync_tokens {
            tx.execute(
                "INSERT INTO sync_tokens (account_id, token) VALUES (?1, ?2)",
                params![acc_id, token],
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        }

        let ignored_json = serde_json::to_string(&ws.ignored_pairs)
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        tx.execute(
            "INSERT INTO kv_meta (key, json) VALUES ('ignored_pairs', ?1)
             ON CONFLICT(key) DO UPDATE SET json = excluded.json",
            params![ignored_json],
        )
        .map_err(|e| EngineError::Storage(e.to_string()))?;

        tx.commit()
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Append a redacted `ActivityEvent` to the SQLite audit log.
    pub fn append_activity(&self, event: &ActivityEvent) -> Result<(), EngineError> {
        let json = serde_json::to_string(event).map_err(|e| EngineError::Storage(e.to_string()))?;
        self.conn
            .execute(
                "INSERT OR IGNORE INTO activity_log (id, timestamp, json) VALUES (?1, ?2, ?3)",
                params![event.id, event.timestamp.to_rfc3339(), json],
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Read-only import from a legacy V1 `hub_state.json` snapshot without modifying the source file.
    pub fn import_legacy_hub_state_json(
        &mut self,
        path: &Path,
        now: DateTime<Utc>,
    ) -> Result<LegacyImportSummary, EngineError> {
        let text = fs::read_to_string(path)
            .map_err(|e| EngineError::Storage(format!("failed reading legacy json: {e}")))?;
        let raw: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| EngineError::Validation(format!("invalid legacy json: {e}")))?;

        let mut ws = self.load_workspace()?;
        let mut contact_ids: HashSet<_> = ws.hub.contacts.iter().map(|c| c.id).collect();
        let mut contacts_imported = 0usize;
        if let Some(arr) = raw.get("contacts").and_then(serde_json::Value::as_array) {
            for item in arr {
                if let Ok(mut c) = serde_json::from_value::<CanonicalContact>(item.clone())
                    && contact_ids.insert(c.id)
                {
                    if c.updated_at.is_none() {
                        c.updated_at = Some(now);
                    }
                    ws.hub.contacts.push(c);
                    contacts_imported += 1;
                }
            }
        }
        let mut group_ids: HashSet<_> = ws.hub.groups.iter().map(|g| g.id).collect();
        let mut groups_imported = 0usize;
        if let Some(arr) = raw.get("groups").and_then(serde_json::Value::as_array) {
            for item in arr {
                if let Ok(g) = serde_json::from_value::<ContactGroup>(item.clone())
                    && group_ids.insert(g.id)
                {
                    ws.hub.groups.push(g);
                    groups_imported += 1;
                }
            }
        }
        let mut account_ids: HashSet<String> =
            ws.hub.accounts.iter().map(|a| a.id.clone()).collect();
        let mut accounts_imported = 0usize;
        if let Some(arr) = raw.get("accounts").and_then(serde_json::Value::as_array) {
            for item in arr {
                if let Ok(a) = serde_json::from_value::<AccountConfig>(item.clone())
                    && account_ids.insert(a.id.clone())
                {
                    ws.hub.accounts.push(a);
                    accounts_imported += 1;
                }
            }
        }

        self.save_workspace(&ws)?;
        Ok(LegacyImportSummary {
            contacts_imported,
            groups_imported,
            accounts_imported,
        })
    }

    /// Load all persisted enrichment suggestions newest-first.
    pub fn load_enrichment_suggestions(&self) -> Result<Vec<EnrichmentSuggestion>, EngineError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, contact_id, field, suggested_value, source, confidence, fetched_at, status \
                 FROM enrichment_suggestions ORDER BY fetched_at DESC",
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            let (id_s, cid_s, field_s, value, source_s, conf, fetched_s, status_s) =
                row.map_err(|e| EngineError::Storage(e.to_string()))?;
            let (Ok(id), Ok(contact_id), Some(field), Some(source), Ok(fetched_at), Some(status)) = (
                Uuid::parse_str(&id_s),
                Uuid::parse_str(&cid_s),
                EnrichmentField::from_str_lossy(&field_s),
                EnrichmentSource::from_str_lossy(&source_s),
                DateTime::parse_from_rfc3339(&fetched_s).map(|dt| dt.with_timezone(&Utc)),
                EnrichmentStatus::from_str_lossy(&status_s),
            ) else {
                continue;
            };
            out.push(EnrichmentSuggestion {
                id,
                contact_id,
                field,
                suggested_value: value,
                source,
                confidence: conf.clamp(0, 100) as u8,
                fetched_at,
                status,
            });
        }
        Ok(out)
    }

    /// Insert new enrichment suggestions, skipping any whose `(contact_id, field, value)`
    /// already exists in any status (`pending`, `accepted`, or `dismissed`).
    pub fn upsert_enrichment_suggestions(
        &mut self,
        suggestions: &[EnrichmentSuggestion],
    ) -> Result<usize, EngineError> {
        let existing = self.load_enrichment_suggestions()?;
        let mut seen: HashSet<(Uuid, EnrichmentField, String)> = existing
            .iter()
            .map(EnrichmentSuggestion::dedupe_key)
            .collect();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        let mut inserted = 0usize;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO enrichment_suggestions \
                     (id, contact_id, field, suggested_value, source, confidence, fetched_at, status) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )
                .map_err(|e| EngineError::Storage(e.to_string()))?;
            for s in suggestions {
                if !seen.insert(s.dedupe_key()) {
                    continue;
                }
                stmt.execute(params![
                    s.id.to_string(),
                    s.contact_id.to_string(),
                    s.field.as_str(),
                    s.suggested_value.trim(),
                    s.source.as_str(),
                    i64::from(s.confidence),
                    s.fetched_at.to_rfc3339(),
                    s.status.as_str(),
                ])
                .map_err(|e| EngineError::Storage(e.to_string()))?;
                inserted += 1;
            }
        }
        tx.commit()
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(inserted)
    }

    /// Update the lifecycle status of a persisted enrichment suggestion.
    pub fn update_enrichment_suggestion_status(
        &mut self,
        id: Uuid,
        status: EnrichmentStatus,
    ) -> Result<bool, EngineError> {
        let changed = self
            .conn
            .execute(
                "UPDATE enrichment_suggestions SET status = ?2 WHERE id = ?1",
                params![id.to_string(), status.as_str()],
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(changed > 0)
    }

    /// Read a cached enrichment lookup payload (or negative `404` entry) by key.
    pub fn get_enrichment_cache(
        &self,
        key: &str,
    ) -> Result<Option<EnrichmentCacheEntry>, EngineError> {
        match self.conn.query_row(
            "SELECT cache_key, payload_json, fetched_at FROM enrichment_cache WHERE cache_key = ?1",
            params![key],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        ) {
            Ok((cache_key, payload_json, fetched_s)) => {
                let Ok(fetched_at) =
                    DateTime::parse_from_rfc3339(&fetched_s).map(|dt| dt.with_timezone(&Utc))
                else {
                    return Ok(None);
                };
                Ok(Some(EnrichmentCacheEntry {
                    cache_key,
                    payload_json,
                    fetched_at,
                }))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(EngineError::Storage(e.to_string())),
        }
    }

    /// Store or refresh a cached enrichment lookup result (or `None` for negative `404` caching).
    pub fn put_enrichment_cache(
        &mut self,
        entry: &EnrichmentCacheEntry,
    ) -> Result<(), EngineError> {
        self.conn
            .execute(
                "INSERT INTO enrichment_cache (cache_key, payload_json, fetched_at) \
                 VALUES (?1, ?2, ?3) \
                 ON CONFLICT(cache_key) DO UPDATE SET \
                 payload_json = excluded.payload_json, fetched_at = excluded.fetched_at",
                params![
                    entry.cache_key,
                    entry.payload_json,
                    entry.fetched_at.to_rfc3339()
                ],
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(())
    }
}
