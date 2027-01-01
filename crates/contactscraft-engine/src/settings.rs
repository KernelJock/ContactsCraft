//! Shared user preferences stored via `storytold/craft-libs`'s `craft-settings`.

pub use craft_settings::{Location as SettingsLocation, SettingsStore};
use serde::{Deserialize, Serialize};

const fn default_inspector_width() -> u32 {
    396
}

fn default_interface_font() -> String {
    "system".to_owned()
}

fn default_enrichment_search_provider() -> String {
    "disabled".to_owned()
}

const fn default_auto_check_updates() -> bool {
    true
}

/// Reserved credential store key for the optional BYOK enrichment search API key.
pub const ENRICHMENT_SEARCH_CREDENTIAL_ID: &str = "__enrichment_search__";

/// Persisted display and backup preferences for ContactsCraft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppPrefs {
    pub theme: String,
    #[serde(default = "default_interface_font")]
    pub interface_font: String,
    pub density: String,
    pub name_format: String,
    pub visible_columns: Vec<String>,
    pub auto_sync_minutes: u32,
    pub retention_count: usize,
    pub auto_backup_before_sync: bool,
    #[serde(default = "default_inspector_width")]
    pub inspector_width: u32,
    #[serde(default)]
    pub onboarding_completed: bool,
    #[serde(default)]
    pub last_seen_version: String,
    #[serde(default = "default_enrichment_search_provider")]
    pub enrichment_search_provider: String,
    #[serde(default)]
    pub enrichment_searxng_url: String,
    #[serde(default)]
    pub local_llm_enabled: bool,
    #[serde(default = "default_auto_check_updates")]
    pub auto_check_updates: bool,
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self {
            theme: "auto".to_owned(),
            interface_font: default_interface_font(),
            density: "comfy".to_owned(),
            name_format: "first_last".to_owned(),
            visible_columns: vec![
                "name".to_owned(),
                "company".to_owned(),
                "email".to_owned(),
                "phone".to_owned(),
                "sources".to_owned(),
            ],
            auto_sync_minutes: 15,
            retention_count: 30,
            auto_backup_before_sync: true,
            inspector_width: default_inspector_width(),
            onboarding_completed: false,
            last_seen_version: String::new(),
            enrichment_search_provider: default_enrichment_search_provider(),
            enrichment_searxng_url: String::new(),
            local_llm_enabled: false,
            auto_check_updates: default_auto_check_updates(),
        }
    }
}

impl craft_settings::Settings for AppPrefs {
    const APP_ID: &'static str = "contactscraft";
    const SCHEMA_VERSION: u32 = 1;
}

/// Open the `craft-settings` store for [`AppPrefs`] at `location`.
#[must_use]
pub fn open_prefs_store(location: SettingsLocation) -> SettingsStore<AppPrefs> {
    SettingsStore::<AppPrefs>::open(location).0
}
