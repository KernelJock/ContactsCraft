//! SQLite persistence layer (`rusqlite` bundled, WAL mode) plus read-only V1 `hub_state.json` import.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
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
    db_path: Option<PathBuf>,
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

fn is_sqlite_busy(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(e, _)
            if matches!(
                e.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            )
    )
}

fn retry_on_busy<T>(
    mut f: impl FnMut() -> Result<T, rusqlite::Error>,
) -> Result<T, rusqlite::Error> {
    let mut attempt = 0u32;
    loop {
        match f() {
            Ok(val) => return Ok(val),
            Err(err) if is_sqlite_busy(&err) && attempt < 15 => {
                attempt += 1;
                let delay_ms = (u64::from(attempt) * 10).min(100);
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
            Err(err) => return Err(err),
        }
    }
}

impl HubStore {
    /// Open or create a WAL-mode SQLite database at `path` with busy timeout and normal sync.
    pub fn open(path: &Path) -> Result<Self, EngineError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)
                .map_err(|e| EngineError::Storage(format!("failed creating db dir: {e}")))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        let conn = Connection::open(path)
            .map_err(|e| EngineError::Storage(format!("failed opening sqlite db: {e}")))?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|e| EngineError::Storage(format!("failed setting busy_timeout: {e}")))?;
        retry_on_busy(|| conn.pragma_update(None, "journal_mode", "WAL"))
            .map_err(|e| EngineError::Storage(format!("failed enabling WAL mode: {e}")))?;
        retry_on_busy(|| conn.pragma_update(None, "synchronous", "NORMAL"))
            .map_err(|e| EngineError::Storage(format!("failed setting synchronous mode: {e}")))?;
        retry_on_busy(|| conn.execute_batch(SCHEMA_SQL))
            .map_err(|e| EngineError::Storage(format!("failed initializing schema: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
            for suffix in ["-wal", "-shm"] {
                let mut sidecar = path.as_os_str().to_os_string();
                sidecar.push(suffix);
                let sidecar_path = Path::new(&sidecar);
                if sidecar_path.exists() {
                    let _ = fs::set_permissions(sidecar_path, fs::Permissions::from_mode(0o600));
                }
            }
        }
        Ok(Self {
            conn,
            db_path: Some(path.to_path_buf()),
        })
    }

    /// Return the on-disk database path when backed by a file (`None` for in-memory stores).
    #[must_use]
    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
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

    /// Renew an active cross-process sync lease owned by `owner`.
    pub fn renew_sync_lease(
        &mut self,
        owner: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, EngineError> {
        let updated = self
            .conn
            .execute(
                "UPDATE sync_lease SET acquired_at = ?2 WHERE id = 1 AND owner = ?1",
                params![owner, now.to_rfc3339()],
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(updated > 0)
    }

    /// Clear a leftover cross-process sync lease only if it is unparseable or older than
    /// `stale_after_secs`, leaving active leases held by other processes intact.
    pub fn clear_stale_sync_lease(
        &mut self,
        now: DateTime<Utc>,
        stale_after_secs: i64,
    ) -> Result<bool, EngineError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        let existing: Option<String> = match tx.query_row(
            "SELECT acquired_at FROM sync_lease WHERE id = 1",
            [],
            |row| row.get::<_, String>(0),
        ) {
            Ok(ts) => Some(ts),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(e) => return Err(EngineError::Storage(e.to_string())),
        };
        let Some(ts) = existing else {
            return Ok(false);
        };
        let is_stale = DateTime::parse_from_rfc3339(&ts)
            .map(|dt| now.signed_duration_since(dt.to_utc()).num_seconds() >= stale_after_secs)
            .unwrap_or(true);
        if !is_stale {
            return Ok(false);
        }
        tx.execute("DELETE FROM sync_lease WHERE id = 1", [])
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        tx.commit()
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(true)
    }

    /// Clear any leftover sync lease (used on desktop app startup after an unclean exit).
    pub fn clear_sync_lease(&mut self) -> Result<(), EngineError> {
        self.clear_stale_sync_lease(Utc::now(), 120).map(|_| ())
    }

    /// Open an isolated in-memory SQLite database (used by tests and default GUI shell).
    pub fn open_in_memory() -> Result<Self, EngineError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| EngineError::Storage(format!("failed opening in-memory db: {e}")))?;
        conn.execute_batch(SCHEMA_SQL)
            .map_err(|e| EngineError::Storage(format!("failed initializing schema: {e}")))?;
        Ok(Self {
            conn,
            db_path: None,
        })
    }

    fn load_json_rows_conn<T: DeserializeOwned>(
        conn: &Connection,
        table: &str,
    ) -> Result<Vec<T>, EngineError> {
        let sql = format!("SELECT json FROM {table}");
        let mut stmt = conn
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

    fn load_workspace_conn(conn: &Connection) -> Result<LoadedWorkspace, EngineError> {
        let contacts: Vec<CanonicalContact> = Self::load_json_rows_conn(conn, "contacts")?;
        let groups: Vec<ContactGroup> = Self::load_json_rows_conn(conn, "groups")?;
        let accounts: Vec<AccountConfig> = Self::load_json_rows_conn(conn, "accounts")?;
        let deleted_contacts: Vec<DeletedContactTombstone> =
            Self::load_json_rows_conn(conn, "deleted_contacts")?;
        let deleted_groups: Vec<DeletedGroupTombstone> =
            Self::load_json_rows_conn(conn, "deleted_groups")?;
        let pending_conflicts: Vec<SyncConflict> =
            Self::load_json_rows_conn(conn, "sync_conflicts")?;
        let smart_filters: Vec<SmartFilter> = Self::load_json_rows_conn(conn, "smart_filters")?;

        let mut sync_tokens = BTreeMap::new();
        {
            let mut stmt = conn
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

        let ignored_pairs: IgnoredPairs = match conn.query_row(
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
            let mut stmt = conn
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

        let enrichment_suggestions = Self::load_enrichment_suggestions_conn(conn)?;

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

    /// Load the entire workspace state from SQLite.
    pub fn load_workspace(&self) -> Result<LoadedWorkspace, EngineError> {
        Self::load_workspace_conn(&self.conn)
    }

    /// Load the entire workspace state and its `PRAGMA data_version` atomically inside one
    /// deferred read transaction so subsequent `save_workspace_checked` calls cannot miss writes
    /// committed between load and version capture.
    pub fn load_workspace_with_version(&mut self) -> Result<(LoadedWorkspace, i64), EngineError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        let ws = Self::load_workspace_conn(&tx)?;
        let version: i64 = tx
            .query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        tx.commit()
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok((ws, version))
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

    /// Persist the entire workspace atomically inside a single `BEGIN IMMEDIATE` transaction,
    /// checking `PRAGMA data_version` inside the transaction and invoking `on_conflict` when an
    /// external writer committed since `expected_data_version`.
    pub fn save_workspace_checked<F>(
        &mut self,
        ws: &mut LoadedWorkspace,
        expected_data_version: Option<i64>,
        on_conflict: F,
    ) -> Result<i64, EngineError>
    where
        F: FnOnce(&mut LoadedWorkspace, LoadedWorkspace),
    {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| EngineError::Storage(e.to_string()))?;

        if let Some(expected) = expected_data_version {
            let current: i64 = tx
                .query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
                .map_err(|e| EngineError::Storage(e.to_string()))?;
            if current != expected {
                let latest = Self::load_workspace_conn(&tx)?;
                on_conflict(ws, latest);
            }
        }

        Self::write_workspace_tx(&tx, ws)?;
        tx.commit()
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        self.data_version()
    }

    fn write_workspace_tx(
        tx: &rusqlite::Transaction<'_>,
        ws: &LoadedWorkspace,
    ) -> Result<(), EngineError> {
        Self::replace_json_table(
            tx,
            "contacts",
            ws.hub.contacts.iter().map(|c| (c.id.to_string(), c)),
        )?;
        Self::replace_json_table(
            tx,
            "groups",
            ws.hub.groups.iter().map(|g| (g.id.to_string(), g)),
        )?;
        Self::replace_json_table(
            tx,
            "accounts",
            ws.hub.accounts.iter().map(|a| (a.id.clone(), a)),
        )?;
        Self::replace_json_table(
            tx,
            "deleted_contacts",
            ws.hub
                .deleted_contacts
                .iter()
                .map(|t| (t.contact_id.clone(), t)),
        )?;
        Self::replace_json_table(
            tx,
            "deleted_groups",
            ws.hub
                .deleted_groups
                .iter()
                .map(|t| (t.group_id.clone(), t)),
        )?;
        Self::replace_json_table(
            tx,
            "smart_filters",
            ws.smart_filters.iter().map(|f| (f.id.clone(), f)),
        )?;
        Self::replace_json_table(
            tx,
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
        Ok(())
    }

    /// Persist the entire workspace atomically inside a single `BEGIN IMMEDIATE` transaction.
    pub fn save_workspace(&mut self, ws: &LoadedWorkspace) -> Result<(), EngineError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Self::write_workspace_tx(&tx, ws)?;
        tx.commit()
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Load only the persisted `accounts` rows without deserializing contacts or photos.
    pub fn load_accounts(&self) -> Result<Vec<AccountConfig>, EngineError> {
        Self::load_json_rows_conn(&self.conn, "accounts")
    }

    /// Append a redacted `ActivityEvent` to the SQLite audit log and prune past 500 entries.
    pub fn append_activity(&self, event: &ActivityEvent) -> Result<(), EngineError> {
        let json = serde_json::to_string(event).map_err(|e| EngineError::Storage(e.to_string()))?;
        self.conn
            .execute(
                "INSERT OR IGNORE INTO activity_log (id, timestamp, json) VALUES (?1, ?2, ?3)",
                params![event.id, event.timestamp.to_rfc3339(), json],
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        self.conn
            .execute(
                "DELETE FROM activity_log WHERE seq NOT IN (SELECT seq FROM activity_log ORDER BY seq DESC LIMIT 500)",
                [],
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

    fn load_enrichment_suggestions_conn(
        conn: &Connection,
    ) -> Result<Vec<EnrichmentSuggestion>, EngineError> {
        let mut stmt = conn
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

    /// Load all persisted enrichment suggestions newest-first.
    pub fn load_enrichment_suggestions(&self) -> Result<Vec<EnrichmentSuggestion>, EngineError> {
        Self::load_enrichment_suggestions_conn(&self.conn)
    }

    /// Load persisted backup settings (`retention_count`, `auto_backup_before_sync`) from `kv_meta`.
    pub fn load_backup_settings(&self) -> Result<Option<(usize, bool)>, EngineError> {
        match self.conn.query_row(
            "SELECT json FROM kv_meta WHERE key = 'backup_settings'",
            [],
            |row| row.get::<_, String>(0),
        ) {
            Ok(text) => {
                let val: serde_json::Value =
                    serde_json::from_str(&text).map_err(|e| EngineError::Storage(e.to_string()))?;
                let retention = val
                    .get("retention_count")
                    .and_then(serde_json::Value::as_u64)
                    .map(|n| (n as usize).clamp(1, 500))
                    .unwrap_or(30);
                let auto_backup = val
                    .get("auto_backup_before_sync")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(true);
                Ok(Some((retention, auto_backup)))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(EngineError::Storage(e.to_string())),
        }
    }

    /// Persist backup settings (`retention_count`, `auto_backup_before_sync`) in `kv_meta`.
    pub fn save_backup_settings(
        &mut self,
        retention_count: usize,
        auto_backup_before_sync: bool,
    ) -> Result<(), EngineError> {
        let json = serde_json::json!({
            "retention_count": retention_count.clamp(1, 500),
            "auto_backup_before_sync": auto_backup_before_sync,
        })
        .to_string();
        self.conn
            .execute(
                "INSERT INTO kv_meta (key, json) VALUES ('backup_settings', ?1) \
                 ON CONFLICT(key) DO UPDATE SET json = excluded.json",
                params![json],
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Insert new enrichment suggestions, skipping any whose `(contact_id, field, value)`
    /// already exists in any status (`pending`, `accepted`, or `dismissed`).
    pub fn upsert_enrichment_suggestions(
        &mut self,
        suggestions: &[EnrichmentSuggestion],
    ) -> Result<usize, EngineError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        let existing = Self::load_enrichment_suggestions_conn(&tx)?;
        let mut seen: HashSet<(Uuid, EnrichmentField, String)> = existing
            .iter()
            .map(EnrichmentSuggestion::dedupe_key)
            .collect();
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
