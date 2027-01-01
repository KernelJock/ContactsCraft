//! Scheduled quiet background sync worker running on an isolated Tokio thread.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use contactscraft_core::{
    ByokSearchProvider, EnrichmentSuggestion, ProviderKind, extract_work_domain,
};
use contactscraft_engine::{
    Command, CommandOutput, CredentialStore, DesktopCredentialStore,
    ENRICHMENT_SEARCH_CREDENTIAL_ID, Engine, InMemoryCredentialStore,
};
use contactscraft_sync::{
    ByokSearchConfig, DomainMetadata, DownloadedUpdate, EnrichmentCacheEntry, GITHUB_API_BASE,
    GRAVATAR_API_BASE, GithubReleaseInfo, GravatarProfile, LoopbackOAuthListener, PkcePair,
    ProviderCredentials, ReleaseAsset, TokenExchangeParams, build_enrichment_http_client,
    build_google_auth_url, build_local_llm_http_client, build_m365_auth_url,
    build_oauth_http_client, build_updater_http_client, detect_local_llm,
    download_and_verify_release_asset, exchange_oauth_code, fetch_byok_search_suggestions,
    fetch_domain_metadata, fetch_expected_sha256, fetch_gravatar_profile,
    fetch_latest_release_info, fetch_oauth_email, gravatar_email_hash, oauth_token_url,
    poll_nextcloud_login_flow, revoke_nextcloud_app_password, start_nextcloud_login_flow,
    suggestions_from_domain_metadata, suggestions_from_gravatar,
};

/// Parameters to run an interactive PKCE browser OAuth2 sign-in flow.
#[derive(Debug, Clone)]
pub struct OAuthStartParams {
    pub account_id: String,
    pub provider: ProviderKind,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub tenant_id: Option<String>,
}

/// Commands sent from the UI thread to the background sync worker.
#[derive(Debug, Clone)]
pub enum BackgroundSyncCommand {
    SyncNow {
        provider: Option<String>,
        force: bool,
    },
    StartOAuth(OAuthStartParams),
    StartNextcloudLogin {
        account_id: String,
        server_url: String,
    },
    RevokeNextcloudAndRemove {
        account_id: String,
        server_url: String,
    },
    CheckForUpdates,
    DownloadUpdate {
        latest: String,
        asset_name: String,
        asset_url: String,
        checksums_url: Option<String>,
        dest_dir: PathBuf,
    },
    EnrichContact {
        contact_id: uuid::Uuid,
        search_provider: ByokSearchProvider,
        searxng_url: String,
    },
    ProbeLocalLlm,
    Shutdown,
}

/// Status events emitted from the background sync worker to the UI thread.
#[derive(Debug, Clone)]
pub enum BackgroundSyncEvent {
    Started(Option<String>),
    Completed(String),
    MassDeletionBlocked {
        planned: usize,
        threshold: usize,
        provider: Option<String>,
    },
    UpdateCheckFinished(Result<GithubReleaseInfo, String>),
    UpdateDownloaded {
        latest: String,
        result: Result<DownloadedUpdate, String>,
    },
    Error(String),
    OpenUrl(String),
    OAuthCompleted {
        account_id: String,
        message: String,
    },
    OAuthFailed(String),
    EnrichmentCompleted {
        contact_id: uuid::Uuid,
        message: String,
    },
    EnrichmentFailed {
        contact_id: uuid::Uuid,
        error: String,
    },
    LocalLlmDetected(Option<String>),
}

/// Handle controlling the background sync thread.
pub struct BackgroundSyncHandle {
    tx: Sender<BackgroundSyncCommand>,
    rx: Receiver<BackgroundSyncEvent>,
    _worker: Option<JoinHandle<()>>,
}

fn emit_event(
    tx: &Sender<BackgroundSyncEvent>,
    egui_ctx: &eframe::egui::Context,
    event: BackgroundSyncEvent,
) {
    let _ = tx.send(event);
    egui_ctx.request_repaint();
}

fn open_desktop_creds(creds_path: &Path, use_keychain: bool) -> DesktopCredentialStore {
    if use_keychain {
        DesktopCredentialStore::open(creds_path.to_path_buf())
    } else {
        DesktopCredentialStore::open_file_only(creds_path.to_path_buf())
    }
}

/// Configuration for spawning the background sync worker.
pub struct BackgroundSyncConfig {
    pub db_path: PathBuf,
    pub backup_dir: PathBuf,
    pub creds_path: PathBuf,
    pub use_keychain: bool,
    pub egui_ctx: eframe::egui::Context,
}

impl BackgroundSyncHandle {
    /// Start the background sync worker targeting `config.db_path` and `config.backup_dir`.
    #[must_use]
    pub fn spawn(config: BackgroundSyncConfig) -> Self {
        let BackgroundSyncConfig {
            db_path,
            backup_dir,
            creds_path,
            use_keychain,
            egui_ctx,
        } = config;
        let (cmd_tx, cmd_rx) = mpsc::channel::<BackgroundSyncCommand>();
        let (evt_tx, evt_rx) = mpsc::channel::<BackgroundSyncEvent>();

        let worker = thread::Builder::new()
            .name("contactscraft-bg-sync".to_owned())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                else {
                    emit_event(
                        &evt_tx,
                        &egui_ctx,
                        BackgroundSyncEvent::Error(
                            "failed starting background sync runtime".to_owned(),
                        ),
                    );
                    return;
                };

                let sync_in_flight = Arc::new(AtomicBool::new(false));
                let oauth_in_flight: Arc<Mutex<HashSet<String>>> =
                    Arc::new(Mutex::new(HashSet::new()));
                let last_auto_sync: Arc<Mutex<Option<DateTime<Utc>>>> = Arc::new(Mutex::new(None));
                let mut next_auto_check = Instant::now() + Duration::from_secs(60);

                loop {
                    let wait = next_auto_check.saturating_duration_since(Instant::now());
                    match cmd_rx.recv_timeout(wait) {
                        Ok(BackgroundSyncCommand::Shutdown)
                        | Err(mpsc::RecvTimeoutError::Disconnected) => {
                            break;
                        }
                        Ok(BackgroundSyncCommand::SyncNow { provider, force }) => {
                            if sync_in_flight
                                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                                .is_err()
                            {
                                continue;
                            }
                            let is_full_sync = provider.is_none();
                            let flag = Arc::clone(&sync_in_flight);
                            let last_sync = Arc::clone(&last_auto_sync);
                            let db_p = db_path.clone();
                            let bk_p = backup_dir.clone();
                            let cr_p = creds_path.clone();
                            let tx = evt_tx.clone();
                            let ui = egui_ctx.clone();
                            let rt_handle = rt.handle().clone();
                            rt.spawn_blocking(move || {
                                let _guard = AtomicBoolResetGuard(flag);
                                let ctx = SyncJobCtx {
                                    rt: &rt_handle,
                                    db_path: &db_p,
                                    backup_dir: &bk_p,
                                    creds_path: &cr_p,
                                    use_keychain,
                                    evt_tx: &tx,
                                    egui_ctx: &ui,
                                };
                                let ok = run_sync_once(&ctx, provider, force);
                                if ok && is_full_sync {
                                    *last_sync
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                        Some(Utc::now());
                                }
                            });
                        }
                        Ok(BackgroundSyncCommand::CheckForUpdates) => {
                            let tx = evt_tx.clone();
                            let ui = egui_ctx.clone();
                            rt.spawn(async move {
                                let res = match build_updater_http_client() {
                                    Ok(c) => fetch_latest_release_info(
                                        &c,
                                        GITHUB_API_BASE,
                                        "TheronSmash/ContactsCraft",
                                    )
                                    .await
                                    .map_err(|e| e.to_string()),
                                    Err(e) => Err(e.to_string()),
                                };
                                emit_event(&tx, &ui, BackgroundSyncEvent::UpdateCheckFinished(res));
                            });
                        }
                        Ok(BackgroundSyncCommand::DownloadUpdate {
                            latest,
                            asset_name,
                            asset_url,
                            checksums_url,
                            dest_dir,
                        }) => {
                            let tx = evt_tx.clone();
                            let ui = egui_ctx.clone();
                            rt.spawn(async move {
                                let res = async {
                                    let client =
                                        build_updater_http_client().map_err(|e| e.to_string())?;
                                    let expected_sha = match checksums_url.as_deref() {
                                        Some(url) => {
                                            fetch_expected_sha256(&client, url, &asset_name)
                                                .await
                                                .ok()
                                                .flatten()
                                        }
                                        None => None,
                                    };
                                    let asset = ReleaseAsset {
                                        name: asset_name,
                                        download_url: asset_url,
                                        size_bytes: 0,
                                    };
                                    download_and_verify_release_asset(
                                        &client,
                                        &asset,
                                        &dest_dir,
                                        expected_sha.as_deref(),
                                    )
                                    .await
                                    .map_err(|e| e.to_string())
                                }
                                .await;
                                emit_event(
                                    &tx,
                                    &ui,
                                    BackgroundSyncEvent::UpdateDownloaded {
                                        latest,
                                        result: res,
                                    },
                                );
                            });
                        }
                        Ok(BackgroundSyncCommand::EnrichContact {
                            contact_id,
                            search_provider,
                            searxng_url,
                        }) => {
                            let db_p = db_path.clone();
                            let bk_p = backup_dir.clone();
                            let cr_p = creds_path.clone();
                            let tx = evt_tx.clone();
                            let ui = egui_ctx.clone();
                            let rt_handle = rt.handle().clone();
                            rt.spawn_blocking(move || {
                                let ctx = SyncJobCtx {
                                    rt: &rt_handle,
                                    db_path: &db_p,
                                    backup_dir: &bk_p,
                                    creds_path: &cr_p,
                                    use_keychain,
                                    evt_tx: &tx,
                                    egui_ctx: &ui,
                                };
                                run_enrich_contact_once(
                                    &ctx,
                                    contact_id,
                                    search_provider,
                                    searxng_url,
                                );
                            });
                        }
                        Ok(BackgroundSyncCommand::ProbeLocalLlm) => {
                            let tx = evt_tx.clone();
                            let ui = egui_ctx.clone();
                            rt.spawn(async move {
                                let label = match build_local_llm_http_client() {
                                    Ok(c) => detect_local_llm(&c).await.map(|r| r.display_label()),
                                    Err(_) => None,
                                };
                                emit_event(&tx, &ui, BackgroundSyncEvent::LocalLlmDetected(label));
                            });
                        }
                        Ok(BackgroundSyncCommand::StartNextcloudLogin {
                            account_id,
                            server_url,
                        }) => {
                            let acquired = oauth_in_flight
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .insert(account_id.clone());
                            if !acquired {
                                continue;
                            }
                            let inflight = Arc::clone(&oauth_in_flight);
                            let nc_db_path = db_path.clone();
                            let nc_backup_dir = backup_dir.clone();
                            let nc_creds_path = creds_path.clone();
                            let nc_evt_tx = evt_tx.clone();
                            let nc_egui_ctx = egui_ctx.clone();
                            let rt_handle = rt.handle().clone();
                            rt.spawn_blocking(move || {
                                let _guard = OAuthInFlightGuard(inflight, account_id.clone());
                                let job = OAuthJobCtx {
                                    rt: &rt_handle,
                                    db_path: &nc_db_path,
                                    backup_dir: &nc_backup_dir,
                                    creds_path: &nc_creds_path,
                                    use_keychain,
                                    evt_tx: &nc_evt_tx,
                                    egui_ctx: &nc_egui_ctx,
                                };
                                run_nextcloud_login_once(&job, account_id, server_url);
                            });
                        }
                        Ok(BackgroundSyncCommand::RevokeNextcloudAndRemove {
                            account_id,
                            server_url,
                        }) => {
                            let nc_db_path = db_path.clone();
                            let nc_backup_dir = backup_dir.clone();
                            let nc_creds_path = creds_path.clone();
                            let nc_evt_tx = evt_tx.clone();
                            let nc_egui_ctx = egui_ctx.clone();
                            let rt_handle = rt.handle().clone();
                            rt.spawn_blocking(move || {
                                let job = OAuthJobCtx {
                                    rt: &rt_handle,
                                    db_path: &nc_db_path,
                                    backup_dir: &nc_backup_dir,
                                    creds_path: &nc_creds_path,
                                    use_keychain,
                                    evt_tx: &nc_evt_tx,
                                    egui_ctx: &nc_egui_ctx,
                                };
                                run_nextcloud_revoke_and_remove(&job, account_id, server_url);
                            });
                        }
                        Ok(BackgroundSyncCommand::StartOAuth(params)) => {
                            let acquired = oauth_in_flight
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .insert(params.account_id.clone());
                            if !acquired {
                                continue;
                            }
                            let inflight = Arc::clone(&oauth_in_flight);
                            let oauth_db_path = db_path.clone();
                            let oauth_backup_dir = backup_dir.clone();
                            let oauth_creds_path = creds_path.clone();
                            let oauth_evt_tx = evt_tx.clone();
                            let oauth_egui_ctx = egui_ctx.clone();
                            let rt_handle = rt.handle().clone();
                            rt.spawn_blocking(move || {
                                let _guard =
                                    OAuthInFlightGuard(inflight, params.account_id.clone());
                                let job = OAuthJobCtx {
                                    rt: &rt_handle,
                                    db_path: &oauth_db_path,
                                    backup_dir: &oauth_backup_dir,
                                    creds_path: &oauth_creds_path,
                                    use_keychain,
                                    evt_tx: &oauth_evt_tx,
                                    egui_ctx: &oauth_egui_ctx,
                                };
                                run_oauth_once(&job, params);
                            });
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            next_auto_check = Instant::now() + Duration::from_secs(60);
                            if sync_in_flight.load(Ordering::Acquire) {
                                continue;
                            }
                            let prev_auto = *last_auto_sync
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            if is_auto_sync_due(&db_path, &backup_dir, prev_auto)
                                && sync_in_flight
                                    .compare_exchange(
                                        false,
                                        true,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    )
                                    .is_ok()
                            {
                                let flag = Arc::clone(&sync_in_flight);
                                let last_sync = Arc::clone(&last_auto_sync);
                                let db_p = db_path.clone();
                                let bk_p = backup_dir.clone();
                                let cr_p = creds_path.clone();
                                let tx = evt_tx.clone();
                                let ui = egui_ctx.clone();
                                let rt_handle = rt.handle().clone();
                                rt.spawn_blocking(move || {
                                    let _guard = AtomicBoolResetGuard(flag);
                                    let ctx = SyncJobCtx {
                                        rt: &rt_handle,
                                        db_path: &db_p,
                                        backup_dir: &bk_p,
                                        creds_path: &cr_p,
                                        use_keychain,
                                        evt_tx: &tx,
                                        egui_ctx: &ui,
                                    };
                                    if run_sync_once(&ctx, None, false) {
                                        *last_sync
                                            .lock()
                                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                            Some(Utc::now());
                                    }
                                });
                            }
                        }
                    }
                }
                rt.shutdown_timeout(Duration::from_secs(2));
            })
            .ok();

        Self {
            tx: cmd_tx,
            rx: evt_rx,
            _worker: worker,
        }
    }

    /// Trigger an immediate sync cycle.
    pub fn trigger_sync(&self, provider: Option<String>, force: bool) {
        let _ = self
            .tx
            .send(BackgroundSyncCommand::SyncNow { provider, force });
    }

    /// Start an interactive browser OAuth2 PKCE sign-in flow on the background runtime.
    pub fn start_oauth(&self, params: OAuthStartParams) {
        let _ = self.tx.send(BackgroundSyncCommand::StartOAuth(params));
    }

    /// Start Nextcloud Login Flow v2 browser authorization on the background runtime.
    pub fn start_nextcloud_login(&self, account_id: String, server_url: String) {
        let _ = self.tx.send(BackgroundSyncCommand::StartNextcloudLogin {
            account_id,
            server_url,
        });
    }

    /// Best-effort revoke Nextcloud app password on the server, then remove the account locally.
    pub fn revoke_nextcloud_and_remove(&self, account_id: String, server_url: String) {
        let _ = self
            .tx
            .send(BackgroundSyncCommand::RevokeNextcloudAndRemove {
                account_id,
                server_url,
            });
    }

    /// Check GitHub Releases for a newer version of ContactsCraft.
    pub fn check_for_updates(&self) {
        let _ = self.tx.send(BackgroundSyncCommand::CheckForUpdates);
    }

    /// Download and SHA-256 verify a GitHub Release installer asset in the background.
    pub fn download_update(
        &self,
        latest: String,
        asset_name: String,
        asset_url: String,
        checksums_url: Option<String>,
        dest_dir: PathBuf,
    ) {
        let _ = self.tx.send(BackgroundSyncCommand::DownloadUpdate {
            latest,
            asset_name,
            asset_url,
            checksums_url,
            dest_dir,
        });
    }

    /// Run zero-cost enrichment (domain inference, cached Gravatar & domain metadata, optional
    /// BYOK search) for a single contact on the background worker.
    pub fn enrich_contact(
        &self,
        contact_id: uuid::Uuid,
        search_provider: ByokSearchProvider,
        searxng_url: String,
    ) {
        let _ = self.tx.send(BackgroundSyncCommand::EnrichContact {
            contact_id,
            search_provider,
            searxng_url,
        });
    }

    /// Run a non-blocking loopback probe for Ollama, LM Studio, or Microsoft Foundry Local.
    pub fn probe_local_llm(&self) {
        let _ = self.tx.send(BackgroundSyncCommand::ProbeLocalLlm);
    }

    /// Poll all pending background sync events without blocking the UI thread.
    #[must_use]
    pub fn poll_events(&self) -> Vec<BackgroundSyncEvent> {
        let mut events = Vec::new();
        while let Ok(evt) = self.rx.try_recv() {
            events.push(evt);
        }
        events
    }
}

struct AtomicBoolResetGuard(Arc<AtomicBool>);

impl Drop for AtomicBoolResetGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct OAuthInFlightGuard(Arc<Mutex<HashSet<String>>>, String);

impl Drop for OAuthInFlightGuard {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.1);
    }
}

impl Drop for BackgroundSyncHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(BackgroundSyncCommand::Shutdown);
        if let Some(handle) = self._worker.take() {
            let _ = handle.join();
        }
    }
}

fn is_auto_sync_due(
    db_path: &Path,
    backup_dir: &Path,
    last_auto_sync: Option<DateTime<Utc>>,
) -> bool {
    let Ok(mut engine) = Engine::open(
        db_path,
        backup_dir.to_path_buf(),
        None,
        Box::new(InMemoryCredentialStore::default()),
    ) else {
        return false;
    };
    let Ok(CommandOutput::Accounts { accounts }) = engine.dispatch(Command::ListAccounts) else {
        return false;
    };
    let min_interval = accounts
        .iter()
        .filter(|a| a.enabled && a.auto_sync_minutes > 0)
        .map(|a| i64::from(a.auto_sync_minutes))
        .min();
    let Some(minutes) = min_interval else {
        return false;
    };
    match last_auto_sync {
        None => true,
        Some(prev) => Utc::now().signed_duration_since(prev).num_minutes() >= minutes,
    }
}

struct OAuthJobCtx<'a> {
    rt: &'a tokio::runtime::Handle,
    db_path: &'a Path,
    backup_dir: &'a Path,
    creds_path: &'a Path,
    use_keychain: bool,
    evt_tx: &'a Sender<BackgroundSyncEvent>,
    egui_ctx: &'a eframe::egui::Context,
}

fn run_nextcloud_login_once(job: &OAuthJobCtx<'_>, account_id: String, server_url: String) {
    let result = job
        .rt
        .block_on(execute_nextcloud_login(job, &account_id, &server_url));
    match result {
        Ok(msg) => {
            crate::logging::log_info(&format!("Nextcloud login completed: {msg}"));
            emit_event(
                job.evt_tx,
                job.egui_ctx,
                BackgroundSyncEvent::OAuthCompleted {
                    account_id,
                    message: msg,
                },
            );
        }
        Err(err) => {
            crate::logging::log_error(&format!("Nextcloud login failed: {err}"));
            emit_event(
                job.evt_tx,
                job.egui_ctx,
                BackgroundSyncEvent::OAuthFailed(err),
            );
        }
    }
}

async fn execute_nextcloud_login(
    job: &OAuthJobCtx<'_>,
    account_id: &str,
    server_url: &str,
) -> Result<String, String> {
    let http = build_oauth_http_client().map_err(|e| e.to_string())?;
    let user_agent = concat!("ContactsCraft/", env!("CARGO_PKG_VERSION"));
    let init = start_nextcloud_login_flow(&http, server_url, user_agent)
        .await
        .map_err(|e| e.to_string())?;
    emit_event(
        job.evt_tx,
        job.egui_ctx,
        BackgroundSyncEvent::OpenUrl(init.login_url),
    );
    let nc_creds = poll_nextcloud_login_flow(
        &http,
        &init.poll_endpoint,
        &init.poll_token,
        Duration::from_secs(20 * 60),
        Duration::from_secs(2),
    )
    .await
    .map_err(|e| e.to_string())?;

    let mut store = open_desktop_creds(job.creds_path, job.use_keychain);
    store
        .set(
            account_id,
            ProviderCredentials::AppPassword {
                apple_id: nc_creds.login_name.clone(),
                app_password: nc_creds.app_password,
            },
        )
        .map_err(|e| e.to_string())?;

    if let Ok(mut engine) = Engine::open(
        job.db_path,
        job.backup_dir.to_path_buf(),
        None,
        Box::new(open_desktop_creds(job.creds_path, job.use_keychain)),
    ) && let Ok(CommandOutput::Accounts { accounts }) = engine.dispatch(Command::ListAccounts)
        && let Some(mut acc) = accounts.iter().find(|a| a.id == account_id).cloned()
    {
        acc.last_error = None;
        acc.enabled = true;
        acc.server_url = Some(nc_creds.server.clone());
        acc.account_email = Some(nc_creds.login_name.clone());
        engine
            .dispatch(Command::UpdateAccount { account: acc })
            .map_err(|e| format!("failed saving updated Nextcloud account: {e}"))?;
    }
    Ok(format!("Connected Nextcloud ({})", nc_creds.login_name))
}

fn run_nextcloud_revoke_and_remove(job: &OAuthJobCtx<'_>, account_id: String, server_url: String) {
    let store = open_desktop_creds(job.creds_path, job.use_keychain);
    if let Ok(Some(ProviderCredentials::AppPassword {
        apple_id,
        app_password,
    })) = store.get(&account_id)
        && let Ok(http) = build_oauth_http_client()
        && let Err(err) = job.rt.block_on(revoke_nextcloud_app_password(
            &http,
            &server_url,
            &apple_id,
            &app_password,
        ))
    {
        crate::logging::log_warn(&format!(
            "Nextcloud app password revocation failed (continuing local removal): {err}"
        ));
    }
    match Engine::open(
        job.db_path,
        job.backup_dir.to_path_buf(),
        None,
        Box::new(open_desktop_creds(job.creds_path, job.use_keychain)),
    ) {
        Ok(mut engine) => {
            if let Err(err) = engine.dispatch(Command::RemoveAccount { id: account_id }) {
                crate::logging::log_error(&format!("Failed removing Nextcloud account: {err}"));
                emit_event(
                    job.evt_tx,
                    job.egui_ctx,
                    BackgroundSyncEvent::Error(format!("Failed removing Nextcloud source: {err}")),
                );
                return;
            }
        }
        Err(err) => {
            crate::logging::log_error(&format!("Failed opening store to remove Nextcloud: {err}"));
            emit_event(
                job.evt_tx,
                job.egui_ctx,
                BackgroundSyncEvent::Error(format!("Failed removing Nextcloud source: {err}")),
            );
            return;
        }
    }
    emit_event(
        job.evt_tx,
        job.egui_ctx,
        BackgroundSyncEvent::Completed("Removed Nextcloud source".to_owned()),
    );
}

fn run_oauth_once(job: &OAuthJobCtx<'_>, params: OAuthStartParams) {
    let result = job.rt.block_on(execute_oauth_flow(job, &params));
    match result {
        Ok(msg) => {
            crate::logging::log_info(&format!("OAuth completed: {msg}"));
            emit_event(
                job.evt_tx,
                job.egui_ctx,
                BackgroundSyncEvent::OAuthCompleted {
                    account_id: params.account_id,
                    message: msg,
                },
            );
        }
        Err(err) => {
            crate::logging::log_error(&format!("OAuth failed: {err}"));
            emit_event(
                job.evt_tx,
                job.egui_ctx,
                BackgroundSyncEvent::OAuthFailed(err),
            );
        }
    }
}

async fn execute_oauth_flow(
    job: &OAuthJobCtx<'_>,
    params: &OAuthStartParams,
) -> Result<String, String> {
    let listener = match params.provider {
        ProviderKind::M365 => LoopbackOAuthListener::bind_localhost_root().await,
        _ => LoopbackOAuthListener::bind_localhost().await,
    }
    .map_err(|e| e.to_string())?;
    let pkce = PkcePair::generate();
    let (auth_url, scope) = match params.provider {
        ProviderKind::Google => (
            build_google_auth_url(&params.client_id, listener.redirect_uri(), &pkce)
                .map_err(|e| e.to_string())?,
            Some("openid email https://www.googleapis.com/auth/contacts"),
        ),
        ProviderKind::M365 => {
            let tenant = params.tenant_id.as_deref().unwrap_or("common");
            (
                build_m365_auth_url(&params.client_id, tenant, listener.redirect_uri(), &pkce)
                    .map_err(|e| e.to_string())?,
                Some("offline_access User.Read Contacts.ReadWrite"),
            )
        }
        _ => {
            return Err("Browser OAuth2 is only supported for Google and Microsoft 365".to_owned());
        }
    };

    let redirect_uri = listener.redirect_uri().to_owned();
    crate::logging::log_info(&format!(
        "OAuth loopback listener ready (provider={}, account_id={}, redirect_uri={redirect_uri})",
        params.provider.as_key(),
        params.account_id
    ));
    emit_event(
        job.evt_tx,
        job.egui_ctx,
        BackgroundSyncEvent::OpenUrl(auth_url),
    );
    let code = listener
        .wait_for_code(&pkce.state, Duration::from_secs(300))
        .await
        .map_err(|e| e.to_string())?;
    let token_url =
        oauth_token_url(params.provider, params.tenant_id.as_deref()).map_err(|e| e.to_string())?;
    let http = build_oauth_http_client().map_err(|e| e.to_string())?;
    let mut creds = exchange_oauth_code(
        &http,
        TokenExchangeParams {
            token_url: &token_url,
            client_id: &params.client_id,
            client_secret: params.client_secret.as_deref(),
            tenant_id: params.tenant_id.as_deref(),
            code: &code,
            verifier: &pkce.verifier,
            redirect_uri: &redirect_uri,
            scope,
            now: Utc::now(),
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    let fetched_email = if let ProviderCredentials::OAuth2 {
        access_token,
        email,
        ..
    } = &mut creds
    {
        if email.is_none() {
            *email = fetch_oauth_email(&http, params.provider, access_token).await;
        }
        email.clone()
    } else {
        None
    };
    crate::logging::log_info(&format!(
        "OAuth token exchange succeeded (provider={}, account_id={}, email_hydrated={})",
        params.provider.as_key(),
        params.account_id,
        fetched_email.is_some()
    ));

    let mut store = open_desktop_creds(job.creds_path, job.use_keychain);
    store
        .set(&params.account_id, creds)
        .map_err(|e| e.to_string())?;

    if let Ok(mut engine) = Engine::open(
        job.db_path,
        job.backup_dir.to_path_buf(),
        None,
        Box::new(open_desktop_creds(job.creds_path, job.use_keychain)),
    ) && let Ok(CommandOutput::Accounts { accounts }) = engine.dispatch(Command::ListAccounts)
        && let Some(mut acc) = accounts.iter().find(|a| a.id == params.account_id).cloned()
    {
        acc.last_error = None;
        acc.enabled = true;
        if let Some(ref email) = fetched_email {
            acc.account_email = Some(email.clone());
            let name_is_default = acc.name.starts_with("Google Contacts")
                || acc.name.starts_with("Microsoft 365")
                || acc.name.trim().is_empty();
            if name_is_default {
                let candidate = match acc.provider {
                    ProviderKind::Google => format!("Google ({email})"),
                    ProviderKind::M365 => format!("Microsoft 365 ({email})"),
                    _ => acc.name.clone(),
                };
                let taken = accounts.iter().any(|other| {
                    other.id != acc.id
                        && other.provider == acc.provider
                        && other.name.eq_ignore_ascii_case(&candidate)
                });
                if !taken {
                    acc.name = candidate;
                }
            }
        }
        engine
            .dispatch(Command::UpdateAccount { account: acc })
            .map_err(|e| format!("failed saving updated OAuth account: {e}"))?;
    }

    Ok(match fetched_email {
        Some(email) => format!("Connected {email}"),
        None => format!("Connected account {}", params.account_id),
    })
}

struct SyncJobCtx<'a> {
    rt: &'a tokio::runtime::Handle,
    db_path: &'a Path,
    backup_dir: &'a Path,
    creds_path: &'a Path,
    use_keychain: bool,
    evt_tx: &'a Sender<BackgroundSyncEvent>,
    egui_ctx: &'a eframe::egui::Context,
}

fn run_sync_once(ctx: &SyncJobCtx<'_>, provider: Option<String>, force: bool) -> bool {
    crate::logging::log_info(&format!(
        "Background sync started (provider={}, force={force})",
        provider.as_deref().unwrap_or("all")
    ));
    emit_event(
        ctx.evt_tx,
        ctx.egui_ctx,
        BackgroundSyncEvent::Started(provider.clone()),
    );
    let mut engine = match Engine::open(
        ctx.db_path,
        ctx.backup_dir.to_path_buf(),
        None,
        Box::new(open_desktop_creds(ctx.creds_path, ctx.use_keychain)),
    ) {
        Ok(e) => e,
        Err(err) => {
            crate::logging::log_error(&format!("Failed opening engine for sync: {err}"));
            emit_event(
                ctx.evt_tx,
                ctx.egui_ctx,
                BackgroundSyncEvent::Error(err.to_string()),
            );
            return false;
        }
    };
    let provider_for_event = provider.clone();
    let res = ctx.rt.block_on(engine.dispatch_async(Command::SyncRun {
        provider_filter: provider,
        force,
    }));
    match res {
        Ok(CommandOutput::SyncResult(report)) => {
            let mut had_error = false;
            for (acc_id, acc_report) in &report.accounts {
                if let Some(err) = acc_report.error.as_deref() {
                    had_error = true;
                    crate::logging::log_error(&format!("Account {acc_id} sync error: {err}"));
                } else {
                    crate::logging::log_info(&format!(
                        "Account {acc_id}: pulled={}, pushed={}, deleted={}, conflicts={}, skipped={}",
                        acc_report.pulled,
                        acc_report.pushed,
                        acc_report.deleted,
                        acc_report.conflicts,
                        acc_report.skipped
                    ));
                }
            }
            let msg = format!(
                "Sync finished: {} pulled, {} pushed, {} conflicts",
                report.pulled, report.pushed, report.conflicts
            );
            crate::logging::log_info(&msg);
            emit_event(
                ctx.evt_tx,
                ctx.egui_ctx,
                BackgroundSyncEvent::Completed(msg),
            );
            !had_error
        }
        Ok(_) => {
            crate::logging::log_info("Sync finished");
            emit_event(
                ctx.evt_tx,
                ctx.egui_ctx,
                BackgroundSyncEvent::Completed("Sync finished".to_owned()),
            );
            true
        }
        Err(contactscraft_engine::EngineError::Sync(
            contactscraft_sync::SyncError::MassDeletionBlocked { planned, threshold },
        ))
        | Err(contactscraft_engine::EngineError::Core(
            contactscraft_core::CoreError::MassDeletionBlocked { planned, threshold },
        )) => {
            crate::logging::log_error(&format!(
                "Background sync paused by mass-deletion guard (planned={planned}, threshold={threshold})"
            ));
            emit_event(
                ctx.evt_tx,
                ctx.egui_ctx,
                BackgroundSyncEvent::MassDeletionBlocked {
                    planned,
                    threshold,
                    provider: provider_for_event,
                },
            );
            false
        }
        Err(err) => {
            crate::logging::log_error(&format!("Background sync failed: {err}"));
            emit_event(
                ctx.evt_tx,
                ctx.egui_ctx,
                BackgroundSyncEvent::Error(err.to_string()),
            );
            false
        }
    }
}

fn run_enrich_contact_once(
    ctx: &SyncJobCtx<'_>,
    contact_id: uuid::Uuid,
    search_provider: ByokSearchProvider,
    searxng_url: String,
) {
    let mut engine = match Engine::open(
        ctx.db_path,
        ctx.backup_dir.to_path_buf(),
        None,
        Box::new(open_desktop_creds(ctx.creds_path, ctx.use_keychain)),
    ) {
        Ok(e) => e,
        Err(err) => {
            emit_event(
                ctx.evt_tx,
                ctx.egui_ctx,
                BackgroundSyncEvent::EnrichmentFailed {
                    contact_id,
                    error: err.to_string(),
                },
            );
            return;
        }
    };

    let _ = engine.dispatch(Command::GenerateLocalEnrichmentSuggestions);

    let contact = match engine.dispatch(Command::GetContact { id: contact_id }) {
        Ok(CommandOutput::Contact(c)) => *c,
        Ok(_) | Err(_) => {
            emit_event(
                ctx.evt_tx,
                ctx.egui_ctx,
                BackgroundSyncEvent::EnrichmentFailed {
                    contact_id,
                    error: "Contact not found".to_owned(),
                },
            );
            return;
        }
    };

    let client = match build_enrichment_http_client() {
        Ok(c) => c,
        Err(err) => {
            emit_event(
                ctx.evt_tx,
                ctx.egui_ctx,
                BackgroundSyncEvent::EnrichmentFailed {
                    contact_id,
                    error: err.to_string(),
                },
            );
            return;
        }
    };

    let now = Utc::now();
    let mut gathered: Vec<EnrichmentSuggestion> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    // 1. Gravatar public JSON lookup (30-day cache for both hits and 404 misses).
    if let Some(email) = contact
        .emails
        .iter()
        .map(|e| e.email.trim())
        .find(|s| !s.is_empty())
    {
        let cache_key = format!("gravatar:{}", gravatar_email_hash(email));
        let cached = engine.get_enrichment_cache(&cache_key).ok().flatten();
        let profile_opt = if let Some(entry) = cached.filter(|e| e.is_fresh(now)) {
            entry
                .payload_json
                .as_deref()
                .and_then(GravatarProfile::from_cache_json)
        } else {
            match ctx
                .rt
                .block_on(fetch_gravatar_profile(&client, GRAVATAR_API_BASE, email))
            {
                Ok(found) => {
                    let payload_json = found.as_ref().and_then(GravatarProfile::to_cache_json);
                    let _ = engine.put_enrichment_cache(&EnrichmentCacheEntry {
                        cache_key,
                        payload_json,
                        fetched_at: now,
                    });
                    found
                }
                Err(err) => {
                    warnings.push(err.to_string());
                    None
                }
            }
        };
        if let Some(profile) = profile_opt {
            gathered.extend(suggestions_from_gravatar(&contact, &profile, now));
        }
    }

    // 2. Corporate work domain metadata (30-day cache for both hits and 404 misses).
    if let Some(domain) = extract_work_domain(&contact) {
        let cache_key = format!("domain:{domain}");
        let cached = engine.get_enrichment_cache(&cache_key).ok().flatten();
        let meta_opt = if let Some(entry) = cached.filter(|e| e.is_fresh(now)) {
            entry
                .payload_json
                .as_deref()
                .and_then(DomainMetadata::from_cache_json)
        } else {
            let url = format!("https://{domain}");
            match ctx.rt.block_on(fetch_domain_metadata(&client, &url)) {
                Ok(found) => {
                    let payload_json = found.as_ref().and_then(DomainMetadata::to_cache_json);
                    let _ = engine.put_enrichment_cache(&EnrichmentCacheEntry {
                        cache_key,
                        payload_json,
                        fetched_at: now,
                    });
                    found
                }
                Err(err) => {
                    warnings.push(err.to_string());
                    None
                }
            }
        };
        if let Some(meta) = meta_opt {
            gathered.extend(suggestions_from_domain_metadata(
                &contact, &domain, &meta, now,
            ));
        }
    }

    // 3. Optional BYOK free-tier search API for LinkedIn profile title/company.
    if search_provider != ByokSearchProvider::Disabled {
        let api_key = open_desktop_creds(ctx.creds_path, ctx.use_keychain)
            .get(ENRICHMENT_SEARCH_CREDENTIAL_ID)
            .ok()
            .flatten()
            .and_then(|creds| match creds {
                ProviderCredentials::ApiKey { key } => Some(key),
                _ => None,
            });
        let config = ByokSearchConfig {
            provider: search_provider,
            api_key,
            searxng_url: (!searxng_url.trim().is_empty()).then_some(searxng_url),
            brave_base_url: None,
            tinysearch_base_url: None,
        };
        match ctx.rt.block_on(fetch_byok_search_suggestions(
            &client, &config, &contact, now,
        )) {
            Ok(items) => gathered.extend(items),
            Err(err) => warnings.push(err.to_string()),
        }
    }

    let added = match engine.dispatch(Command::SaveEnrichmentSuggestions {
        suggestions: gathered,
    }) {
        Ok(CommandOutput::EnrichmentUpdated { generated, .. }) => generated,
        _ => 0,
    };

    let msg = if added > 0 {
        format!("Found {added} new enrichment suggestion(s)")
    } else if let Some(first_warn) = warnings.first() {
        format!("Enrichment finished with note: {first_warn}")
    } else {
        "Enrichment complete — no new suggestions".to_owned()
    };
    emit_event(
        ctx.evt_tx,
        ctx.egui_ctx,
        BackgroundSyncEvent::EnrichmentCompleted {
            contact_id,
            message: msg,
        },
    );
}
