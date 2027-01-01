//! Pure-Rust GitHub Releases update checker, platform asset selector, streaming SHA-256
//! verifier, and safe staged downloader (no script hosts or external updaters).

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::fs::{self, File};
use tokio::io::AsyncWriteExt;
use url::Url;

use crate::types::SyncError;

/// Default GitHub REST API base URL.
pub const GITHUB_API_BASE: &str = "https://api.github.com";

/// Hard upper bound for downloaded installer artifacts (250 MiB).
pub const MAX_UPDATE_DOWNLOAD_BYTES: u64 = 250 * 1024 * 1024;

const MAX_RELEASE_NOTES_CHARS: usize = 1200;
const MAX_CHECKSUM_MANIFEST_BYTES: usize = 1024 * 1024;
const CONNECT_TIMEOUT_SECS: u64 = 15;
const METADATA_TIMEOUT_SECS: u64 = 30;
const CHUNK_IDLE_TIMEOUT_SECS: u64 = 30;

struct PartFileGuard {
    path: PathBuf,
    armed: bool,
}

impl PartFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PartFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn validate_github_repo(repo: &str) -> Result<(&str, &str), SyncError> {
    let trimmed = repo.trim();
    let mut parts = trimmed.split('/');
    let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(SyncError::Http(format!(
            "invalid GitHub repository '{repo}'"
        )));
    };
    let valid_seg = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    if !valid_seg(owner) || !valid_seg(name) {
        return Err(SyncError::Http(format!(
            "invalid GitHub repository '{repo}'"
        )));
    }
    Ok((owner, name))
}

/// Desktop OS family used to match the preferred release asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetPlatform {
    MacOs,
    Windows,
    Linux,
}

impl TargetPlatform {
    /// Detect the current target platform at compile time.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// Downloadable asset attached to a GitHub Release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size_bytes: u64,
}

/// Release metadata fetched from `GET /repos/{repo}/releases/latest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubReleaseInfo {
    pub tag_name: String,
    pub html_url: String,
    pub release_notes: String,
    pub assets: Vec<ReleaseAsset>,
    pub checksums_url: Option<String>,
}

/// Verified installer artifact staged on disk under the app's updates folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadedUpdate {
    pub file_path: PathBuf,
    pub sha256_hex: String,
    pub size_bytes: u64,
    pub verified_checksum: bool,
}

/// Build an HTTP client configured for GitHub Releases metadata and asset downloads.
pub fn build_updater_http_client() -> Result<reqwest::Client, SyncError> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("too many HTTP redirects");
        }
        if let Some(prev) = attempt.previous().last()
            && prev.scheme() == "https"
            && attempt.url().scheme() == "http"
        {
            return attempt.error("refusing insecure https->http redirect");
        }
        attempt.follow()
    });
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
        .redirect(policy)
        .user_agent(concat!("ContactsCraft/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| SyncError::Http(format!("failed building updater HTTP client: {e}")))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(max_chars).collect();
    out.push('…');
    out
}

fn is_checksum_asset_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("sha256sums") || lower == "checksums.txt" || lower.ends_with(".sha256")
}

/// Select the preferred installer asset for `platform`.
#[must_use]
pub fn select_platform_asset(
    release: &GithubReleaseInfo,
    platform: TargetPlatform,
) -> Option<&ReleaseAsset> {
    let find_matching = |pred: fn(&str) -> bool| -> Option<&ReleaseAsset> {
        release.assets.iter().find(|a| {
            let lower = a.name.to_ascii_lowercase();
            !is_checksum_asset_name(&lower) && pred(&lower)
        })
    };
    match platform {
        TargetPlatform::MacOs => find_matching(|n| n.ends_with(".dmg")),
        TargetPlatform::Windows => find_matching(|n| n.ends_with(".msi"))
            .or_else(|| find_matching(|n| n.ends_with(".exe")))
            .or_else(|| find_matching(|n| n.ends_with("-windows.zip")))
            .or_else(|| find_matching(|n| n.ends_with(".zip"))),
        TargetPlatform::Linux => find_matching(|n| n.ends_with(".appimage"))
            .or_else(|| find_matching(|n| n.ends_with("-linux.tar.gz")))
            .or_else(|| find_matching(|n| n.ends_with(".tar.gz"))),
    }
}

/// Parse a SHA-256 manifest (`<64-hex>  <filename>` or `<64-hex> *<filename>`) for `asset_name`.
#[must_use]
pub fn parse_sha256_manifest(manifest: &str, asset_name: &str) -> Option<String> {
    let target = asset_name.trim();
    if target.is_empty() {
        return None;
    }
    for raw_line in manifest.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let Some(file_token) = parts.next() else {
            continue;
        };
        let cleaned = file_token
            .trim_start_matches('*')
            .trim_start_matches("./")
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(file_token);
        if cleaned.eq_ignore_ascii_case(target) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn validate_asset_url(raw_url: &str) -> Result<Url, SyncError> {
    let parsed = Url::parse(raw_url.trim())
        .map_err(|e| SyncError::Http(format!("invalid release asset URL: {e}")))?;
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" => {
            let is_loopback = matches!(
                parsed.host_str(),
                Some("localhost") | Some("127.0.0.1") | Some("::1") | Some("[::1]")
            ) || parsed
                .host_str()
                .and_then(|h| h.parse::<std::net::IpAddr>().ok())
                .is_some_and(|ip| ip.is_loopback());
            if is_loopback {
                Ok(parsed)
            } else {
                Err(SyncError::Http(
                    "release asset download URL must use https://".to_owned(),
                ))
            }
        }
        other => Err(SyncError::Http(format!(
            "unsupported release asset URL scheme '{other}'"
        ))),
    }
}

fn validate_asset_filename(name: &str) -> Result<&str, SyncError> {
    let trimmed = name.trim();
    let bad_char = |c: char| {
        c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
    };
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
        || trimmed.ends_with('.')
        || trimmed.ends_with(' ')
        || trimmed.chars().any(bad_char)
    {
        return Err(SyncError::Http(format!(
            "unsafe release asset filename '{name}'"
        )));
    }
    let stem = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .to_ascii_uppercase();
    let is_windows_device = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_windows_device {
        return Err(SyncError::Http(format!(
            "unsafe release asset filename '{name}'"
        )));
    }
    Ok(trimmed)
}

/// Fetch full release metadata from `GET {api_base}/repos/{repo}/releases/latest`.
pub async fn fetch_latest_release_info(
    client: &reqwest::Client,
    api_base: &str,
    repo: &str,
) -> Result<GithubReleaseInfo, SyncError> {
    let (owner, name) = validate_github_repo(repo)?;
    let url = format!(
        "{}/repos/{owner}/{name}/releases/latest",
        api_base.trim_end_matches('/')
    );
    let resp = client
        .get(&url)
        .timeout(Duration::from_secs(METADATA_TIMEOUT_SECS))
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| SyncError::Http(format!("update check failed: {e}")))?;
    if !resp.status().is_success() {
        return Err(SyncError::Http(format!(
            "GitHub returned HTTP {}",
            resp.status().as_u16()
        )));
    }
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| SyncError::Http(format!("invalid release response: {e}")))?;

    let tag_name = body
        .get("tag_name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| SyncError::Http("release tag_name missing".to_owned()))?
        .to_owned();
    let html_url = body
        .get("html_url")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("https://github.com/{repo}/releases/latest"));
    let release_notes = body
        .get("body")
        .and_then(serde_json::Value::as_str)
        .map(|b| truncate_chars(b, MAX_RELEASE_NOTES_CHARS))
        .unwrap_or_default();

    let mut assets = Vec::new();
    let mut checksums_url = None;
    if let Some(arr) = body.get("assets").and_then(serde_json::Value::as_array) {
        for item in arr {
            let Some(name) = item
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(download_url) = item
                .get("browser_download_url")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let size_bytes = item
                .get("size")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            if checksums_url.is_none() && is_checksum_asset_name(name) {
                checksums_url = Some(download_url.to_owned());
            }
            assets.push(ReleaseAsset {
                name: name.to_owned(),
                download_url: download_url.to_owned(),
                size_bytes,
            });
        }
    }

    Ok(GithubReleaseInfo {
        tag_name,
        html_url,
        release_notes,
        assets,
        checksums_url,
    })
}

/// Fetch a SHA-256 checksum manifest and look up `asset_name`.
pub async fn fetch_expected_sha256(
    client: &reqwest::Client,
    checksums_url: &str,
    asset_name: &str,
) -> Result<Option<String>, SyncError> {
    let url = validate_asset_url(checksums_url)?;
    let mut resp = client
        .get(url)
        .timeout(Duration::from_secs(METADATA_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| SyncError::Http(format!("checksum fetch failed: {e}")))?;
    if !resp.status().is_success() {
        return Err(SyncError::Http(format!(
            "checksum manifest returned HTTP {}",
            resp.status().as_u16()
        )));
    }
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_CHECKSUM_MANIFEST_BYTES as u64)
    {
        return Err(SyncError::Http(
            "checksum manifest exceeded maximum allowed size".to_owned(),
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| SyncError::Http(format!("failed reading checksum manifest: {e}")))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_CHECKSUM_MANIFEST_BYTES {
            return Err(SyncError::Http(
                "checksum manifest exceeded maximum allowed size".to_owned(),
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    let text = String::from_utf8(buf)
        .map_err(|e| SyncError::Http(format!("checksum manifest is not valid UTF-8: {e}")))?;
    Ok(parse_sha256_manifest(&text, asset_name))
}

/// Stream `asset` into `dest_dir/<name>.part`, hash with SHA-256, verify against
/// `expected_sha256` when provided, and atomically rename into place.
pub async fn download_and_verify_release_asset(
    client: &reqwest::Client,
    asset: &ReleaseAsset,
    dest_dir: &Path,
    expected_sha256: Option<&str>,
) -> Result<DownloadedUpdate, SyncError> {
    let safe_name = validate_asset_filename(&asset.name)?;
    let url = validate_asset_url(&asset.download_url)?;

    fs::create_dir_all(dest_dir)
        .await
        .map_err(|e| SyncError::Io(format!("failed creating updates dir: {e}")))?;
    let part_path = dest_dir.join(format!("{safe_name}.part"));
    let final_path = dest_dir.join(safe_name);

    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| SyncError::Http(format!("update download failed: {e}")))?;
    if !resp.status().is_success() {
        return Err(SyncError::Http(format!(
            "update download returned HTTP {}",
            resp.status().as_u16()
        )));
    }
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_UPDATE_DOWNLOAD_BYTES)
    {
        return Err(SyncError::Http(
            "update download exceeded maximum allowed size".to_owned(),
        ));
    }

    let mut guard = PartFileGuard::new(part_path.clone());
    let mut file = File::create(&part_path)
        .await
        .map_err(|e| SyncError::Io(format!("failed creating staged update file: {e}")))?;
    let mut hasher = Sha256::new();
    let mut total_bytes: u64 = 0;

    loop {
        let next = tokio::time::timeout(Duration::from_secs(CHUNK_IDLE_TIMEOUT_SECS), resp.chunk())
            .await
            .map_err(|_| SyncError::Http("update download stalled (chunk timeout)".to_owned()))?
            .map_err(|e| SyncError::Http(format!("update download stream interrupted: {e}")))?;
        let Some(chunk) = next else {
            break;
        };
        total_bytes = total_bytes.saturating_add(chunk.len() as u64);
        if total_bytes > MAX_UPDATE_DOWNLOAD_BYTES {
            drop(file);
            return Err(SyncError::Http(
                "update download exceeded maximum allowed size".to_owned(),
            ));
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|e| SyncError::Io(format!("failed writing staged update file: {e}")))?;
    }

    file.flush()
        .await
        .map_err(|e| SyncError::Io(format!("failed flushing staged update file: {e}")))?;
    drop(file);

    let sha256_hex = hex::encode(hasher.finalize());
    let verified_checksum = if let Some(expected) = expected_sha256 {
        let exp_norm = expected.trim().to_ascii_lowercase();
        if sha256_hex != exp_norm {
            return Err(SyncError::Http(format!(
                "SHA-256 mismatch for {safe_name}: expected {exp_norm}, got {sha256_hex}"
            )));
        }
        true
    } else {
        false
    };

    fs::rename(&part_path, &final_path)
        .await
        .map_err(|e| SyncError::Io(format!("failed finalizing update file: {e}")))?;
    guard.disarm();

    Ok(DownloadedUpdate {
        file_path: final_path,
        sha256_hex,
        size_bytes: total_bytes,
        verified_checksum,
    })
}
