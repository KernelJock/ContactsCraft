//! Command-first application engine, SQLite storage, credential store, and automation
//! path sandboxing for ContactsCraft.

pub mod commands;
pub mod credentials;
pub mod engine;
pub mod sandbox;
pub mod settings;
pub mod store;

pub use commands::{
    ActivityAccountSummary, ActivityContactRef, ActivityEvent, Command, CommandOutput,
    ConflictResolution, EngineError, ExportFormat, ExportReport, HealthReport, ImportReport,
    MAX_ACCOUNTS_PER_PROVIDER, MergeExactReport, SignatureReport,
};
pub use contactscraft_sync::{
    CardDavPreset, EnrichmentCacheEntry, ProviderCredentials, SyncConflict,
};
pub use credentials::{
    CredentialStore, DesktopCredentialStore, FileCredentialStore, InMemoryCredentialStore,
    KeyringBackend, KeyringCache, OsKeyringCredentialStore,
};
pub use engine::Engine;
pub use sandbox::AutomationRoots;
pub use settings::{
    AppPrefs, ENRICHMENT_SEARCH_CREDENTIAL_ID, SettingsLocation, SettingsStore, open_prefs_store,
};
pub use store::{HubStore, LegacyImportSummary, LoadedWorkspace};

/// Serialize a compact, photo-free vCard 3.0 string suitable for QR code desktop-to-phone handoff.
#[must_use]
pub fn contact_qr_vcard(contact: &contactscraft_core::CanonicalContact) -> String {
    let mut parsed = contact.to_parsed();
    parsed.photo = None;
    parsed.raw_vcard = None;
    parsed.extra_vcard_lines.clear();
    contactscraft_vcard::serialize_contact_vcard(&parsed, contactscraft_vcard::VcardVersion::V3_0)
}
