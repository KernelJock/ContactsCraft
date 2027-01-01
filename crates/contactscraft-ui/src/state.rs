//! UI state, navigation sections, table columns, drafts, and host actions.

use std::collections::{BTreeMap, BTreeSet};

use contactscraft_core::{
    AccountConfig, AccountProfile, BackupEntry, BackupProvider, ByokSearchProvider,
    CanonicalContact, ContactGroup, ContactProfile, DryRunPlan, DuplicateCluster,
    EnrichmentSuggestion, HygieneIssue, MatchMode, ProviderKind, SmartFilter, SmartFilterField,
    SmartFilterOperator, SyncDirection, TrashedContactView,
};
use contactscraft_engine::{ActivityEvent, ExportFormat, SignatureReport, SyncConflict};
use uuid::Uuid;

use crate::theme::{NameFormat, RowDensity, ThemeMode, UiFont};

/// Left sidebar navigation sections.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum NavSection {
    Dashboard,
    #[default]
    AllContacts,
    Pinned,
    Duplicates,
    Hygiene,
    MissingPhone,
    MissingEmail,
    NoCompany,
    Source(String),
    SingleSource,
    SmartFilter(String),
    Group(Uuid),
    SyncSources,
    Backups,
    Trash,
    Activity,
}

/// All 14 supported contact table columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ColumnId {
    Name,
    Company,
    Email,
    Phone,
    Groups,
    City,
    Region,
    Country,
    Address,
    Title,
    Birthday,
    Notes,
    Updated,
    Sources,
}

impl ColumnId {
    /// Display header label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Company => "Company",
            Self::Email => "Email",
            Self::Phone => "Phone",
            Self::Groups => "Groups / Lists",
            Self::City => "City",
            Self::Region => "State / Province",
            Self::Country => "Country",
            Self::Address => "Address",
            Self::Title => "Job Title",
            Self::Birthday => "Birthday",
            Self::Notes => "Notes",
            Self::Updated => "Last Updated",
            Self::Sources => "Sources",
        }
    }

    /// Default column width in logical points (matching V1 specs).
    #[must_use]
    pub const fn default_width(self) -> f32 {
        match self {
            Self::Name => 230.0,
            Self::Company => 175.0,
            Self::Email => 220.0,
            Self::Phone => 165.0,
            Self::Groups => 185.0,
            Self::City => 140.0,
            Self::Region => 140.0,
            Self::Country => 140.0,
            Self::Address => 220.0,
            Self::Title => 185.0,
            Self::Birthday => 125.0,
            Self::Notes => 230.0,
            Self::Updated => 125.0,
            Self::Sources => 185.0,
        }
    }

    /// Minimum column width in logical points (matching V1 specs).
    #[must_use]
    pub const fn min_width(self) -> f32 {
        match self {
            Self::Name => 180.0,
            Self::Company => 130.0,
            Self::Email => 170.0,
            Self::Phone => 145.0,
            Self::Groups => 140.0,
            Self::City => 110.0,
            Self::Region => 115.0,
            Self::Country => 110.0,
            Self::Address => 165.0,
            Self::Title => 140.0,
            Self::Birthday => 105.0,
            Self::Notes => 165.0,
            Self::Updated => 105.0,
            Self::Sources => 155.0,
        }
    }

    /// Maximum column width in logical points (matching V1 specs).
    #[must_use]
    pub const fn max_width(self) -> f32 {
        match self {
            Self::Name => 440.0,
            Self::Company => 380.0,
            Self::Email => 420.0,
            Self::Phone => 280.0,
            Self::Groups => 380.0,
            Self::City => 280.0,
            Self::Region => 280.0,
            Self::Country => 280.0,
            Self::Address => 440.0,
            Self::Title => 380.0,
            Self::Birthday => 220.0,
            Self::Notes => 480.0,
            Self::Updated => 220.0,
            Self::Sources => 260.0,
        }
    }

    /// Stable persistence slug used in `AppPrefs::visible_columns`.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Company => "company",
            Self::Email => "email",
            Self::Phone => "phone",
            Self::Groups => "groups",
            Self::City => "city",
            Self::Region => "region",
            Self::Country => "country",
            Self::Address => "address",
            Self::Title => "title",
            Self::Birthday => "birthday",
            Self::Notes => "notes",
            Self::Updated => "updated",
            Self::Sources => "sources",
        }
    }

    /// Parse a persisted column slug back into a [`ColumnId`].
    #[must_use]
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "name" => Some(Self::Name),
            "company" => Some(Self::Company),
            "email" => Some(Self::Email),
            "phone" => Some(Self::Phone),
            "groups" => Some(Self::Groups),
            "city" => Some(Self::City),
            "region" => Some(Self::Region),
            "country" => Some(Self::Country),
            "address" => Some(Self::Address),
            "title" => Some(Self::Title),
            "birthday" => Some(Self::Birthday),
            "notes" => Some(Self::Notes),
            "updated" => Some(Self::Updated),
            "sources" => Some(Self::Sources),
            _ => None,
        }
    }
}

/// Canonical ordered list of all 14 columns.
pub const ALL_COLUMNS: &[ColumnId] = &[
    ColumnId::Name,
    ColumnId::Company,
    ColumnId::Email,
    ColumnId::Phone,
    ColumnId::Groups,
    ColumnId::City,
    ColumnId::Region,
    ColumnId::Country,
    ColumnId::Address,
    ColumnId::Title,
    ColumnId::Birthday,
    ColumnId::Notes,
    ColumnId::Updated,
    ColumnId::Sources,
];

/// Default 5 visible columns matching V1.
pub const DEFAULT_VISIBLE_COLUMNS: &[ColumnId] = &[
    ColumnId::Name,
    ColumnId::Company,
    ColumnId::Email,
    ColumnId::Phone,
    ColumnId::Sources,
];

/// Sortable columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortColumn {
    #[default]
    Name,
    Company,
    Email,
    Phone,
    City,
    Updated,
}

/// Sort direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortDir {
    #[default]
    Asc,
    Desc,
}

/// Per-column filter mode applied by column header popovers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColumnFilterMode {
    Present,
    Missing,
    Contains(String),
    EqualsAccount(String),
    SingleSourceOnly,
}

/// Active inline cell editor state inside the contact table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineEditState {
    pub contact_id: Uuid,
    pub column: ColumnId,
    pub value: String,
    pub original_value: String,
    pub focus_requested: bool,
}

/// Destructive or high-impact action awaiting user confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmAction {
    EmptyTrash {
        count: usize,
    },
    PurgeContact {
        id: Uuid,
        name: String,
    },
    RemoveAccount {
        id: String,
        name: String,
    },
    DeleteGroup {
        id: Uuid,
        name: String,
    },
    DeleteSmartFilter {
        id: String,
        name: String,
    },
    RestoreBackup {
        provider: BackupProvider,
        filename: String,
        push_to_cloud: bool,
    },
    BulkDelete {
        ids: Vec<Uuid>,
    },
    MergeSelected {
        ids: Vec<Uuid>,
    },
}

/// Active modal dialog.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ActiveModal {
    #[default]
    None,
    BulkEdit,
    MergeAndFix,
    DryRunPreview,
    SmartFill,
    CreateGroup,
    SmartFilterEditor,
    CommandPalette,
    AddAccount,
    EditCredentials(String),
    Confirm(ConfirmAction),
    LinkedInImport,
    Help,
    ConflictResolution(Option<String>),
    FirstRunWizard,
    QrCode(Uuid),
    SupportPrompt(SupportPromptReason),
}

/// Trigger reason for showing the support prompt modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SupportPromptReason {
    #[default]
    FirstInstall,
    AppUpdated,
    Manual,
}

/// Tab inside the Merge & Fix modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MergeTab {
    #[default]
    Duplicates,
    Hygiene,
}

/// Tab inside the 5-tab Help & Documentation modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HelpTab {
    #[default]
    HowSyncWorks,
    ConnectingAccounts,
    SafetyAndShortcuts,
    About,
    Sponsor,
}

/// Category filter inside the Activity Log view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActivityFilter {
    #[default]
    All,
    Merge,
    Sync,
    Details,
}

/// Host-only actions surfaced from `contactscraft-ui` to `apps/contactscraft`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostAction {
    TriggerSync {
        provider: Option<String>,
        force: bool,
    },
    StartBrowserOAuth {
        account_id: String,
        provider: ProviderKind,
        client_id: String,
        client_secret: Option<String>,
        tenant_id: Option<String>,
    },
    StartNextcloudLogin {
        account_id: String,
        server_url: String,
    },
    RevokeNextcloudAndRemove {
        account_id: String,
        server_url: String,
    },
    PickImportFile,
    PickExportFile {
        format: ExportFormat,
        contact_ids: Option<Vec<Uuid>>,
    },
    ExportDiagnostics(String),
    PickContactPhoto(Uuid),
    OpenDataFolder,
    OpenLogsFolder,
    CheckForUpdates,
    DownloadUpdate {
        latest: String,
        asset_name: String,
        asset_url: String,
        checksums_url: Option<String>,
    },
    OpenDownloadedUpdate(String),
    EnrichContact {
        contact_id: Uuid,
    },
    ProbeLocalLlm,
}

/// Release metadata passed from the desktop host to `contactscraft-ui` (keeps UI free of
/// direct `contactscraft-sync` dependency).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateReleaseSummary {
    pub latest: String,
    pub url: String,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub checksums_url: Option<String>,
    pub release_notes: String,
}

/// Live status of the Help → About version update check and installer downloader.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateCheckState {
    #[default]
    Idle,
    Checking,
    UpToDate {
        latest: String,
    },
    UpdateAvailable {
        latest: String,
        url: String,
        asset_name: Option<String>,
        asset_url: Option<String>,
        checksums_url: Option<String>,
        release_notes: String,
    },
    Downloading {
        latest: String,
        asset_name: String,
    },
    ReadyToInstall {
        latest: String,
        file_path: String,
        sha256_hex: String,
        verified_checksum: bool,
    },
    Failed(String),
}

/// Host runtime metadata shown in the `Runtime & folders` diagnostics card.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeInfo {
    pub tray_active: bool,
    pub data_dir: String,
    pub logs_dir: String,
}

/// Visual tone for bottom-right toast notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastTone {
    Info,
    Success,
    Error,
}

/// Transient bottom-right toast notification.
#[derive(Debug, Clone)]
pub struct ToastNotice {
    pub id: u64,
    pub message: String,
    pub tone: ToastTone,
    pub created_at: std::time::Instant,
}

/// Editable draft backing the right-hand Inspector panel.
#[derive(Debug, Clone, Default)]
pub struct ContactDraft {
    pub is_new: bool,
    pub id: Uuid,
    pub first_name: String,
    pub last_name: String,
    pub nick_name: String,
    pub pronouns: String,
    pub phonetic_first_name: String,
    pub phonetic_last_name: String,
    pub company: String,
    pub title: String,
    pub birthday: String,
    pub anniversary: String,
    pub profile: ContactProfile,
    pub pinned: bool,
    pub notes: String,
    pub emails: Vec<(String, String)>,
    pub phones: Vec<(String, String)>,
    pub urls: Vec<(String, String)>,
    pub relations: Vec<(String, String)>,
    pub custom_fields: Vec<(String, String)>,
    pub groups: BTreeSet<Uuid>,
    pub street: String,
    pub city: String,
    pub state: String,
    pub zip: String,
    pub country: String,
    pub source_badges: Vec<String>,
    /// Baseline content+avatar hash captured when this draft was opened from `CanonicalContact`.
    pub base_contact_hash: Option<String>,
    /// Set when a background refresh modified the contact while this draft had unsaved edits.
    pub remote_updated_warning: bool,
}

impl ContactDraft {
    /// Start a blank draft for creating a new contact.
    #[must_use]
    pub fn new_empty() -> Self {
        Self {
            is_new: true,
            id: Uuid::new_v4(),
            emails: vec![("Work".to_owned(), String::new())],
            phones: vec![("Mobile".to_owned(), String::new())],
            ..Self::default()
        }
    }

    /// Populate a draft from an existing canonical contact.
    #[must_use]
    pub fn from_contact(c: &CanonicalContact) -> Self {
        let addr = c.addresses.first();
        let mut badges: Vec<String> = c.links.keys().cloned().collect();
        for src in c.source_accounts.keys() {
            if !badges.contains(src) {
                badges.push(src.clone());
            }
        }
        Self {
            is_new: false,
            id: c.id,
            first_name: c.first_name.clone(),
            last_name: c.last_name.clone(),
            nick_name: c.nick_name.clone().unwrap_or_default(),
            pronouns: c.pronouns.clone().unwrap_or_default(),
            phonetic_first_name: c.phonetic_first_name.clone().unwrap_or_default(),
            phonetic_last_name: c.phonetic_last_name.clone().unwrap_or_default(),
            company: c.company.clone().unwrap_or_default(),
            title: c.title.clone().unwrap_or_default(),
            birthday: c.birthday.clone().unwrap_or_default(),
            anniversary: c.anniversary.clone().unwrap_or_default(),
            profile: c.profile,
            pinned: c.pinned,
            notes: c.notes.clone().unwrap_or_default(),
            emails: c
                .emails
                .iter()
                .map(|e| (e.label.clone(), e.email.clone()))
                .collect(),
            phones: c
                .phones
                .iter()
                .map(|p| (p.label.clone(), p.number.clone()))
                .collect(),
            urls: c
                .urls
                .iter()
                .map(|u| (u.label.clone(), u.url.clone()))
                .collect(),
            relations: c
                .relations
                .iter()
                .map(|r| (r.relation.clone(), r.name.clone()))
                .collect(),
            custom_fields: c
                .custom_fields
                .iter()
                .map(|f| (f.label.clone(), f.value.clone()))
                .collect(),
            groups: c.groups.iter().copied().collect(),
            street: addr.and_then(|a| a.street.clone()).unwrap_or_default(),
            city: addr.and_then(|a| a.city.clone()).unwrap_or_default(),
            state: addr.and_then(|a| a.state.clone()).unwrap_or_default(),
            zip: addr.and_then(|a| a.zip.clone()).unwrap_or_default(),
            country: addr.and_then(|a| a.country.clone()).unwrap_or_default(),
            source_badges: badges,
            base_contact_hash: Some(contactscraft_core::compute_contact_hash(c)),
            remote_updated_warning: false,
        }
    }

    /// Convert back to `CanonicalContact`, preserving existing links/metadata from `base`.
    #[must_use]
    pub fn to_contact(&self, base: Option<&CanonicalContact>) -> CanonicalContact {
        let mut c = base.cloned().unwrap_or_else(|| CanonicalContact {
            id: self.id,
            ..CanonicalContact::default()
        });
        c.id = self.id;
        c.first_name = self.first_name.trim().to_owned();
        c.last_name = self.last_name.trim().to_owned();
        c.nick_name = non_empty(&self.nick_name);
        c.pronouns = non_empty(&self.pronouns);
        c.phonetic_first_name = non_empty(&self.phonetic_first_name);
        c.phonetic_last_name = non_empty(&self.phonetic_last_name);
        c.company = non_empty(&self.company);
        c.title = non_empty(&self.title);
        c.birthday = non_empty(&self.birthday);
        c.anniversary = non_empty(&self.anniversary);
        c.profile = self.profile;
        c.pinned = self.pinned;
        c.notes = non_empty(&self.notes);
        c.urls = self
            .urls
            .iter()
            .filter(|(_, v)| !v.trim().is_empty())
            .map(|(l, v)| contactscraft_core::UrlEntry {
                label: l.trim().to_owned(),
                url: v.trim().to_owned(),
            })
            .collect();
        c.relations = self
            .relations
            .iter()
            .filter(|(_, v)| !v.trim().is_empty())
            .map(|(l, v)| contactscraft_core::RelationEntry {
                relation: l.trim().to_owned(),
                name: v.trim().to_owned(),
            })
            .collect();
        c.custom_fields = self
            .custom_fields
            .iter()
            .filter(|(_, v)| !v.trim().is_empty())
            .map(|(l, v)| contactscraft_core::CustomFieldEntry {
                label: l.trim().to_owned(),
                value: v.trim().to_owned(),
            })
            .collect();
        c.emails = self
            .emails
            .iter()
            .filter(|(_, v)| !v.trim().is_empty())
            .map(|(l, v)| contactscraft_core::EmailEntry {
                label: l.trim().to_owned(),
                email: v.trim().to_owned(),
            })
            .collect();
        c.phones = self
            .phones
            .iter()
            .filter(|(_, v)| !v.trim().is_empty())
            .map(|(l, v)| {
                let num = v.trim().to_owned();
                let country_code = base.and_then(|b| {
                    let keys = contactscraft_core::phone_match_keys(&num, None);
                    b.phones
                        .iter()
                        .find(|bp| {
                            contactscraft_core::phone_match_keys(
                                &bp.number,
                                bp.country_code.as_deref(),
                            )
                            .iter()
                            .any(|k| keys.contains(k))
                        })
                        .and_then(|bp| bp.country_code.clone())
                });
                contactscraft_core::PhoneEntry {
                    label: l.trim().to_owned(),
                    number: num,
                    country_code,
                }
            })
            .collect();
        c.groups = self.groups.iter().copied().collect();

        let has_addr = !self.street.trim().is_empty()
            || !self.city.trim().is_empty()
            || !self.state.trim().is_empty()
            || !self.zip.trim().is_empty()
            || !self.country.trim().is_empty();
        let mut remaining_addrs: Vec<_> = base
            .map(|b| b.addresses.iter().skip(1).cloned().collect())
            .unwrap_or_default();
        if has_addr {
            let label = base
                .and_then(|b| b.addresses.first())
                .map(|a| a.label.clone())
                .filter(|l| !l.trim().is_empty())
                .unwrap_or_else(|| "Work".to_owned());
            let parts: Vec<&str> = [
                self.street.trim(),
                self.city.trim(),
                self.state.trim(),
                self.zip.trim(),
                self.country.trim(),
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
            let mut next = vec![contactscraft_core::AddressEntry {
                label,
                street: non_empty(&self.street),
                city: non_empty(&self.city),
                state: non_empty(&self.state),
                zip: non_empty(&self.zip),
                country: non_empty(&self.country),
                formatted: Some(parts.join(", ")),
            }];
            next.append(&mut remaining_addrs);
            c.addresses = next;
        } else {
            c.addresses = remaining_addrs;
        }
        c
    }

    /// Whether the draft has at least a name, company, email, or phone filled in.
    #[must_use]
    pub fn has_minimum_identity(&self) -> bool {
        !self.first_name.trim().is_empty()
            || !self.last_name.trim().is_empty()
            || !self.company.trim().is_empty()
            || self.emails.iter().any(|(_, v)| !v.trim().is_empty())
            || self.phones.iter().any(|(_, v)| !v.trim().is_empty())
    }

    /// Whether the draft differs from its original `CanonicalContact` snapshot.
    #[must_use]
    pub fn is_dirty(&self, base: Option<&CanonicalContact>) -> bool {
        let Some(orig) = base else {
            return self.has_minimum_identity()
                || !self.notes.trim().is_empty()
                || !self.title.trim().is_empty()
                || !self.nick_name.trim().is_empty()
                || !self.pronouns.trim().is_empty()
                || !self.phonetic_first_name.trim().is_empty()
                || !self.phonetic_last_name.trim().is_empty()
                || !self.birthday.trim().is_empty()
                || !self.anniversary.trim().is_empty()
                || !self.street.trim().is_empty()
                || !self.city.trim().is_empty()
                || !self.state.trim().is_empty()
                || !self.zip.trim().is_empty()
                || !self.country.trim().is_empty()
                || !self.groups.is_empty()
                || self.urls.iter().any(|(_, v)| !v.trim().is_empty())
                || self.relations.iter().any(|(_, v)| !v.trim().is_empty())
                || self.custom_fields.iter().any(|(_, v)| !v.trim().is_empty())
                || self.pinned;
        };
        let orig_draft = Self::from_contact(orig);
        self.first_name.trim() != orig_draft.first_name.trim()
            || self.last_name.trim() != orig_draft.last_name.trim()
            || self.nick_name.trim() != orig_draft.nick_name.trim()
            || self.company.trim() != orig_draft.company.trim()
            || self.title.trim() != orig_draft.title.trim()
            || self.birthday.trim() != orig_draft.birthday.trim()
            || self.profile != orig_draft.profile
            || self.pinned != orig_draft.pinned
            || self.notes.trim() != orig_draft.notes.trim()
            || self.groups != orig_draft.groups
            || self.street.trim() != orig_draft.street.trim()
            || self.city.trim() != orig_draft.city.trim()
            || self.state.trim() != orig_draft.state.trim()
            || self.zip.trim() != orig_draft.zip.trim()
            || self.country.trim() != orig_draft.country.trim()
            || self.pronouns.trim() != orig_draft.pronouns.trim()
            || self.phonetic_first_name.trim() != orig_draft.phonetic_first_name.trim()
            || self.phonetic_last_name.trim() != orig_draft.phonetic_last_name.trim()
            || self.anniversary.trim() != orig_draft.anniversary.trim()
            || normalized_pairs(&self.emails) != normalized_pairs(&orig_draft.emails)
            || normalized_pairs(&self.phones) != normalized_pairs(&orig_draft.phones)
            || normalized_pairs(&self.urls) != normalized_pairs(&orig_draft.urls)
            || normalized_pairs(&self.relations) != normalized_pairs(&orig_draft.relations)
            || normalized_pairs(&self.custom_fields) != normalized_pairs(&orig_draft.custom_fields)
    }
}

fn normalized_pairs(items: &[(String, String)]) -> Vec<(String, String)> {
    items
        .iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(l, v)| (l.trim().to_owned(), v.trim().to_owned()))
        .collect()
}

fn non_empty(s: &str) -> Option<String> {
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Per-field edit mode for Bulk Edit modal (matches V1 `Keep | Set | Clear`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BulkFieldMode {
    #[default]
    Keep,
    Set,
    Clear,
}

/// Per-cluster field choices for side-by-side duplicate merging.
#[derive(Debug, Clone, Default)]
pub struct MergeClusterSelection {
    pub primary_id: Uuid,
    pub name_source_id: Option<Uuid>,
    pub company_source_id: Option<Uuid>,
    pub title_source_id: Option<Uuid>,
    pub avatar_owner_id: Option<Uuid>,
}

/// Editable draft for Bulk Edit modal.
#[derive(Debug, Clone, Default)]
pub struct BulkEditDraft {
    pub company_mode: BulkFieldMode,
    pub company: String,
    pub title_mode: BulkFieldMode,
    pub title: String,
    pub profile: Option<ContactProfile>,
    pub pinned: Option<bool>,
    pub clear_notes: bool,
    pub normalize_phones_country: Option<String>,
    pub add_group_ids: BTreeSet<Uuid>,
    pub remove_group_ids: BTreeSet<Uuid>,
}

impl BulkEditDraft {
    /// Whether at least one field or group mutation has been selected.
    #[must_use]
    pub fn has_changes(&self) -> bool {
        self.company_mode != BulkFieldMode::Keep
            || self.title_mode != BulkFieldMode::Keep
            || self.profile.is_some()
            || self.pinned.is_some()
            || self.clear_notes
            || self.normalize_phones_country.is_some()
            || !self.add_group_ids.is_empty()
            || !self.remove_group_ids.is_empty()
    }
}

/// Editable draft for creating a multi-rule Smart Filter.
#[derive(Debug, Clone)]
pub struct SmartFilterDraft {
    pub name: String,
    pub match_mode: MatchMode,
    pub rules: Vec<contactscraft_core::SmartFilterRule>,
}

impl Default for SmartFilterDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            match_mode: MatchMode::All,
            rules: vec![contactscraft_core::SmartFilterRule {
                field: SmartFilterField::Company,
                operator: SmartFilterOperator::Contains,
                value: String::new(),
            }],
        }
    }
}

/// Editable draft for adding a cloud sync account.
#[derive(Debug, Clone)]
pub struct AccountDraft {
    pub id: String,
    pub name: String,
    pub provider: ProviderKind,
    pub step: u8,
    pub sync_direction: SyncDirection,
    pub account_profile: AccountProfile,
    pub auto_sync_minutes: u32,
    pub apple_id: String,
    pub app_password: String,
    pub carddav_preset: String,
    pub carddav_server_url: String,
    pub oauth_client_id: String,
    pub oauth_client_secret: String,
    pub oauth_tenant_id: String,
    pub manual_access_token: String,
    pub show_advanced: bool,
    pub advanced_notice: Option<String>,
}

impl AccountDraft {
    /// Friendly default display name for a provider card.
    #[must_use]
    pub const fn default_name_for(provider: ProviderKind) -> &'static str {
        match provider {
            ProviderKind::Google => "Google Contacts",
            ProviderKind::M365 => "Microsoft 365",
            ProviderKind::ICloud => "Apple iCloud",
            ProviderKind::Yahoo => "Yahoo Contacts",
            ProviderKind::Nextcloud => "Nextcloud",
            ProviderKind::CardDav => "CardDAV Server",
            ProviderKind::MacOs => "Local macOS Contacts",
            ProviderKind::Local => "Local Hub",
        }
    }

    /// Public Microsoft Entra Application (Client) ID for PKCE desktop sign-in (non-secret).
    pub const DEFAULT_MICROSOFT_CLIENT_ID: &'static str = "dd7fffeb-bbc7-490e-abbb-fd9281720617";

    /// Resolve a bundled or environment-configured OAuth Client ID for `provider`.
    #[must_use]
    pub fn env_oauth_client_id(provider: ProviderKind) -> Option<String> {
        let keys: &[&str] = match provider {
            ProviderKind::M365 => &["MICROSOFT_CLIENT_ID", "M365_CLIENT_ID", "AZURE_CLIENT_ID"],
            ProviderKind::Google => &["GOOGLE_OAUTH_CLIENT_ID", "GOOGLE_CLIENT_ID"],
            _ => return None,
        };
        let compiled = match provider {
            ProviderKind::M365 => option_env!("MICROSOFT_CLIENT_ID"),
            ProviderKind::Google => option_env!("GOOGLE_CLIENT_ID"),
            _ => None,
        };
        if let Some(val) = compiled.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(val.to_owned());
        }
        for key in keys {
            if let Ok(val) = std::env::var(key)
                && !val.trim().is_empty()
            {
                return Some(val.trim().to_owned());
            }
        }
        if provider == ProviderKind::M365 {
            return Some(Self::DEFAULT_MICROSOFT_CLIENT_ID.to_owned());
        }
        None
    }

    /// Resolve a bundled or environment-configured OAuth Client Secret for `provider`.
    #[must_use]
    pub fn env_oauth_client_secret(provider: ProviderKind) -> Option<String> {
        if provider != ProviderKind::Google {
            return None;
        }
        if let Some(val) = option_env!("GOOGLE_CLIENT_SECRET")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val.to_owned());
        }
        for key in ["GOOGLE_OAUTH_CLIENT_SECRET", "GOOGLE_CLIENT_SECRET"] {
            if let Ok(val) = std::env::var(key)
                && !val.trim().is_empty()
            {
                return Some(val.trim().to_owned());
            }
        }
        None
    }

    /// Return the explicit draft secret if entered, otherwise the bundled/env secret for `provider`.
    #[must_use]
    pub fn resolved_oauth_client_secret(&self, provider: ProviderKind) -> Option<String> {
        if provider != ProviderKind::Google {
            return None;
        }
        let entered = self.oauth_client_secret.trim();
        if !entered.is_empty() {
            return Some(entered.to_owned());
        }
        Self::env_oauth_client_secret(provider)
    }

    /// Resolve a bundled or environment-configured Microsoft Entra Tenant ID (defaults to `"common"`).
    #[must_use]
    pub fn env_oauth_tenant_id() -> String {
        if let Some(val) = option_env!("MICROSOFT_TENANT_ID")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return val.to_owned();
        }
        for key in ["MICROSOFT_TENANT_ID", "AZURE_TENANT_ID"] {
            if let Ok(val) = std::env::var(key)
                && !val.trim().is_empty()
            {
                return val.trim().to_owned();
            }
        }
        "common".to_owned()
    }

    /// Switch the selected provider and update `name` automatically unless the user customized it.
    pub fn set_provider(&mut self, provider: ProviderKind) {
        let prev_provider = self.provider;
        let cur = self.name.trim();
        let is_default_or_empty = cur.is_empty()
            || matches!(
                cur,
                "Google Contacts"
                    | "Microsoft 365"
                    | "Apple iCloud"
                    | "Yahoo Contacts"
                    | "Nextcloud"
                    | "CardDAV Server"
                    | "Local macOS Contacts"
                    | "Local Hub"
            );
        self.provider = provider;
        self.advanced_notice = None;
        if is_default_or_empty {
            self.name = Self::default_name_for(provider).to_owned();
        }
        let prev_default = Self::env_oauth_client_id(prev_provider);
        let client_id_is_default = self.oauth_client_id.trim().is_empty()
            || prev_default
                .as_deref()
                .is_some_and(|d| self.oauth_client_id.trim() == d);
        if client_id_is_default {
            self.oauth_client_id = Self::env_oauth_client_id(provider).unwrap_or_default();
        }
        if provider == ProviderKind::Nextcloud {
            let cur_url = self.carddav_server_url.trim();
            if matches!(
                cur_url,
                "https://carddav.fastmail.com"
                    | "https://contacts.infomaniak.com"
                    | "https://dav.mailbox.org"
                    | "https://posteo.de:8843"
            ) {
                self.carddav_server_url.clear();
            }
        } else if provider == ProviderKind::CardDav && self.carddav_server_url.trim().is_empty() {
            self.carddav_server_url = match self.carddav_preset.as_str() {
                "fastmail" => "https://carddav.fastmail.com",
                "infomaniak" => "https://contacts.infomaniak.com",
                "mailbox_org" => "https://dav.mailbox.org",
                "posteo" => "https://posteo.de:8843",
                _ => "",
            }
            .to_owned();
        }
        if provider == ProviderKind::M365
            && (self.oauth_tenant_id.trim().is_empty() || self.oauth_tenant_id == "common")
        {
            self.oauth_tenant_id = Self::env_oauth_tenant_id();
        }
    }

    /// Wipe secret fields from memory after submitting or closing the modal.
    pub fn clear_secrets(&mut self) {
        self.app_password.clear();
        self.oauth_client_secret.clear();
        self.manual_access_token.clear();
        self.show_advanced = false;
        self.advanced_notice = None;
    }
}

impl Default for AccountDraft {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: Self::default_name_for(ProviderKind::Google).to_owned(),
            provider: ProviderKind::Google,
            step: 0,
            sync_direction: SyncDirection::TwoWay,
            account_profile: AccountProfile::All,
            auto_sync_minutes: 15,
            apple_id: String::new(),
            app_password: String::new(),
            carddav_preset: "fastmail".to_owned(),
            carddav_server_url: "https://carddav.fastmail.com".to_owned(),
            oauth_client_id: Self::env_oauth_client_id(ProviderKind::Google).unwrap_or_default(),
            oauth_client_secret: String::new(),
            oauth_tenant_id: Self::env_oauth_tenant_id(),
            manual_access_token: String::new(),
            show_advanced: false,
            advanced_notice: None,
        }
    }
}

/// Context captured when a background sync is paused by the mass-deletion safety guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MassDeletionSyncBlock {
    pub planned: usize,
    pub threshold: usize,
    pub provider: Option<String>,
}

/// Complete mutable UI state rendered each frame.
#[derive(Debug, Clone)]
pub struct UiState {
    pub nav: NavSection,
    pub search_query: String,
    pub letter_filter: Option<char>,
    pub column_filters: BTreeMap<ColumnId, ColumnFilterMode>,
    pub inline_edit: Option<InlineEditState>,
    pub focused_contact_id: Option<Uuid>,
    pub visible_columns: Vec<ColumnId>,
    pub column_widths: BTreeMap<ColumnId, f32>,
    pub sort_column: SortColumn,
    pub sort_dir: SortDir,
    pub density: RowDensity,
    pub name_format: NameFormat,
    pub theme_mode: ThemeMode,
    pub ui_font: UiFont,
    pub show_columns_popover: bool,
    pub selected_ids: BTreeSet<Uuid>,
    pub inspector: Option<ContactDraft>,
    pub inspector_width: f32,
    pub inspector_discard_confirm: bool,
    pub inspector_pending_draft: Option<ContactDraft>,
    pub active_modal: ActiveModal,
    pub merge_tab: MergeTab,
    pub help_tab: HelpTab,
    pub backup_filter_tab: Option<BackupProvider>,
    pub backup_retention_count: usize,
    pub backup_retention_draft: String,
    pub auto_backup_before_sync: bool,
    pub backup_dir_display: String,
    pub activity_filter: ActivityFilter,
    pub activity_search: String,
    pub activity_changes_only: bool,
    pub activity_toggled_ids: BTreeSet<String>,
    pub diagnostics_copied: bool,
    pub force_sync_checked: bool,
    pub mass_delete_sync_block: Option<MassDeletionSyncBlock>,
    pub update_check: UpdateCheckState,
    pub confirm_override_checked: bool,
    pub smart_fill_input: String,
    pub smart_fill_result: Option<SignatureReport>,
    pub bulk_draft: BulkEditDraft,
    pub new_group_name: String,
    pub smart_filter_draft: SmartFilterDraft,
    pub account_draft: AccountDraft,
    pub palette_query: String,
    pub palette_selected_idx: usize,
    pub merge_selections: BTreeMap<Uuid, MergeClusterSelection>,
    pub focus_search: bool,
    pub focus_palette: bool,
    pub scroll_to_focused: bool,
    pub sources_collapsed: bool,
    pub smart_views_collapsed: bool,
    pub groups_collapsed: bool,
    pub renaming_account: Option<(String, String)>,
    pub sync_running: bool,
    pub syncing_target: Option<String>,
    pub oauth_in_progress: Option<String>,
    pub live_status: String,
    pub runtime_info: RuntimeInfo,
    pub toasts: Vec<ToastNotice>,
    pub next_toast_id: u64,

    // Cached snapshots refreshed from Engine
    pub contacts: Vec<CanonicalContact>,
    pub groups: Vec<ContactGroup>,
    pub smart_filters: Vec<SmartFilter>,
    pub accounts: Vec<AccountConfig>,
    pub configured_credential_ids: BTreeSet<String>,
    pub duplicates: Vec<DuplicateCluster>,
    pub hygiene: Vec<HygieneIssue>,
    pub dry_run: DryRunPlan,
    pub backups: Vec<BackupEntry>,
    pub trash: Vec<TrashedContactView>,
    pub activity: Vec<ActivityEvent>,
    pub conflicts: Vec<SyncConflict>,
    pub conflict_field_picks: BTreeMap<String, bool>,
    pub onboarding_completed: bool,
    pub last_seen_version: String,
    pub wizard_step: u8,
    pub wizard_initial_pull_done: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub undo_label: Option<String>,
    pub redo_label: Option<String>,
    pub filter_match_ids: Option<BTreeSet<Uuid>>,

    // Zero-cost contact enrichment state
    pub enrichment_suggestions: Vec<EnrichmentSuggestion>,
    pub enrichment_running_for: Option<Uuid>,
    pub enrichment_search_provider: ByokSearchProvider,
    pub enrichment_searxng_url: String,
    pub enrichment_api_key_draft: String,
    pub enrichment_api_key_configured: bool,
    pub local_llm_enabled: bool,
    pub detected_local_llm: Option<String>,
    pub auto_check_updates: bool,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            nav: NavSection::AllContacts,
            search_query: String::new(),
            letter_filter: None,
            column_filters: BTreeMap::new(),
            inline_edit: None,
            focused_contact_id: None,
            visible_columns: DEFAULT_VISIBLE_COLUMNS.to_vec(),
            column_widths: BTreeMap::new(),
            sort_column: SortColumn::Name,
            sort_dir: SortDir::Asc,
            density: RowDensity::Comfy,
            name_format: NameFormat::FirstLast,
            theme_mode: ThemeMode::Auto,
            ui_font: UiFont::System,
            show_columns_popover: false,
            selected_ids: BTreeSet::new(),
            inspector: None,
            inspector_width: 396.0,
            inspector_discard_confirm: false,
            inspector_pending_draft: None,
            active_modal: ActiveModal::None,
            merge_tab: MergeTab::Duplicates,
            help_tab: HelpTab::HowSyncWorks,
            backup_filter_tab: None,
            backup_retention_count: 30,
            backup_retention_draft: "30".to_owned(),
            auto_backup_before_sync: true,
            backup_dir_display: String::new(),
            activity_filter: ActivityFilter::All,
            activity_search: String::new(),
            activity_changes_only: false,
            activity_toggled_ids: BTreeSet::new(),
            diagnostics_copied: false,
            force_sync_checked: false,
            mass_delete_sync_block: None,
            update_check: UpdateCheckState::Idle,
            confirm_override_checked: false,
            smart_fill_input: String::new(),
            smart_fill_result: None,
            bulk_draft: BulkEditDraft::default(),
            new_group_name: String::new(),
            smart_filter_draft: SmartFilterDraft::default(),
            account_draft: AccountDraft::default(),
            palette_query: String::new(),
            palette_selected_idx: 0,
            merge_selections: BTreeMap::new(),
            focus_search: false,
            focus_palette: false,
            scroll_to_focused: false,
            sources_collapsed: false,
            smart_views_collapsed: false,
            groups_collapsed: false,
            renaming_account: None,
            sync_running: false,
            syncing_target: None,
            oauth_in_progress: None,
            live_status: "Ready".to_owned(),
            runtime_info: RuntimeInfo::default(),
            toasts: Vec::new(),
            next_toast_id: 1,
            contacts: Vec::new(),
            groups: Vec::new(),
            smart_filters: Vec::new(),
            accounts: Vec::new(),
            configured_credential_ids: BTreeSet::new(),
            duplicates: Vec::new(),
            hygiene: Vec::new(),
            dry_run: DryRunPlan::default(),
            backups: Vec::new(),
            trash: Vec::new(),
            activity: Vec::new(),
            conflicts: Vec::new(),
            conflict_field_picks: BTreeMap::new(),
            onboarding_completed: false,
            last_seen_version: String::new(),
            wizard_step: 0,
            wizard_initial_pull_done: false,
            can_undo: false,
            can_redo: false,
            undo_label: None,
            redo_label: None,
            filter_match_ids: None,
            enrichment_suggestions: Vec::new(),
            enrichment_running_for: None,
            enrichment_search_provider: ByokSearchProvider::Disabled,
            enrichment_searxng_url: String::new(),
            enrichment_api_key_draft: String::new(),
            enrichment_api_key_configured: false,
            local_llm_enabled: false,
            detected_local_llm: None,
            auto_check_updates: true,
        }
    }
}

/// Percent-encode a query string component for external quick-action URLs.
#[must_use]
pub fn percent_encode_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b' ' => out.push_str("%20"),
            b => {
                let _ = std::fmt::Write::write_fmt(&mut out, format_args!("%{b:02X}"));
            }
        }
    }
    out
}

/// Build a `mailto:` quick-action URL for an email address.
#[must_use]
pub fn mailto_url(email: &str) -> String {
    format!("mailto:{}", email.trim())
}

/// Build a `tel:` quick-action URL for a phone number.
#[must_use]
pub fn tel_url(phone: &str) -> String {
    let clean: String = phone
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '+')
        .collect();
    format!("tel:{clean}")
}

/// Build an `sms:` quick-action URL for a phone number.
#[must_use]
pub fn sms_url(phone: &str) -> String {
    let clean: String = phone
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '+')
        .collect();
    format!("sms:{clean}")
}

/// Build a `facetime:` quick-action URL for a phone number or email.
#[must_use]
pub fn facetime_url(target: &str) -> String {
    format!("facetime:{}", target.trim())
}

/// Build a native Maps quick-action URL for a postal address string.
#[must_use]
pub fn maps_url(address: &str) -> String {
    let encoded = percent_encode_query(address.trim());
    if cfg!(target_os = "macos") {
        format!("https://maps.apple.com/?q={encoded}")
    } else {
        format!("https://www.google.com/maps/search/?api=1&query={encoded}")
    }
}

/// Build a zero-config "Find on LinkedIn" people search URL for a contact.
#[must_use]
pub fn linkedin_search_url(first_name: &str, last_name: &str, company: Option<&str>) -> String {
    let keywords = [
        first_name.trim(),
        last_name.trim(),
        company.unwrap_or("").trim(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" ");
    format!(
        "https://www.linkedin.com/search/results/people/?keywords={}",
        percent_encode_query(&keywords)
    )
}

/// Format a contact name according to the active `NameFormat`.
#[must_use]
pub fn format_contact_name(c: &CanonicalContact, format: NameFormat) -> String {
    let first = c.first_name.trim();
    let last = c.last_name.trim();
    let formatted = match format {
        NameFormat::FirstLast => format!("{first} {last}").trim().to_owned(),
        NameFormat::LastFirst => {
            if !last.is_empty() && !first.is_empty() {
                format!("{last}, {first}")
            } else {
                format!("{first}{last}")
            }
        }
    };
    if formatted.is_empty() {
        contactscraft_core::contact_display_name(c)
    } else {
        formatted
    }
}
