//! Root `ContactsCraftApp` orchestrating fonts, theme tokens, header bar, sidebar,
//! shortcuts, panels, modals, avatar decoding, preferences mapping, and command-first dispatch.

use contactscraft_engine::{AppPrefs, Command, CommandOutput, Engine, EngineError};
use egui::{CentralPanel, Context, Event, Key, Margin, Panel, RichText, Stroke, Ui};

use crate::avatar::AvatarCache;
use crate::dashboard::render_dashboard;
use crate::header::render_header_bar;
use crate::i18n::Catalog;
use crate::inspector::{InspectorAction, render_inspector};
use crate::modals::render_modals;
use crate::sidebar::{SidebarAction, render_sidebar};
use crate::state::{
    ActiveModal, ColumnId, ContactDraft, DEFAULT_VISIBLE_COLUMNS, HostAction, MergeTab, NavSection,
    RuntimeInfo, ToastNotice, ToastTone, UiState,
};
use crate::table::{TableCtx, filtered_contacts, render_contacts_view};
use crate::theme::{
    NameFormat, RowDensity, ThemeMode, ThemePalette, UiFont, apply_theme, install_fonts, pill_badge,
};
use crate::views::{render_activity, render_backups, render_sync_sources, render_trash};

/// Main desktop UI state holding the command-first `Engine`.
pub struct ContactsCraftApp {
    engine: Engine,
    catalog: Catalog,
    state: UiState,
    avatar_cache: AvatarCache,
    installed_font: Option<UiFont>,
    applied_theme: Option<(ThemeMode, RowDensity)>,
    cached_palette: Option<ThemePalette>,
    pending_host_actions: Vec<HostAction>,
}

impl std::fmt::Debug for ContactsCraftApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContactsCraftApp")
            .field("contacts", &self.state.contacts.len())
            .field("status", &self.state.live_status)
            .finish_non_exhaustive()
    }
}

impl ContactsCraftApp {
    /// Construct the desktop UI around an `Engine` and hydrate initial view snapshots.
    #[must_use]
    pub fn new(mut engine: Engine) -> Self {
        let catalog = Catalog::english();
        let live_status = match engine.dispatch(Command::Health) {
            Ok(CommandOutput::Health(report)) => {
                format!("{} v{} · Ready", report.app, report.version)
            }
            Ok(_) => "ContactsCraft ready".to_owned(),
            Err(err) => err.to_string(),
        };
        let state = UiState {
            live_status,
            ..UiState::default()
        };
        let mut app = Self {
            engine,
            catalog,
            state,
            avatar_cache: AvatarCache::default(),
            installed_font: None,
            applied_theme: None,
            cached_palette: None,
            pending_host_actions: Vec::new(),
        };
        app.refresh();
        app
    }

    /// Apply persisted [`AppPrefs`] onto the active UI state.
    pub fn apply_prefs(&mut self, prefs: &AppPrefs) {
        self.state.theme_mode = match prefs.theme.trim().to_ascii_lowercase().as_str() {
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => ThemeMode::Auto,
        };
        self.state.ui_font = match prefs.interface_font.trim().to_ascii_lowercase().as_str() {
            "inter" | "suite" => UiFont::Inter,
            _ => UiFont::System,
        };
        self.state.density = match prefs.density.trim().to_ascii_lowercase().as_str() {
            "compact" => RowDensity::Compact,
            _ => RowDensity::Comfy,
        };
        self.state.name_format = match prefs.name_format.trim().to_ascii_lowercase().as_str() {
            "last_first" => NameFormat::LastFirst,
            _ => NameFormat::FirstLast,
        };
        let mut cols: Vec<ColumnId> = prefs
            .visible_columns
            .iter()
            .filter_map(|slug| ColumnId::from_slug(slug))
            .collect();
        if cols.is_empty() {
            cols = DEFAULT_VISIBLE_COLUMNS.to_vec();
        }
        if !cols.contains(&ColumnId::Name) {
            cols.insert(0, ColumnId::Name);
        }
        self.state.visible_columns = cols;
        self.state.backup_retention_count = prefs.retention_count.clamp(1, 500);
        self.state.backup_retention_draft = self.state.backup_retention_count.to_string();
        self.state.auto_backup_before_sync = prefs.auto_backup_before_sync;
        self.state.inspector_width = (prefs.inspector_width as f32).clamp(320.0, 680.0);
        self.state.onboarding_completed = prefs.onboarding_completed;
        self.state.last_seen_version = prefs.last_seen_version.clone();
        self.state.enrichment_search_provider =
            contactscraft_core::ByokSearchProvider::from_slug(&prefs.enrichment_search_provider);
        self.state.enrichment_searxng_url = prefs.enrichment_searxng_url.clone();
        self.state.local_llm_enabled = prefs.local_llm_enabled;
        self.state.auto_check_updates = prefs.auto_check_updates;
        let _ = self.engine.dispatch(Command::UpdateBackupSettings {
            retention_count: self.state.backup_retention_count,
            auto_backup_before_sync: self.state.auto_backup_before_sync,
        });
    }

    /// Export current UI display preferences into an [`AppPrefs`] snapshot for persistence.
    #[must_use]
    pub fn export_prefs(&self) -> AppPrefs {
        let theme = match self.state.theme_mode {
            ThemeMode::Auto => "auto",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        };
        let interface_font = match self.state.ui_font {
            UiFont::System => "system",
            UiFont::Inter => "inter",
        };
        let density = match self.state.density {
            RowDensity::Comfy => "comfy",
            RowDensity::Compact => "compact",
        };
        let name_format = match self.state.name_format {
            NameFormat::FirstLast => "first_last",
            NameFormat::LastFirst => "last_first",
        };
        AppPrefs {
            theme: theme.to_owned(),
            interface_font: interface_font.to_owned(),
            density: density.to_owned(),
            name_format: name_format.to_owned(),
            visible_columns: self
                .state
                .visible_columns
                .iter()
                .map(|c| c.slug().to_owned())
                .collect(),
            retention_count: self.state.backup_retention_count,
            auto_backup_before_sync: self.state.auto_backup_before_sync,
            inspector_width: self.state.inspector_width.round().clamp(320.0, 680.0) as u32,
            onboarding_completed: self.state.onboarding_completed,
            last_seen_version: self.state.last_seen_version.clone(),
            enrichment_search_provider: self.state.enrichment_search_provider.slug().to_owned(),
            enrichment_searxng_url: self.state.enrichment_searxng_url.clone(),
            local_llm_enabled: self.state.local_llm_enabled,
            auto_check_updates: self.state.auto_check_updates,
            ..AppPrefs::default()
        }
    }

    /// Access the live announcement / status line text.
    #[must_use]
    pub fn status_line(&self) -> &str {
        &self.state.live_status
    }

    /// Read-only access to current UI state (used by integration tests).
    #[must_use]
    pub fn ui_state(&self) -> &UiState {
        &self.state
    }

    /// Mutable access to UI state (used by integration tests).
    pub fn ui_state_mut(&mut self) -> &mut UiState {
        &mut self.state
    }

    /// Push a live-region status message.
    /// Show a status-bar notification and surface a transient bottom-right toast.
    pub fn notify(&mut self, msg: impl Into<String>) {
        let message = msg.into();
        self.state.live_status = message.clone();
        let low = message.to_ascii_lowercase();
        let tone = if low.contains("fail")
            || low.contains("error")
            || low.contains("blocked")
            || low.contains("exceeds")
        {
            ToastTone::Error
        } else if low.contains("finished")
            || low.contains("imported")
            || low.contains("exported")
            || low.contains("connected")
            || low.contains("saved")
            || low.contains("updated")
        {
            ToastTone::Success
        } else {
            ToastTone::Info
        };
        if matches!(tone, ToastTone::Success | ToastTone::Error) {
            self.state
                .toasts
                .retain(|t| !(t.tone == ToastTone::Info && t.message.ends_with("...")));
        }
        if self
            .state
            .toasts
            .last()
            .is_some_and(|t| t.message == message && t.created_at.elapsed().as_secs() < 2)
        {
            return;
        }
        let id = self.state.next_toast_id;
        self.state.next_toast_id = self.state.next_toast_id.saturating_add(1);
        self.state.toasts.push(ToastNotice {
            id,
            message,
            tone,
            created_at: std::time::Instant::now(),
        });
        if self.state.toasts.len() > 3 {
            let overflow = self.state.toasts.len() - 3;
            self.state.toasts.drain(0..overflow);
        }
    }

    /// Populate host runtime metadata shown in `Runtime & folders`.
    pub fn set_runtime_info(&mut self, info: RuntimeInfo) {
        self.state.runtime_info = info;
    }

    fn render_toasts(&mut self, ctx: &egui::Context, palette: &crate::theme::ThemePalette) {
        let lifetime = std::time::Duration::from_millis(4500);
        self.state
            .toasts
            .retain(|t| t.created_at.elapsed() < lifetime);
        if self.state.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        let mut dismissed_id: Option<u64> = None;
        egui::Area::new(egui::Id::unique("cc_toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -38.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Max), |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    for toast in self.state.toasts.iter().rev() {
                        let dot_color = match toast.tone {
                            ToastTone::Success => palette.good,
                            ToastTone::Error => palette.bad,
                            ToastTone::Info => palette.accent,
                        };
                        let frame = egui::Frame::NONE
                            .fill(palette.raised)
                            .stroke(egui::Stroke::new(1.0, palette.border))
                            .corner_radius(egui::CornerRadius::same(4))
                            .inner_margin(Margin::symmetric(12, 8));
                        let resp = frame
                            .show(ui, |ui| {
                                ui.set_max_width(340.0);
                                ui.horizontal(|ui| {
                                    let (dot_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(7.0, 7.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().rect_filled(
                                        dot_rect,
                                        egui::CornerRadius::same(1),
                                        dot_color,
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&toast.message)
                                                .font(crate::theme::semibold_font(11.5))
                                                .color(palette.text),
                                        )
                                        .wrap()
                                        .selectable(false),
                                    );
                                });
                            })
                            .response;
                        if resp
                            .interact(egui::Sense::click())
                            .on_hover_text("Click to dismiss")
                            .clicked()
                        {
                            dismissed_id = Some(toast.id);
                        }
                    }
                });
            });
        if let Some(id) = dismissed_id {
            self.state.toasts.retain(|t| t.id != id);
        }
    }

    /// Mark whether background sync is currently executing.
    pub fn set_sync_running(&mut self, running: bool) {
        self.state.sync_running = running;
        if !running {
            self.state.syncing_target = None;
        } else if self.state.syncing_target.is_none() {
            self.state.syncing_target = Some("all".to_owned());
        }
    }

    /// Track the specific sync target (`Some("all")`, `Some(account_id)`, or `None` when idle).
    pub fn set_syncing_target(&mut self, target: Option<String>) {
        self.state.sync_running = target.is_some();
        self.state.syncing_target = target;
    }

    /// Track the account ID currently awaiting browser OAuth2 sign-in.
    pub fn set_oauth_in_progress(&mut self, account_id: Option<String>) {
        self.state.oauth_in_progress = account_id;
    }

    /// Switch sidebar navigation section.
    pub fn set_nav(&mut self, nav: NavSection) {
        if let NavSection::SmartFilter(ref id) = nav
            && let Ok(CommandOutput::FilterMatches { ids }) = self
                .engine
                .dispatch(Command::EvaluateSmartFilter { id: id.clone() })
        {
            self.state.filter_match_ids = Some(ids.into_iter().collect());
        } else {
            self.state.filter_match_ids = None;
        }
        if matches!(nav, NavSection::Duplicates | NavSection::Hygiene) {
            self.state.merge_tab = if nav == NavSection::Hygiene {
                MergeTab::Hygiene
            } else {
                MergeTab::Duplicates
            };
            self.open_modal(ActiveModal::MergeAndFix);
            if matches!(
                self.state.nav,
                NavSection::Dashboard
                    | NavSection::SyncSources
                    | NavSection::Backups
                    | NavSection::Trash
                    | NavSection::Activity
            ) {
                self.state.nav = NavSection::AllContacts;
            }
            return;
        }
        let entering_activity =
            self.state.nav != NavSection::Activity && nav == NavSection::Activity;
        let is_utility_screen = matches!(
            nav,
            NavSection::Dashboard
                | NavSection::SyncSources
                | NavSection::Backups
                | NavSection::Trash
                | NavSection::Activity
        );
        if is_utility_screen && self.state.inspector.is_some() && !self.inspector_is_dirty() {
            self.state.inspector = None;
            self.state.inspector_discard_confirm = false;
            self.state.inspector_pending_draft = None;
        }
        self.state.nav = nav;
        if entering_activity {
            self.reload();
        }
    }

    /// Open a new contact draft and launch the Smart Fill paste parser modal.
    pub fn open_quick_add_smart_fill(&mut self) {
        if matches!(
            self.state.nav,
            NavSection::Dashboard
                | NavSection::SyncSources
                | NavSection::Backups
                | NavSection::Trash
                | NavSection::Activity
        ) {
            self.state.nav = NavSection::AllContacts;
        }
        self.state.inspector = Some(ContactDraft::new_empty());
        self.state.inspector_discard_confirm = false;
        self.state.inspector_pending_draft = None;
        self.open_modal(ActiveModal::SmartFill);
    }

    /// Update the active contact enrichment indicator.
    pub fn set_enrichment_running(&mut self, contact_id: Option<uuid::Uuid>) {
        self.state.enrichment_running_for = contact_id;
    }

    /// Update the label of any detected loopback HTTP LLM runtime.
    pub fn set_detected_local_llm(&mut self, label: Option<String>) {
        self.state.detected_local_llm = label;
    }

    /// Mark the About version check as actively querying GitHub Releases.
    pub fn set_update_check_checking(&mut self) {
        self.state.update_check = crate::state::UpdateCheckState::Checking;
    }

    /// Apply the result of a background GitHub Releases version check.
    pub fn set_update_check_result(&mut self, result: Result<(String, String), String>) {
        let mapped = result.map(|(latest, url)| crate::state::UpdateReleaseSummary {
            latest,
            url,
            asset_name: None,
            asset_url: None,
            checksums_url: None,
            release_notes: String::new(),
        });
        self.set_update_release_result(mapped);
    }

    /// Apply full release metadata returned by the background updater.
    pub fn set_update_release_result(
        &mut self,
        result: Result<crate::state::UpdateReleaseSummary, String>,
    ) {
        self.state.update_check = match result {
            Ok(summary) => {
                let current = env!("CARGO_PKG_VERSION");
                if is_newer_semver(current, &summary.latest) {
                    crate::state::UpdateCheckState::UpdateAvailable {
                        latest: summary.latest,
                        url: summary.url,
                        asset_name: summary.asset_name,
                        asset_url: summary.asset_url,
                        checksums_url: summary.checksums_url,
                        release_notes: summary.release_notes,
                    }
                } else {
                    crate::state::UpdateCheckState::UpToDate {
                        latest: summary.latest,
                    }
                }
            }
            Err(err) => crate::state::UpdateCheckState::Failed(err),
        };
    }

    /// Transition updater UI state to active asset download.
    pub fn set_update_downloading(&mut self, latest: String, asset_name: String) {
        self.state.update_check =
            crate::state::UpdateCheckState::Downloading { latest, asset_name };
    }

    /// Transition updater UI state after a release asset download finishes.
    pub fn set_update_downloaded(
        &mut self,
        latest: String,
        result: Result<(String, String, bool), String>,
    ) {
        self.state.update_check = match result {
            Ok((file_path, sha256_hex, verified_checksum)) => {
                crate::state::UpdateCheckState::ReadyToInstall {
                    latest,
                    file_path,
                    sha256_hex,
                    verified_checksum,
                }
            }
            Err(err) => crate::state::UpdateCheckState::Failed(err),
        };
    }

    /// Open the Dry-Run Preview modal in mass-deletion guard mode after a sync is paused.
    pub fn open_mass_deletion_sync_guard(
        &mut self,
        planned: usize,
        threshold: usize,
        provider: Option<String>,
    ) {
        self.state.force_sync_checked = false;
        self.state.mass_delete_sync_block = Some(crate::state::MassDeletionSyncBlock {
            planned,
            threshold,
            provider,
        });
        self.open_modal(ActiveModal::DryRunPreview);
    }

    /// Open a modal dialog.
    pub fn open_modal(&mut self, modal: ActiveModal) {
        match &modal {
            ActiveModal::CommandPalette => {
                self.state.palette_query.clear();
                self.state.palette_selected_idx = 0;
                self.state.focus_palette = true;
            }
            ActiveModal::Confirm(_) => {
                self.state.confirm_override_checked = false;
            }
            ActiveModal::BulkEdit => {
                self.state.bulk_draft = crate::state::BulkEditDraft::default();
            }
            ActiveModal::AddAccount => {
                self.state.account_draft = crate::state::AccountDraft::default();
            }
            ActiveModal::EditCredentials(acc_id) => {
                self.state.account_draft.clear_secrets();
                self.state.account_draft.apple_id.clear();
                self.state.account_draft.oauth_client_id.clear();
                self.state.account_draft.oauth_tenant_id =
                    crate::state::AccountDraft::env_oauth_tenant_id();
                if let Some(acc) = self
                    .state
                    .accounts
                    .iter()
                    .find(|a| a.id == *acc_id)
                    .cloned()
                {
                    self.state.account_draft.set_provider(acc.provider);
                    self.state.account_draft.name = acc.name;
                    if let Some(email) = acc.account_email {
                        self.state.account_draft.apple_id = email;
                    }
                    if let Some(preset) = acc.carddav_preset {
                        self.state.account_draft.carddav_preset = preset;
                    }
                    if let Some(url) = acc.server_url {
                        self.state.account_draft.carddav_server_url = url;
                    }
                }
            }
            _ => {}
        }
        self.state.active_modal = modal;
    }

    /// Drain host-only actions (`TriggerSync`, native file dialogs) queued by the UI.
    pub fn take_host_actions(&mut self) -> Vec<HostAction> {
        std::mem::take(&mut self.pending_host_actions)
    }

    /// Dispatch a command through the embedded engine and refresh view snapshots on success.
    pub fn dispatch(&mut self, command: Command) -> Result<CommandOutput, EngineError> {
        let is_parse = matches!(command, Command::ParseSignature { .. });
        let out = self.engine.dispatch(command)?;
        if is_parse {
            if let CommandOutput::Signature(sig) = &out {
                self.state.smart_fill_result = Some(sig.clone());
                self.state.live_status = "Parsed signature locally".to_owned();
            }
            return Ok(out);
        }
        self.refresh();
        Ok(out)
    }

    /// Reload workspace state from SQLite and refresh all cached view snapshots.
    pub fn reload(&mut self) {
        if let Err(err) = self.engine.reload() {
            self.state.live_status = err.to_string();
        }
        self.refresh();
    }

    /// Reload all cached view snapshots from the command-first engine.
    pub fn refresh(&mut self) {
        let prev_inspector_was_clean = self.state.inspector.as_ref().is_some_and(|draft| {
            !draft.is_new && !draft.is_dirty(self.state.contacts.iter().find(|c| c.id == draft.id))
        });

        if let Ok(CommandOutput::Contacts { contacts }) =
            self.engine.dispatch(Command::ListContacts {
                query: None,
                group_id: None,
                profile: None,
            })
        {
            self.state.contacts = contacts;
        }
        self.sync_inspector_draft_after_refresh(prev_inspector_was_clean);
        if let Ok(CommandOutput::Groups { groups }) = self.engine.dispatch(Command::ListGroups) {
            self.state.groups = groups;
        }
        if let Ok(CommandOutput::SmartFilters { filters }) =
            self.engine.dispatch(Command::ListSmartFilters)
        {
            self.state.smart_filters = filters;
        }
        if let Ok(CommandOutput::Accounts { accounts }) =
            self.engine.dispatch(Command::ListAccounts)
        {
            self.state.accounts = accounts;
        }
        if let Ok(CommandOutput::CredentialStatuses { account_ids }) =
            self.engine.dispatch(Command::ListCredentialStatuses)
        {
            let set: std::collections::BTreeSet<String> = account_ids.into_iter().collect();
            self.state.enrichment_api_key_configured =
                set.contains(contactscraft_engine::ENRICHMENT_SEARCH_CREDENTIAL_ID);
            self.state.configured_credential_ids = set;
        }
        if let Ok(CommandOutput::EnrichmentSuggestions(items)) = self
            .engine
            .dispatch(Command::ListEnrichmentSuggestions { contact_id: None })
        {
            self.state.enrichment_suggestions = items;
        }
        if let Ok(CommandOutput::Duplicates { clusters }) =
            self.engine.dispatch(Command::ScanDuplicates)
        {
            self.state.duplicates = clusters;
        }
        if let Ok(CommandOutput::HygieneIssues { issues }) =
            self.engine.dispatch(Command::ScanHygiene)
        {
            self.state.hygiene = issues;
        }
        if let Ok(CommandOutput::SyncPreview(plan)) = self.engine.dispatch(Command::SyncPreview) {
            self.state.dry_run = *plan;
        }
        if let Ok(CommandOutput::BackupSettings {
            retention_count,
            auto_backup_before_sync,
            backup_dir,
        }) = self.engine.dispatch(Command::GetBackupSettings)
        {
            self.state.backup_retention_count = retention_count;
            self.state.backup_retention_draft = retention_count.to_string();
            self.state.auto_backup_before_sync = auto_backup_before_sync;
            self.state.backup_dir_display = backup_dir;
        }
        if let Ok(CommandOutput::Backups { backups }) = self
            .engine
            .dispatch(Command::ListBackups { provider: None })
        {
            self.state.backups = backups;
        }
        if let Ok(CommandOutput::Trash { items }) = self.engine.dispatch(Command::ListTrash) {
            self.state.trash = items;
        }
        if let Ok(CommandOutput::Activity { events }) = self
            .engine
            .dispatch(Command::ListActivity { limit: Some(200) })
        {
            self.state.activity = events;
        }
        if let Ok(CommandOutput::Conflicts { conflicts }) =
            self.engine.dispatch(Command::ListConflicts)
        {
            self.state.conflicts = conflicts;
        }
        if let Ok(CommandOutput::UndoStatus {
            can_undo,
            can_redo,
            undo_label,
            redo_label,
        }) = self.engine.dispatch(Command::UndoStatus)
        {
            self.state.can_undo = can_undo;
            self.state.can_redo = can_redo;
            self.state.undo_label = undo_label;
            self.state.redo_label = redo_label;
        }
        if let NavSection::SmartFilter(ref id) = self.state.nav
            && let Ok(CommandOutput::FilterMatches { ids }) = self
                .engine
                .dispatch(Command::EvaluateSmartFilter { id: id.clone() })
        {
            self.state.filter_match_ids = Some(ids.into_iter().collect());
        }

        self.prune_stale_ui_state();
    }

    fn sync_inspector_draft_after_refresh(&mut self, prev_inspector_was_clean: bool) {
        let Some(draft) = self.state.inspector.clone() else {
            return;
        };
        if draft.is_new {
            return;
        }
        match self.state.contacts.iter().find(|c| c.id == draft.id) {
            None => {
                if prev_inspector_was_clean {
                    self.state.inspector = None;
                    self.state.inspector_discard_confirm = false;
                    self.state.inspector_pending_draft = None;
                } else if let Some(open) = self.state.inspector.as_mut() {
                    open.remote_updated_warning = true;
                }
            }
            Some(live) => {
                let live_hash = contactscraft_core::compute_contact_hash(live);
                if draft.base_contact_hash.as_deref() != Some(live_hash.as_str()) {
                    if prev_inspector_was_clean {
                        self.state.inspector = Some(ContactDraft::from_contact(live));
                    } else if let Some(open) = self.state.inspector.as_mut() {
                        open.remote_updated_warning = true;
                    }
                }
            }
        }
    }

    fn prune_stale_ui_state(&mut self) {
        // UI-08: prune stale selections, focus, inline edits, and unbounded UI maps.
        let live_contact_ids: std::collections::HashSet<uuid::Uuid> =
            self.state.contacts.iter().map(|c| c.id).collect();
        self.state
            .selected_ids
            .retain(|id| live_contact_ids.contains(id));
        if self
            .state
            .focused_contact_id
            .is_some_and(|id| !live_contact_ids.contains(&id))
        {
            self.state.focused_contact_id = None;
        }
        if self
            .state
            .inline_edit
            .as_ref()
            .is_some_and(|e| !live_contact_ids.contains(&e.contact_id))
        {
            self.state.inline_edit = None;
        }
        let live_cluster_ids: std::collections::HashSet<uuid::Uuid> =
            self.state.duplicates.iter().map(|d| d.cluster_id).collect();
        self.state
            .merge_selections
            .retain(|cid, _| live_cluster_ids.contains(cid));
        let live_activity_ids: std::collections::HashSet<String> =
            self.state.activity.iter().map(|e| e.id.clone()).collect();
        self.state
            .activity_toggled_ids
            .retain(|id| live_activity_ids.contains(id));
    }

    fn move_row_focus(&mut self, forward: bool) {
        let rows = filtered_contacts(&self.state);
        if rows.is_empty() {
            self.state.focused_contact_id = None;
            return;
        }
        let next_idx = match self
            .state
            .focused_contact_id
            .and_then(|id| rows.iter().position(|c| c.id == id))
        {
            Some(idx) if forward => (idx + 1).min(rows.len() - 1),
            Some(idx) => idx.saturating_sub(1),
            None if forward => 0,
            None => rows.len() - 1,
        };
        self.state.focused_contact_id = Some(rows[next_idx].id);
        self.state.scroll_to_focused = true;
    }

    fn inspector_is_dirty(&self) -> bool {
        let Some(ref draft) = self.state.inspector else {
            return false;
        };
        let base = self.state.contacts.iter().find(|c| c.id == draft.id);
        draft.is_dirty(base)
    }

    fn request_open_inspector(&mut self, next: ContactDraft) {
        if self.inspector_is_dirty() {
            self.state.inspector_discard_confirm = true;
            self.state.inspector_pending_draft = Some(next);
        } else {
            self.state.inspector = Some(next);
            self.state.inspector_discard_confirm = false;
            self.state.inspector_pending_draft = None;
        }
    }

    fn handle_shortcuts(&mut self, ctx: &Context) {
        let wants_kb = ctx.text_edit_focused();
        let mut cmd_k = false;
        let mut cmd_z = false;
        let mut cmd_redo = false;
        let mut esc = false;
        let mut slash = false;
        let mut key_n = false;
        let mut key_s = false;
        let mut help = false;
        let mut move_down = false;
        let mut move_up = false;
        let mut enter = false;

        let mut any_modifier = false;
        let mut non_shift_modifier = false;

        ctx.input(|i| {
            any_modifier = i.modifiers.any()
                || i.events.iter().any(|ev| {
                    matches!(
                        ev,
                        Event::Key {
                            pressed: true,
                            modifiers,
                            ..
                        } if modifiers.any()
                    )
                });
            non_shift_modifier = i.modifiers.command
                || i.modifiers.ctrl
                || i.modifiers.alt
                || i.events.iter().any(|ev| {
                    matches!(
                        ev,
                        Event::Key {
                            pressed: true,
                            modifiers,
                            ..
                        } if modifiers.command || modifiers.ctrl || modifiers.alt
                    )
                });
            cmd_k = i.modifiers.command && i.key_pressed(Key::K);
            cmd_z = i.modifiers.command && !i.modifiers.shift && i.key_pressed(Key::Z);
            cmd_redo = (i.modifiers.command && i.modifiers.shift && i.key_pressed(Key::Z))
                || (i.modifiers.command && i.key_pressed(Key::Y));
            esc = i.key_pressed(Key::Escape);
            slash = i.key_pressed(Key::Slash);
            key_n = i.key_pressed(Key::N);
            key_s = i.key_pressed(Key::S);
            help = i.key_pressed(Key::Questionmark)
                || i.events
                    .iter()
                    .any(|ev| matches!(ev, Event::Text(t) if t == "?"));
            move_down = i.key_pressed(Key::J) || i.key_pressed(Key::ArrowDown);
            move_up = i.key_pressed(Key::K) || i.key_pressed(Key::ArrowUp);
            enter = i.key_pressed(Key::Enter);
        });

        let modal_open = self.state.active_modal != ActiveModal::None;
        let on_table_view = !matches!(
            self.state.nav,
            NavSection::Dashboard
                | NavSection::SyncSources
                | NavSection::Backups
                | NavSection::Trash
                | NavSection::Activity
        );

        if cmd_k {
            self.open_modal(ActiveModal::CommandPalette);
        } else if !wants_kb && !modal_open && cmd_redo && self.state.can_redo {
            match self.dispatch(Command::Redo) {
                Ok(CommandOutput::Redone { label }) => self.notify(format!("Redid: {label}")),
                Ok(_) => {}
                Err(err) => self.notify(err.to_string()),
            }
        } else if !wants_kb && !modal_open && cmd_z && self.state.can_undo {
            match self.dispatch(Command::Undo) {
                Ok(CommandOutput::Undone { label }) => self.notify(format!("Undid: {label}")),
                Ok(_) => {}
                Err(err) => self.notify(err.to_string()),
            }
        } else if esc {
            if self.state.inline_edit.is_some() {
                self.state.inline_edit = None;
            } else if modal_open {
                self.dismiss_active_modal();
            } else if self.state.inspector.is_some() {
                if self.inspector_is_dirty() && !self.state.inspector_discard_confirm {
                    self.state.inspector_discard_confirm = true;
                } else {
                    self.state.inspector = self.state.inspector_pending_draft.take();
                    self.state.inspector_discard_confirm = false;
                }
            }
        } else if !wants_kb && self.state.inline_edit.is_none() && !modal_open {
            if !any_modifier && on_table_view && slash {
                self.state.focus_search = true;
            } else if !any_modifier && key_n {
                self.request_open_inspector(ContactDraft::new_empty());
            } else if !any_modifier && key_s && !self.state.sync_running {
                self.state.sync_running = true;
                self.pending_host_actions.push(HostAction::TriggerSync {
                    provider: None,
                    force: false,
                });
            } else if !non_shift_modifier && help {
                self.open_modal(ActiveModal::Help);
            } else if !any_modifier && on_table_view && move_down {
                self.move_row_focus(true);
            } else if !any_modifier && on_table_view && move_up {
                self.move_row_focus(false);
            } else if !any_modifier
                && on_table_view
                && enter
                && let Some(id) = self.state.focused_contact_id
                && let Some(contact) = self.state.contacts.iter().find(|c| c.id == id).cloned()
            {
                self.request_open_inspector(ContactDraft::from_contact(&contact));
            }
        }
    }

    fn dispatch_no_refresh(&mut self, command: Command) -> Result<CommandOutput, EngineError> {
        let is_parse = matches!(command, Command::ParseSignature { .. });
        let out = self.engine.dispatch(command)?;
        if is_parse && let CommandOutput::Signature(sig) = &out {
            self.state.smart_fill_result = Some(sig.clone());
            self.state.live_status = "Parsed signature locally".to_owned();
        }
        Ok(out)
    }

    fn run_command_list(&mut self, commands: Vec<Command>) {
        if commands.is_empty() {
            return;
        }
        let mut any_needs_refresh = false;
        for cmd in commands {
            let is_parse = matches!(cmd, Command::ParseSignature { .. });
            match self.dispatch_no_refresh(cmd) {
                Ok(_) => {
                    if !is_parse {
                        any_needs_refresh = true;
                    }
                }
                Err(err) => {
                    self.state.live_status = err.to_string();
                }
            }
        }
        if any_needs_refresh {
            self.refresh();
        }
    }

    /// Render the complete desktop application frame.
    pub fn render(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if self.installed_font != Some(self.state.ui_font) {
            install_fonts(&ctx, self.state.ui_font);
            self.installed_font = Some(self.state.ui_font);
        }
        let desired_theme = (self.state.theme_mode, self.state.density);
        let palette = if self.applied_theme == Some(desired_theme)
            && let Some(cached) = self.cached_palette
        {
            cached
        } else {
            let p = apply_theme(&ctx, self.state.theme_mode, self.state.density);
            self.applied_theme = Some(desired_theme);
            self.cached_palette = Some(p);
            p
        };
        self.handle_shortcuts(&ctx);

        // Live-region bottom status bar.
        let status_frame = egui::Frame::NONE
            .fill(palette.panel)
            .stroke(Stroke::new(1.0, palette.divider))
            .inner_margin(Margin::symmetric(14, 5));
        Panel::bottom("cc_status_bar")
            .frame(status_frame)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if self.state.sync_running {
                        egui::Frame::NONE
                            .fill(palette.warn_soft)
                            .stroke(Stroke::new(1.0, palette.warn))
                            .corner_radius(egui::CornerRadius::same(5))
                            .inner_margin(Margin::symmetric(7, 2))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    crate::icons::paint_spinner(ui, 11.0, palette.warn);
                                    ui.label(
                                        RichText::new("Syncing...")
                                            .font(crate::theme::semibold_font(10.5))
                                            .color(palette.warn),
                                    );
                                });
                            });
                    } else {
                        pill_badge(
                            ui,
                            "Idle",
                            palette.accent_text,
                            palette.accent_soft,
                            palette.border,
                        );
                    }
                    let status_resp = ui.label(
                        RichText::new(self.state.live_status.to_ascii_uppercase())
                            .font(crate::theme::semibold_font(11.0))
                            .color(palette.text.gamma_multiply(0.82)),
                    );
                    status_resp.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Label,
                            true,
                            format!("Status: {}", self.state.live_status),
                        )
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(
                                format!(
                                    "{} contacts · {} pending",
                                    self.state.contacts.len(),
                                    self.state.dry_run.total
                                )
                                .to_ascii_uppercase(),
                            )
                            .font(crate::theme::semibold_font(11.0))
                            .color(palette.text.gamma_multiply(0.82)),
                        );
                    });
                });
            });

        // Left navigation sidebar.
        if let Some(sidebar_action) = render_sidebar(ui, &mut self.state, &self.catalog, &palette) {
            match sidebar_action {
                SidebarAction::Navigate(nav) => self.set_nav(nav),
                SidebarAction::OpenModal(modal) => self.open_modal(modal),
            }
        }

        // Sleek top HeaderBar across the main workspace.
        let header_out = render_header_bar(ui, &mut self.state, &self.catalog, &palette);
        if let Some(draft) = header_out.open_inspector {
            self.request_open_inspector(draft);
        }
        if let Some(modal) = header_out.open_modal {
            self.open_modal(modal);
        }
        self.pending_host_actions.extend(header_out.host_actions);
        self.run_command_list(header_out.commands);

        // Right Inspector drawer.
        if let Some(inspector_action) = render_inspector(
            ui,
            &mut self.state,
            &mut self.avatar_cache,
            &self.catalog,
            &palette,
        ) {
            match inspector_action {
                InspectorAction::Save(cmd) => match self.dispatch(cmd) {
                    Ok(CommandOutput::Contact(saved)) => {
                        self.state.live_status =
                            format!("Saved {} {}", saved.first_name, saved.last_name);
                        self.state.inspector = None;
                        self.state.inspector_discard_confirm = false;
                        self.state.inspector_pending_draft = None;
                    }
                    Ok(_) => {
                        self.state.inspector = None;
                        self.state.inspector_discard_confirm = false;
                        self.state.inspector_pending_draft = None;
                    }
                    Err(err) => self.state.live_status = err.to_string(),
                },
                InspectorAction::Delete(cmd) => {
                    if let Err(err) = self.dispatch(cmd) {
                        self.state.live_status = err.to_string();
                    } else {
                        self.state.live_status = "Moved contact to 90-day Trash".to_owned();
                        self.state.inspector = None;
                        self.state.inspector_discard_confirm = false;
                        self.state.inspector_pending_draft = None;
                    }
                }
                InspectorAction::PickPhoto(id) => {
                    self.pending_host_actions
                        .push(HostAction::PickContactPhoto(id));
                }
                InspectorAction::RemovePhoto(id) => {
                    if let Err(err) = self.dispatch(Command::SetContactAvatar {
                        contact_id: id,
                        bytes: None,
                    }) {
                        self.state.live_status = err.to_string();
                    } else {
                        self.state.live_status = "Removed contact photo".to_owned();
                    }
                }
                InspectorAction::CopyText { label, value } => {
                    ctx.copy_text(value);
                    self.state.live_status = format!("Copied {label} to clipboard");
                }
                InspectorAction::OpenUrl(url) => {
                    ctx.open_url(egui::OpenUrl::new_tab(url));
                }
                InspectorAction::OpenQrCode(contact_id) => {
                    self.open_modal(ActiveModal::QrCode(contact_id));
                }
                InspectorAction::ResyncContact {
                    contact_id,
                    account_id,
                } => match self.dispatch(Command::ResyncContact {
                    contact_id,
                    account_id,
                }) {
                    Ok(CommandOutput::ContactQueuedForSync { account_ids, .. }) => {
                        self.notify(format!(
                            "Queued contact for re-sync on {} account(s)",
                            account_ids.len()
                        ));
                    }
                    Ok(_) => {}
                    Err(err) => self.notify(err.to_string()),
                },
                InspectorAction::OpenConflict(conflict_id) => {
                    self.state.conflict_field_picks.clear();
                    self.open_modal(ActiveModal::ConflictResolution(Some(conflict_id)));
                }
                InspectorAction::OpenSmartFill => self.open_modal(ActiveModal::SmartFill),
                InspectorAction::EnrichContact(contact_id) => {
                    self.state.enrichment_running_for = Some(contact_id);
                    self.pending_host_actions
                        .push(HostAction::EnrichContact { contact_id });
                }
                InspectorAction::AcceptEnrichmentSuggestion(suggestion_id) => {
                    let draft_clean = !self.inspector_is_dirty();
                    match self.dispatch(Command::AcceptEnrichmentSuggestion { suggestion_id }) {
                        Ok(CommandOutput::EnrichmentSuggestionApplied { contact, .. }) => {
                            if draft_clean {
                                self.state.inspector = Some(ContactDraft::from_contact(&contact));
                            }
                            self.notify("Applied enrichment suggestion");
                        }
                        Ok(_) => {}
                        Err(err) => self.notify(err.to_string()),
                    }
                }
                InspectorAction::DismissEnrichmentSuggestion(suggestion_id) => {
                    match self.dispatch(Command::DismissEnrichmentSuggestion { suggestion_id }) {
                        Ok(_) => self.notify("Dismissed suggestion"),
                        Err(err) => self.notify(err.to_string()),
                    }
                }
                InspectorAction::Close => {
                    self.state.inspector = self.state.inspector_pending_draft.take();
                    self.state.inspector_discard_confirm = false;
                }
            }
        }

        // Main central content area.
        let central_frame = egui::Frame::NONE.fill(palette.bg);
        CentralPanel::default()
            .frame(central_frame)
            .show(ui, |ui| match self.state.nav {
                NavSection::Dashboard => {
                    let out = render_dashboard(ui, &self.state, &self.catalog, &palette);
                    if let Some(nav) = out.navigate {
                        self.set_nav(nav);
                    }
                    if let Some((modal, tab)) = out.open_modal {
                        if let Some(t) = tab {
                            self.state.merge_tab = t;
                        }
                        self.open_modal(modal);
                    }
                    if let Some(draft) = out.open_inspector {
                        self.request_open_inspector(draft);
                    }
                    self.pending_host_actions.extend(out.host_actions);
                    self.run_command_list(out.commands);
                }
                NavSection::SyncSources => {
                    let out = render_sync_sources(ui, &mut self.state, &self.catalog, &palette);
                    if let Some(tab) = out.open_help_tab {
                        self.state.help_tab = tab;
                        self.open_modal(ActiveModal::Help);
                    }
                    if let Some(m) = out.open_modal {
                        self.open_modal(m);
                    }
                    if let Some(provider) = out.open_add_account {
                        self.open_modal(ActiveModal::AddAccount);
                        self.state.account_draft.set_provider(provider);
                        self.state.account_draft.step = 1;
                    }
                    self.pending_host_actions.extend(out.host_actions);
                    self.run_command_list(out.commands);
                }
                NavSection::Backups => {
                    let out = render_backups(ui, &mut self.state, &self.catalog, &palette);
                    if let Some(tab) = out.open_help_tab {
                        self.state.help_tab = tab;
                        self.open_modal(ActiveModal::Help);
                    }
                    if let Some(m) = out.open_modal {
                        self.open_modal(m);
                    }
                    self.run_command_list(out.commands);
                }
                NavSection::Trash => {
                    let out = render_trash(ui, &self.state, &self.catalog, &palette);
                    if let Some(tab) = out.open_help_tab {
                        self.state.help_tab = tab;
                        self.open_modal(ActiveModal::Help);
                    }
                    if let Some(m) = out.open_modal {
                        self.open_modal(m);
                    }
                    self.run_command_list(out.commands);
                }
                NavSection::Activity => {
                    let out = render_activity(ui, &mut self.state, &self.catalog, &palette);
                    if let Some(m) = out.open_modal {
                        self.open_modal(m);
                    }
                    self.pending_host_actions.extend(out.host_actions);
                    self.run_command_list(out.commands);
                }
                _ => {
                    let mut table_ctx = TableCtx {
                        avatar_cache: &mut self.avatar_cache,
                        catalog: &self.catalog,
                        palette: &palette,
                    };
                    let out = render_contacts_view(ui, &mut self.state, &mut table_ctx);
                    if out.close_inspector {
                        self.state.inspector = None;
                        self.state.inspector_discard_confirm = false;
                        self.state.inspector_pending_draft = None;
                    } else if let Some(draft) = out.open_inspector {
                        self.request_open_inspector(draft);
                    }
                    if let Some(modal) = out.open_modal {
                        self.open_modal(modal);
                    }
                    if let Some(provider) = out.open_add_account {
                        self.open_modal(ActiveModal::AddAccount);
                        self.state.account_draft.set_provider(provider);
                        self.state.account_draft.step = 1;
                    }
                    if let Some(tab) = out.open_help_tab {
                        self.state.help_tab = tab;
                        self.open_modal(ActiveModal::Help);
                    }
                    if let Some((label, value)) = out.copy_text {
                        ctx.copy_text(value);
                        self.notify(format!("Copied {label} to clipboard"));
                    }
                    if let Some(url) = out.open_url {
                        ctx.open_url(egui::OpenUrl::new_tab(url));
                    }
                    self.pending_host_actions.extend(out.host_actions);
                    self.run_command_list(out.commands);
                }
            });

        // Active modal overlays.
        let modal_out = render_modals(
            &ctx,
            &mut self.state,
            &mut self.avatar_cache,
            &self.catalog,
            &palette,
        );
        if let Some(draft) = modal_out.open_inspector {
            self.request_open_inspector(draft);
        }
        if let Some(nav) = modal_out.navigate {
            self.set_nav(nav);
        }
        if let Some(m) = modal_out.open_modal {
            self.open_modal(m);
        }
        if let Some((provider, direction)) = modal_out.open_add_account {
            self.open_modal(ActiveModal::AddAccount);
            self.state.account_draft.set_provider(provider);
            self.state.account_draft.sync_direction = direction;
            self.state.account_draft.step = 1;
        }
        if modal_out.close {
            self.dismiss_active_modal();
        }
        self.pending_host_actions.extend(modal_out.host_actions);
        self.run_command_list(modal_out.commands);

        // Bottom-right ArtCraft-style toast notifications.
        self.render_toasts(&ctx, &palette);
    }

    fn dismiss_active_modal(&mut self) {
        if matches!(self.state.active_modal, ActiveModal::SupportPrompt(_)) {
            self.state.last_seen_version = env!("CARGO_PKG_VERSION").to_owned();
        }
        self.state.account_draft.clear_secrets();
        self.state.mass_delete_sync_block = None;
        self.state.force_sync_checked = false;
        self.state.confirm_override_checked = false;
        self.state.smart_fill_result = None;
        self.state.active_modal = ActiveModal::None;
    }
}

/// Return `true` if `latest` (e.g. `"v0.4.0"`) is strictly newer than `current` (e.g. `"0.3.0"`).
#[must_use]
pub fn is_newer_semver(current: &str, latest: &str) -> bool {
    let parse = |s: &str| -> Option<(u64, u64, u64)> {
        let core = s.trim().trim_start_matches(['v', 'V']);
        let base = core.split(['-', '+']).next().unwrap_or(core);
        let mut parts = base.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
        let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
        Some((major, minor, patch))
    };
    match (parse(current), parse(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}
