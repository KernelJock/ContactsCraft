//! Partitioned `.vcf` snapshot archives with atomic writes and retention pruning.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Datelike, Duration, NaiveDateTime, Utc};
use contactscraft_vcard::{VcardVersion, parse_vcards, serialize_contact_vcard};
use serde::{Deserialize, Serialize};

use crate::model::{BackupProvider, BackupReason, CanonicalContact, CoreError};

/// Metadata describing one saved `.vcf` backup snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupEntry {
    pub id: String,
    pub provider: BackupProvider,
    pub reason: BackupReason,
    pub filename: String,
    pub path: PathBuf,
    pub created_at: String,
    pub contact_count: usize,
    pub size_bytes: u64,
}

/// Backup retention and destination settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupSettings {
    pub retention_count: usize,
    pub auto_backup_before_sync: bool,
    pub backup_dir: PathBuf,
}

impl Default for BackupSettings {
    fn default() -> Self {
        Self {
            retention_count: 30,
            auto_backup_before_sync: true,
            backup_dir: PathBuf::from("Backups/Contacts"),
        }
    }
}

/// Filter contacts belonging to a backup partition (`Unified` includes all contacts).
#[must_use]
pub fn filter_contacts_for_provider(
    contacts: &[CanonicalContact],
    provider: BackupProvider,
) -> Vec<&CanonicalContact> {
    if provider == BackupProvider::Unified {
        return contacts.iter().collect();
    }
    let key = provider.as_dir_name();
    contacts
        .iter()
        .filter(|c| {
            c.links.contains_key(key)
                || c.source_accounts.contains_key(key)
                || c.links.values().any(|link| link.provider.as_key() == key)
        })
        .collect()
}

fn validate_snapshot_filename(filename: &str) -> Result<&str, CoreError> {
    let trimmed = filename.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || !trimmed.to_ascii_lowercase().ends_with(".vcf")
    {
        return Err(CoreError::Validation(
            "invalid backup filename; must be a plain .vcf file name".to_owned(),
        ));
    }
    Ok(trimmed)
}

fn parse_snapshot_filename(
    filename: &str,
) -> Option<(String, BackupReason, BackupProvider, usize)> {
    let stem = filename
        .strip_suffix(".vcf")
        .or_else(|| filename.strip_suffix(".VCF"))?;
    let parts: Vec<&str> = stem.split('_').collect();
    if parts.len() < 5 {
        return None;
    }
    let count: usize = parts.last()?.parse().ok()?;
    let provider = BackupProvider::from_dir_name(parts.get(parts.len() - 2)?)?;
    // Reasons are either `manual` (1 token) or `pre_sync`/`pre_merge`/`pre_import` (2 tokens).
    let (reason_slug, ts_end) = if parts.len() >= 6 && parts[parts.len() - 4] == "pre" {
        (format!("pre_{}", parts[parts.len() - 3]), parts.len() - 4)
    } else {
        (parts[parts.len() - 3].to_owned(), parts.len() - 3)
    };
    let reason = BackupReason::from_slug(&reason_slug)?;
    let ts = parts[..ts_end].join("_");
    Some((ts, reason, provider, count))
}

fn prune_partition(dir: &Path, retention_count: usize) -> Result<(), CoreError> {
    if retention_count == 0 || !dir.is_dir() {
        return Ok(());
    }
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| CoreError::Io(e.to_string()))? {
        let entry = entry.map_err(|e| CoreError::Io(e.to_string()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if parse_snapshot_filename(&name).is_some() {
            files.push((name, entry.path()));
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_name, path) in files.into_iter().skip(retention_count) {
        let _ = fs::remove_file(path);
    }
    Ok(())
}

fn parse_snapshot_datetime(ts: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(ts, "%Y%m%d_%H%M%S_%3f")
        .or_else(|_| NaiveDateTime::parse_from_str(ts, "%Y%m%d_%H%M%S"))
        .ok()
        .map(|ndt| ndt.and_utc())
}

fn should_keep_gfs_snapshot(
    ts: DateTime<Utc>,
    now: DateTime<Utc>,
    daily_window_days: i64,
    kept_days: &mut HashSet<chrono::NaiveDate>,
    kept_months: &mut HashSet<(i32, u32)>,
) -> bool {
    let age = now.signed_duration_since(ts);
    if age <= Duration::days(3) {
        return true;
    }
    if Duration::try_days(daily_window_days).is_some_and(|w| age <= w) {
        return kept_days.insert(ts.date_naive());
    }
    if age <= Duration::days(365) {
        return kept_months.insert((ts.year(), ts.month()));
    }
    false
}

/// Apply Grandfather-Father-Son (GFS) retention to a provider backup directory:
/// - Always keep the newest snapshot.
/// - Keep every snapshot from the last 3 days (72h).
/// - Keep 1 newest snapshot per calendar day for days 4..=max(retention_count, 3) (default 30d).
/// - Keep 1 newest snapshot per calendar month for up to 12 months (365 days).
fn prune_partition_gfs(
    dir: &Path,
    retention_count: usize,
    now: DateTime<Utc>,
) -> Result<(), CoreError> {
    if retention_count == 0 || !dir.is_dir() {
        return Ok(());
    }
    let mut files: Vec<(String, PathBuf, Option<DateTime<Utc>>)> = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| CoreError::Io(e.to_string()))? {
        let entry = entry.map_err(|e| CoreError::Io(e.to_string()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some((ts_str, _, _, _)) = parse_snapshot_filename(&name) {
            files.push((name, entry.path(), parse_snapshot_datetime(&ts_str)));
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));

    let daily_window_days = retention_count.clamp(3, 3650) as i64;
    let mut kept_days: HashSet<chrono::NaiveDate> = HashSet::new();
    let mut kept_months: HashSet<(i32, u32)> = HashSet::new();
    for (idx, (_name, path, parsed_ts)) in files.into_iter().enumerate() {
        if idx == 0 {
            if let Some(ts) = parsed_ts {
                kept_days.insert(ts.date_naive());
                kept_months.insert((ts.year(), ts.month()));
            }
            continue;
        }
        let keep = parsed_ts.is_some_and(|ts| {
            should_keep_gfs_snapshot(ts, now, daily_window_days, &mut kept_days, &mut kept_months)
        });
        if !keep {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

fn newest_snapshot_bytes(dir: &Path) -> Option<Vec<u8>> {
    let mut newest: Option<(String, PathBuf)> = None;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if parse_snapshot_filename(&name).is_none() {
            continue;
        }
        if newest.as_ref().is_none_or(|(prev, _)| name > *prev) {
            newest = Some((name, entry.path()));
        }
    }
    let (_, path) = newest?;
    fs::read(path).ok()
}

/// Atomically create a `.vcf` snapshot in `<backup_dir>/<provider>/`, skipping empty
/// non-`Unified` partitions and unchanged `PreSync` payloads, and pruning with GFS retention.
pub fn create_snapshot_dedup(
    provider: BackupProvider,
    reason: BackupReason,
    contacts: &[CanonicalContact],
    settings: &BackupSettings,
    now: DateTime<Utc>,
) -> Result<Option<BackupEntry>, CoreError> {
    if settings.retention_count == 0 {
        return Err(CoreError::Validation(
            "retention_count must be at least 1".to_owned(),
        ));
    }

    let scoped = filter_contacts_for_provider(contacts, provider);
    if scoped.is_empty() && provider != BackupProvider::Unified {
        return Ok(None);
    }

    let mut payload = String::new();
    for contact in &scoped {
        let parsed = contact.to_parsed();
        payload.push_str(&serialize_contact_vcard(&parsed, VcardVersion::V3_0));
    }
    let bytes = payload.as_bytes();

    let dir = settings.backup_dir.join(provider.as_dir_name());
    fs::create_dir_all(&dir).map_err(|e| CoreError::Io(e.to_string()))?;
    set_dir_owner_only(&settings.backup_dir);
    set_dir_owner_only(&dir);

    if reason == BackupReason::PreSync && newest_snapshot_bytes(&dir).as_deref() == Some(bytes) {
        return Ok(None);
    }

    let ts = now.format("%Y%m%d_%H%M%S_%3f");
    let filename = format!(
        "{ts}_{}_{}_{}.vcf",
        reason.as_slug(),
        provider.as_dir_name(),
        scoped.len()
    );
    let path = dir.join(&filename);
    craft_atomic::atomic_write(&path, bytes).map_err(|e| CoreError::Io(e.to_string()))?;
    set_file_owner_only(&path);

    prune_partition_gfs(&dir, settings.retention_count, now)?;

    Ok(Some(BackupEntry {
        id: format!("{}/{filename}", provider.as_dir_name()),
        provider,
        reason,
        filename,
        path,
        created_at: now.to_rfc3339(),
        contact_count: scoped.len(),
        size_bytes: bytes.len() as u64,
    }))
}

/// Atomically create a `.vcf` snapshot in `<backup_dir>/<provider>/` and apply retention pruning.
pub fn create_snapshot(
    provider: BackupProvider,
    reason: BackupReason,
    contacts: &[CanonicalContact],
    settings: &BackupSettings,
    now: DateTime<Utc>,
) -> Result<BackupEntry, CoreError> {
    if settings.retention_count == 0 {
        return Err(CoreError::Validation(
            "retention_count must be at least 1".to_owned(),
        ));
    }

    let scoped = filter_contacts_for_provider(contacts, provider);
    let mut payload = String::new();
    for contact in &scoped {
        let parsed = contact.to_parsed();
        payload.push_str(&serialize_contact_vcard(&parsed, VcardVersion::V3_0));
    }

    let dir = settings.backup_dir.join(provider.as_dir_name());
    fs::create_dir_all(&dir).map_err(|e| CoreError::Io(e.to_string()))?;
    set_dir_owner_only(&settings.backup_dir);
    set_dir_owner_only(&dir);

    let ts = now.format("%Y%m%d_%H%M%S_%3f");
    let filename = format!(
        "{ts}_{}_{}_{}.vcf",
        reason.as_slug(),
        provider.as_dir_name(),
        scoped.len()
    );
    let path = dir.join(&filename);
    let bytes = payload.as_bytes();
    craft_atomic::atomic_write(&path, bytes).map_err(|e| CoreError::Io(e.to_string()))?;
    set_file_owner_only(&path);

    prune_partition(&dir, settings.retention_count)?;

    Ok(BackupEntry {
        id: format!("{}/{filename}", provider.as_dir_name()),
        provider,
        reason,
        filename,
        path,
        created_at: now.to_rfc3339(),
        contact_count: scoped.len(),
        size_bytes: bytes.len() as u64,
    })
}

/// List saved `.vcf` snapshots sorted newest first.
pub fn list_snapshots(
    provider: Option<BackupProvider>,
    settings: &BackupSettings,
) -> Result<Vec<BackupEntry>, CoreError> {
    let targets: Vec<BackupProvider> = match provider {
        Some(p) => vec![p],
        None => BackupProvider::all().to_vec(),
    };
    let mut entries = Vec::new();
    for prov in targets {
        let dir = settings.backup_dir.join(prov.as_dir_name());
        if !dir.is_dir() {
            continue;
        }
        for item in fs::read_dir(&dir).map_err(|e| CoreError::Io(e.to_string()))? {
            let item = item.map_err(|e| CoreError::Io(e.to_string()))?;
            let filename = item.file_name().to_string_lossy().into_owned();
            let Some((ts, reason, parsed_prov, count)) = parse_snapshot_filename(&filename) else {
                continue;
            };
            let meta = item.metadata().map_err(|e| CoreError::Io(e.to_string()))?;
            let created_at = parse_snapshot_datetime(&ts)
                .map(|dt| dt.to_rfc3339())
                .unwrap_or(ts);
            entries.push(BackupEntry {
                id: format!("{}/{filename}", parsed_prov.as_dir_name()),
                provider: parsed_prov,
                reason,
                filename,
                path: item.path(),
                created_at,
                contact_count: count,
                size_bytes: meta.len(),
            });
        }
    }
    entries.sort_by(|a, b| b.filename.cmp(&a.filename));
    Ok(entries)
}

/// Load and parse contacts from a snapshot `.vcf` file inside its partition directory.
pub fn load_snapshot_contacts(
    provider: BackupProvider,
    filename: &str,
    settings: &BackupSettings,
    now: DateTime<Utc>,
) -> Result<Vec<CanonicalContact>, CoreError> {
    let safe_name = validate_snapshot_filename(filename)?;
    let path = settings
        .backup_dir
        .join(provider.as_dir_name())
        .join(safe_name);
    if !path.is_file() {
        return Err(CoreError::Io(format!("snapshot not found: {safe_name}")));
    }
    let text = fs::read_to_string(&path).map_err(|e| CoreError::Io(e.to_string()))?;
    let parsed = parse_vcards(&text)?;
    Ok(parsed
        .into_iter()
        .map(|p| CanonicalContact::from_parsed(p, now))
        .collect())
}

#[cfg(unix)]
fn set_dir_owner_only(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn set_dir_owner_only(_path: &std::path::Path) {}

#[cfg(unix)]
fn set_file_owner_only(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn set_file_owner_only(_path: &std::path::Path) {}
