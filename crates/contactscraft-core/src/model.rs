//! Canonical domain models and workspace isolation types for ContactsCraft.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use contactscraft_vcard::{
    ParsedAddress, ParsedContact, ParsedCustomField, ParsedEmail, ParsedPhone, ParsedPhoto,
    ParsedRelation, ParsedUrl, VcardError,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// Maximum number of contact deletions allowed in a single sync cycle without `force`.
pub const MASS_DELETE_THRESHOLD: usize = 25;

/// Number of days deleted contact tombstones remain recoverable in Trash.
pub const TRASH_RETENTION_DAYS: i64 = 90;

/// Supported contact provider identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Google,
    #[serde(rename = "icloud", alias = "i_cloud")]
    ICloud,
    M365,
    Yahoo,
    Nextcloud,
    #[serde(rename = "carddav", alias = "card_dav")]
    CardDav,
    #[serde(rename = "macos", alias = "mac_os")]
    MacOs,
    Local,
}

impl ProviderKind {
    /// Canonical lowercase key used in links and filters.
    #[must_use]
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::ICloud => "icloud",
            Self::M365 => "m365",
            Self::Yahoo => "yahoo",
            Self::Nextcloud => "nextcloud",
            Self::CardDav => "carddav",
            Self::MacOs => "macos",
            Self::Local => "local",
        }
    }
}

/// Group provider scoping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GroupProviderKind {
    #[default]
    All,
    #[serde(rename = "macos", alias = "mac_os")]
    MacOs,
    #[serde(rename = "icloud", alias = "i_cloud")]
    ICloud,
    Google,
    M365,
    Yahoo,
    Nextcloud,
    #[serde(rename = "carddav", alias = "card_dav")]
    CardDav,
    Local,
}

/// Origin of a unified contact group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GroupOrigin {
    #[default]
    Local,
    Sync,
    Import,
}

/// Backup partition directory names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupProvider {
    #[serde(rename = "macos", alias = "mac_os")]
    MacOs,
    #[serde(rename = "icloud", alias = "i_cloud")]
    ICloud,
    Google,
    M365,
    Yahoo,
    Nextcloud,
    #[serde(rename = "carddav", alias = "card_dav")]
    CardDav,
    Unified,
}

impl BackupProvider {
    /// Partition subdirectory name.
    #[must_use]
    pub const fn as_dir_name(self) -> &'static str {
        match self {
            Self::MacOs => "macos",
            Self::ICloud => "icloud",
            Self::Google => "google",
            Self::M365 => "m365",
            Self::Yahoo => "yahoo",
            Self::Nextcloud => "nextcloud",
            Self::CardDav => "carddav",
            Self::Unified => "unified",
        }
    }

    /// Parse partition name.
    #[must_use]
    pub fn from_dir_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "macos" => Some(Self::MacOs),
            "icloud" => Some(Self::ICloud),
            "google" => Some(Self::Google),
            "m365" => Some(Self::M365),
            "yahoo" => Some(Self::Yahoo),
            "nextcloud" => Some(Self::Nextcloud),
            "carddav" => Some(Self::CardDav),
            "unified" => Some(Self::Unified),
            _ => None,
        }
    }

    /// All supported backup partitions.
    #[must_use]
    pub const fn all() -> [Self; 8] {
        [
            Self::MacOs,
            Self::ICloud,
            Self::Google,
            Self::M365,
            Self::Yahoo,
            Self::Nextcloud,
            Self::CardDav,
            Self::Unified,
        ]
    }
}

/// Trigger reason recorded in `.vcf` snapshot filenames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupReason {
    PreSync,
    PreMerge,
    PreImport,
    Manual,
}

impl BackupReason {
    /// Filename slug.
    #[must_use]
    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::PreSync => "pre_sync",
            Self::PreMerge => "pre_merge",
            Self::PreImport => "pre_import",
            Self::Manual => "manual",
        }
    }

    /// Parse filename slug.
    #[must_use]
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "pre_sync" => Some(Self::PreSync),
            "pre_merge" => Some(Self::PreMerge),
            "pre_import" => Some(Self::PreImport),
            "manual" => Some(Self::Manual),
            _ => None,
        }
    }
}

/// Per-account sync direction policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SyncDirection {
    #[default]
    TwoWay,
    PullOnly,
    PushOnly,
}

impl SyncDirection {
    /// Whether this direction pushes local changes to the remote provider.
    #[must_use]
    pub const fn pushes(self) -> bool {
        matches!(self, Self::TwoWay | Self::PushOnly)
    }

    /// Whether this direction pulls remote changes into the hub.
    #[must_use]
    pub const fn pulls(self) -> bool {
        matches!(self, Self::TwoWay | Self::PullOnly)
    }
}

/// Workspace isolation classification on a canonical contact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ContactProfile {
    #[default]
    Shared,
    Work,
    Personal,
}

/// Workspace isolation filter configured on a sync account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AccountProfile {
    #[default]
    All,
    Work,
    Personal,
}

impl AccountProfile {
    /// Return `true` if an account with this profile is allowed to sync the given contact profile.
    #[must_use]
    pub const fn allows_contact(self, contact_profile: ContactProfile) -> bool {
        match (self, contact_profile) {
            (Self::Work, ContactProfile::Personal) | (Self::Personal, ContactProfile::Work) => {
                false
            }
            (Self::All, _)
            | (Self::Work, ContactProfile::Shared | ContactProfile::Work)
            | (Self::Personal, ContactProfile::Shared | ContactProfile::Personal) => true,
        }
    }
}

/// Account health status summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountHealthStatus {
    Healthy,
    Paused,
    Error,
}

/// Email address entry on a canonical contact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailEntry {
    pub label: String,
    pub email: String,
}

/// Phone number entry on a canonical contact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneEntry {
    pub label: String,
    pub number: String,
    pub country_code: Option<String>,
}

/// Postal address entry on a canonical contact.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AddressEntry {
    pub label: String,
    pub street: Option<String>,
    pub city: Option<String>,
    pub state: Option<String>,
    pub zip: Option<String>,
    pub country: Option<String>,
    pub formatted: Option<String>,
}

/// Website or social profile URL entry on a canonical contact.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UrlEntry {
    pub label: String,
    pub url: String,
}

/// Relationship entry on a canonical contact (e.g. Spouse, Assistant, Manager).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RelationEntry {
    pub relation: String,
    pub name: String,
}

/// User-defined custom key-value field on a canonical contact.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CustomFieldEntry {
    pub label: String,
    pub value: String,
}

/// 3-way baseline sync link connecting a canonical contact to a remote account record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderLink {
    pub provider: ProviderKind,
    pub remote_id: String,
    pub etag: Option<String>,
    pub last_synced_hash: Option<String>,
    pub last_synced_avatar_hash: Option<String>,
    pub last_pushed_photo_hash: Option<String>,
    pub last_pushed_at: Option<DateTime<Utc>>,
    pub raw_vcard: Option<String>,
    #[serde(default)]
    pub read_only: bool,
    pub read_only_reason: Option<String>,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

/// Canonical contact record stored in the local hub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalContact {
    pub id: Uuid,
    pub first_name: String,
    pub last_name: String,
    pub nick_name: Option<String>,
    #[serde(default)]
    pub pronouns: Option<String>,
    #[serde(default)]
    pub phonetic_first_name: Option<String>,
    #[serde(default)]
    pub phonetic_last_name: Option<String>,
    pub company: Option<String>,
    pub title: Option<String>,
    #[serde(default)]
    pub emails: Vec<EmailEntry>,
    #[serde(default)]
    pub phones: Vec<PhoneEntry>,
    #[serde(default)]
    pub addresses: Vec<AddressEntry>,
    #[serde(default)]
    pub urls: Vec<UrlEntry>,
    #[serde(default)]
    pub relations: Vec<RelationEntry>,
    #[serde(default)]
    pub custom_fields: Vec<CustomFieldEntry>,
    #[serde(default)]
    pub extra_vcard_lines: Vec<String>,
    #[serde(default)]
    pub groups: Vec<Uuid>,
    #[serde(default)]
    pub profile: ContactProfile,
    #[serde(default)]
    pub tags: Vec<String>,
    pub birthday: Option<String>,
    #[serde(default)]
    pub anniversary: Option<String>,
    pub notes: Option<String>,
    pub raw_vcard: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
    pub last_pushed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub pinned: bool,
    pub avatar_hash: Option<String>,
    pub avatar_source: Option<String>,
    pub avatar_width: Option<u32>,
    pub avatar_height: Option<u32>,
    #[serde(default)]
    pub avatar_bytes: Option<Vec<u8>>,
    #[serde(default)]
    pub source_accounts: BTreeMap<String, String>,
    #[serde(default)]
    pub links: BTreeMap<String, ProviderLink>,
    #[serde(default)]
    pub dirty_providers: Vec<String>,
    #[serde(default)]
    pub create_in_providers: Vec<String>,
}

impl Default for CanonicalContact {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            first_name: String::new(),
            last_name: String::new(),
            nick_name: None,
            pronouns: None,
            phonetic_first_name: None,
            phonetic_last_name: None,
            company: None,
            title: None,
            emails: Vec::new(),
            phones: Vec::new(),
            addresses: Vec::new(),
            urls: Vec::new(),
            relations: Vec::new(),
            custom_fields: Vec::new(),
            extra_vcard_lines: Vec::new(),
            groups: Vec::new(),
            profile: ContactProfile::Shared,
            tags: Vec::new(),
            birthday: None,
            anniversary: None,
            notes: None,
            raw_vcard: None,
            updated_at: None,
            last_pushed_at: None,
            pinned: false,
            avatar_hash: None,
            avatar_source: None,
            avatar_width: None,
            avatar_height: None,
            avatar_bytes: None,
            source_accounts: BTreeMap::new(),
            links: BTreeMap::new(),
            dirty_providers: Vec::new(),
            create_in_providers: Vec::new(),
        }
    }
}

impl CanonicalContact {
    /// Convert a parsed vCard/CSV record into a canonical contact.
    #[must_use]
    pub fn from_parsed(parsed: ParsedContact, now: DateTime<Utc>) -> Self {
        let id = parsed
            .uid
            .as_deref()
            .and_then(|u| Uuid::parse_str(u.trim()).ok())
            .unwrap_or_else(Uuid::new_v4);
        let emails = parsed
            .emails
            .into_iter()
            .map(|e| EmailEntry {
                label: e.label,
                email: e.email,
            })
            .collect();
        let phones = parsed
            .phones
            .into_iter()
            .map(|p| PhoneEntry {
                label: p.label,
                number: p.number,
                country_code: p.country_code,
            })
            .collect();
        let addresses = parsed
            .addresses
            .into_iter()
            .map(|a| AddressEntry {
                label: a.label,
                street: a.street,
                city: a.city,
                state: a.state,
                zip: a.zip,
                country: a.country,
                formatted: a.formatted,
            })
            .collect();
        let urls = parsed
            .urls
            .into_iter()
            .map(|u| UrlEntry {
                label: u.label,
                url: u.url,
            })
            .collect();
        let relations = parsed
            .relations
            .into_iter()
            .map(|r| RelationEntry {
                relation: r.relation,
                name: r.name,
            })
            .collect();
        let custom_fields = parsed
            .custom_fields
            .into_iter()
            .map(|f| CustomFieldEntry {
                label: f.label,
                value: f.value,
            })
            .collect();
        let avatar_bytes = parsed.photo.map(|p| p.bytes);
        let avatar_hash = avatar_bytes.as_deref().map(|bytes| {
            use sha2::{Digest, Sha256};
            hex::encode(Sha256::digest(bytes))
        });

        Self {
            id,
            first_name: parsed.first_name,
            last_name: parsed.last_name,
            nick_name: parsed.nick_name,
            pronouns: parsed.pronouns,
            phonetic_first_name: parsed.phonetic_first_name,
            phonetic_last_name: parsed.phonetic_last_name,
            company: parsed.company,
            title: parsed.title,
            emails,
            phones,
            addresses,
            urls,
            relations,
            custom_fields,
            extra_vcard_lines: parsed.extra_vcard_lines,
            tags: parsed.groups,
            birthday: parsed.birthday,
            anniversary: parsed.anniversary,
            notes: parsed.notes,
            raw_vcard: parsed.raw_vcard,
            updated_at: Some(now),
            avatar_hash,
            avatar_bytes,
            ..Self::default()
        }
    }

    /// Convert a canonical contact into a codec-layer `ParsedContact` for serialization.
    #[must_use]
    pub fn to_parsed(&self) -> ParsedContact {
        let emails = self
            .emails
            .iter()
            .map(|e| ParsedEmail {
                label: e.label.clone(),
                email: e.email.clone(),
            })
            .collect();
        let phones = self
            .phones
            .iter()
            .map(|p| ParsedPhone {
                label: p.label.clone(),
                number: p.number.clone(),
                country_code: p.country_code.clone(),
            })
            .collect();
        let addresses = self
            .addresses
            .iter()
            .map(|a| ParsedAddress {
                label: a.label.clone(),
                street: a.street.clone(),
                city: a.city.clone(),
                state: a.state.clone(),
                zip: a.zip.clone(),
                country: a.country.clone(),
                formatted: a.formatted.clone(),
            })
            .collect();
        let urls = self
            .urls
            .iter()
            .map(|u| ParsedUrl {
                label: u.label.clone(),
                url: u.url.clone(),
            })
            .collect();
        let relations = self
            .relations
            .iter()
            .map(|r| ParsedRelation {
                relation: r.relation.clone(),
                name: r.name.clone(),
            })
            .collect();
        let custom_fields = self
            .custom_fields
            .iter()
            .map(|f| ParsedCustomField {
                label: f.label.clone(),
                value: f.value.clone(),
            })
            .collect();
        let photo = self.avatar_bytes.as_ref().map(|bytes| {
            let media_type = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                "image/png"
            } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
                "image/webp"
            } else if bytes.starts_with(b"GIF8") {
                "image/gif"
            } else {
                "image/jpeg"
            };
            ParsedPhoto {
                bytes: bytes.clone(),
                media_type: media_type.to_owned(),
            }
        });

        ParsedContact {
            uid: Some(self.id.to_string()),
            first_name: self.first_name.clone(),
            last_name: self.last_name.clone(),
            nick_name: self.nick_name.clone(),
            pronouns: self.pronouns.clone(),
            phonetic_first_name: self.phonetic_first_name.clone(),
            phonetic_last_name: self.phonetic_last_name.clone(),
            company: self.company.clone(),
            title: self.title.clone(),
            emails,
            phones,
            addresses,
            birthday: self.birthday.clone(),
            anniversary: self.anniversary.clone(),
            urls,
            relations,
            custom_fields,
            extra_vcard_lines: self.extra_vcard_lines.clone(),
            notes: self.notes.clone(),
            groups: self.tags.clone(),
            photo,
            rev: self
                .updated_at
                .map(|dt| dt.format("%Y%m%dT%H%M%SZ").to_string()),
            raw_vcard: self.raw_vcard.clone(),
        }
    }
}

/// Format a human-readable display name for a contact.
#[must_use]
pub fn contact_display_name(contact: &CanonicalContact) -> String {
    let full = format!("{} {}", contact.first_name.trim(), contact.last_name.trim())
        .trim()
        .to_owned();
    if !full.is_empty() {
        return full;
    }
    if let Some(email) = contact.emails.first() {
        let trimmed = email.email.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Some(phone) = contact.phones.first() {
        let trimmed = phone.number.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    "Unnamed".to_owned()
}

/// Unified group / label / category model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactGroup {
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub origin: GroupOrigin,
    #[serde(default)]
    pub provider: GroupProviderKind,
    pub remote_id: Option<String>,
    #[serde(default)]
    pub remote_ids: BTreeMap<String, String>,
    #[serde(default)]
    pub members: Vec<Uuid>,
}

/// Tombstone capturing a deleted contact for 90-day Trash recovery and remote deletion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletedContactTombstone {
    pub contact_id: String,
    pub display_name: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub company: Option<String>,
    #[serde(default)]
    pub emails: Vec<String>,
    #[serde(default)]
    pub phones: Vec<String>,
    #[serde(default)]
    pub provider_ids: BTreeMap<String, String>,
    #[serde(default)]
    pub links: BTreeMap<String, ProviderLink>,
    #[serde(default)]
    pub deleted_provider_ids: BTreeMap<String, String>,
    pub deleted_at: DateTime<Utc>,
    pub snapshot: Option<CanonicalContact>,
}

/// Tombstone capturing a deleted group so pre-pull sync removes it remotely before pulling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletedGroupTombstone {
    pub group_id: String,
    pub name: String,
    #[serde(default)]
    pub origin: GroupOrigin,
    #[serde(default)]
    pub provider: GroupProviderKind,
    #[serde(default)]
    pub remote_ids: BTreeMap<String, String>,
    #[serde(default)]
    pub deleted_provider_ids: BTreeMap<String, String>,
    pub deleted_at: DateTime<Utc>,
}

/// Sync account configuration (credentials are stored separately in the engine/keyring).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountConfig {
    pub id: String,
    pub name: String,
    pub provider: ProviderKind,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub sync_direction: SyncDirection,
    #[serde(default = "default_auto_sync_minutes")]
    pub auto_sync_minutes: u32,
    #[serde(default)]
    pub account_profile: AccountProfile,
    #[serde(default)]
    pub scoped_groups: Vec<String>,
    #[serde(default)]
    pub account_email: Option<String>,
    #[serde(default)]
    pub server_url: Option<String>,
    #[serde(default)]
    pub carddav_preset: Option<String>,
    pub last_error: Option<String>,
}

const fn default_true() -> bool {
    true
}

const fn default_auto_sync_minutes() -> u32 {
    15
}

/// Duplicate cluster returned by Union-Find deduplication.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DuplicateCluster {
    pub cluster_id: Uuid,
    pub contacts: Vec<Uuid>,
    pub confidence: f64,
    pub reason: String,
}

/// Single-contact hygiene issue categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HygieneIssueType {
    DuplicateFields,
    UnformattedPhones,
    EmptyStub,
}

/// Single-contact hygiene finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HygieneIssue {
    pub contact_id: Uuid,
    pub contact_name: String,
    pub issue_type: HygieneIssueType,
    pub summary: String,
    pub details: String,
}

/// Core domain errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CoreError {
    /// Error propagated from the vCard/CSV codec layer.
    #[error(transparent)]
    Vcard(#[from] VcardError),

    /// Validation failure on domain input.
    #[error("validation error: {0}")]
    Validation(String),

    /// Planned deletions exceeded the safety guard threshold without `force`.
    #[error(
        "mass-deletion safety guard blocked sync: {planned} deletions exceed limit {threshold}"
    )]
    MassDeletionBlocked { planned: usize, threshold: usize },

    /// Filesystem I/O error.
    #[error("storage error: {0}")]
    Io(String),
}
