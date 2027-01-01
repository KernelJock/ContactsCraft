//! Command-first application engine coordinating state, SQLite storage, backups,
//! automation path sandboxing, redacted audit logging, and sync dispatch.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use contactscraft_core::{
    AuditFieldChange, BackupProvider, BackupReason, BackupSettings, CanonicalContact, ContactGroup,
    ContactProfile, DeletedContactTombstone, DeletedGroupTombstone, EnrichmentStatus,
    EnrichmentSuggestion, GroupOrigin, HygieneFixOutcome, MASS_DELETE_THRESHOLD, ProviderKind,
    TRASH_RETENTION_DAYS, apply_enrichment_suggestion, apply_hygiene_fix,
    compute_contact_field_changes, compute_contact_hash, contact_display_name, create_snapshot,
    create_snapshot_dedup, create_tombstone, evaluate_smart_filter, find_duplicates,
    find_hygiene_issues, generate_domain_propagation_suggestions, jaro_winkler_similarity,
    list_snapshots, list_trash, load_snapshot_contacts, merge_all_exact, merge_contacts,
    normalize_email, normalize_phone_e164, phone_match_keys, prune_expired_trash,
    purge_trash_preserving_pending, redact_secrets, restore_from_trash,
};
use contactscraft_sync::{
    CardDavPreset, EnrichmentCacheEntry, GenericCardDavConnector, GoogleConnector, HubSyncEngine,
    ICloudConnector, M365Connector, ProviderClient, ProviderCredentials, SyncError, SyncRunParams,
    V1Provider, build_oauth_http_client, oauth_token_url, refresh_oauth_token,
};
use contactscraft_vcard::{
    VcardVersion, parse_csv, parse_signature, parse_vcards, serialize_contact_vcard,
    write_birthdays_anniversaries_ics, write_contacts_csv, write_mailing_labels_html,
    write_printable_contact_list_html,
};
use uuid::Uuid;

use crate::commands::{
    ActivityEvent, Command, CommandOutput, ConflictResolution, EngineError, ExportFormat,
    ExportReport, HealthReport, ImportReport, MAX_ACCOUNTS_PER_PROVIDER, MergeExactReport,
};
use crate::credentials::{CredentialStore, InMemoryCredentialStore};
use crate::sandbox::AutomationRoots;
use crate::store::{HubStore, LoadedWorkspace};

const MAX_UNDO_HISTORY: usize = 50;

#[derive(Debug, Clone)]
struct UndoSnapshot {
    label: String,
    contacts: Vec<CanonicalContact>,
    groups: Vec<ContactGroup>,
    deleted_contacts: Vec<DeletedContactTombstone>,
    deleted_groups: Vec<DeletedGroupTombstone>,
}

/// Single command-first engine shared identically by GUI, CLI, and MCP server.
pub struct Engine {
    store: HubStore,
    workspace: LoadedWorkspace,
    last_data_version: i64,
    backup_settings: BackupSettings,
    automation_roots: Option<AutomationRoots>,
    credentials: Box<dyn CredentialStore>,
    connectors: HashMap<String, Arc<dyn ProviderClient>>,
    sync_engine: HubSyncEngine,
    undo_stack: Vec<UndoSnapshot>,
    redo_stack: Vec<UndoSnapshot>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("contacts", &self.workspace.hub.contacts.len())
            .field("groups", &self.workspace.hub.groups.len())
            .field("accounts", &self.workspace.hub.accounts.len())
            .finish_non_exhaustive()
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    /// Create a lightweight in-memory engine (never panics; falls back to an isolated temp db only
    /// if in-memory initialization ever failed).
    #[must_use]
    pub fn new() -> Self {
        let store = match HubStore::open_in_memory() {
            Ok(s) => s,
            Err(_) => {
                let fallback = std::env::temp_dir().join("contactscraft_fallback.db");
                match HubStore::open(&fallback) {
                    Ok(s) => s,
                    Err(_) => {
                        // In-memory sqlite only fails under OS OOM; unreachable in practice.
                        std::process::abort();
                    }
                }
            }
        };
        let backup_settings = BackupSettings {
            retention_count: 30,
            auto_backup_before_sync: true,
            backup_dir: std::env::temp_dir().join("contactscraft_backups"),
        };
        let last_data_version = store.data_version().unwrap_or(0);
        Self {
            store,
            workspace: LoadedWorkspace::default(),
            last_data_version,
            backup_settings,
            automation_roots: None,
            credentials: Box::new(InMemoryCredentialStore::default()),
            connectors: HashMap::new(),
            sync_engine: HubSyncEngine::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    /// Open a persistent engine backed by SQLite at `db_path` and backups at `backup_dir`.
    pub fn open(
        db_path: &Path,
        backup_dir: PathBuf,
        automation_roots: Option<AutomationRoots>,
        credentials: Box<dyn CredentialStore>,
    ) -> Result<Self, EngineError> {
        let store = HubStore::open(db_path)?;
        let workspace = store.load_workspace()?;
        let last_data_version = store.data_version().unwrap_or(0);
        let (retention_count, auto_backup_before_sync) = store
            .load_backup_settings()
            .ok()
            .flatten()
            .unwrap_or((30, true));
        let mut engine = Self {
            store,
            workspace,
            last_data_version,
            backup_settings: BackupSettings {
                retention_count,
                auto_backup_before_sync,
                backup_dir,
            },
            automation_roots,
            credentials,
            connectors: HashMap::new(),
            sync_engine: HubSyncEngine::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        };
        engine.dedup_singleton_accounts()?;
        Ok(engine)
    }

    /// Consolidate any legacy duplicate singleton accounts (e.g., multiple `ProviderKind::MacOs`
    /// connections created before the duplicate-account guard) into a single source and migrate
    /// contact links cleanly.
    fn dedup_singleton_accounts(&mut self) -> Result<(), EngineError> {
        let mut changed = false;
        for kind in [ProviderKind::MacOs, ProviderKind::Local] {
            let matching: Vec<String> = self
                .workspace
                .hub
                .accounts
                .iter()
                .filter(|a| a.provider == kind)
                .map(|a| a.id.clone())
                .collect();
            if matching.len() <= 1 {
                continue;
            }
            let keeper_id = self
                .workspace
                .hub
                .accounts
                .iter()
                .find(|a| a.provider == kind && a.enabled)
                .map_or_else(|| matching[0].clone(), |a| a.id.clone());
            let dup_ids: HashSet<String> =
                matching.into_iter().filter(|id| id != &keeper_id).collect();

            self.workspace
                .hub
                .accounts
                .retain(|a| !dup_ids.contains(&a.id));
            for dup_id in &dup_ids {
                self.workspace.hub.sync_tokens.remove(dup_id);
                let _ = self.credentials.remove(dup_id);
            }
            for contact in &mut self.workspace.hub.contacts {
                for dup_id in &dup_ids {
                    if let Some(link) = contact.links.remove(dup_id) {
                        contact.links.entry(keeper_id.clone()).or_insert(link);
                    }
                    if let Some(remote_id) = contact.source_accounts.remove(dup_id) {
                        contact
                            .source_accounts
                            .entry(keeper_id.clone())
                            .or_insert(remote_id);
                    }
                    contact.create_in_providers.retain(|p| p != dup_id);
                }
            }
            for group in &mut self.workspace.hub.groups {
                for dup_id in &dup_ids {
                    if let Some(remote_id) = group.remote_ids.remove(dup_id) {
                        group
                            .remote_ids
                            .entry(keeper_id.clone())
                            .or_insert(remote_id);
                    }
                }
            }
            changed = true;
        }
        if changed {
            self.persist()?;
        }
        Ok(())
    }

    /// Clear any genuinely stale cross-process sync lease (safe on desktop app startup).
    pub fn clear_stale_sync_lease(&mut self) -> Result<(), EngineError> {
        self.store.clear_stale_sync_lease(Utc::now(), 120)?;
        Ok(())
    }

    /// Reload workspace state from SQLite and clear stale undo/redo snapshots.
    pub fn reload(&mut self) -> Result<(), EngineError> {
        self.workspace = self.store.load_workspace()?;
        if let Some((retention, auto_backup)) = self.store.load_backup_settings().ok().flatten() {
            self.backup_settings.retention_count = retention;
            self.backup_settings.auto_backup_before_sync = auto_backup;
        }
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_data_version = self.store.data_version().unwrap_or(self.last_data_version);
        Ok(())
    }

    fn sync_if_db_changed(&mut self) -> Result<(), EngineError> {
        let ver = self.store.data_version()?;
        if ver != self.last_data_version {
            self.reload()?;
        }
        Ok(())
    }

    /// Attach `AutomationRoots` enforcing Rule 18 path sandboxing.
    #[must_use]
    pub fn with_automation_roots(roots: AutomationRoots) -> Self {
        let mut engine = Self::new();
        engine.automation_roots = Some(roots);
        engine
    }

    /// Return configured automation roots, if active.
    #[must_use]
    pub fn automation_roots(&self) -> Option<&AutomationRoots> {
        self.automation_roots.as_ref()
    }

    /// Register a provider connector for `account_id`.
    pub fn register_connector(&mut self, account_id: String, connector: Arc<dyn ProviderClient>) {
        self.connectors.insert(account_id, connector);
    }

    /// Access mutable credential store.
    pub fn credentials_mut(&mut self) -> &mut dyn CredentialStore {
        self.credentials.as_mut()
    }

    fn sync_group_memberships_ws(ws: &mut LoadedWorkspace) {
        let valid_group_ids: HashSet<Uuid> = ws.hub.groups.iter().map(|g| g.id).collect();
        for c in &mut ws.hub.contacts {
            c.groups.retain(|gid| valid_group_ids.contains(gid));
        }
        for g in &mut ws.hub.groups {
            g.members = ws
                .hub
                .contacts
                .iter()
                .filter(|c| c.groups.contains(&g.id))
                .map(|c| c.id)
                .collect();
        }
    }

    fn sync_group_memberships(&mut self) {
        Self::sync_group_memberships_ws(&mut self.workspace);
    }

    fn persist_with_expected_version(&mut self, expected_version: i64) -> Result<(), EngineError> {
        self.sync_group_memberships();
        match self.store.save_workspace_checked(
            &mut self.workspace,
            Some(expected_version),
            |ws, latest| {
                Self::merge_concurrent_local_edits(ws, latest);
                Self::sync_group_memberships_ws(ws);
            },
        ) {
            Ok(new_ver) => {
                self.last_data_version = new_ver;
                Ok(())
            }
            Err(err) => {
                let _ = self.reload();
                Err(err)
            }
        }
    }

    /// Persist current workspace state to SQLite, atomically merging concurrent external commits
    /// inside `BEGIN IMMEDIATE` and reloading from disk on write failure.
    fn persist(&mut self) -> Result<(), EngineError> {
        let expected = self.last_data_version;
        self.persist_with_expected_version(expected)
    }

    fn record_activity(
        &mut self,
        category: &str,
        action: &str,
        detail: &str,
        provider: &str,
        field_changes: Vec<AuditFieldChange>,
    ) {
        self.record_activity_with_counts(
            category,
            action,
            detail,
            provider,
            BTreeMap::new(),
            field_changes,
        );
    }

    fn record_activity_event(&mut self, evt: ActivityEvent) {
        let _ = self.store.append_activity(&evt);
        self.workspace.activity_log.insert(0, evt);
        if self.workspace.activity_log.len() > 500 {
            self.workspace.activity_log.truncate(500);
        }
    }

    fn record_activity_with_counts(
        &mut self,
        category: &str,
        action: &str,
        detail: &str,
        provider: &str,
        counts: BTreeMap<String, usize>,
        field_changes: Vec<AuditFieldChange>,
    ) {
        let evt = ActivityEvent {
            id: Uuid::new_v4().to_string(),
            timestamp: Utc::now(),
            category: category.to_owned(),
            action: action.to_owned(),
            detail: redact_secrets(detail),
            provider: provider.to_owned(),
            counts,
            field_changes,
            account_summaries: Vec::new(),
            affected_contacts: Vec::new(),
        };
        self.record_activity_event(evt);
    }

    fn backup_provider_for_kind(kind: ProviderKind) -> Option<BackupProvider> {
        match kind {
            ProviderKind::MacOs => Some(BackupProvider::MacOs),
            ProviderKind::Google => Some(BackupProvider::Google),
            ProviderKind::ICloud => Some(BackupProvider::ICloud),
            ProviderKind::M365 => Some(BackupProvider::M365),
            ProviderKind::Yahoo => Some(BackupProvider::Yahoo),
            ProviderKind::Nextcloud => Some(BackupProvider::Nextcloud),
            ProviderKind::CardDav => Some(BackupProvider::CardDav),
            ProviderKind::Local => None,
        }
    }

    fn create_dedup_sync_backups(&mut self, provider_filter: Option<&str>) {
        if !self.backup_settings.auto_backup_before_sync || self.workspace.hub.contacts.is_empty() {
            return;
        }
        let now = Utc::now();
        let mut targets = vec![BackupProvider::Unified];
        for acc in &self.workspace.hub.accounts {
            if !acc.enabled {
                continue;
            }
            if provider_filter.is_some_and(|f| acc.id != f && acc.provider.as_key() != f) {
                continue;
            }
            if let Some(bp) = Self::backup_provider_for_kind(acc.provider)
                && !targets.contains(&bp)
            {
                targets.push(bp);
            }
        }
        let mut created = Vec::new();
        for bp in targets {
            match create_snapshot_dedup(
                bp,
                BackupReason::PreSync,
                &self.workspace.hub.contacts,
                &self.backup_settings,
                now,
            ) {
                Ok(Some(entry)) => {
                    created.push(format!("{} ({})", bp.as_dir_name(), entry.contact_count));
                }
                Ok(None) => {}
                Err(err) => {
                    self.record_activity(
                        "backup",
                        "backup_failed",
                        &format!("Backup failed ({}): {err}", bp.as_dir_name()),
                        bp.as_dir_name(),
                        Vec::new(),
                    );
                }
            }
        }
        if !created.is_empty() {
            let mut counts = BTreeMap::new();
            counts.insert("snapshots".to_owned(), created.len());
            self.record_activity_with_counts(
                "backup",
                "backup_created",
                &format!("Saved snapshots: {}", created.join(", ")),
                provider_filter.unwrap_or("unified"),
                counts,
                Vec::new(),
            );
        }
    }

    fn compute_sync_field_changes(
        before: &HashMap<Uuid, CanonicalContact>,
        after: &[CanonicalContact],
    ) -> Vec<AuditFieldChange> {
        const MAX_CHANGES: usize = 150;
        let mut changes = Vec::new();
        let mut after_ids = HashSet::with_capacity(after.len());
        for c in after {
            after_ids.insert(c.id);
            if changes.len() >= MAX_CHANGES {
                break;
            }
            if let Some(prev) = before.get(&c.id) {
                let mut diff = compute_contact_field_changes(prev, c);
                let remaining = MAX_CHANGES.saturating_sub(changes.len());
                diff.truncate(remaining);
                changes.extend(diff);
            } else {
                changes.push(AuditFieldChange {
                    contact_name: contact_display_name(c),
                    field: "contact".to_owned(),
                    old_value: None,
                    new_value: Some("created".to_owned()),
                });
            }
        }
        for (id, prev) in before {
            if changes.len() >= MAX_CHANGES {
                break;
            }
            if !after_ids.contains(id) {
                changes.push(AuditFieldChange {
                    contact_name: contact_display_name(prev),
                    field: "contact".to_owned(),
                    old_value: Some("present".to_owned()),
                    new_value: Some("deleted".to_owned()),
                });
            }
        }
        changes
    }

    fn collect_sync_affected_contacts(
        pre_tombstones: &[(String, String, usize)],
        post_tombstones: &[contactscraft_core::DeletedContactTombstone],
        field_changes: &[AuditFieldChange],
    ) -> Vec<crate::commands::ActivityContactRef> {
        let mut out = Vec::new();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        let post_counts: HashMap<&str, usize> = post_tombstones
            .iter()
            .map(|t| (t.contact_id.as_str(), t.deleted_provider_ids.len()))
            .collect();
        for (cid, name, before_deleted) in pre_tombstones {
            let after_deleted = post_counts.get(cid.as_str()).copied().unwrap_or(usize::MAX);
            if after_deleted > *before_deleted && seen.insert(("deleted".to_owned(), name.clone()))
            {
                out.push(crate::commands::ActivityContactRef {
                    action: "deleted".to_owned(),
                    contact_name: name.clone(),
                });
            }
        }
        for fc in field_changes {
            let action = if fc.field == "contact" && fc.new_value.as_deref() == Some("created") {
                "created"
            } else if fc.field == "contact" && fc.new_value.as_deref() == Some("deleted") {
                "deleted"
            } else {
                "updated"
            };
            if seen.insert((action.to_owned(), fc.contact_name.clone())) {
                out.push(crate::commands::ActivityContactRef {
                    action: action.to_owned(),
                    contact_name: fc.contact_name.clone(),
                });
            }
        }
        out.truncate(100);
        out
    }

    fn resolve_read_path(&self, path: &Path) -> Result<PathBuf, EngineError> {
        if let Some(roots) = &self.automation_roots {
            roots.check_read_path(path)
        } else {
            Ok(path.to_path_buf())
        }
    }

    fn resolve_write_path(&self, path: &Path) -> Result<PathBuf, EngineError> {
        if let Some(roots) = &self.automation_roots {
            roots.check_write_path(path)
        } else {
            Ok(path.to_path_buf())
        }
    }

    /// Dispatch a synchronous registered command.
    pub fn dispatch(&mut self, command: Command) -> Result<CommandOutput, EngineError> {
        self.sync_if_db_changed()?;
        let pre_undo = undo_label_for(&command).map(|label| self.capture_undo_snapshot(label));
        let res = self.dispatch_inner(command);
        if res.is_ok()
            && let Some(snap) = pre_undo
        {
            self.undo_stack.push(snap);
            if self.undo_stack.len() > MAX_UNDO_HISTORY {
                self.undo_stack.remove(0);
            }
            self.redo_stack.clear();
        }
        res
    }

    fn capture_undo_snapshot(&self, label: &str) -> UndoSnapshot {
        UndoSnapshot {
            label: label.to_owned(),
            contacts: self.workspace.hub.contacts.clone(),
            groups: self.workspace.hub.groups.clone(),
            deleted_contacts: self.workspace.hub.deleted_contacts.clone(),
            deleted_groups: self.workspace.hub.deleted_groups.clone(),
        }
    }

    fn apply_undo_snapshot(&mut self, snap: UndoSnapshot) {
        self.workspace.hub.contacts = snap.contacts;
        self.workspace.hub.groups = snap.groups;
        self.workspace.hub.deleted_contacts = snap.deleted_contacts;
        self.workspace.hub.deleted_groups = snap.deleted_groups;
    }

    fn undo_last(&mut self) -> Result<CommandOutput, EngineError> {
        let Some(prev) = self.undo_stack.pop() else {
            return Err(EngineError::Validation("nothing to undo".to_owned()));
        };
        let label = prev.label.clone();
        let current = self.capture_undo_snapshot(&label);
        self.apply_undo_snapshot(prev);
        if let Err(err) = self.persist() {
            self.undo_stack.push(current);
            return Err(err);
        }
        self.redo_stack.push(current);
        if self.redo_stack.len() > MAX_UNDO_HISTORY {
            self.redo_stack.remove(0);
        }
        self.record_activity(
            "details",
            "undo",
            &format!("Undid: {label}"),
            "local",
            Vec::new(),
        );
        Ok(CommandOutput::Undone { label })
    }

    fn redo_last(&mut self) -> Result<CommandOutput, EngineError> {
        let Some(next) = self.redo_stack.pop() else {
            return Err(EngineError::Validation("nothing to redo".to_owned()));
        };
        let label = next.label.clone();
        let current = self.capture_undo_snapshot(&label);
        self.apply_undo_snapshot(next);
        if let Err(err) = self.persist() {
            self.redo_stack.push(current);
            return Err(err);
        }
        self.undo_stack.push(current);
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.record_activity(
            "details",
            "redo",
            &format!("Redid: {label}"),
            "local",
            Vec::new(),
        );
        Ok(CommandOutput::Redone { label })
    }

    fn dispatch_inner(&mut self, command: Command) -> Result<CommandOutput, EngineError> {
        match command {
            Command::Health => Ok(CommandOutput::Health(HealthReport {
                app: "ContactsCraft".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
                timestamp: Utc::now(),
                mass_delete_threshold: MASS_DELETE_THRESHOLD,
                trash_retention_days: TRASH_RETENTION_DAYS,
                v1_providers: V1Provider::all().to_vec(),
                contact_count: self.workspace.hub.contacts.len(),
                group_count: self.workspace.hub.groups.len(),
                account_count: self.workspace.hub.accounts.len(),
                stage: "rust-native".to_owned(),
            })),
            Command::ListContacts {
                query,
                group_id,
                profile,
            } => Ok(self.list_contacts(query.as_deref(), group_id, profile)),
            Command::GetContact { id } => self.get_contact(id),
            Command::CreateContact { contact } => self.create_contact(*contact),
            Command::UpdateContact { contact } => self.update_contact(*contact),
            Command::DeleteContact { id } => self.delete_contact(id),
            Command::BulkDeleteContacts { contact_ids, force } => {
                self.bulk_delete_contacts(contact_ids, force)
            }
            Command::SetContactAvatar { contact_id, bytes } => {
                self.set_contact_avatar(contact_id, bytes)
            }
            Command::BulkUpdateContacts {
                contact_ids,
                company,
                title,
                profile,
                pinned,
                add_group_ids,
                remove_group_ids,
                clear_notes,
                normalize_phones_country,
            } => self.bulk_update(BulkUpdateArgs {
                contact_ids,
                company,
                title,
                profile,
                pinned,
                add_group_ids,
                remove_group_ids,
                clear_notes,
                normalize_phones_country,
            }),
            Command::ParseSignature { text } => {
                Ok(CommandOutput::Signature(parse_signature(&text).into()))
            }
            Command::ListGroups => Ok(CommandOutput::Groups {
                groups: self.workspace.hub.groups.clone(),
            }),
            Command::CreateGroup {
                name,
                provider,
                member_ids,
            } => self.create_group(name, provider, member_ids),
            Command::UpdateGroup {
                id,
                name,
                member_ids,
            } => self.update_group(id, name, member_ids),
            Command::DeleteGroup { id } => self.delete_group(id),
            Command::ListSmartFilters => Ok(CommandOutput::SmartFilters {
                filters: self.workspace.smart_filters.clone(),
            }),
            Command::SaveSmartFilter { filter } => self.save_smart_filter(filter),
            Command::DeleteSmartFilter { id } => self.delete_smart_filter(&id),
            Command::EvaluateSmartFilter { id } => self.evaluate_filter(&id),
            Command::ScanDuplicates => Ok(CommandOutput::Duplicates {
                clusters: find_duplicates(
                    &self.workspace.hub.contacts,
                    &self.workspace.ignored_pairs,
                ),
            }),
            Command::MergeContacts {
                contact_ids,
                primary_id,
                overrides,
            } => self.merge_cluster(&contact_ids, primary_id, overrides.as_ref()),
            Command::MergeAllExact => self.merge_exact(),
            Command::IgnoreDuplicatePair { a, b } => {
                self.workspace.ignored_pairs.ignore_pair(a, b);
                self.persist()?;
                Ok(CommandOutput::Ignored {
                    total_pairs: self.workspace.ignored_pairs.len(),
                })
            }
            Command::ScanHygiene => Ok(CommandOutput::HygieneIssues {
                issues: find_hygiene_issues(&self.workspace.hub.contacts),
            }),
            Command::ApplyHygieneFix {
                contact_id,
                issue_type,
            } => self.apply_hygiene(contact_id, issue_type),
            Command::ListAccounts => {
                let mut accounts = self.workspace.hub.accounts.clone();
                let creds = self.credentials.load_all().unwrap_or_default();
                for acc in &mut accounts {
                    if acc
                        .account_email
                        .as_deref()
                        .is_none_or(|s| s.trim().is_empty())
                        && let Some(c) = creds.get(&acc.id)
                    {
                        acc.account_email = credential_display_email(c);
                    }
                }
                Ok(CommandOutput::Accounts { accounts })
            }
            Command::AddAccount { account } => self.add_account(account),
            Command::UpdateAccount { account } => self.update_account(account),
            Command::RemoveAccount { id } => self.remove_account(&id),
            Command::SaveAccountCredentials {
                account_id,
                credentials,
            } => self.save_account_credentials(account_id, credentials),
            Command::DeleteAccountCredentials { account_id } => {
                self.credentials.remove(&account_id)?;
                Ok(CommandOutput::Deleted { id: account_id })
            }
            Command::ListCredentialStatuses => self.list_credential_statuses(),
            Command::SyncPreview => {
                let plan = contactscraft_core::compute_dry_run_plan(
                    &self.workspace.hub.contacts,
                    &self.workspace.hub.groups,
                    &self.workspace.hub.deleted_contacts,
                    &self.workspace.hub.deleted_groups,
                    &self.workspace.hub.accounts,
                );
                Ok(CommandOutput::SyncPreview(Box::new(plan)))
            }
            Command::SyncRun { .. } => Err(EngineError::Unsupported(
                "use dispatch_async() to execute SyncRun",
            )),
            Command::ListConflicts => Ok(CommandOutput::Conflicts {
                conflicts: self.workspace.hub.pending_conflicts.clone(),
            }),
            Command::ResolveConflict {
                conflict_id,
                resolution,
            } => self.resolve_conflict(&conflict_id, resolution),
            Command::ResyncContact {
                contact_id,
                account_id,
            } => self.resync_contact(contact_id, account_id.as_deref()),
            Command::GetBackupSettings => Ok(CommandOutput::BackupSettings {
                retention_count: self.backup_settings.retention_count,
                auto_backup_before_sync: self.backup_settings.auto_backup_before_sync,
                backup_dir: self.backup_settings.backup_dir.display().to_string(),
            }),
            Command::UpdateBackupSettings {
                retention_count,
                auto_backup_before_sync,
            } => {
                let clamped = retention_count.clamp(1, 500);
                self.store
                    .save_backup_settings(clamped, auto_backup_before_sync)?;
                self.backup_settings.retention_count = clamped;
                self.backup_settings.auto_backup_before_sync = auto_backup_before_sync;
                self.last_data_version =
                    self.store.data_version().unwrap_or(self.last_data_version);
                Ok(CommandOutput::BackupSettings {
                    retention_count: self.backup_settings.retention_count,
                    auto_backup_before_sync: self.backup_settings.auto_backup_before_sync,
                    backup_dir: self.backup_settings.backup_dir.display().to_string(),
                })
            }
            Command::ListBackups { provider } => Ok(CommandOutput::Backups {
                backups: list_snapshots(provider, &self.backup_settings)?,
            }),
            Command::CreateBackup { provider, reason } => {
                let entry = create_snapshot(
                    provider,
                    reason,
                    &self.workspace.hub.contacts,
                    &self.backup_settings,
                    Utc::now(),
                )?;
                self.record_activity(
                    "backup",
                    "backup_created",
                    &format!("Saved backup {}", entry.filename),
                    provider.as_dir_name(),
                    Vec::new(),
                );
                Ok(CommandOutput::Backup(entry))
            }
            Command::RestoreBackup {
                provider,
                filename,
                push_to_cloud,
            } => self.restore_backup(provider, &filename, push_to_cloud),
            Command::ListTrash => {
                let pruned =
                    prune_expired_trash(&mut self.workspace.hub.deleted_contacts, Utc::now());
                if pruned > 0 {
                    self.persist()?;
                }
                Ok(CommandOutput::Trash {
                    items: list_trash(&self.workspace.hub.deleted_contacts, Utc::now()),
                })
            }
            Command::RestoreTrash { contact_id } => self.restore_trash(contact_id),
            Command::PurgeTrash { contact_id } => {
                let removed = purge_trash_preserving_pending(
                    &mut self.workspace.hub.deleted_contacts,
                    contact_id,
                );
                self.persist()?;
                Ok(CommandOutput::Purged {
                    removed_count: removed,
                })
            }
            Command::ImportFile { path } => self.import_file(&path),
            Command::ExportFile {
                path,
                format,
                contact_ids,
            } => self.export_file(&path, format, contact_ids.as_deref()),
            Command::Undo => self.undo_last(),
            Command::Redo => self.redo_last(),
            Command::UndoStatus => Ok(CommandOutput::UndoStatus {
                can_undo: !self.undo_stack.is_empty(),
                can_redo: !self.redo_stack.is_empty(),
                undo_label: self.undo_stack.last().map(|s| s.label.clone()),
                redo_label: self.redo_stack.last().map(|s| s.label.clone()),
            }),
            Command::ListActivity { limit } => {
                let _ = self.sync_if_db_changed();
                let max = limit.unwrap_or(100);
                let events = self
                    .workspace
                    .activity_log
                    .iter()
                    .take(max)
                    .cloned()
                    .collect();
                Ok(CommandOutput::Activity { events })
            }
            Command::ListEnrichmentSuggestions { contact_id } => {
                let _ = self.sync_if_db_changed();
                let items = self
                    .workspace
                    .enrichment_suggestions
                    .iter()
                    .filter(|s| contact_id.is_none_or(|cid| s.contact_id == cid))
                    .cloned()
                    .collect();
                Ok(CommandOutput::EnrichmentSuggestions(items))
            }
            Command::GenerateLocalEnrichmentSuggestions => {
                let _ = self.sync_if_db_changed();
                let generated = generate_domain_propagation_suggestions(
                    &self.workspace.hub.contacts,
                    Utc::now(),
                );
                let added = self.persist_enrichment_suggestions(&generated)?;
                let pending = self
                    .workspace
                    .enrichment_suggestions
                    .iter()
                    .filter(|s| s.status == EnrichmentStatus::Pending)
                    .count();
                Ok(CommandOutput::EnrichmentUpdated {
                    generated: added,
                    pending,
                })
            }
            Command::SaveEnrichmentSuggestions { suggestions } => {
                let _ = self.sync_if_db_changed();
                let added = self.persist_enrichment_suggestions(&suggestions)?;
                let pending = self
                    .workspace
                    .enrichment_suggestions
                    .iter()
                    .filter(|s| s.status == EnrichmentStatus::Pending)
                    .count();
                Ok(CommandOutput::EnrichmentUpdated {
                    generated: added,
                    pending,
                })
            }
            Command::AcceptEnrichmentSuggestion { suggestion_id } => {
                let _ = self.sync_if_db_changed();
                let suggestion = self
                    .workspace
                    .enrichment_suggestions
                    .iter()
                    .find(|s| s.id == suggestion_id)
                    .cloned()
                    .ok_or_else(|| {
                        EngineError::NotFound(format!("enrichment suggestion {suggestion_id}"))
                    })?;
                let mut contact = self
                    .workspace
                    .hub
                    .contacts
                    .iter()
                    .find(|c| c.id == suggestion.contact_id)
                    .cloned()
                    .ok_or_else(|| {
                        EngineError::NotFound(format!("contact {}", suggestion.contact_id))
                    })?;
                let changed = apply_enrichment_suggestion(&mut contact, &suggestion);
                let prev_contact = self
                    .workspace
                    .hub
                    .contacts
                    .iter()
                    .find(|c| c.id == suggestion.contact_id)
                    .cloned();
                let updated = if changed {
                    match self.dispatch(Command::UpdateContact {
                        contact: Box::new(contact.clone()),
                    })? {
                        CommandOutput::Contact(c) => c,
                        _ => Box::new(contact),
                    }
                } else {
                    Box::new(contact)
                };
                if let Err(err) =
                    self.set_enrichment_suggestion_status(suggestion_id, EnrichmentStatus::Accepted)
                {
                    if changed && let Some(prev) = prev_contact {
                        let _ = self.dispatch(Command::UpdateContact {
                            contact: Box::new(prev),
                        });
                    }
                    return Err(err);
                }
                Ok(CommandOutput::EnrichmentSuggestionApplied {
                    suggestion_id,
                    contact: updated,
                })
            }
            Command::DismissEnrichmentSuggestion { suggestion_id } => {
                let _ = self.sync_if_db_changed();
                if !self
                    .workspace
                    .enrichment_suggestions
                    .iter()
                    .any(|s| s.id == suggestion_id)
                {
                    return Err(EngineError::NotFound(format!(
                        "enrichment suggestion {suggestion_id}"
                    )));
                }
                self.set_enrichment_suggestion_status(suggestion_id, EnrichmentStatus::Dismissed)?;
                let pending = self
                    .workspace
                    .enrichment_suggestions
                    .iter()
                    .filter(|s| s.status == EnrichmentStatus::Pending)
                    .count();
                Ok(CommandOutput::EnrichmentUpdated {
                    generated: 0,
                    pending,
                })
            }
        }
    }

    /// Read a cached enrichment lookup entry from SQLite.
    pub fn get_enrichment_cache(
        &self,
        key: &str,
    ) -> Result<Option<EnrichmentCacheEntry>, EngineError> {
        self.store.get_enrichment_cache(key)
    }

    /// Write a cached enrichment lookup entry to SQLite.
    pub fn put_enrichment_cache(
        &mut self,
        entry: &EnrichmentCacheEntry,
    ) -> Result<(), EngineError> {
        self.store.put_enrichment_cache(entry)?;
        self.last_data_version = self.store.data_version().unwrap_or(self.last_data_version);
        Ok(())
    }

    fn persist_enrichment_suggestions(
        &mut self,
        suggestions: &[EnrichmentSuggestion],
    ) -> Result<usize, EngineError> {
        let added = self.store.upsert_enrichment_suggestions(suggestions)?;
        self.workspace.enrichment_suggestions = self.store.load_enrichment_suggestions()?;
        if let Ok(ver) = self.store.data_version() {
            self.last_data_version = ver;
        }
        Ok(added)
    }

    fn set_enrichment_suggestion_status(
        &mut self,
        id: Uuid,
        status: EnrichmentStatus,
    ) -> Result<(), EngineError> {
        self.store.update_enrichment_suggestion_status(id, status)?;
        self.workspace.enrichment_suggestions = self.store.load_enrichment_suggestions()?;
        if let Ok(ver) = self.store.data_version() {
            self.last_data_version = ver;
        }
        Ok(())
    }

    /// Dispatch a command including async `Command::SyncRun`.
    pub async fn dispatch_async(&mut self, command: Command) -> Result<CommandOutput, EngineError> {
        match command {
            Command::SyncRun {
                provider_filter,
                force,
            } => {
                self.run_sync_command(provider_filter.as_deref(), force)
                    .await
            }
            other => self.dispatch(other),
        }
    }

    async fn run_sync_command(
        &mut self,
        provider_filter: Option<&str>,
        force: bool,
    ) -> Result<CommandOutput, EngineError> {
        const SYNC_LEASE_TTL_SECS: i64 = 120;
        let lease_owner = Uuid::new_v4().to_string();
        if !self
            .store
            .try_acquire_sync_lease(&lease_owner, Utc::now(), SYNC_LEASE_TTL_SECS)?
        {
            return Err(EngineError::Sync(SyncError::Busy));
        }

        let db_path = self.store.db_path().map(Path::to_path_buf);
        let mut lease_guard = SyncLeaseDropGuard {
            db_path: db_path.clone(),
            owner: lease_owner.clone(),
            armed: true,
        };
        let renew_handle = db_path.map(|path| {
            let owner = lease_owner.clone();
            tokio::spawn(async move {
                let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
                interval.tick().await;
                loop {
                    interval.tick().await;
                    let p = path.clone();
                    let o = owner.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Ok(mut s) = HubStore::open(&p) {
                            let _ = s.renew_sync_lease(&o, Utc::now());
                        }
                    })
                    .await;
                }
            })
        });

        let res = self.run_sync_inner(provider_filter, force).await;
        if let Some(handle) = renew_handle {
            handle.abort();
        }
        let _ = self.store.release_sync_lease(&lease_owner);
        lease_guard.armed = false;
        res
    }

    fn build_sync_connectors_and_creds(
        &self,
        creds: &mut HashMap<String, ProviderCredentials>,
    ) -> HashMap<String, Arc<dyn ProviderClient>> {
        let enabled_cloud_providers: HashSet<String> = self
            .workspace
            .hub
            .accounts
            .iter()
            .filter(|a| {
                a.enabled
                    && matches!(
                        a.provider,
                        ProviderKind::Google
                            | ProviderKind::ICloud
                            | ProviderKind::M365
                            | ProviderKind::Yahoo
                            | ProviderKind::Nextcloud
                            | ProviderKind::CardDav
                    )
            })
            .map(|a| a.provider.as_key().to_owned())
            .collect();

        let mut effective_connectors = self.connectors.clone();
        for acc in &self.workspace.hub.accounts {
            if !acc.enabled {
                continue;
            }
            if !effective_connectors.contains_key(&acc.id) {
                let default_client: Option<Arc<dyn ProviderClient>> = match acc.provider {
                    ProviderKind::Google => Some(Arc::new(GoogleConnector::default())),
                    ProviderKind::ICloud => {
                        let connector = acc
                            .server_url
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .or_else(|| {
                                std::env::var("CONTACTSCRAFT_CARDDAV_BASE_URL")
                                    .ok()
                                    .map(|url| url.trim().to_owned())
                                    .filter(|url| !url.is_empty())
                            })
                            .map_or_else(ICloudConnector::default, |url| {
                                ICloudConnector::new(&url)
                            });
                        Some(Arc::new(connector))
                    }
                    ProviderKind::Yahoo => {
                        let url = acc
                            .server_url
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| CardDavPreset::Yahoo.default_base_url());
                        Some(Arc::new(GenericCardDavConnector::new(
                            CardDavPreset::Yahoo,
                            url,
                        )))
                    }
                    ProviderKind::Nextcloud => {
                        let url = acc.server_url.as_deref().map(str::trim).unwrap_or_default();
                        Some(Arc::new(GenericCardDavConnector::new(
                            CardDavPreset::Nextcloud,
                            url,
                        )))
                    }
                    ProviderKind::CardDav => {
                        let preset = CardDavPreset::from_slug(acc.carddav_preset.as_deref());
                        let url = acc
                            .server_url
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| preset.default_base_url());
                        Some(Arc::new(GenericCardDavConnector::new(preset, url)))
                    }
                    ProviderKind::M365 => Some(Arc::new(M365Connector::default())),
                    ProviderKind::MacOs => {
                        Some(Arc::new(contactscraft_macos::MacOsContactsConnector::new(
                            enabled_cloud_providers.clone(),
                        )))
                    }
                    ProviderKind::Local => None,
                };
                if let Some(client) = default_client {
                    effective_connectors.insert(acc.id.clone(), client);
                }
            }
            if acc.provider == ProviderKind::MacOs && !creds.contains_key(&acc.id) {
                creds.insert(acc.id.clone(), ProviderCredentials::LocalOs);
            }
        }
        effective_connectors
    }

    async fn refresh_expired_oauth_creds(
        &mut self,
        provider_filter: Option<&str>,
        creds: &mut HashMap<String, ProviderCredentials>,
    ) -> BTreeMap<String, String> {
        let mut refresh_errors = BTreeMap::new();
        let accounts = self.workspace.hub.accounts.clone();
        let now = Utc::now();
        for acc in &accounts {
            if !acc.enabled
                || !provider_filter.is_none_or(|f| acc.id == f || acc.provider.as_key() == f)
            {
                continue;
            }
            let Some(current) = creds.get(&acc.id).cloned() else {
                continue;
            };
            if !current.is_token_expired(now, 300) {
                continue;
            }
            let tenant_id = match &current {
                ProviderCredentials::OAuth2 { tenant_id, .. } => tenant_id.as_deref(),
                _ => continue,
            };
            let (Ok(token_url), Ok(http)) = (
                oauth_token_url(acc.provider, tenant_id),
                build_oauth_http_client(),
            ) else {
                continue;
            };
            match refresh_oauth_token(&http, &token_url, &current, now).await {
                Ok(refreshed) => {
                    if let Err(err) = self.credentials.set(&acc.id, refreshed.clone()) {
                        refresh_errors.insert(
                            acc.id.clone(),
                            format!("failed saving refreshed token: {err}"),
                        );
                    } else {
                        creds.insert(acc.id.clone(), refreshed);
                    }
                }
                Err(err) => {
                    refresh_errors.insert(acc.id.clone(), err.to_string());
                }
            }
        }
        refresh_errors
    }

    fn merge_concurrent_local_edits(ws: &mut LoadedWorkspace, latest: LoadedWorkspace) {
        // 1. Merge deleted contact/group tombstones first so concurrent deletes aren't resurrected.
        let mut tomb_contact_ids: HashSet<String> = ws
            .hub
            .deleted_contacts
            .iter()
            .map(|t| t.contact_id.clone())
            .collect();
        for tomb in latest.hub.deleted_contacts {
            if tomb_contact_ids.insert(tomb.contact_id.clone()) {
                ws.hub.deleted_contacts.push(tomb);
            }
        }
        ws.hub
            .contacts
            .retain(|c| !tomb_contact_ids.contains(&c.id.to_string()));

        let mut tomb_group_ids: HashSet<String> = ws
            .hub
            .deleted_groups
            .iter()
            .map(|t| t.group_id.clone())
            .collect();
        for dg in latest.hub.deleted_groups {
            if tomb_group_ids.insert(dg.group_id.clone()) {
                ws.hub.deleted_groups.push(dg);
            }
        }
        ws.hub
            .groups
            .retain(|g| !tomb_group_ids.contains(&g.id.to_string()));

        // 2. Merge contacts using an O(1) index map and preserve explicit ResyncContact resets.
        let mut idx_by_id: HashMap<Uuid, usize> = ws
            .hub
            .contacts
            .iter()
            .enumerate()
            .map(|(i, c)| (c.id, i))
            .collect();
        for latest_contact in latest.hub.contacts {
            if tomb_contact_ids.contains(&latest_contact.id.to_string()) {
                continue;
            }
            if let Some(&idx) = idx_by_id.get(&latest_contact.id) {
                let slot = &mut ws.hub.contacts[idx];
                if latest_contact.updated_at > slot.updated_at {
                    let mut merged = latest_contact;
                    for (k, v) in &slot.links {
                        let resync_reset = merged
                            .links
                            .get(k)
                            .is_some_and(|ml| ml.last_synced_hash.is_none() && !ml.read_only);
                        if !resync_reset {
                            merged.links.insert(k.clone(), v.clone());
                        }
                    }
                    for (k, v) in &slot.source_accounts {
                        merged.source_accounts.insert(k.clone(), v.clone());
                    }
                    *slot = merged;
                }
            } else {
                let pos = ws.hub.contacts.len();
                idx_by_id.insert(latest_contact.id, pos);
                ws.hub.contacts.push(latest_contact);
            }
        }

        // 3. Merge groups, accounts, smart filters, ignored pairs, and pending conflicts.
        let synced_group_ids: HashSet<Uuid> = ws.hub.groups.iter().map(|g| g.id).collect();
        for g in latest.hub.groups {
            if !tomb_group_ids.contains(&g.id.to_string()) && !synced_group_ids.contains(&g.id) {
                ws.hub.groups.push(g);
            }
        }
        let error_by_acc: HashMap<String, Option<String>> = ws
            .hub
            .accounts
            .iter()
            .map(|a| (a.id.clone(), a.last_error.clone()))
            .collect();
        ws.hub.accounts = latest
            .hub
            .accounts
            .into_iter()
            .map(|mut acc| {
                if let Some(err) = error_by_acc.get(&acc.id) {
                    acc.last_error = err.clone();
                }
                acc
            })
            .collect();
        let synced_filter_ids: HashSet<String> =
            ws.smart_filters.iter().map(|f| f.id.clone()).collect();
        for f in latest.smart_filters {
            if !synced_filter_ids.contains(&f.id) {
                ws.smart_filters.push(f);
            }
        }
        ws.ignored_pairs.merge_from(latest.ignored_pairs);
        let conflict_ids: HashSet<String> = ws
            .hub
            .pending_conflicts
            .iter()
            .map(|c| c.id.clone())
            .collect();
        for c in latest.hub.pending_conflicts {
            if !conflict_ids.contains(&c.id) {
                ws.hub.pending_conflicts.push(c);
            }
        }
    }

    async fn run_sync_inner(
        &mut self,
        provider_filter: Option<&str>,
        force: bool,
    ) -> Result<CommandOutput, EngineError> {
        self.reload()?;
        let pre_sync_version = self.store.data_version()?;
        let pre_sync_was_empty = self.workspace.hub.contacts.is_empty();
        let pre_contacts: HashMap<Uuid, CanonicalContact> = self
            .workspace
            .hub
            .contacts
            .iter()
            .map(|c| (c.id, c.clone()))
            .collect();
        let pre_tombstones: Vec<(String, String, usize)> = self
            .workspace
            .hub
            .deleted_contacts
            .iter()
            .map(|t| {
                let name = t
                    .display_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| {
                        let joined = format!(
                            "{} {}",
                            t.first_name.as_deref().unwrap_or(""),
                            t.last_name.as_deref().unwrap_or("")
                        );
                        let trimmed = joined.trim();
                        if trimmed.is_empty() {
                            "Unnamed contact".to_owned()
                        } else {
                            trimmed.to_owned()
                        }
                    });
                (t.contact_id.clone(), name, t.deleted_provider_ids.len())
            })
            .collect();

        if !pre_sync_was_empty {
            self.create_dedup_sync_backups(provider_filter);
        }

        let mut creds = self.credentials.load_all()?;
        let refresh_errors = self
            .refresh_expired_oauth_creds(provider_filter, &mut creds)
            .await;
        for failed_id in refresh_errors.keys() {
            creds.remove(failed_id);
        }
        let mut effective_connectors = self.build_sync_connectors_and_creds(&mut creds);
        for failed_id in refresh_errors.keys() {
            effective_connectors.remove(failed_id);
        }

        let report = self
            .sync_engine
            .sync_with_connectors(
                &mut self.workspace.hub,
                &effective_connectors,
                &creds,
                SyncRunParams {
                    provider_filter,
                    force,
                    now: Utc::now(),
                },
            )
            .await?;

        for acc in &mut self.workspace.hub.accounts {
            if let Some(err) = refresh_errors.get(&acc.id) {
                acc.last_error = Some(err.clone());
            } else if let Some(acc_report) = report.accounts.get(&acc.id) {
                acc.last_error = acc_report.error.as_deref().map(|err| {
                    if err == "missing credentials" {
                        "Not signed in — open Sync Sources and click Sign in".to_owned()
                    } else {
                        err.to_owned()
                    }
                });
            }
        }
        if pre_sync_was_empty && !self.workspace.hub.contacts.is_empty() {
            self.create_dedup_sync_backups(provider_filter);
        }
        let field_changes =
            Self::compute_sync_field_changes(&pre_contacts, &self.workspace.hub.contacts);
        let account_summaries: Vec<crate::commands::ActivityAccountSummary> = self
            .workspace
            .hub
            .accounts
            .iter()
            .filter_map(|acc| {
                let acc_report = report.accounts.get(&acc.id)?;
                Some(crate::commands::ActivityAccountSummary {
                    account_id: acc.id.clone(),
                    account_name: acc.name.clone(),
                    provider: acc.provider.as_key().to_owned(),
                    pulled: acc_report.pulled,
                    pushed: acc_report.pushed,
                    deleted: acc_report.deleted,
                    conflicts: acc_report.conflicts,
                    skipped: acc_report.skipped,
                    error: acc_report.error.as_deref().map(redact_secrets),
                })
            })
            .collect();
        let affected_contacts = Self::collect_sync_affected_contacts(
            &pre_tombstones,
            &self.workspace.hub.deleted_contacts,
            &field_changes,
        );
        self.persist_with_expected_version(pre_sync_version)?;

        let error_count = account_summaries
            .iter()
            .filter(|a| a.error.is_some())
            .count();
        let mut summary_counts = BTreeMap::new();
        if report.pulled > 0 {
            summary_counts.insert("pulled".to_owned(), report.pulled);
        }
        if report.pushed > 0 {
            summary_counts.insert("pushed".to_owned(), report.pushed);
        }
        let deleted_contacts_count = affected_contacts
            .iter()
            .filter(|c| c.action == "deleted")
            .count();
        if deleted_contacts_count > 0 {
            summary_counts.insert("deleted".to_owned(), deleted_contacts_count);
        } else if report.deleted > 0 {
            summary_counts.insert("deleted".to_owned(), report.deleted);
        }
        if report.conflicts > 0 {
            summary_counts.insert("conflicts".to_owned(), report.conflicts);
        }
        if error_count > 0 {
            summary_counts.insert("errors".to_owned(), error_count);
        }
        let summary_detail = if error_count > 0 {
            format!(
                "Synced {} account(s) ({error_count} error): {} pulled, {} pushed, {} conflicts",
                report.active_accounts, report.pulled, report.pushed, report.conflicts
            )
        } else {
            format!(
                "Synced {} account(s): {} pulled, {} pushed, {} conflicts",
                report.active_accounts, report.pulled, report.pushed, report.conflicts
            )
        };
        self.record_activity_event(ActivityEvent {
            id: Uuid::new_v4().to_string(),
            timestamp: Utc::now(),
            category: "sync".to_owned(),
            action: "sync_completed".to_owned(),
            detail: redact_secrets(&summary_detail),
            provider: provider_filter.unwrap_or("all").to_owned(),
            counts: summary_counts,
            field_changes,
            account_summaries,
            affected_contacts,
        });
        Ok(CommandOutput::SyncResult(Box::new(report)))
    }

    fn list_contacts(
        &self,
        query: Option<&str>,
        group_id: Option<Uuid>,
        profile: Option<ContactProfile>,
    ) -> CommandOutput {
        let q = query
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let contacts = self
            .workspace
            .hub
            .contacts
            .iter()
            .filter(|c| {
                if let Some(p) = profile
                    && c.profile != p
                {
                    return false;
                }
                if let Some(gid) = group_id
                    && !c.groups.contains(&gid)
                {
                    return false;
                }
                if let Some(needle) = q.as_deref() {
                    let hay = format!(
                        "{} {} {} {}",
                        c.first_name,
                        c.last_name,
                        c.company.as_deref().unwrap_or(""),
                        c.emails
                            .iter()
                            .map(|e| e.email.as_str())
                            .collect::<Vec<_>>()
                            .join(" ")
                    )
                    .to_ascii_lowercase();
                    return hay.contains(needle);
                }
                true
            })
            .cloned()
            .collect();
        CommandOutput::Contacts { contacts }
    }

    fn get_contact(&self, id: Uuid) -> Result<CommandOutput, EngineError> {
        let contact = self
            .workspace
            .hub
            .contacts
            .iter()
            .find(|c| c.id == id)
            .cloned()
            .ok_or_else(|| EngineError::NotFound(format!("contact {id}")))?;
        Ok(CommandOutput::Contact(Box::new(contact)))
    }

    fn create_contact(
        &mut self,
        mut contact: CanonicalContact,
    ) -> Result<CommandOutput, EngineError> {
        contact.updated_at = Some(Utc::now());
        for acc in &self.workspace.hub.accounts {
            if acc.enabled && acc.sync_direction.pushes() {
                let key = acc.id.trim().to_ascii_lowercase();
                if !contact.create_in_providers.contains(&key) {
                    contact.create_in_providers.push(key);
                }
            }
        }
        let display = contact_display_name(&contact);
        for g in &mut self.workspace.hub.groups {
            if contact.groups.contains(&g.id) && !g.members.contains(&contact.id) {
                g.members.push(contact.id);
            }
        }
        self.workspace.hub.contacts.insert(0, contact.clone());
        self.persist()?;
        self.record_activity(
            "details",
            "contact_created",
            &format!("Created {display}"),
            "local",
            Vec::new(),
        );
        Ok(CommandOutput::Contact(Box::new(contact)))
    }

    fn update_contact(
        &mut self,
        mut updated: CanonicalContact,
    ) -> Result<CommandOutput, EngineError> {
        let idx = self
            .workspace
            .hub
            .contacts
            .iter()
            .position(|c| c.id == updated.id)
            .ok_or_else(|| EngineError::NotFound(format!("contact {}", updated.id)))?;
        let before = self.workspace.hub.contacts[idx].clone();
        updated.updated_at = Some(Utc::now());
        updated.raw_vcard = None;
        let mut before_groups = before.groups.clone();
        before_groups.sort();
        let mut after_groups = updated.groups.clone();
        after_groups.sort();
        if before_groups != after_groups {
            for link_key in updated.links.keys() {
                if !updated.dirty_providers.iter().any(|k| k == link_key) {
                    updated.dirty_providers.push(link_key.clone());
                }
            }
            sync_group_memberships(&mut self.workspace.hub.groups, &updated);
        }
        let diffs = compute_contact_field_changes(&before, &updated);
        let display = contact_display_name(&updated);
        self.workspace.hub.contacts[idx] = updated.clone();
        self.persist()?;
        self.record_activity(
            "details",
            "contact_updated",
            &format!("Updated {display}"),
            "local",
            diffs,
        );
        Ok(CommandOutput::Contact(Box::new(updated)))
    }

    fn delete_contact(&mut self, id: Uuid) -> Result<CommandOutput, EngineError> {
        let idx = self
            .workspace
            .hub
            .contacts
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| EngineError::NotFound(format!("contact {id}")))?;
        let removed = self.workspace.hub.contacts.remove(idx);
        let display = contact_display_name(&removed);
        self.workspace
            .hub
            .deleted_contacts
            .push(create_tombstone(&removed, Utc::now()));
        self.persist()?;
        self.record_activity(
            "details",
            "contact_deleted",
            &format!("Moved {display} to 90-day Trash"),
            "local",
            Vec::new(),
        );
        Ok(CommandOutput::Deleted { id: id.to_string() })
    }

    fn set_contact_avatar(
        &mut self,
        contact_id: Uuid,
        bytes: Option<Vec<u8>>,
    ) -> Result<CommandOutput, EngineError> {
        let idx = self
            .workspace
            .hub
            .contacts
            .iter()
            .position(|c| c.id == contact_id)
            .ok_or_else(|| EngineError::NotFound(format!("contact {contact_id}")))?;
        let action = {
            let contact = &mut self.workspace.hub.contacts[idx];
            let next = bytes.filter(|b| !b.is_empty());
            let act = if let Some(raw) = next {
                contact.avatar_hash = Some(contactscraft_core::compute_avatar_hash(&raw));
                contact.avatar_bytes = Some(raw);
                contact.avatar_source = Some("local".to_owned());
                contact.avatar_width = None;
                contact.avatar_height = None;
                "avatar_updated"
            } else {
                contact.avatar_bytes = None;
                contact.avatar_hash = None;
                contact.avatar_source = None;
                contact.avatar_width = None;
                contact.avatar_height = None;
                "avatar_removed"
            };
            contact.raw_vcard = None;
            contact.updated_at = Some(Utc::now());
            act
        };
        let updated = self.workspace.hub.contacts[idx].clone();
        let display = contact_display_name(&updated);
        self.persist()?;
        self.record_activity(
            "contact",
            action,
            &format!("Updated photo for {display}"),
            "local",
            Vec::new(),
        );
        Ok(CommandOutput::Contact(Box::new(updated)))
    }

    fn bulk_delete_contacts(
        &mut self,
        contact_ids: Vec<Uuid>,
        force: bool,
    ) -> Result<CommandOutput, EngineError> {
        let id_set: HashSet<Uuid> = contact_ids.into_iter().collect();
        let matching_count = self
            .workspace
            .hub
            .contacts
            .iter()
            .filter(|c| id_set.contains(&c.id))
            .count();
        if matching_count == 0 {
            return Ok(CommandOutput::BulkDeleted {
                deleted_count: 0,
                backup_filename: None,
            });
        }
        if matching_count > MASS_DELETE_THRESHOLD && !force {
            return Err(EngineError::Core(
                contactscraft_core::CoreError::MassDeletionBlocked {
                    planned: matching_count,
                    threshold: MASS_DELETE_THRESHOLD,
                },
            ));
        }
        let backup_filename = create_snapshot(
            BackupProvider::Unified,
            BackupReason::Manual,
            &self.workspace.hub.contacts,
            &self.backup_settings,
            Utc::now(),
        )
        .ok()
        .map(|entry| entry.filename);

        let now = Utc::now();
        let mut kept = Vec::with_capacity(self.workspace.hub.contacts.len() - matching_count);
        let mut deleted_count = 0usize;
        for contact in self.workspace.hub.contacts.drain(..) {
            if id_set.contains(&contact.id) {
                self.workspace
                    .hub
                    .deleted_contacts
                    .push(create_tombstone(&contact, now));
                deleted_count += 1;
            } else {
                kept.push(contact);
            }
        }
        self.workspace.hub.contacts = kept;
        self.persist()?;
        self.record_activity(
            "contact",
            "bulk_deleted",
            &format!("Moved {deleted_count} contact(s) to 90-day Trash"),
            "local",
            Vec::new(),
        );
        Ok(CommandOutput::BulkDeleted {
            deleted_count,
            backup_filename,
        })
    }

    fn bulk_update(&mut self, args: BulkUpdateArgs) -> Result<CommandOutput, EngineError> {
        let id_set: HashSet<Uuid> = args.contact_ids.into_iter().collect();
        if id_set.is_empty() {
            return Err(EngineError::Validation(
                "contact_ids is required".to_owned(),
            ));
        }
        if id_set.len() >= 2 && !self.workspace.hub.contacts.is_empty() {
            let _ = create_snapshot(
                BackupProvider::Unified,
                BackupReason::Manual,
                &self.workspace.hub.contacts,
                &self.backup_settings,
                Utc::now(),
            );
        }

        let now = Utc::now();
        let mut updated_count = 0usize;
        for contact in &mut self.workspace.hub.contacts {
            if !id_set.contains(&contact.id) {
                continue;
            }
            let mut changed = false;
            if let Some(ref company) = args.company {
                contact.company = (!company.trim().is_empty()).then(|| company.trim().to_owned());
                changed = true;
            }
            if let Some(ref title) = args.title {
                contact.title = (!title.trim().is_empty()).then(|| title.trim().to_owned());
                changed = true;
            }
            if let Some(prof) = args.profile {
                contact.profile = prof;
                changed = true;
            }
            if let Some(pin) = args.pinned {
                contact.pinned = pin;
                changed = true;
            }
            if args.clear_notes {
                contact.notes = None;
                changed = true;
            }
            if let Some(ref country) = args.normalize_phones_country {
                let cc_opt =
                    (!country.trim().is_empty()).then(|| country.trim().to_ascii_uppercase());
                for phone in &mut contact.phones {
                    let region = cc_opt.as_deref().or(phone.country_code.as_deref());
                    let normalized = normalize_phone_e164(&phone.number, region);
                    if !normalized.is_empty() && normalized != phone.number {
                        phone.number = normalized;
                        if let Some(ref cc) = cc_opt {
                            phone.country_code = Some(cc.clone());
                        }
                        changed = true;
                    }
                }
            }
            let mut groups_changed = false;
            for &gid in &args.add_group_ids {
                if !contact.groups.contains(&gid) {
                    contact.groups.push(gid);
                    changed = true;
                    groups_changed = true;
                }
            }
            if !args.remove_group_ids.is_empty() {
                let before_len = contact.groups.len();
                contact
                    .groups
                    .retain(|gid| !args.remove_group_ids.contains(gid));
                if contact.groups.len() != before_len {
                    changed = true;
                    groups_changed = true;
                }
            }
            if groups_changed {
                let link_keys: Vec<String> = contact.links.keys().cloned().collect();
                for link_key in link_keys {
                    if !contact.dirty_providers.iter().any(|k| k == &link_key) {
                        contact.dirty_providers.push(link_key);
                    }
                }
                sync_group_memberships(&mut self.workspace.hub.groups, contact);
            }
            if changed {
                contact.updated_at = Some(now);
                contact.raw_vcard = None;
                updated_count += 1;
            }
        }
        if updated_count > 0 {
            self.persist()?;
            self.record_activity(
                "details",
                "bulk_update",
                &format!("Bulk updated {updated_count} contact(s)"),
                "local",
                Vec::new(),
            );
        }
        Ok(CommandOutput::BulkUpdated { updated_count })
    }

    fn create_group(
        &mut self,
        name: String,
        provider: contactscraft_core::GroupProviderKind,
        member_ids: Vec<Uuid>,
    ) -> Result<CommandOutput, EngineError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(EngineError::Validation("group name is required".to_owned()));
        }
        let group = ContactGroup {
            id: Uuid::new_v4(),
            name: trimmed.to_owned(),
            origin: GroupOrigin::Local,
            provider,
            remote_id: None,
            remote_ids: BTreeMap::new(),
            members: member_ids.clone(),
        };
        for c in &mut self.workspace.hub.contacts {
            if member_ids.contains(&c.id) && !c.groups.contains(&group.id) {
                c.groups.push(group.id);
                let link_keys: Vec<String> = c.links.keys().cloned().collect();
                for link_key in link_keys {
                    if !c.dirty_providers.iter().any(|k| k == &link_key) {
                        c.dirty_providers.push(link_key);
                    }
                }
            }
        }
        self.workspace.hub.groups.push(group.clone());
        self.persist()?;
        Ok(CommandOutput::Group(group))
    }

    fn update_group(
        &mut self,
        id: Uuid,
        name: Option<String>,
        member_ids: Option<Vec<Uuid>>,
    ) -> Result<CommandOutput, EngineError> {
        let idx = self
            .workspace
            .hub
            .groups
            .iter()
            .position(|g| g.id == id)
            .ok_or_else(|| EngineError::NotFound(format!("group {id}")))?;
        if let Some(n) = name.filter(|s| !s.trim().is_empty()) {
            self.workspace.hub.groups[idx].name = n.trim().to_owned();
        }
        if let Some(members) = member_ids {
            for c in &mut self.workspace.hub.contacts {
                let in_group = members.contains(&c.id);
                let mut changed = false;
                if in_group && !c.groups.contains(&id) {
                    c.groups.push(id);
                    changed = true;
                } else if !in_group {
                    let before_len = c.groups.len();
                    c.groups.retain(|gid| *gid != id);
                    if c.groups.len() != before_len {
                        changed = true;
                    }
                }
                if changed {
                    let link_keys: Vec<String> = c.links.keys().cloned().collect();
                    for link_key in link_keys {
                        if !c.dirty_providers.iter().any(|k| k == &link_key) {
                            c.dirty_providers.push(link_key);
                        }
                    }
                }
            }
            self.workspace.hub.groups[idx].members = members;
        }
        let updated = self.workspace.hub.groups[idx].clone();
        self.persist()?;
        Ok(CommandOutput::Group(updated))
    }

    fn delete_group(&mut self, id: Uuid) -> Result<CommandOutput, EngineError> {
        let idx = self
            .workspace
            .hub
            .groups
            .iter()
            .position(|g| g.id == id)
            .ok_or_else(|| EngineError::NotFound(format!("group {id}")))?;
        let removed = self.workspace.hub.groups.remove(idx);
        let now = Utc::now();
        for c in &mut self.workspace.hub.contacts {
            let before = c.groups.len();
            c.groups.retain(|gid| *gid != id);
            if c.groups.len() != before {
                c.updated_at = Some(now);
                c.raw_vcard = None;
                let link_keys: Vec<String> = c.links.keys().cloned().collect();
                for link_key in link_keys {
                    if !c.dirty_providers.iter().any(|k| k == &link_key) {
                        c.dirty_providers.push(link_key);
                    }
                }
            }
        }
        self.workspace
            .hub
            .deleted_groups
            .push(DeletedGroupTombstone {
                group_id: removed.id.to_string(),
                name: removed.name,
                origin: removed.origin,
                provider: removed.provider,
                remote_ids: removed.remote_ids,
                deleted_provider_ids: BTreeMap::new(),
                deleted_at: Utc::now(),
            });
        self.persist()?;
        Ok(CommandOutput::Deleted { id: id.to_string() })
    }

    fn save_smart_filter(
        &mut self,
        filter: contactscraft_core::SmartFilter,
    ) -> Result<CommandOutput, EngineError> {
        if let Some(pos) = self
            .workspace
            .smart_filters
            .iter()
            .position(|f| f.id == filter.id)
        {
            self.workspace.smart_filters[pos] = filter.clone();
        } else {
            self.workspace.smart_filters.push(filter.clone());
        }
        self.persist()?;
        Ok(CommandOutput::SmartFilter(filter))
    }

    fn delete_smart_filter(&mut self, id: &str) -> Result<CommandOutput, EngineError> {
        let before = self.workspace.smart_filters.len();
        self.workspace.smart_filters.retain(|f| f.id != id);
        if self.workspace.smart_filters.len() == before {
            return Err(EngineError::NotFound(format!("smart filter {id}")));
        }
        self.persist()?;
        Ok(CommandOutput::Deleted { id: id.to_owned() })
    }

    fn evaluate_filter(&self, id: &str) -> Result<CommandOutput, EngineError> {
        let filter = self
            .workspace
            .smart_filters
            .iter()
            .find(|f| f.id == id)
            .ok_or_else(|| EngineError::NotFound(format!("smart filter {id}")))?;
        let ids = evaluate_smart_filter(
            &self.workspace.hub.contacts,
            filter,
            &self.workspace.hub.groups,
        );
        Ok(CommandOutput::FilterMatches { ids })
    }

    fn merge_cluster(
        &mut self,
        contact_ids: &[Uuid],
        primary_id: Option<Uuid>,
        overrides: Option<&contactscraft_core::MergeFieldOverrides>,
    ) -> Result<CommandOutput, EngineError> {
        let members: Vec<CanonicalContact> = self
            .workspace
            .hub
            .contacts
            .iter()
            .filter(|c| contact_ids.contains(&c.id))
            .cloned()
            .collect();
        if members.len() < 2 {
            return Err(EngineError::Validation(
                "at least 2 contacts are required to merge".to_owned(),
            ));
        }
        let _ = create_snapshot(
            BackupProvider::Unified,
            BackupReason::PreMerge,
            &self.workspace.hub.contacts,
            &self.backup_settings,
            Utc::now(),
        )?;
        let outcome = merge_contacts(&members, primary_id, overrides, Utc::now())?;
        let dropped: HashSet<Uuid> = outcome.dropped_ids.into_iter().collect();
        self.workspace
            .hub
            .contacts
            .retain(|c| !dropped.contains(&c.id));
        if let Some(slot) = self
            .workspace
            .hub
            .contacts
            .iter_mut()
            .find(|c| c.id == outcome.merged.id)
        {
            let mut merged = outcome.merged.clone();
            merged.raw_vcard = None;
            *slot = merged;
        }
        self.workspace
            .hub
            .deleted_contacts
            .extend(outcome.remote_deletion_tombstones);
        self.persist()?;
        self.record_activity(
            "merge",
            "contacts_merged",
            &format!(
                "Merged {} duplicate(s) into {}",
                dropped.len() + 1,
                contact_display_name(&outcome.merged)
            ),
            "hub",
            Vec::new(),
        );
        Ok(CommandOutput::Contact(Box::new(outcome.merged)))
    }

    fn merge_exact(&mut self) -> Result<CommandOutput, EngineError> {
        let res = merge_all_exact(
            &self.workspace.hub.contacts,
            &self.workspace.ignored_pairs,
            Utc::now(),
        );
        let backup = if res.merged_clusters > 0 && !self.workspace.hub.contacts.is_empty() {
            Some(
                create_snapshot(
                    BackupProvider::Unified,
                    BackupReason::PreMerge,
                    &self.workspace.hub.contacts,
                    &self.backup_settings,
                    Utc::now(),
                )?
                .filename,
            )
        } else {
            None
        };
        if res.merged_clusters > 0 {
            self.workspace.hub.contacts = res.contacts;
            self.workspace
                .hub
                .deleted_contacts
                .extend(res.remote_deletion_tombstones);
            self.persist()?;
            self.record_activity(
                "merge",
                "merge_exact",
                &format!(
                    "Batch-merged {} exact cluster(s) ({} removed)",
                    res.merged_clusters, res.removed_contacts
                ),
                "hub",
                Vec::new(),
            );
        }
        Ok(CommandOutput::MergeExact(MergeExactReport {
            merged_clusters: res.merged_clusters,
            removed_contacts: res.removed_contacts,
            backup_filename: backup,
        }))
    }

    fn apply_hygiene(
        &mut self,
        contact_id: Uuid,
        issue_type: contactscraft_core::HygieneIssueType,
    ) -> Result<CommandOutput, EngineError> {
        let idx = self
            .workspace
            .hub
            .contacts
            .iter()
            .position(|c| c.id == contact_id)
            .ok_or_else(|| EngineError::NotFound(format!("contact {contact_id}")))?;
        let current = self.workspace.hub.contacts[idx].clone();
        match apply_hygiene_fix(&current, issue_type) {
            HygieneFixOutcome::Unchanged => Ok(CommandOutput::HygieneApplied {
                changed: false,
                deleted_to_trash: false,
            }),
            HygieneFixOutcome::Updated(mut updated) => {
                updated.updated_at = Some(Utc::now());
                updated.raw_vcard = None;
                self.workspace.hub.contacts[idx] = *updated;
                self.persist()?;
                Ok(CommandOutput::HygieneApplied {
                    changed: true,
                    deleted_to_trash: false,
                })
            }
            HygieneFixOutcome::DeleteToTrash => {
                let removed = self.workspace.hub.contacts.remove(idx);
                self.workspace
                    .hub
                    .deleted_contacts
                    .push(create_tombstone(&removed, Utc::now()));
                self.persist()?;
                Ok(CommandOutput::HygieneApplied {
                    changed: true,
                    deleted_to_trash: true,
                })
            }
        }
    }

    fn add_account(
        &mut self,
        account: contactscraft_core::AccountConfig,
    ) -> Result<CommandOutput, EngineError> {
        if self
            .workspace
            .hub
            .accounts
            .iter()
            .any(|a| a.id == account.id)
        {
            return Err(EngineError::Validation(format!(
                "account {} already exists",
                account.id
            )));
        }
        if matches!(account.provider, ProviderKind::MacOs | ProviderKind::Local)
            && self
                .workspace
                .hub
                .accounts
                .iter()
                .any(|a| a.provider == account.provider)
        {
            return Err(EngineError::Validation(format!(
                "{} is already connected. Edit or remove the existing source instead.",
                provider_display_label(account.provider)
            )));
        }
        let normalized_name = account.name.trim().to_ascii_lowercase();
        if !normalized_name.is_empty()
            && self.workspace.hub.accounts.iter().any(|a| {
                a.provider == account.provider
                    && a.name.trim().to_ascii_lowercase() == normalized_name
            })
        {
            return Err(EngineError::Validation(format!(
                "A {} source named \"{}\" already exists.",
                provider_display_label(account.provider),
                account.name.trim()
            )));
        }
        if matches!(
            account.provider,
            ProviderKind::Google
                | ProviderKind::ICloud
                | ProviderKind::M365
                | ProviderKind::Yahoo
                | ProviderKind::Nextcloud
                | ProviderKind::CardDav
        ) {
            let count = self
                .workspace
                .hub
                .accounts
                .iter()
                .filter(|a| a.provider == account.provider)
                .count();
            if count >= MAX_ACCOUNTS_PER_PROVIDER {
                return Err(EngineError::Validation(format!(
                    "maximum of {MAX_ACCOUNTS_PER_PROVIDER} {} accounts reached",
                    account.provider.as_key()
                )));
            }
        }
        self.workspace.hub.accounts.push(account.clone());
        self.persist()?;
        Ok(CommandOutput::Account(account))
    }

    fn update_account(
        &mut self,
        account: contactscraft_core::AccountConfig,
    ) -> Result<CommandOutput, EngineError> {
        let idx = self
            .workspace
            .hub
            .accounts
            .iter()
            .position(|a| a.id == account.id)
            .ok_or_else(|| EngineError::NotFound(format!("account {}", account.id)))?;
        let normalized_name = account.name.trim().to_ascii_lowercase();
        if !normalized_name.is_empty()
            && self.workspace.hub.accounts.iter().any(|a| {
                a.id != account.id
                    && a.provider == account.provider
                    && a.name.trim().to_ascii_lowercase() == normalized_name
            })
        {
            return Err(EngineError::Validation(format!(
                "A {} source named \"{}\" already exists.",
                provider_display_label(account.provider),
                account.name.trim()
            )));
        }
        self.workspace.hub.accounts[idx] = account.clone();
        self.persist()?;
        Ok(CommandOutput::Account(account))
    }

    fn remove_account(&mut self, id: &str) -> Result<CommandOutput, EngineError> {
        let before = self.workspace.hub.accounts.len();
        self.workspace.hub.accounts.retain(|a| a.id != id);
        if self.workspace.hub.accounts.len() == before {
            return Err(EngineError::NotFound(format!("account {id}")));
        }
        let link_key = id.trim().to_ascii_lowercase();
        self.workspace.hub.sync_tokens.remove(id);
        self.workspace.hub.sync_tokens.remove(&link_key);
        self.workspace
            .hub
            .pending_conflicts
            .retain(|c| c.account_id != id && c.account_id.trim().to_ascii_lowercase() != link_key);
        for c in &mut self.workspace.hub.contacts {
            c.links.remove(&link_key);
            c.links.remove(id);
            c.source_accounts.remove(&link_key);
            c.source_accounts.remove(id);
            c.dirty_providers
                .retain(|p| p.trim().to_ascii_lowercase() != link_key);
            c.create_in_providers
                .retain(|p| p.trim().to_ascii_lowercase() != link_key);
        }
        for g in &mut self.workspace.hub.groups {
            g.remote_ids.remove(&link_key);
            g.remote_ids.remove(id);
        }
        self.persist()?;
        let _ = self.credentials.remove(id);
        Ok(CommandOutput::Deleted { id: id.to_owned() })
    }

    fn save_account_credentials(
        &mut self,
        account_id: String,
        credentials: ProviderCredentials,
    ) -> Result<CommandOutput, EngineError> {
        let Some(provider_kind) = self
            .workspace
            .hub
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .map(|a| a.provider)
        else {
            return Err(EngineError::NotFound(format!("account {account_id}")));
        };
        if let Some(identity) = credential_identity(&credentials) {
            let existing = self.credentials.load_all()?;
            let duplicate = self.workspace.hub.accounts.iter().any(|other| {
                other.id != account_id
                    && other.provider == provider_kind
                    && existing
                        .get(&other.id)
                        .and_then(credential_identity)
                        .is_some_and(|other_id| other_id == identity)
            });
            if duplicate {
                return Err(EngineError::Validation(format!(
                    "A {} connection for {identity} already exists.",
                    provider_display_label(provider_kind)
                )));
            }
        }
        let provider = provider_kind.as_key().to_owned();
        let display_email = credential_display_email(&credentials);
        self.credentials.set(&account_id, credentials)?;
        if let Some(email) = display_email
            && let Some(acc) = self
                .workspace
                .hub
                .accounts
                .iter_mut()
                .find(|a| a.id == account_id)
            && acc.account_email.as_deref() != Some(email.as_str())
        {
            acc.account_email = Some(email);
            let _ = self.persist();
        }
        self.record_activity(
            "auth",
            "credentials_saved",
            &format!("Saved credentials for account {account_id}"),
            &provider,
            Vec::new(),
        );
        Ok(CommandOutput::CredentialsSaved { account_id })
    }

    fn list_credential_statuses(&self) -> Result<CommandOutput, EngineError> {
        let mut account_ids: Vec<String> = self.credentials.load_all()?.into_keys().collect();
        account_ids.sort();
        Ok(CommandOutput::CredentialStatuses { account_ids })
    }

    fn restore_backup(
        &mut self,
        provider: BackupProvider,
        filename: &str,
        push_to_cloud: bool,
    ) -> Result<CommandOutput, EngineError> {
        let restored =
            load_snapshot_contacts(provider, filename, &self.backup_settings, Utc::now())?;
        if !self.workspace.hub.contacts.is_empty() {
            let _ = create_snapshot(
                BackupProvider::Unified,
                BackupReason::Manual,
                &self.workspace.hub.contacts,
                &self.backup_settings,
                Utc::now(),
            )?;
        }
        let count = restored.len();
        let group_by_name: HashMap<String, Uuid> = self
            .workspace
            .hub
            .groups
            .iter()
            .map(|g| (g.name.trim().to_ascii_lowercase(), g.id))
            .collect();
        let match_existing = |cand: &CanonicalContact, pool: &[CanonicalContact]| {
            let emails: HashSet<String> = cand
                .emails
                .iter()
                .map(|e| normalize_email(&e.email))
                .filter(|s| !s.is_empty())
                .collect();
            let phones: HashSet<String> = cand
                .phones
                .iter()
                .flat_map(|p| phone_match_keys(&p.number, p.country_code.as_deref()))
                .collect();
            pool.iter().position(|ex| {
                (!emails.is_empty()
                    && ex
                        .emails
                        .iter()
                        .any(|e| emails.contains(&normalize_email(&e.email))))
                    || (!phones.is_empty()
                        && ex.phones.iter().any(|p| {
                            phone_match_keys(&p.number, p.country_code.as_deref())
                                .iter()
                                .any(|k| phones.contains(k))
                        }))
                    || (!cand.first_name.trim().is_empty()
                        && ex.first_name.eq_ignore_ascii_case(cand.first_name.trim())
                        && ex.last_name.eq_ignore_ascii_case(cand.last_name.trim()))
            })
        };

        let existing_snapshot = self.workspace.hub.contacts.clone();
        let mut hydrated = Vec::with_capacity(restored.len());
        let mut matched_existing_ids: HashSet<Uuid> = HashSet::new();
        for mut c in restored {
            if let Some(ex_idx) = match_existing(&c, &existing_snapshot) {
                let ex = &existing_snapshot[ex_idx];
                if matched_existing_ids.insert(ex.id) {
                    c.id = ex.id;
                    for &gid in &ex.groups {
                        if !c.groups.contains(&gid) {
                            c.groups.push(gid);
                        }
                    }
                    for (k, v) in &ex.links {
                        c.links.entry(k.clone()).or_insert_with(|| v.clone());
                    }
                    for (k, v) in &ex.source_accounts {
                        c.source_accounts
                            .entry(k.clone())
                            .or_insert_with(|| v.clone());
                    }
                }
            }
            for tag in &c.tags {
                if let Some(&gid) = group_by_name.get(&tag.trim().to_ascii_lowercase())
                    && !c.groups.contains(&gid)
                {
                    c.groups.push(gid);
                }
            }
            hydrated.push(c);
        }

        if provider == BackupProvider::Unified {
            self.workspace.hub.contacts = hydrated;
        } else {
            let prov_key = provider.as_dir_name();
            let mut next_contacts: Vec<CanonicalContact> = self
                .workspace
                .hub
                .contacts
                .drain(..)
                .filter(|c| !matched_existing_ids.contains(&c.id))
                .collect();
            let mut push_keys: Vec<String> = Vec::new();
            if push_to_cloud {
                push_keys = self
                    .workspace
                    .hub
                    .accounts
                    .iter()
                    .filter(|a| {
                        a.enabled && a.sync_direction.pushes() && a.provider.as_key() == prov_key
                    })
                    .map(|a| a.id.trim().to_ascii_lowercase())
                    .collect();
            }
            for mut c in hydrated {
                if !push_keys.is_empty() {
                    for k in &push_keys {
                        if !c.create_in_providers.contains(k) {
                            c.create_in_providers.push(k.clone());
                        }
                    }
                }
                next_contacts.push(c);
            }
            self.workspace.hub.contacts = next_contacts;
        }

        if push_to_cloud && provider == BackupProvider::Unified {
            let push_keys: Vec<String> = self
                .workspace
                .hub
                .accounts
                .iter()
                .filter(|a| a.enabled && a.sync_direction.pushes())
                .map(|a| a.id.trim().to_ascii_lowercase())
                .collect();
            for c in &mut self.workspace.hub.contacts {
                c.create_in_providers = push_keys.clone();
            }
        }
        let live_ids: HashSet<Uuid> = self.workspace.hub.contacts.iter().map(|c| c.id).collect();
        self.workspace
            .hub
            .pending_conflicts
            .retain(|c| live_ids.contains(&c.contact_id));
        for group in &mut self.workspace.hub.groups {
            group.members.retain(|id| live_ids.contains(id));
        }
        for c in &self.workspace.hub.contacts {
            for &gid in &c.groups {
                if let Some(group) = self.workspace.hub.groups.iter_mut().find(|g| g.id == gid)
                    && !group.members.contains(&c.id)
                {
                    group.members.push(c.id);
                }
            }
        }
        self.persist()?;
        self.record_activity(
            "backup",
            "backup_restored",
            &format!("Restored {count} contact(s) from {filename}"),
            provider.as_dir_name(),
            Vec::new(),
        );
        Ok(CommandOutput::BackupRestored {
            restored_count: count,
        })
    }

    fn restore_trash(&mut self, contact_id: Uuid) -> Result<CommandOutput, EngineError> {
        let restored = restore_from_trash(
            &mut self.workspace.hub.deleted_contacts,
            contact_id,
            &self.workspace.hub.accounts,
            &self.workspace.hub.groups,
            Utc::now(),
        )
        .ok_or_else(|| EngineError::NotFound(format!("trash entry {contact_id}")))?;
        self.workspace.hub.contacts.insert(0, restored.clone());
        self.persist()?;
        self.record_activity(
            "restore",
            "trash_restored",
            &format!(
                "Restored {} from 90-day Trash",
                contact_display_name(&restored)
            ),
            "local",
            Vec::new(),
        );
        Ok(CommandOutput::Contact(Box::new(restored)))
    }

    fn import_file(&mut self, path: &Path) -> Result<CommandOutput, EngineError> {
        const MAX_IMPORT_FILE_BYTES: u64 = 50 * 1024 * 1024;
        let safe_path = self.resolve_read_path(path)?;
        let file_len = fs::metadata(&safe_path)
            .map_err(|e| EngineError::Storage(format!("failed inspecting import file: {e}")))?
            .len();
        if file_len > MAX_IMPORT_FILE_BYTES {
            return Err(EngineError::Validation(format!(
                "import file exceeds {} MiB limit",
                MAX_IMPORT_FILE_BYTES / (1024 * 1024)
            )));
        }
        let ext = safe_path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let text = fs::read_to_string(&safe_path)
            .map_err(|e| EngineError::Storage(format!("failed reading import file: {e}")))?;

        let parsed = match ext.as_str() {
            "vcf" => parse_vcards(&text)?,
            "csv" => parse_csv(&text)?,
            _ => {
                return Err(EngineError::Validation(format!(
                    "unsupported file type '.{ext}'; expected .vcf or .csv"
                )));
            }
        };

        let backup = create_snapshot(
            BackupProvider::Unified,
            BackupReason::PreImport,
            &self.workspace.hub.contacts,
            &self.backup_settings,
            Utc::now(),
        )?;

        let now = Utc::now();
        let mut existing_emails: HashSet<String> = HashSet::new();
        let mut existing_phones: HashSet<String> = HashSet::new();
        let mut existing_names: Vec<String> = Vec::new();
        for c in &self.workspace.hub.contacts {
            for e in &c.emails {
                existing_emails.insert(normalize_email(&e.email));
            }
            for p in &c.phones {
                existing_phones.extend(phone_match_keys(&p.number, p.country_code.as_deref()));
            }
            let n = format!("{} {}", c.first_name.trim(), c.last_name.trim())
                .trim()
                .to_ascii_lowercase();
            if !n.is_empty() && n != "unknown" {
                existing_names.push(n);
            }
        }

        let push_keys: Vec<String> = self
            .workspace
            .hub
            .accounts
            .iter()
            .filter(|a| a.enabled && a.sync_direction.pushes())
            .map(|a| a.id.trim().to_ascii_lowercase())
            .collect();
        let mut imported = 0usize;
        let mut skipped = 0usize;
        for raw in parsed {
            let mut cand = CanonicalContact::from_parsed(raw, now);
            let email_dup = cand
                .emails
                .iter()
                .any(|e| existing_emails.contains(&normalize_email(&e.email)));
            let phone_dup = cand.phones.iter().any(|p| {
                phone_match_keys(&p.number, p.country_code.as_deref())
                    .iter()
                    .any(|k| existing_phones.contains(k))
            });
            let cname = format!("{} {}", cand.first_name.trim(), cand.last_name.trim())
                .trim()
                .to_ascii_lowercase();
            let name_dup = !cname.is_empty()
                && cname != "unknown"
                && existing_names
                    .iter()
                    .any(|ex| jaro_winkler_similarity(&cname, ex) > 0.90);
            if email_dup || phone_dup || name_dup {
                skipped += 1;
                continue;
            }
            for e in &cand.emails {
                existing_emails.insert(normalize_email(&e.email));
            }
            for p in &cand.phones {
                existing_phones.extend(phone_match_keys(&p.number, p.country_code.as_deref()));
            }
            if !cname.is_empty() && cname != "unknown" {
                existing_names.push(cname);
            }
            cand.create_in_providers = push_keys.clone();
            self.workspace.hub.contacts.push(cand);
            imported += 1;
        }
        if imported > 0 {
            self.persist()?;
        }
        self.record_activity(
            "backup",
            "contacts_imported",
            &format!("Imported {imported} contact(s), skipped {skipped} duplicate(s)"),
            "import",
            Vec::new(),
        );
        Ok(CommandOutput::Imported(ImportReport {
            imported,
            skipped,
            backup_filename: backup.filename,
        }))
    }

    fn export_file(
        &mut self,
        path: &Path,
        format: ExportFormat,
        contact_ids: Option<&[Uuid]>,
    ) -> Result<CommandOutput, EngineError> {
        let safe_path = self.resolve_write_path(path)?;
        let selected: Vec<&CanonicalContact> = match contact_ids {
            Some(ids) => {
                let id_set: HashSet<Uuid> = ids.iter().copied().collect();
                self.workspace
                    .hub
                    .contacts
                    .iter()
                    .filter(|c| id_set.contains(&c.id))
                    .collect()
            }
            None => self.workspace.hub.contacts.iter().collect(),
        };
        let content = match format {
            ExportFormat::Vcf => selected
                .iter()
                .map(|c| serialize_contact_vcard(&c.to_parsed(), VcardVersion::V3_0))
                .collect::<String>(),
            ExportFormat::Csv => {
                let parsed: Vec<_> = selected.iter().map(|c| c.to_parsed()).collect();
                write_contacts_csv(&parsed)
            }
            ExportFormat::IcsCalendar => {
                let parsed: Vec<_> = selected.iter().map(|c| c.to_parsed()).collect();
                write_birthdays_anniversaries_ics(&parsed)
            }
            ExportFormat::PrintableListHtml => {
                let parsed: Vec<_> = selected.iter().map(|c| c.to_parsed()).collect();
                write_printable_contact_list_html(&parsed, "ContactsCraft Directory")
            }
            ExportFormat::MailingLabelsHtml => {
                let parsed: Vec<_> = selected.iter().map(|c| c.to_parsed()).collect();
                write_mailing_labels_html(&parsed)
            }
        };
        if let Some(parent) = safe_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)
                .map_err(|e| EngineError::Storage(format!("failed creating export dir: {e}")))?;
        }
        craft_atomic::atomic_write(&safe_path, content.as_bytes())
            .map_err(|e| EngineError::Storage(format!("failed writing export file: {e}")))?;
        Ok(CommandOutput::Exported(ExportReport {
            path: safe_path,
            format,
            exported: selected.len(),
        }))
    }

    fn resolve_conflict(
        &mut self,
        conflict_id: &str,
        resolution: ConflictResolution,
    ) -> Result<CommandOutput, EngineError> {
        let Some(pos) = self
            .workspace
            .hub
            .pending_conflicts
            .iter()
            .position(|c| c.id == conflict_id)
        else {
            return Err(EngineError::NotFound(format!("conflict {conflict_id}")));
        };
        let conflict = self.workspace.hub.pending_conflicts.remove(pos);
        let now = Utc::now();
        let link_key = conflict.account_id.trim().to_ascii_lowercase();
        let strategy_label = match &resolution {
            ConflictResolution::KeepLocal => "keep_local",
            ConflictResolution::KeepRemote => "keep_remote",
            ConflictResolution::Custom { .. } => "field_by_field",
        };

        if let Some(contact) = self
            .workspace
            .hub
            .contacts
            .iter_mut()
            .find(|c| c.id == conflict.contact_id)
        {
            let before = contact.clone();
            match resolution {
                ConflictResolution::KeepLocal => {
                    if !contact.dirty_providers.contains(&link_key) {
                        contact.dirty_providers.push(link_key.clone());
                    }
                    contact.updated_at = Some(now);
                }
                ConflictResolution::KeepRemote => {
                    let remote = &conflict.remote_snapshot;
                    contact.first_name = remote.first_name.clone();
                    contact.last_name = remote.last_name.clone();
                    contact.nick_name = remote.nick_name.clone();
                    contact.pronouns = remote.pronouns.clone();
                    contact.phonetic_first_name = remote.phonetic_first_name.clone();
                    contact.phonetic_last_name = remote.phonetic_last_name.clone();
                    contact.company = remote.company.clone();
                    contact.title = remote.title.clone();
                    contact.emails = remote.emails.clone();
                    contact.phones = remote.phones.clone();
                    contact.addresses = remote.addresses.clone();
                    contact.urls = remote.urls.clone();
                    contact.relations = remote.relations.clone();
                    contact.custom_fields = remote.custom_fields.clone();
                    contact.extra_vcard_lines = remote.extra_vcard_lines.clone();
                    contact.birthday = remote.birthday.clone();
                    contact.anniversary = remote.anniversary.clone();
                    contact.notes = remote.notes.clone();
                    contact.tags = remote.tags.clone();
                    contact.raw_vcard = None;
                    if remote.avatar_bytes.is_some() {
                        contact.avatar_bytes = remote.avatar_bytes.clone();
                        contact.avatar_hash = remote.avatar_hash.clone();
                    }
                    contact.updated_at = Some(now);
                    let new_hash = compute_contact_hash(contact);
                    let new_content_hash =
                        contactscraft_core::compute_contact_content_hash(contact);
                    let new_av_hash = contact.avatar_hash.clone();
                    if let Some(link) = contact.links.get_mut(&link_key) {
                        if let Some(etag) = &conflict.remote_etag {
                            link.etag = Some(etag.clone());
                        }
                        link.last_synced_hash = Some(new_hash);
                        link.last_synced_avatar_hash = new_av_hash;
                        link.metadata
                            .insert("last_synced_remote_hash".to_owned(), new_content_hash);
                    }
                    contact.dirty_providers.retain(|p| p != &link_key);
                    let other_keys: Vec<String> = contact
                        .links
                        .keys()
                        .filter(|k| k.as_str() != link_key.as_str())
                        .cloned()
                        .collect();
                    for other in other_keys {
                        if !contact.dirty_providers.contains(&other) {
                            contact.dirty_providers.push(other);
                        }
                    }
                }
                ConflictResolution::Custom { contact: custom } => {
                    contact.first_name = custom.first_name;
                    contact.last_name = custom.last_name;
                    contact.nick_name = custom.nick_name;
                    contact.pronouns = custom.pronouns;
                    contact.phonetic_first_name = custom.phonetic_first_name;
                    contact.phonetic_last_name = custom.phonetic_last_name;
                    contact.company = custom.company;
                    contact.title = custom.title;
                    contact.emails = custom.emails;
                    contact.phones = custom.phones;
                    contact.addresses = custom.addresses;
                    contact.urls = custom.urls;
                    contact.relations = custom.relations;
                    contact.custom_fields = custom.custom_fields;
                    contact.extra_vcard_lines = custom.extra_vcard_lines;
                    contact.birthday = custom.birthday;
                    contact.anniversary = custom.anniversary;
                    contact.notes = custom.notes;
                    contact.tags = custom.tags;
                    contact.avatar_bytes = custom.avatar_bytes;
                    contact.avatar_hash = custom.avatar_hash;
                    contact.raw_vcard = None;
                    contact.updated_at = Some(now);
                    let linked_keys: Vec<String> = contact.links.keys().cloned().collect();
                    for key in linked_keys {
                        if !contact.dirty_providers.contains(&key) {
                            contact.dirty_providers.push(key);
                        }
                    }
                }
            }
            let field_changes = compute_contact_field_changes(&before, contact);
            let name = contact_display_name(contact);
            let detail = format!(
                "Resolved sync conflict for {name} ({}) via {strategy_label}",
                conflict.account_name
            );
            self.persist()?;
            self.record_activity_with_counts(
                "sync",
                "conflict_resolved",
                &detail,
                &conflict.account_name,
                BTreeMap::new(),
                field_changes,
            );
        } else {
            self.persist()?;
        }

        Ok(CommandOutput::ConflictResolved {
            conflict_id: conflict.id,
            contact_id: conflict.contact_id,
        })
    }

    fn resync_contact(
        &mut self,
        contact_id: Uuid,
        account_id: Option<&str>,
    ) -> Result<CommandOutput, EngineError> {
        let Some(contact) = self
            .workspace
            .hub
            .contacts
            .iter_mut()
            .find(|c| c.id == contact_id)
        else {
            return Err(EngineError::NotFound(format!("contact {contact_id}")));
        };
        let target_keys: Vec<String> = if let Some(acc_id) = account_id {
            let key = acc_id.trim().to_ascii_lowercase();
            if contact.links.contains_key(&key) {
                vec![key]
            } else {
                return Err(EngineError::NotFound(format!(
                    "link for account {acc_id} on contact {contact_id}"
                )));
            }
        } else {
            contact.links.keys().cloned().collect()
        };
        for key in &target_keys {
            if let Some(link) = contact.links.get_mut(key) {
                link.read_only = false;
                link.read_only_reason = None;
                link.last_synced_hash = None;
            }
            if !contact.dirty_providers.contains(key) {
                contact.dirty_providers.push(key.clone());
            }
        }
        contact.updated_at = Some(Utc::now());
        let name = contact_display_name(contact);
        self.persist()?;
        self.record_activity_with_counts(
            "sync",
            "contact_resync_queued",
            &format!(
                "Queued {name} for re-sync on {} account(s)",
                target_keys.len()
            ),
            "Local",
            BTreeMap::new(),
            Vec::new(),
        );
        Ok(CommandOutput::ContactQueuedForSync {
            contact_id,
            account_ids: target_keys,
        })
    }
}

struct BulkUpdateArgs {
    contact_ids: Vec<Uuid>,
    company: Option<String>,
    title: Option<String>,
    profile: Option<ContactProfile>,
    pinned: Option<bool>,
    add_group_ids: Vec<Uuid>,
    remove_group_ids: Vec<Uuid>,
    clear_notes: bool,
    normalize_phones_country: Option<String>,
}

fn sync_group_memberships(groups: &mut [ContactGroup], contact: &CanonicalContact) {
    for g in groups {
        if contact.groups.contains(&g.id) {
            if !g.members.contains(&contact.id) {
                g.members.push(contact.id);
            }
            if g.provider != contactscraft_core::GroupProviderKind::Local && contact.links.len() > 1
            {
                g.provider = contactscraft_core::GroupProviderKind::All;
            }
        } else {
            g.members.retain(|cid| *cid != contact.id);
        }
    }
}

const fn undo_label_for(cmd: &Command) -> Option<&'static str> {
    match cmd {
        Command::CreateContact { .. } => Some("Create contact"),
        Command::UpdateContact { .. } => Some("Edit contact"),
        Command::DeleteContact { .. } => Some("Delete contact"),
        Command::BulkDeleteContacts { .. } => Some("Bulk delete contacts"),
        Command::BulkUpdateContacts { .. } => Some("Bulk edit contacts"),
        Command::SetContactAvatar { .. } => Some("Update photo"),
        Command::CreateGroup { .. } => Some("Create group"),
        Command::UpdateGroup { .. } => Some("Update group"),
        Command::DeleteGroup { .. } => Some("Delete group"),
        Command::MergeContacts { .. } => Some("Merge contacts"),
        Command::MergeAllExact => Some("Merge exact duplicates"),
        Command::ApplyHygieneFix { .. } => Some("Apply hygiene fix"),
        Command::RestoreTrash { .. } => Some("Restore from Trash"),
        _ => None,
    }
}

fn provider_display_label(provider: ProviderKind) -> &'static str {
    match provider {
        ProviderKind::Google => "Google Contacts",
        ProviderKind::ICloud => "Apple iCloud",
        ProviderKind::M365 => "Microsoft 365",
        ProviderKind::Yahoo => "Yahoo",
        ProviderKind::Nextcloud => "Nextcloud",
        ProviderKind::CardDav => "Other Email / Server",
        ProviderKind::MacOs => "Local macOS Contacts",
        ProviderKind::Local => "Local",
    }
}

fn credential_display_email(creds: &ProviderCredentials) -> Option<String> {
    match creds {
        ProviderCredentials::AppPassword { apple_id, .. } => {
            let trimmed = apple_id.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        ProviderCredentials::OAuth2 {
            email: Some(email), ..
        } => {
            let trimmed = email.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        ProviderCredentials::OAuth2 { email: None, .. }
        | ProviderCredentials::LocalOs
        | ProviderCredentials::ApiKey { .. } => None,
    }
}

struct SyncLeaseDropGuard {
    db_path: Option<std::path::PathBuf>,
    owner: String,
    armed: bool,
}

impl Drop for SyncLeaseDropGuard {
    fn drop(&mut self) {
        if self.armed
            && let Some(ref path) = self.db_path
            && let Ok(mut store) = HubStore::open(path)
        {
            let _ = store.release_sync_lease(&self.owner);
        }
    }
}

fn credential_identity(creds: &ProviderCredentials) -> Option<String> {
    match creds {
        ProviderCredentials::AppPassword { apple_id, .. } => {
            let trimmed = apple_id.trim().to_ascii_lowercase();
            (!trimmed.is_empty()).then_some(trimmed)
        }
        ProviderCredentials::OAuth2 {
            email: Some(email), ..
        } => {
            let trimmed = email.trim().to_ascii_lowercase();
            (!trimmed.is_empty()).then_some(trimmed)
        }
        ProviderCredentials::OAuth2 { email: None, .. }
        | ProviderCredentials::LocalOs
        | ProviderCredentials::ApiKey { .. } => None,
    }
}
