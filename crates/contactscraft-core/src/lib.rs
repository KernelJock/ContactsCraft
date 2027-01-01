//! Canonical domain model, normalization, deduplication, hygiene, dry-run planner,
//! 90-day Trash retention, redacted audit diffs, and `.vcf` snapshots for ContactsCraft.
//!
//! Depends only on `contactscraft-vcard` internally for clean extraction into
//! `storytold/craft-libs`.

pub mod audit;
pub mod dedupe;
pub mod enrichment;
pub mod model;
pub mod normalize;
pub mod planner;
pub mod smart_filter;
pub mod snapshot;
pub mod trash;

pub use audit::{
    AuditFieldChange, MAX_AFFECTED_CONTACTS, MAX_FIELD_CHANGES, compute_contact_field_changes,
    redact_secrets,
};
pub use dedupe::{
    ExactMergeResult, HygieneFixOutcome, IgnoredPairs, MergeFieldOverrides, MergeOutcome,
    apply_hygiene_fix, find_duplicates, find_hygiene_issues, merge_all_exact, merge_contacts,
};
pub use enrichment::{
    ByokSearchProvider, EnrichmentField, EnrichmentSource, EnrichmentStatus, EnrichmentSuggestion,
    apply_enrichment_suggestion, extract_work_domain, generate_domain_propagation_suggestions,
    is_consumer_email_domain, parse_linkedin_serp_result,
};
pub use model::{
    AccountConfig, AccountHealthStatus, AccountProfile, AddressEntry, BackupProvider, BackupReason,
    CanonicalContact, ContactGroup, ContactProfile, CoreError, CustomFieldEntry,
    DeletedContactTombstone, DeletedGroupTombstone, DuplicateCluster, EmailEntry, GroupOrigin,
    GroupProviderKind, HygieneIssue, HygieneIssueType, MASS_DELETE_THRESHOLD, PhoneEntry,
    ProviderKind, ProviderLink, RelationEntry, SyncDirection, TRASH_RETENTION_DAYS, UrlEntry,
    contact_display_name,
};
pub use normalize::{
    compute_avatar_hash, compute_contact_content_hash, compute_contact_hash,
    jaro_winkler_similarity, normalize_contact_notes, normalize_email, normalize_phone_e164,
    phone_match_keys,
};
pub use planner::{
    DryRunPlan, PendingChangeItem, PendingChangeReason, check_mass_deletion_guard,
    compute_dry_run_plan, contact_matches_account_scope, is_contact_unsynced,
};
pub use smart_filter::{
    MatchMode, SmartFilter, SmartFilterField, SmartFilterOperator, SmartFilterRule,
    contact_matches_filter, evaluate_smart_filter,
};
pub use snapshot::{
    BackupEntry, BackupSettings, create_snapshot, create_snapshot_dedup,
    filter_contacts_for_provider, list_snapshots, load_snapshot_contacts,
};
pub use trash::{
    TrashedContactView, create_tombstone, list_trash, prune_expired_trash, purge_trash,
    purge_trash_preserving_pending, restore_from_trash,
};
