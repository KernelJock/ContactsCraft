//! Pluggable credential storage (in-memory for tests, native OS keyring with automatic
//! legacy-file migration and locked `0600` file fallback for headless environments).

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use contactscraft_sync::ProviderCredentials;
use sha2::{Digest, Sha256};
#[cfg(unix)]
use uuid::Uuid;

use crate::commands::EngineError;

const KEYRING_SERVICE: &str = "com.contactscraft.credentials";

/// Abstract credential store keeping provider tokens/passwords separate from `contacts` tables.
pub trait CredentialStore: Send + Sync {
    /// Load credentials for an account ID.
    fn get(&self, account_id: &str) -> Result<Option<ProviderCredentials>, EngineError>;

    /// Persist credentials for an account ID.
    fn set(&mut self, account_id: &str, creds: ProviderCredentials) -> Result<(), EngineError>;

    /// Remove stored credentials for an account ID.
    fn remove(&mut self, account_id: &str) -> Result<(), EngineError>;

    /// Load all stored credentials keyed by account ID.
    fn load_all(&self) -> Result<HashMap<String, ProviderCredentials>, EngineError>;

    /// Human-readable name of the active storage backend (for diagnostics & UI).
    fn backend_name(&self) -> &'static str {
        "In-Memory"
    }
}

/// Ephemeral in-memory credential store used by tests and default engine instances.
#[derive(Debug, Default)]
pub struct InMemoryCredentialStore {
    map: HashMap<String, ProviderCredentials>,
}

impl CredentialStore for InMemoryCredentialStore {
    fn get(&self, account_id: &str) -> Result<Option<ProviderCredentials>, EngineError> {
        Ok(self.map.get(account_id).cloned())
    }

    fn set(&mut self, account_id: &str, creds: ProviderCredentials) -> Result<(), EngineError> {
        self.map.insert(account_id.to_owned(), creds);
        Ok(())
    }

    fn remove(&mut self, account_id: &str) -> Result<(), EngineError> {
        self.map.remove(account_id);
        Ok(())
    }

    fn load_all(&self) -> Result<HashMap<String, ProviderCredentials>, EngineError> {
        Ok(self.map.clone())
    }
}

fn process_cred_mutex() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct FileLockGuard {
    lock_path: PathBuf,
    token: String,
}

impl FileLockGuard {
    fn acquire(target: &Path) -> Result<Self, EngineError> {
        let mut lock_name = target
            .file_name()
            .map(std::ffi::OsStr::to_os_string)
            .unwrap_or_else(|| std::ffi::OsString::from("credentials"));
        lock_name.push(".lock");
        let lock_path = target.with_file_name(lock_name);
        if let Some(parent) = lock_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)
                .map_err(|e| EngineError::Storage(format!("failed creating cred dir: {e}")))?;
        }

        let token = Uuid::new_v4().to_string();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut f) => {
                    let _ = writeln!(f, "{} {token}", std::process::id());
                    return Ok(Self { lock_path, token });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = fs::metadata(&lock_path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|mtime| SystemTime::now().duration_since(mtime).ok())
                        .is_some_and(|age| age > Duration::from_secs(30));
                    if stale {
                        let _ = fs::remove_file(&lock_path);
                        continue;
                    }
                    if Instant::now() >= deadline {
                        return Err(EngineError::Storage(
                            "timed out waiting for credential store lock".to_owned(),
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(err) => {
                    return Err(EngineError::Storage(format!(
                        "failed acquiring credential lock: {err}"
                    )));
                }
            }
        }
    }
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        if let Ok(contents) = fs::read_to_string(&self.lock_path)
            && contents.contains(&self.token)
        {
            let _ = fs::remove_file(&self.lock_path);
        }
    }
}

/// Atomic, cross-process locked file-backed credential store with `0600` creation mode on Unix.
#[derive(Debug)]
pub struct FileCredentialStore {
    path: PathBuf,
}

impl FileCredentialStore {
    /// Open or create a file-backed credential store at `path`.
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn read_map(&self) -> Result<HashMap<String, ProviderCredentials>, EngineError> {
        if !self.path.is_file() {
            return Ok(HashMap::new());
        }
        let text = fs::read_to_string(&self.path)
            .map_err(|e| EngineError::Storage(format!("failed reading credentials: {e}")))?;
        serde_json::from_str(&text)
            .map_err(|e| EngineError::Storage(format!("invalid credentials JSON: {e}")))
    }

    fn write_map(&self, map: &HashMap<String, ProviderCredentials>) -> Result<(), EngineError> {
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)
                .map_err(|e| EngineError::Storage(format!("failed creating cred dir: {e}")))?;
        }
        let bytes = serde_json::to_vec_pretty(map)
            .map_err(|e| EngineError::Storage(format!("credential serialize failed: {e}")))?;
        atomic_write_private(&self.path, &bytes)
    }

    fn with_locked_update<F>(&self, f: F) -> Result<(), EngineError>
    where
        F: FnOnce(&mut HashMap<String, ProviderCredentials>),
    {
        let _in_proc = process_cred_mutex()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _file_lock = FileLockGuard::acquire(&self.path)?;
        let mut map = self.read_map()?;
        f(&mut map);
        self.write_map(&map)
    }
}

#[cfg(unix)]
fn atomic_write_private(path: &Path, bytes: &[u8]) -> Result<(), EngineError> {
    use std::os::unix::fs::OpenOptionsExt;

    let tmp_name = format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("credentials"),
        Uuid::new_v4()
    );
    let tmp_path = path.with_file_name(tmp_name);
    let write_res: std::io::Result<()> = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(EngineError::Storage(format!(
            "failed writing credentials: {err}"
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn atomic_write_private(path: &Path, bytes: &[u8]) -> Result<(), EngineError> {
    craft_atomic::atomic_write(path, bytes)
        .map_err(|e| EngineError::Storage(format!("failed writing credentials: {e}")))
}

impl CredentialStore for FileCredentialStore {
    fn get(&self, account_id: &str) -> Result<Option<ProviderCredentials>, EngineError> {
        let _in_proc = process_cred_mutex()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(self.read_map()?.remove(account_id))
    }

    fn set(&mut self, account_id: &str, creds: ProviderCredentials) -> Result<(), EngineError> {
        let id = account_id.to_owned();
        self.with_locked_update(|map| {
            map.insert(id, creds);
        })
    }

    fn remove(&mut self, account_id: &str) -> Result<(), EngineError> {
        let id = account_id.to_owned();
        self.with_locked_update(|map| {
            map.remove(&id);
        })
    }

    fn load_all(&self) -> Result<HashMap<String, ProviderCredentials>, EngineError> {
        let _in_proc = process_cred_mutex()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.read_map()
    }

    fn backend_name(&self) -> &'static str {
        "Local File (0600)"
    }
}

/// Low-level key/value secret backend (native OS keyring in production, mockable in tests).
pub trait KeyringBackend: Send + Sync + std::fmt::Debug {
    /// Read the stored secret payload, returning `Ok(None)` when no entry exists yet.
    fn get_secret(&self) -> Result<Option<String>, String>;
    /// Write or overwrite the secret payload.
    fn set_secret(&self, payload: &str) -> Result<(), String>;
    /// Delete the secret entry if present.
    fn delete_secret(&self) -> Result<(), String>;
    /// Invalidate any in-process read cache so the next read fetches from the backing store.
    fn invalidate_cache(&self) {}
}

/// Process-scoped cache and denial circuit breaker for OS keyring reads.
///
/// Prevents repeated OS Keychain prompts when multiple engine instances or background
/// sync ticks read credentials within the same process, and short-circuits further
/// prompts for the rest of the session if the OS Keychain denies access once.
#[derive(Debug, Default)]
pub struct KeyringCache {
    entries: Mutex<HashMap<String, KeyringCacheEntry>>,
}

#[derive(Debug, Clone)]
enum KeyringCacheEntry {
    Loaded(Option<String>),
    Denied(String),
}

fn is_permanent_keyring_denial(err: &str) -> bool {
    let low = err.to_ascii_lowercase();
    low.contains("denied")
        || low.contains("cancel")
        || low.contains("interaction")
        || low.contains("not allowed")
        || low.contains("user declined")
}

impl KeyringCache {
    /// Process-wide cache shared by all [`NativeKeyringBackend`] handles.
    #[must_use]
    pub fn global() -> &'static Self {
        static GLOBAL: OnceLock<KeyringCache> = OnceLock::new();
        GLOBAL.get_or_init(KeyringCache::default)
    }

    /// Remove any cached entry for `key` so the next read refreshes from the OS keyring.
    pub fn invalidate(&self, key: &str) {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(key);
    }

    /// Return a cached secret (or cached denial error), invoking `loader` without holding the
    /// cache mutex so slow OS Keychain prompts never stall unrelated UI reads.
    pub fn get_secret(
        &self,
        key: &str,
        loader: impl FnOnce() -> Result<Option<String>, String>,
    ) -> Result<Option<String>, String> {
        {
            let guard = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entry) = guard.get(key) {
                return match entry {
                    KeyringCacheEntry::Loaded(val) => Ok(val.clone()),
                    KeyringCacheEntry::Denied(err) => Err(err.clone()),
                };
            }
        }
        let outcome = loader();
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match outcome {
            Ok(val) => {
                guard.insert(key.to_owned(), KeyringCacheEntry::Loaded(val.clone()));
                Ok(val)
            }
            Err(err) => {
                if is_permanent_keyring_denial(&err) {
                    guard.insert(key.to_owned(), KeyringCacheEntry::Denied(err.clone()));
                }
                Err(err)
            }
        }
    }

    /// Persist a secret via `writer` and update the in-process cache on success.
    pub fn set_secret(
        &self,
        key: &str,
        payload: &str,
        writer: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        writer()?;
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(
            key.to_owned(),
            KeyringCacheEntry::Loaded(Some(payload.to_owned())),
        );
        Ok(())
    }

    /// Delete a secret via `deleter` and clear the in-process cache entry on success.
    pub fn delete_secret(
        &self,
        key: &str,
        deleter: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        deleter()?;
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(key.to_owned(), KeyringCacheEntry::Loaded(None));
        Ok(())
    }
}

/// Native OS secret store backed by the `keyring` crate (macOS Keychain, Windows Credential
/// Manager, Linux Secret Service) with process-wide caching and a denial circuit breaker.
#[derive(Debug)]
pub struct NativeKeyringBackend {
    service: String,
    user: String,
}

impl NativeKeyringBackend {
    /// Create a native keyring handle scoped to a specific workspace credential path.
    #[must_use]
    pub fn for_path(legacy_path: &Path) -> Self {
        let canonical = legacy_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .and_then(|p| p.canonicalize().ok())
            .zip(legacy_path.file_name())
            .map(|(dir, name)| dir.join(name))
            .unwrap_or_else(|| legacy_path.to_path_buf());
        let mut hasher = Sha256::new();
        hasher.update(canonical.to_string_lossy().as_bytes());
        let digest = hex::encode(hasher.finalize());
        let short = &digest[..16];
        Self {
            service: KEYRING_SERVICE.to_owned(),
            user: format!("vault_{short}"),
        }
    }

    fn cache_key(&self) -> String {
        format!("{}:{}", self.service, self.user)
    }

    fn entry(&self) -> Result<keyring::Entry, String> {
        keyring::Entry::new(&self.service, &self.user).map_err(|e| e.to_string())
    }
}

impl KeyringBackend for NativeKeyringBackend {
    fn get_secret(&self) -> Result<Option<String>, String> {
        KeyringCache::global().get_secret(&self.cache_key(), || {
            let entry = self.entry()?;
            match entry.get_password() {
                Ok(secret) => Ok(Some(secret)),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(err) => Err(err.to_string()),
            }
        })
    }

    fn set_secret(&self, payload: &str) -> Result<(), String> {
        KeyringCache::global().set_secret(&self.cache_key(), payload, || {
            let entry = self.entry()?;
            entry.set_password(payload).map_err(|e| e.to_string())
        })
    }

    fn delete_secret(&self) -> Result<(), String> {
        KeyringCache::global().delete_secret(&self.cache_key(), || {
            let entry = self.entry()?;
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(err) => Err(err.to_string()),
            }
        })
    }

    fn invalidate_cache(&self) {
        KeyringCache::global().invalidate(&self.cache_key());
    }
}

/// Credential store backed by the native OS Keychain / Credential Manager / Secret Service.
#[derive(Debug)]
pub struct OsKeyringCredentialStore {
    backend: Box<dyn KeyringBackend>,
    lock_target: Option<PathBuf>,
}

impl OsKeyringCredentialStore {
    /// Create an OS keyring credential store with an explicit backend (useful for testing).
    #[must_use]
    pub fn with_backend(backend: Box<dyn KeyringBackend>) -> Self {
        Self {
            backend,
            lock_target: None,
        }
    }

    /// Create an OS keyring credential store scoped to `legacy_path`.
    #[must_use]
    pub fn for_path(legacy_path: &Path) -> Self {
        Self {
            backend: Box::new(NativeKeyringBackend::for_path(legacy_path)),
            lock_target: Some(legacy_path.with_extension("keyring")),
        }
    }

    fn read_map(&self) -> Result<HashMap<String, ProviderCredentials>, EngineError> {
        let Some(raw) = self
            .backend
            .get_secret()
            .map_err(|e| EngineError::Storage(format!("OS keyring read failed: {e}")))?
        else {
            return Ok(HashMap::new());
        };
        if raw.trim().is_empty() {
            return Ok(HashMap::new());
        }
        serde_json::from_str(&raw)
            .map_err(|e| EngineError::Storage(format!("invalid OS keyring JSON: {e}")))
    }

    fn write_map(&self, map: &HashMap<String, ProviderCredentials>) -> Result<(), EngineError> {
        if map.is_empty() {
            self.backend
                .delete_secret()
                .map_err(|e| EngineError::Storage(format!("OS keyring delete failed: {e}")))?;
            return Ok(());
        }
        let payload = serde_json::to_string(map)
            .map_err(|e| EngineError::Storage(format!("credential serialize failed: {e}")))?;
        self.backend
            .set_secret(&payload)
            .map_err(|e| EngineError::Storage(format!("OS keyring write failed: {e}")))
    }
}

impl CredentialStore for OsKeyringCredentialStore {
    fn get(&self, account_id: &str) -> Result<Option<ProviderCredentials>, EngineError> {
        let _in_proc = process_cred_mutex()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(self.read_map()?.remove(account_id))
    }

    fn set(&mut self, account_id: &str, creds: ProviderCredentials) -> Result<(), EngineError> {
        let _in_proc = process_cred_mutex()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _file_lock = match self.lock_target.as_deref() {
            Some(path) => Some(FileLockGuard::acquire(path)?),
            None => None,
        };
        self.backend.invalidate_cache();
        let mut map = self.read_map()?;
        map.insert(account_id.to_owned(), creds);
        self.write_map(&map)
    }

    fn remove(&mut self, account_id: &str) -> Result<(), EngineError> {
        let _in_proc = process_cred_mutex()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _file_lock = match self.lock_target.as_deref() {
            Some(path) => Some(FileLockGuard::acquire(path)?),
            None => None,
        };
        self.backend.invalidate_cache();
        let mut map = self.read_map()?;
        map.remove(account_id);
        self.write_map(&map)
    }

    fn load_all(&self) -> Result<HashMap<String, ProviderCredentials>, EngineError> {
        let _in_proc = process_cred_mutex()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.read_map()
    }

    fn backend_name(&self) -> &'static str {
        "OS Keychain"
    }
}

/// Production desktop & CLI credential store: prefers the native OS keyring, automatically
/// migrates and removes any legacy plaintext `credentials.json`, and falls back cleanly to an
/// owner-only (`0600`) file store on headless systems without an OS secret service.
#[derive(Debug)]
pub struct DesktopCredentialStore {
    inner: DesktopCredentialInner,
}

#[derive(Debug)]
enum DesktopCredentialInner {
    Keyring(OsKeyringCredentialStore),
    File(FileCredentialStore),
}

impl DesktopCredentialStore {
    /// Open the desktop credential store using the native OS keyring (with automatic migration
    /// from `legacy_file_path` and safe fallback to `FileCredentialStore` if unavailable).
    #[must_use]
    pub fn open(legacy_file_path: PathBuf) -> Self {
        let backend = Box::new(NativeKeyringBackend::for_path(&legacy_file_path));
        Self::open_with_backend(legacy_file_path, backend)
    }

    /// Open using the local owner-only (`0600`) file backend directly without touching the OS
    /// Keychain (useful for unsigned local development builds via `--no-keychain`).
    #[must_use]
    pub fn open_file_only(file_path: PathBuf) -> Self {
        Self {
            inner: DesktopCredentialInner::File(FileCredentialStore::new(file_path)),
        }
    }

    /// Open with an explicit `KeyringBackend` (used by tests to avoid touching the live OS
    /// keychain).
    #[must_use]
    pub fn open_with_backend(legacy_file_path: PathBuf, backend: Box<dyn KeyringBackend>) -> Self {
        let _in_proc = process_cred_mutex()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _file_lock = FileLockGuard::acquire(&legacy_file_path).ok();
        let keyring_store = OsKeyringCredentialStore {
            backend,
            lock_target: Some(legacy_file_path.with_extension("keyring")),
        };
        match keyring_store.read_map() {
            Ok(mut existing) => {
                if legacy_file_path.is_file() {
                    let legacy = FileCredentialStore::new(legacy_file_path.clone());
                    if let Ok(legacy_map) = legacy.read_map() {
                        if !legacy_map.is_empty() {
                            for (k, v) in legacy_map {
                                existing.entry(k).or_insert(v);
                            }
                            if keyring_store.write_map(&existing).is_ok() {
                                let _ = fs::remove_file(&legacy_file_path);
                            }
                        } else {
                            let _ = fs::remove_file(&legacy_file_path);
                        }
                    }
                }
                return Self {
                    inner: DesktopCredentialInner::Keyring(keyring_store),
                };
            }
            Err(err) => {
                eprintln!(
                    "warning: OS keyring unavailable ({err}); falling back to owner-only file credential store at {}",
                    legacy_file_path.display()
                );
            }
        }
        Self {
            inner: DesktopCredentialInner::File(FileCredentialStore::new(legacy_file_path)),
        }
    }
}

impl CredentialStore for DesktopCredentialStore {
    fn get(&self, account_id: &str) -> Result<Option<ProviderCredentials>, EngineError> {
        match &self.inner {
            DesktopCredentialInner::Keyring(k) => k.get(account_id),
            DesktopCredentialInner::File(f) => f.get(account_id),
        }
    }

    fn set(&mut self, account_id: &str, creds: ProviderCredentials) -> Result<(), EngineError> {
        match &mut self.inner {
            DesktopCredentialInner::Keyring(k) => k.set(account_id, creds),
            DesktopCredentialInner::File(f) => f.set(account_id, creds),
        }
    }

    fn remove(&mut self, account_id: &str) -> Result<(), EngineError> {
        match &mut self.inner {
            DesktopCredentialInner::Keyring(k) => k.remove(account_id),
            DesktopCredentialInner::File(f) => f.remove(account_id),
        }
    }

    fn load_all(&self) -> Result<HashMap<String, ProviderCredentials>, EngineError> {
        match &self.inner {
            DesktopCredentialInner::Keyring(k) => k.load_all(),
            DesktopCredentialInner::File(f) => f.load_all(),
        }
    }

    fn backend_name(&self) -> &'static str {
        match &self.inner {
            DesktopCredentialInner::Keyring(k) => k.backend_name(),
            DesktopCredentialInner::File(f) => f.backend_name(),
        }
    }
}
