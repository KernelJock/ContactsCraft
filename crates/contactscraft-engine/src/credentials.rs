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
}

impl FileLockGuard {
    fn acquire(target: &Path) -> Result<Self, EngineError> {
        let mut lock_name = target
            .file_name()
            .map(std::ffi::OsStr::to_os_string)
            .unwrap_or_else(|| std::ffi::OsString::from("credentials"));
        lock_name.push(".lock");
        let lock_path = target.with_file_name(lock_name);
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| EngineError::Storage(format!("failed creating cred dir: {e}")))?;
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut f) => {
                    let _ = writeln!(f, "{}", std::process::id());
                    return Ok(Self { lock_path });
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
        let _ = fs::remove_file(&self.lock_path);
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
        if let Some(parent) = self.path.parent() {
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
}

/// Native OS secret store backed by the `keyring` crate (macOS Keychain, Windows Credential
/// Manager, Linux Secret Service).
#[derive(Debug)]
pub struct NativeKeyringBackend {
    service: String,
    user: String,
}

impl NativeKeyringBackend {
    /// Create a native keyring handle scoped to a specific workspace credential path.
    #[must_use]
    pub fn for_path(legacy_path: &Path) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(legacy_path.to_string_lossy().as_bytes());
        let digest = hex::encode(hasher.finalize());
        let short = &digest[..16];
        Self {
            service: KEYRING_SERVICE.to_owned(),
            user: format!("vault_{short}"),
        }
    }

    fn entry(&self) -> Result<keyring::Entry, String> {
        keyring::Entry::new(&self.service, &self.user).map_err(|e| e.to_string())
    }
}

impl KeyringBackend for NativeKeyringBackend {
    fn get_secret(&self) -> Result<Option<String>, String> {
        let entry = self.entry()?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(err.to_string()),
        }
    }

    fn set_secret(&self, payload: &str) -> Result<(), String> {
        let entry = self.entry()?;
        entry.set_password(payload).map_err(|e| e.to_string())
    }

    fn delete_secret(&self) -> Result<(), String> {
        let entry = self.entry()?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }
}

/// Credential store backed by the native OS Keychain / Credential Manager / Secret Service.
#[derive(Debug)]
pub struct OsKeyringCredentialStore {
    backend: Box<dyn KeyringBackend>,
}

impl OsKeyringCredentialStore {
    /// Create an OS keyring credential store with an explicit backend (useful for testing).
    #[must_use]
    pub fn with_backend(backend: Box<dyn KeyringBackend>) -> Self {
        Self { backend }
    }

    /// Create an OS keyring credential store scoped to `legacy_path`.
    #[must_use]
    pub fn for_path(legacy_path: &Path) -> Self {
        Self::with_backend(Box::new(NativeKeyringBackend::for_path(legacy_path)))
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
        let mut map = self.read_map()?;
        map.insert(account_id.to_owned(), creds);
        self.write_map(&map)
    }

    fn remove(&mut self, account_id: &str) -> Result<(), EngineError> {
        let _in_proc = process_cred_mutex()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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

    /// Open with an explicit `KeyringBackend` (used by tests to avoid touching the live OS
    /// keychain).
    #[must_use]
    pub fn open_with_backend(legacy_file_path: PathBuf, backend: Box<dyn KeyringBackend>) -> Self {
        let keyring_store = OsKeyringCredentialStore::with_backend(backend);
        if let Ok(mut existing) = keyring_store.read_map() {
            if legacy_file_path.is_file() {
                let legacy = FileCredentialStore::new(legacy_file_path.clone());
                if let Ok(legacy_map) = legacy.load_all() {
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
