//! Nextcloud Login Flow v2 (RFC-free sovereign browser authorization) and app password revocation.

use std::time::Duration;

use serde::Deserialize;
use tokio::time::Instant;

use crate::types::SyncError;

/// Initial response returned by `POST <server>/index.php/login/v2`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextcloudLoginInit {
    pub login_url: String,
    pub poll_endpoint: String,
    pub poll_token: String,
}

/// Credentials returned once the user approves the session in the browser.
#[derive(Clone, PartialEq, Eq)]
pub struct NextcloudLoginCredentials {
    pub server: String,
    pub login_name: String,
    pub app_password: String,
}

impl std::fmt::Debug for NextcloudLoginCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NextcloudLoginCredentials")
            .field("server", &self.server)
            .field("login_name", &self.login_name)
            .field("app_password", &"[REDACTED]")
            .finish()
    }
}

#[derive(Deserialize)]
struct RawPoll {
    token: String,
    endpoint: String,
}

#[derive(Deserialize)]
struct RawLoginInit {
    login: String,
    poll: RawPoll,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLoginCreds {
    server: String,
    login_name: String,
    app_password: String,
}

/// Normalize a user-supplied Nextcloud base URL (trim trailing `/`, default to `https://`,
/// and reject insecure `http://` for non-loopback hosts).
pub fn normalize_nextcloud_server_url(raw: &str) -> Result<String, SyncError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(SyncError::Auth(
            "Nextcloud server URL cannot be empty".to_owned(),
        ));
    }
    let normalized = if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    crate::carddav::validate_carddav_transport_url(&normalized)?;
    Ok(normalized)
}

/// Start Nextcloud Login Flow v2 via `POST <server>/index.php/login/v2`.
pub async fn start_nextcloud_login_flow(
    client: &reqwest::Client,
    server_url: &str,
    user_agent: &str,
) -> Result<NextcloudLoginInit, SyncError> {
    let base = normalize_nextcloud_server_url(server_url)?;
    let url = format!("{base}/index.php/login/v2");
    let resp = client
        .post(&url)
        .header(reqwest::header::USER_AGENT, user_agent)
        .send()
        .await
        .map_err(|e| SyncError::Http(format!("Nextcloud login init failed: {e}")))?;
    if !resp.status().is_success() {
        return Err(SyncError::Http(format!(
            "Nextcloud login init failed with HTTP {}",
            resp.status().as_u16()
        )));
    }
    let parsed: RawLoginInit = resp
        .json()
        .await
        .map_err(|e| SyncError::Http(format!("invalid Nextcloud login init response: {e}")))?;
    if parsed.login.trim().is_empty()
        || parsed.poll.endpoint.trim().is_empty()
        || parsed.poll.token.trim().is_empty()
    {
        return Err(SyncError::Http(
            "Nextcloud login init response missing required fields".to_owned(),
        ));
    }
    crate::carddav::validate_carddav_transport_url(&parsed.login)?;
    crate::carddav::validate_carddav_transport_url(&parsed.poll.endpoint)?;
    Ok(NextcloudLoginInit {
        login_url: parsed.login,
        poll_endpoint: parsed.poll.endpoint,
        poll_token: parsed.poll.token,
    })
}

/// Poll `<poll_endpoint>` until the user authorizes in the browser or `timeout` elapses.
pub async fn poll_nextcloud_login_flow(
    client: &reqwest::Client,
    poll_endpoint: &str,
    poll_token: &str,
    timeout: Duration,
    poll_interval: Duration,
) -> Result<NextcloudLoginCredentials, SyncError> {
    crate::carddav::validate_carddav_transport_url(poll_endpoint)?;
    let deadline = Instant::now() + timeout;
    let effective_interval = poll_interval.max(Duration::from_millis(100));
    loop {
        let resp = tokio::time::timeout_at(
            deadline,
            client
                .post(poll_endpoint)
                .form(&[("token", poll_token)])
                .send(),
        )
        .await
        .map_err(|_| SyncError::Auth("Nextcloud browser sign-in timed out".to_owned()))?
        .map_err(|e| SyncError::Http(format!("Nextcloud login poll failed: {e}")))?;
        let status = resp.status();
        if status.is_success() {
            let parsed: RawLoginCreds = resp
                .json()
                .await
                .map_err(|e| SyncError::Http(format!("invalid Nextcloud poll response: {e}")))?;
            let server = normalize_nextcloud_server_url(&parsed.server)?;
            if parsed.login_name.trim().is_empty() || parsed.app_password.trim().is_empty() {
                return Err(SyncError::Auth(
                    "Nextcloud poll response missing login credentials".to_owned(),
                ));
            }
            return Ok(NextcloudLoginCredentials {
                server,
                login_name: parsed.login_name.trim().to_owned(),
                app_password: parsed.app_password.trim().to_owned(),
            });
        }
        if status.as_u16() != 404 {
            return Err(SyncError::Auth(format!(
                "Nextcloud authorization failed with HTTP {}",
                status.as_u16()
            )));
        }
        if Instant::now() >= deadline {
            return Err(SyncError::Auth(
                "Nextcloud browser sign-in timed out".to_owned(),
            ));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::time::sleep(effective_interval.min(remaining)).await;
    }
}

/// Best-effort revocation of a Nextcloud app password via `DELETE /ocs/v2.php/core/apppassword`.
pub async fn revoke_nextcloud_app_password(
    client: &reqwest::Client,
    server_url: &str,
    login_name: &str,
    app_password: &str,
) -> Result<(), SyncError> {
    let base = normalize_nextcloud_server_url(server_url)?;
    let url = format!("{base}/ocs/v2.php/core/apppassword");
    let resp = client
        .delete(&url)
        .basic_auth(login_name.trim(), Some(app_password.trim()))
        .header("OCS-APIRequest", "true")
        .send()
        .await
        .map_err(|e| SyncError::Http(format!("Nextcloud app password revoke failed: {e}")))?;
    let code = resp.status().as_u16();
    if resp.status().is_success() || code == 401 || code == 404 {
        Ok(())
    } else {
        Err(SyncError::Http(format!(
            "Nextcloud app password revoke failed with HTTP {code}"
        )))
    }
}
