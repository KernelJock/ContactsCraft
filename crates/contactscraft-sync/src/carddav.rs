//! Generic RFC 6352 CardDAV connector with provider presets, `/.well-known/carddav`
//! discovery, read-only privilege detection, RFC 6578 delta sync fallback, dual group modes,
//! and Yahoo transient-error resilience.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use contactscraft_core::{
    AddressEntry, CanonicalContact, EmailEntry, PhoneEntry, ProviderKind, ProviderLink,
};
use contactscraft_vcard::{
    ParsedContact, ParsedVcardEntry, VcardVersion, embed_vcard_photo,
    extract_addressbook_home_href, extract_principal_href, normalize_icloud_uid,
    parse_carddav_multistatus, parse_carddav_multistatus_full, parse_vcard_entries,
    serialize_contact_vcard, serialize_group_vcard,
};
use reqwest::Method;
use tokio::sync::RwLock;

use crate::oauth::build_sync_http_client;
use crate::photo::{compute_photo_sha256, prepare_icloud_photo_jpeg};
use crate::types::{
    BoxFuture, ProviderClient, ProviderCredentials, PullResult, PushResult, RemoteContactRecord,
    RemoteGroupRecord, SyncError,
};

/// How a CardDAV server represents contact groups / lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardDavGroupMode {
    /// Separate `KIND:group` / `X-ADDRESSBOOKSERVER-KIND:group` vCards (Apple iCloud).
    VCardGroup,
    /// Inline `CATEGORIES` property on each contact vCard (SabreDAV, Nextcloud, Fastmail, etc.).
    Categories,
    /// Server does not support synced CardDAV group vCards (Yahoo).
    None,
}

/// Built-in CardDAV provider presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardDavPreset {
    ICloud,
    Yahoo,
    Nextcloud,
    Fastmail,
    Infomaniak,
    MailboxOrg,
    Posteo,
    Custom,
}

impl CardDavPreset {
    /// All presets exposed for user selection in the "Other Email / Server" modal.
    #[must_use]
    pub const fn generic_presets() -> [Self; 5] {
        [
            Self::Fastmail,
            Self::Infomaniak,
            Self::MailboxOrg,
            Self::Posteo,
            Self::Custom,
        ]
    }

    /// Stable lowercase slug persisted in `AccountConfig::carddav_preset`.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::ICloud => "icloud",
            Self::Yahoo => "yahoo",
            Self::Nextcloud => "nextcloud",
            Self::Fastmail => "fastmail",
            Self::Infomaniak => "infomaniak",
            Self::MailboxOrg => "mailbox_org",
            Self::Posteo => "posteo",
            Self::Custom => "custom",
        }
    }

    /// Resolve a preset slug, defaulting unknown/missing values to [`Self::Custom`].
    #[must_use]
    pub fn from_slug(raw: Option<&str>) -> Self {
        match raw
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
            .unwrap_or("")
        {
            "icloud" => Self::ICloud,
            "yahoo" => Self::Yahoo,
            "nextcloud" => Self::Nextcloud,
            "fastmail" => Self::Fastmail,
            "infomaniak" => Self::Infomaniak,
            "mailbox_org" | "mailbox.org" | "mailbox" => Self::MailboxOrg,
            "posteo" => Self::Posteo,
            _ => Self::Custom,
        }
    }

    /// User-facing display label.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ICloud => "Apple iCloud",
            Self::Yahoo => "Yahoo",
            Self::Nextcloud => "Nextcloud",
            Self::Fastmail => "Fastmail",
            Self::Infomaniak => "Infomaniak (kSuite)",
            Self::MailboxOrg => "Mailbox.org",
            Self::Posteo => "Posteo",
            Self::Custom => "Custom Server",
        }
    }

    /// Default CardDAV base URL for this preset.
    #[must_use]
    pub const fn default_base_url(self) -> &'static str {
        match self {
            Self::ICloud => "https://contacts.icloud.com",
            Self::Yahoo => "https://carddav.address.yahoo.com",
            Self::Nextcloud => "",
            Self::Fastmail => "https://carddav.fastmail.com",
            Self::Infomaniak => "https://contacts.infomaniak.com",
            Self::MailboxOrg => "https://dav.mailbox.org",
            Self::Posteo => "https://posteo.de:8843",
            Self::Custom => "",
        }
    }

    /// Canonical [`ProviderKind`] stored on accounts and contact links.
    #[must_use]
    pub const fn provider_kind(self) -> ProviderKind {
        match self {
            Self::ICloud => ProviderKind::ICloud,
            Self::Yahoo => ProviderKind::Yahoo,
            Self::Nextcloud => ProviderKind::Nextcloud,
            Self::Fastmail | Self::Infomaniak | Self::MailboxOrg | Self::Posteo | Self::Custom => {
                ProviderKind::CardDav
            }
        }
    }

    /// Group synchronization mode used by this preset.
    #[must_use]
    pub const fn group_mode(self) -> CardDavGroupMode {
        match self {
            Self::ICloud => CardDavGroupMode::VCardGroup,
            Self::Yahoo => CardDavGroupMode::None,
            Self::Nextcloud
            | Self::Fastmail
            | Self::Infomaniak
            | Self::MailboxOrg
            | Self::Posteo
            | Self::Custom => CardDavGroupMode::Categories,
        }
    }

    /// Whether UIDs must be normalized to RFC 4122 UUIDv4 (required by Apple iCloud).
    #[must_use]
    pub const fn requires_icloud_uuid_normalization(self) -> bool {
        matches!(self, Self::ICloud)
    }

    /// Skip `/.well-known/carddav` discovery (avoids Yahoo's malformed redirect).
    #[must_use]
    pub const fn skip_well_known_discovery(self) -> bool {
        matches!(self, Self::ICloud | Self::Yahoo)
    }

    /// Number of retries for transient HTTP `5xx` responses.
    #[must_use]
    pub const fn transient_5xx_retries(self) -> u32 {
        match self {
            Self::Yahoo => 3,
            _ => 0,
        }
    }
}

const PROPFIND_PRINCIPAL_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:"><d:prop><d:current-user-principal/></d:prop></d:propfind>"#;

const PROPFIND_HOME_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav">
  <d:prop><card:addressbook-home-set/></d:prop>
</d:propfind>"#;

const PROPFIND_BOOKS_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:" xmlns:cs="http://calendarserver.org/ns/">
  <d:prop><d:resourcetype/><d:displayname/><cs:getctag/><d:current-user-privilege-set/></d:prop>
</d:propfind>"#;

const PROPFIND_SYNC_TOKEN_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:"><d:prop><d:sync-token/></d:prop></d:propfind>"#;

const REPORT_ADDRESSBOOK_QUERY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<card:addressbook-query xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav">
  <d:prop><d:getetag/><card:address-data/></d:prop>
</card:addressbook-query>"#;

fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn build_sync_collection_body(sync_token: &str) -> String {
    let escaped = xml_escape(sync_token.trim());
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<d:sync-collection xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav">
  <d:sync-token>{escaped}</d:sync-token>
  <d:sync-level>1</d:sync-level>
  <d:prop><d:getetag/><card:address-data/></d:prop>
</d:sync-collection>"#
    )
}

fn build_multiget_body(hrefs: &[String]) -> String {
    let mut items = String::new();
    for href in hrefs {
        items.push_str("  <d:href>");
        items.push_str(&xml_escape(href));
        items.push_str("</d:href>\n");
    }
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<card:addressbook-multiget xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav">
  <d:prop><d:getetag/><card:address-data/></d:prop>
{items}</card:addressbook-multiget>"#
    )
}

fn canonical_carddav_remote_id(url_or_href: &str) -> String {
    if let Ok(parsed) = url::Url::parse(url_or_href) {
        return parsed.path().to_owned();
    }
    url_or_href.to_owned()
}

fn resolve_against(base: &str, href: &str) -> String {
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_owned();
    }
    if let Ok(base_url) = url::Url::parse(base)
        && let Ok(joined) = base_url.join(href)
    {
        return joined.to_string();
    }
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        href.trim_start_matches('/')
    )
}

fn extract_etag_header(headers: &reqwest::header::HeaderMap) -> Option<String> {
    headers
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(|s| {
            let trimmed = s.trim();
            let no_weak = trimmed
                .strip_prefix("W/")
                .or_else(|| trimmed.strip_prefix("w/"))
                .unwrap_or(trimmed);
            no_weak
                .strip_prefix('"')
                .and_then(|x| x.strip_suffix('"'))
                .unwrap_or(no_weak)
                .to_owned()
        })
        .filter(|s| !s.is_empty())
}

fn parsed_to_remote(
    provider: ProviderKind,
    parsed: ParsedContact,
    href: &str,
    etag: Option<String>,
) -> RemoteContactRecord {
    let avatar_bytes = parsed.photo.map(|p| p.bytes);
    let avatar_hash = avatar_bytes.as_deref().map(compute_photo_sha256);
    RemoteContactRecord {
        provider: Some(provider),
        remote_id: href.to_owned(),
        etag,
        deleted: false,
        first_name: parsed.first_name,
        last_name: parsed.last_name,
        nick_name: parsed.nick_name,
        company: parsed.company,
        title: parsed.title,
        emails: parsed
            .emails
            .into_iter()
            .map(|e| EmailEntry {
                label: e.label,
                email: e.email,
            })
            .collect(),
        phones: parsed
            .phones
            .into_iter()
            .map(|p| PhoneEntry {
                label: p.label,
                number: p.number,
                country_code: p.country_code,
            })
            .collect(),
        addresses: parsed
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
            .collect(),
        birthday: parsed.birthday,
        notes: parsed.notes,
        group_refs: parsed.groups,
        raw_vcard: parsed.raw_vcard,
        avatar_bytes,
        avatar_hash,
        updated_at: None,
        metadata: BTreeMap::new(),
    }
}

fn collect_category_groups(records: &[RemoteContactRecord]) -> Vec<RemoteGroupRecord> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for rec in records {
        for cat in &rec.group_refs {
            let trimmed = cat.trim();
            if !trimmed.is_empty() {
                map.entry(trimmed.to_owned())
                    .or_default()
                    .push(rec.remote_id.clone());
            }
        }
    }
    map.into_iter()
        .map(|(name, member_remote_ids)| RemoteGroupRecord {
            remote_id: name.clone(),
            name,
            member_remote_ids,
        })
        .collect()
}

fn retry_backoff(attempt: u32, base_ms: u64) -> Duration {
    Duration::from_millis(base_ms.saturating_mul(1u64 << attempt.min(4)))
}

/// Allow `https://` for any host and `http://` only for loopback dev servers.
pub(crate) fn validate_carddav_transport_url(raw: &str) -> Result<(), SyncError> {
    let parsed = url::Url::parse(raw.trim())
        .map_err(|e| SyncError::Auth(format!("invalid server URL '{raw}': {e}")))?;
    match parsed.scheme() {
        "https" => Ok(()),
        "http" => {
            let host = parsed.host_str().unwrap_or("");
            let is_loopback = matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]");
            if is_loopback {
                Ok(())
            } else {
                Err(SyncError::Auth(format!(
                    "refusing insecure http:// connection to remote host '{host}'; use https://"
                )))
            }
        }
        other => Err(SyncError::Auth(format!(
            "unsupported server URL scheme '{other}'; use https://"
        ))),
    }
}

fn same_host_or_subdomain(base_host: &str, candidate_host: &str) -> bool {
    if base_host.eq_ignore_ascii_case(candidate_host) {
        return true;
    }
    // Allow partition hosts such as `p123-contacts.icloud.com` for `contacts.icloud.com`.
    let base_parts: Vec<&str> = base_host.split('.').collect();
    if base_parts.len() >= 2 {
        let root_domain = base_parts[base_parts.len() - 2..].join(".");
        let suffix = format!(".{root_domain}");
        return candidate_host
            .to_ascii_lowercase()
            .ends_with(&suffix.to_ascii_lowercase());
    }
    false
}

fn validate_carddav_target_url(base_url: &str, candidate: &str) -> Result<(), SyncError> {
    validate_carddav_transport_url(candidate)?;
    let Ok(base_parsed) = url::Url::parse(base_url) else {
        return Ok(());
    };
    let cand_parsed = url::Url::parse(candidate)
        .map_err(|e| SyncError::Auth(format!("invalid CardDAV target URL: {e}")))?;
    if let (Some(bh), Some(ch)) = (base_parsed.host_str(), cand_parsed.host_str())
        && !same_host_or_subdomain(bh, ch)
    {
        return Err(SyncError::Auth(format!(
            "refusing cross-origin CardDAV request to '{ch}' (expected host matching '{bh}')"
        )));
    }
    Ok(())
}

fn encode_carddav_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn strip_vcf_suffix(name: &str) -> &str {
    name.strip_suffix(".vcf")
        .or_else(|| name.strip_suffix(".VCF"))
        .or_else(|| {
            if name.len() >= 4 && name[name.len() - 4..].eq_ignore_ascii_case(".vcf") {
                Some(&name[..name.len() - 4])
            } else {
                None
            }
        })
        .unwrap_or(name)
}

fn has_vcf_suffix(href: &str) -> bool {
    href.len() >= 4 && href[href.len() - 4..].eq_ignore_ascii_case(".vcf")
}

/// Pure-Rust generic RFC 6352 CardDAV connector parameterized by [`CardDavPreset`].
#[derive(Clone)]
pub struct GenericCardDavConnector {
    client: reqwest::Client,
    preset: CardDavPreset,
    base_url: String,
    addressbook_url: Arc<RwLock<Option<String>>>,
    discovery_lock: Arc<tokio::sync::Mutex<()>>,
    is_read_only: Arc<RwLock<bool>>,
    retry_base_ms: u64,
}

impl GenericCardDavConnector {
    /// Construct a connector for `preset` using its default server URL.
    #[must_use]
    pub fn for_preset(preset: CardDavPreset) -> Self {
        Self::new(preset, preset.default_base_url())
    }

    /// Construct a connector for `preset` targeting an explicit `base_url`.
    #[must_use]
    pub fn new(preset: CardDavPreset, base_url: &str) -> Self {
        Self {
            client: build_sync_http_client(),
            preset,
            base_url: base_url.trim_end_matches('/').to_owned(),
            addressbook_url: Arc::new(RwLock::new(None)),
            discovery_lock: Arc::new(tokio::sync::Mutex::new(())),
            is_read_only: Arc::new(RwLock::new(false)),
            retry_base_ms: 150,
        }
    }

    /// Pin a discovered or test addressbook URL directly.
    #[must_use]
    pub fn with_addressbook_url(self, url: &str) -> Self {
        Self {
            addressbook_url: Arc::new(RwLock::new(Some(url.trim_end_matches('/').to_owned()))),
            ..self
        }
    }

    /// Override the exponential backoff base delay (useful for deterministic unit tests).
    #[must_use]
    pub fn with_retry_base_ms(self, retry_base_ms: u64) -> Self {
        Self {
            retry_base_ms,
            ..self
        }
    }

    /// Return the preset backing this connector.
    #[must_use]
    pub const fn preset(&self) -> CardDavPreset {
        self.preset
    }

    /// Return whether the discovered addressbook collection was marked read-only.
    pub async fn is_read_only(&self) -> bool {
        *self.is_read_only.read().await
    }

    fn resolve_url(&self, base_hint: Option<&str>, href: &str) -> String {
        resolve_against(base_hint.unwrap_or(&self.base_url), href)
    }

    fn label(&self) -> &'static str {
        self.preset.display_name()
    }

    fn basic_auth<'a>(
        &self,
        creds: &'a ProviderCredentials,
    ) -> Result<(&'a str, &'a str), SyncError> {
        match creds {
            ProviderCredentials::AppPassword {
                apple_id,
                app_password,
            } if !apple_id.trim().is_empty() && !app_password.trim().is_empty() => {
                Ok((apple_id.trim(), app_password.trim()))
            }
            _ => Err(SyncError::Auth(format!(
                "{} requires username/email and password or app password",
                self.label()
            ))),
        }
    }

    async fn propfind(
        &self,
        url: &str,
        username: &str,
        password: &str,
        depth: &str,
        body: &str,
    ) -> Result<(String, Vec<u8>), SyncError> {
        let method = Method::from_bytes(b"PROPFIND").map_err(|e| SyncError::Http(e.to_string()))?;
        let retries = self.preset.transient_5xx_retries();
        let mut attempt = 0u32;
        loop {
            let resp = self
                .client
                .request(method.clone(), url)
                .basic_auth(username, Some(password))
                .header("Depth", depth)
                .header("Content-Type", "application/xml; charset=utf-8")
                .body(body.to_owned())
                .send()
                .await
                .map_err(|e| SyncError::Http(e.to_string()))?;
            let status = resp.status();
            if status.is_server_error() && attempt < retries {
                tokio::time::sleep(retry_backoff(attempt, self.retry_base_ms)).await;
                attempt += 1;
                continue;
            }
            if !status.is_success() {
                return Err(SyncError::Http(format!(
                    "{} PROPFIND failed with HTTP {}",
                    self.label(),
                    status.as_u16()
                )));
            }
            let final_url = resp.url().to_string();
            let bytes = resp
                .bytes()
                .await
                .map(|b| b.to_vec())
                .map_err(|e| SyncError::Http(e.to_string()))?;
            return Ok((final_url, bytes));
        }
    }

    async fn discover_principal(
        &self,
        username: &str,
        password: &str,
    ) -> Result<(String, String), SyncError> {
        if self.base_url.trim().is_empty() {
            return Err(SyncError::Http(format!(
                "{} server URL is empty",
                self.label()
            )));
        }
        validate_carddav_transport_url(&self.base_url)?;
        let mut candidates = Vec::with_capacity(2);
        if !self.preset.skip_well_known_discovery() {
            candidates.push(format!("{}/.well-known/carddav", self.base_url));
        }
        candidates.push(format!("{}/", self.base_url));

        let mut last_err: Option<SyncError> = None;
        for start_url in candidates {
            match self
                .propfind(&start_url, username, password, "0", PROPFIND_PRINCIPAL_BODY)
                .await
            {
                Ok((final_url, xml)) => {
                    if let Ok(Some(principal_href)) = extract_principal_href(&xml) {
                        return Ok((final_url, principal_href));
                    }
                    last_err = Some(SyncError::Http("missing current-user-principal".to_owned()));
                }
                Err(err) => last_err = Some(err),
            }
        }
        Err(last_err
            .unwrap_or_else(|| SyncError::Http("missing current-user-principal".to_owned())))
    }

    /// Discover the user's primary CardDAV addressbook URL via RFC 6352 `PROPFIND` chain,
    /// probing `/.well-known/carddav` when supported and recording `current-user-privilege-set`.
    pub async fn discover_addressbook(
        &self,
        creds: &ProviderCredentials,
    ) -> Result<String, SyncError> {
        let (username, password) = self.basic_auth(creds)?;
        let (root_final_url, principal_href) = self.discover_principal(username, password).await?;
        let principal_url = resolve_against(&root_final_url, &principal_href);
        validate_carddav_target_url(&root_final_url, &principal_url)?;

        let (principal_final_url, principal_xml) = self
            .propfind(&principal_url, username, password, "0", PROPFIND_HOME_BODY)
            .await?;
        let home_href = extract_addressbook_home_href(&principal_xml)?
            .ok_or_else(|| SyncError::Http("missing addressbook-home-set".to_owned()))?;
        let home_url = resolve_against(&principal_final_url, &home_href);
        validate_carddav_target_url(&principal_final_url, &home_url)?;

        let (home_final_url, books_xml) = self
            .propfind(&home_url, username, password, "1", PROPFIND_BOOKS_BODY)
            .await?;
        let resources = parse_carddav_multistatus(&books_xml)?;
        let books: Vec<_> = resources.into_iter().filter(|r| r.is_addressbook).collect();
        let book = books
            .iter()
            .find(|r| !r.read_only)
            .or_else(|| books.first())
            .ok_or_else(|| SyncError::Http("no CardDAV addressbook found".to_owned()))?;
        let resolved = resolve_against(&home_final_url, &book.href)
            .trim_end_matches('/')
            .to_owned();
        validate_carddav_target_url(&home_final_url, &resolved)?;
        *self.addressbook_url.write().await = Some(resolved.clone());
        *self.is_read_only.write().await = book.read_only;
        Ok(resolved)
    }

    async fn ensure_addressbook_url(
        &self,
        creds: &ProviderCredentials,
    ) -> Result<String, SyncError> {
        if let Some(url) = self.addressbook_url.read().await.clone() {
            validate_carddav_transport_url(&url)?;
            return Ok(url);
        }
        let _guard = self.discovery_lock.lock().await;
        if let Some(url) = self.addressbook_url.read().await.clone() {
            validate_carddav_transport_url(&url)?;
            return Ok(url);
        }
        self.discover_addressbook(creds).await
    }

    async fn fetch_sync_token(
        &self,
        book_url: &str,
        username: &str,
        password: &str,
    ) -> Option<String> {
        let (_url, bytes) = self
            .propfind(book_url, username, password, "0", PROPFIND_SYNC_TOKEN_BODY)
            .await
            .ok()?;
        parse_carddav_multistatus_full(&bytes).ok()?.sync_token
    }

    async fn send_report(
        &self,
        book_url: &str,
        username: &str,
        password: &str,
        body: String,
    ) -> Result<(u16, Vec<u8>), SyncError> {
        let method = Method::from_bytes(b"REPORT").map_err(|e| SyncError::Http(e.to_string()))?;
        let retries = self.preset.transient_5xx_retries();
        let mut attempt = 0u32;
        loop {
            let resp = self
                .client
                .request(method.clone(), book_url)
                .basic_auth(username, Some(password))
                .header("Depth", "1")
                .header("Content-Type", "application/xml; charset=utf-8")
                .body(body.clone())
                .send()
                .await
                .map_err(|e| SyncError::Http(e.to_string()))?;
            let status = resp.status().as_u16();
            if (500..=599).contains(&status) && attempt < retries {
                tokio::time::sleep(retry_backoff(attempt, self.retry_base_ms)).await;
                attempt += 1;
                continue;
            }
            let bytes = resp
                .bytes()
                .await
                .map(|b| b.to_vec())
                .map_err(|e| SyncError::Http(e.to_string()))?;
            return Ok((status, bytes));
        }
    }

    async fn fetch_remote_resource(
        &self,
        url: &str,
        username: &str,
        password: &str,
    ) -> (Option<String>, Option<String>) {
        let Ok(resp) = self
            .client
            .get(url)
            .basic_auth(username, Some(password))
            .send()
            .await
        else {
            return (None, None);
        };
        if !resp.status().is_success() {
            return (None, None);
        }
        let etag = extract_etag_header(resp.headers());
        let body = resp.text().await.ok().filter(|s| !s.trim().is_empty());
        (etag, body)
    }

    async fn fetch_multistatus(
        &self,
        book_url: &str,
        username: &str,
        password: &str,
        sync_token: Option<&str>,
    ) -> Result<contactscraft_vcard::CardDavMultistatus, SyncError> {
        if let Some(tok) = sync_token.filter(|s| !s.trim().is_empty()) {
            let (status, xml_bytes) = self
                .send_report(
                    book_url,
                    username,
                    password,
                    build_sync_collection_body(tok),
                )
                .await?;
            if matches!(status, 403 | 405 | 410 | 412 | 501) {
                let (full_status, full_bytes) = self
                    .send_report(
                        book_url,
                        username,
                        password,
                        REPORT_ADDRESSBOOK_QUERY.to_owned(),
                    )
                    .await?;
                if !(200..300).contains(&full_status) {
                    return Err(SyncError::Http(format!(
                        "{} REPORT failed with HTTP {full_status}",
                        self.label()
                    )));
                }
                return Ok(parse_carddav_multistatus_full(&full_bytes)?);
            }
            if !(200..300).contains(&status) {
                return Err(SyncError::Http(format!(
                    "{} sync-collection REPORT failed with HTTP {status}",
                    self.label()
                )));
            }
            return Ok(parse_carddav_multistatus_full(&xml_bytes)?);
        }

        let (status, xml_bytes) = self
            .send_report(
                book_url,
                username,
                password,
                REPORT_ADDRESSBOOK_QUERY.to_owned(),
            )
            .await?;
        if !(200..300).contains(&status) {
            return Err(SyncError::Http(format!(
                "{} REPORT failed with HTTP {status}",
                self.label()
            )));
        }
        Ok(parse_carddav_multistatus_full(&xml_bytes)?)
    }

    /// Pull contacts and groups using RFC 6578 `<d:sync-collection>` when `sync_token` is
    /// supplied, falling back automatically to a full `addressbook-query`.
    pub async fn pull_addressbook_with_token(
        &self,
        creds: &ProviderCredentials,
        sync_token: Option<&str>,
    ) -> Result<PullResult, SyncError> {
        let (username, password) = self.basic_auth(creds)?;
        let book_url = self.ensure_addressbook_url(creds).await?;
        let multistatus = self
            .fetch_multistatus(&book_url, username, password, sync_token)
            .await?;

        let mut resources = multistatus.resources;
        let missing_hrefs: Vec<String> = resources
            .iter()
            .filter(|r| r.address_data.is_none() && !r.is_addressbook && has_vcf_suffix(&r.href))
            .map(|r| r.href.clone())
            .collect();
        const MULTIGET_CHUNK_SIZE: usize = 50;
        for chunk in missing_hrefs.chunks(MULTIGET_CHUNK_SIZE) {
            let (mg_status, mg_bytes) = self
                .send_report(&book_url, username, password, build_multiget_body(chunk))
                .await?;
            if !(200..300).contains(&mg_status) {
                return Err(SyncError::Http(format!(
                    "{} addressbook-multiget REPORT failed with HTTP {mg_status}",
                    self.label()
                )));
            }
            let mg = parse_carddav_multistatus_full(&mg_bytes)?;
            let mut href_to_idx: std::collections::HashMap<String, usize> = resources
                .iter()
                .enumerate()
                .map(|(idx, r)| (r.href.clone(), idx))
                .collect();
            for fetched in mg.resources {
                if let Some(&slot_idx) = href_to_idx.get(&fetched.href) {
                    let slot = &mut resources[slot_idx];
                    if slot.address_data.is_none() {
                        slot.address_data = fetched.address_data;
                    }
                    if slot.etag.is_none() {
                        slot.etag = fetched.etag;
                    }
                } else {
                    href_to_idx.insert(fetched.href.clone(), resources.len());
                    resources.push(fetched);
                }
            }
        }

        let provider = self.preset.provider_kind();
        let mut records = Vec::new();
        let mut groups = Vec::new();
        for res in resources {
            let Some(vcard_text) = res.address_data else {
                continue;
            };
            let Ok(entries) = parse_vcard_entries(&vcard_text) else {
                crate::log::sync_log_warn(&format!(
                    "{} skipping malformed vCard at {}",
                    self.label(),
                    res.href
                ));
                continue;
            };
            for entry in entries {
                let canonical_id = canonical_carddav_remote_id(&res.href);
                match entry {
                    ParsedVcardEntry::Contact(c) => {
                        records.push(parsed_to_remote(
                            provider,
                            *c,
                            &canonical_id,
                            res.etag.clone(),
                        ));
                    }
                    ParsedVcardEntry::Group(g)
                        if self.preset.group_mode() == CardDavGroupMode::VCardGroup =>
                    {
                        groups.push(RemoteGroupRecord {
                            remote_id: canonical_id,
                            name: g.name,
                            member_remote_ids: g.member_uids,
                        });
                    }
                    ParsedVcardEntry::Group(_) => {}
                }
            }
        }
        if self.preset.group_mode() == CardDavGroupMode::Categories {
            groups = collect_category_groups(&records);
        }
        let next_sync_token = match multistatus.sync_token {
            Some(tok) => Some(tok),
            None => self.fetch_sync_token(&book_url, username, password).await,
        };
        Ok(PullResult {
            records,
            deleted_remote_ids: multistatus
                .deleted_hrefs
                .into_iter()
                .map(|h| canonical_carddav_remote_id(&h))
                .collect(),
            next_sync_token,
            groups,
        })
    }

    fn resolve_contact_uid(
        &self,
        contact: &CanonicalContact,
        existing_link: Option<&ProviderLink>,
    ) -> String {
        let raw_uid = existing_link
            .map(|l| l.remote_id.as_str())
            .filter(|s| !s.trim().is_empty())
            .and_then(|rid| rid.rsplit('/').next())
            .map(strip_vcf_suffix);
        if self.preset.requires_icloud_uuid_normalization() {
            return normalize_icloud_uid(raw_uid);
        }
        raw_uid
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| contact.id.to_string())
    }

    async fn handle_put_412(
        &self,
        target_url: &str,
        username: &str,
        password: &str,
        vcard: String,
        existing_link: Option<&ProviderLink>,
        synced_avatar_hash: Option<String>,
    ) -> Result<PushResult, SyncError> {
        let prev_etag = existing_link.and_then(|l| l.etag.clone());
        let remote_id = canonical_carddav_remote_id(target_url);
        let (fresh_etag, remote_body) = self
            .fetch_remote_resource(target_url, username, password)
            .await;
        if let Some(body_text) = remote_body.as_deref()
            && let Ok(entries) = parse_vcard_entries(body_text)
            && let Some(parsed) = entries.into_iter().find_map(|e| match e {
                ParsedVcardEntry::Contact(c) => Some(*c),
                ParsedVcardEntry::Group(_) => None,
            })
        {
            let remote_rec = parsed_to_remote(
                self.preset.provider_kind(),
                parsed,
                &remote_id,
                fresh_etag.clone(),
            );
            if crate::hub::remote_matches_baseline(existing_link, &remote_rec) == Some(false) {
                return Ok(PushResult {
                    remote_id,
                    etag: fresh_etag.or(prev_etag),
                    raw_vcard: Some(body_text.to_owned()),
                    conflict: true,
                    synced_avatar_hash: None,
                    skipped: false,
                    skip_reason: None,
                    metadata: BTreeMap::new(),
                });
            }
        }
        if let Some(etag) = fresh_etag {
            let (retry_status, retry_etag) = self
                .send_put(target_url, username, password, &vcard, false, Some(&etag))
                .await?;
            if (200..300).contains(&retry_status) {
                return Ok(PushResult {
                    remote_id,
                    etag: retry_etag.or(Some(etag)),
                    raw_vcard: Some(vcard),
                    conflict: false,
                    synced_avatar_hash,
                    skipped: false,
                    skip_reason: None,
                    metadata: BTreeMap::new(),
                });
            }
            if retry_status != 412 {
                return Err(SyncError::Http(format!(
                    "{} PUT retry after 412 failed with HTTP {retry_status}",
                    self.label()
                )));
            }
        }
        Ok(PushResult {
            remote_id,
            etag: prev_etag,
            raw_vcard: remote_body.or(Some(vcard)),
            conflict: true,
            synced_avatar_hash: None,
            skipped: false,
            skip_reason: None,
            metadata: BTreeMap::new(),
        })
    }

    /// Push a canonical contact as vCard 3.0 with `<= 135 KB` JPEG photo.
    pub async fn push_contact(
        &self,
        creds: &ProviderCredentials,
        contact: &CanonicalContact,
        existing_link: Option<&ProviderLink>,
        group_names: &[String],
    ) -> Result<PushResult, SyncError> {
        let (username, password) = self.basic_auth(creds)?;
        let book_url = self.ensure_addressbook_url(creds).await?;

        let existing_rid = existing_link
            .map(|l| l.remote_id.trim())
            .filter(|s| !s.is_empty());
        let target_url = match existing_rid {
            Some(rid) if rid.contains('/') || rid.starts_with("http") => {
                self.resolve_url(Some(&book_url), rid)
            }
            Some(rid) => format!(
                "{book_url}/{}.vcf",
                encode_carddav_segment(strip_vcf_suffix(rid))
            ),
            None => format!(
                "{book_url}/{}.vcf",
                encode_carddav_segment(&self.resolve_contact_uid(contact, existing_link))
            ),
        };
        validate_carddav_target_url(&book_url, &target_url)?;
        let prev_etag = existing_link.and_then(|l| l.etag.clone());

        if *self.is_read_only.read().await {
            return Ok(PushResult {
                remote_id: canonical_carddav_remote_id(&target_url),
                etag: prev_etag,
                raw_vcard: None,
                conflict: false,
                synced_avatar_hash: None,
                skipped: true,
                skip_reason: Some("read-only CardDAV addressbook".to_owned()),
                metadata: BTreeMap::new(),
            });
        }

        let canonical_uid = self.resolve_contact_uid(contact, existing_link);
        let mut parsed = contact.to_parsed();
        parsed.uid = Some(canonical_uid.clone());
        parsed.photo = None;
        if self.preset.group_mode() == CardDavGroupMode::Categories {
            let mut merged: BTreeSet<String> = BTreeSet::new();
            for g in group_names {
                let clean = g.trim();
                if !clean.is_empty() {
                    merged.insert(clean.to_owned());
                }
            }
            parsed.groups = merged.into_iter().collect();
        }
        let mut vcard = serialize_contact_vcard(&parsed, VcardVersion::V3_0);
        let mut photo_ok = false;
        if let Some(photo_bytes) = contact.avatar_bytes.as_deref() {
            let owned = photo_bytes.to_vec();
            match tokio::task::spawn_blocking(move || prepare_icloud_photo_jpeg(&owned)).await {
                Ok(Ok(shrunk)) => {
                    vcard = embed_vcard_photo(&vcard, &shrunk);
                    photo_ok = true;
                }
                Ok(Err(err)) => {
                    crate::log::sync_log_warn(&format!(
                        "{} photo transcode failed: {err}",
                        self.label()
                    ));
                    if existing_link
                        .and_then(|l| l.last_synced_avatar_hash.as_ref())
                        .is_some()
                    {
                        return Err(SyncError::Io(format!(
                            "{} refusing to strip remote photo after transcode failure: {err}",
                            self.label()
                        )));
                    }
                }
                Err(err) => {
                    crate::log::sync_log_warn(&format!(
                        "{} photo transcode task panicked: {err}",
                        self.label()
                    ));
                }
            }
        } else {
            photo_ok = true;
        }
        let synced_avatar_hash = if photo_ok {
            contact.avatar_hash.clone()
        } else {
            None
        };

        let is_create = existing_rid.is_none();
        let (status, resp_etag) = self
            .send_put(
                &target_url,
                username,
                password,
                &vcard,
                is_create,
                prev_etag.as_deref(),
            )
            .await?;

        if status == 412 {
            return self
                .handle_put_412(
                    &target_url,
                    username,
                    password,
                    vcard,
                    existing_link,
                    synced_avatar_hash,
                )
                .await;
        }
        if status == 403 {
            return Ok(PushResult {
                remote_id: canonical_carddav_remote_id(&target_url),
                etag: prev_etag,
                raw_vcard: Some(vcard),
                conflict: false,
                synced_avatar_hash: None,
                skipped: true,
                skip_reason: Some("forbidden_403".to_owned()),
                metadata: BTreeMap::new(),
            });
        }
        if status == 404 {
            let fallback_url = format!("{book_url}/{}.vcf", encode_carddav_segment(&canonical_uid));
            let (retry_status, retry_etag) = self
                .send_put(&fallback_url, username, password, &vcard, true, None)
                .await?;
            if !(200..300).contains(&retry_status) {
                return Err(SyncError::Http(format!(
                    "{} fallback PUT failed with HTTP {retry_status}",
                    self.label()
                )));
            }
            return Ok(PushResult {
                remote_id: canonical_carddav_remote_id(&fallback_url),
                etag: retry_etag.or(prev_etag),
                raw_vcard: Some(vcard),
                conflict: false,
                synced_avatar_hash,
                skipped: false,
                skip_reason: None,
                metadata: BTreeMap::new(),
            });
        }
        if !(200..300).contains(&status) {
            return Err(SyncError::Http(format!(
                "{} PUT failed with HTTP {status}",
                self.label()
            )));
        }

        Ok(PushResult {
            remote_id: canonical_carddav_remote_id(&target_url),
            etag: resp_etag.or(prev_etag),
            raw_vcard: Some(vcard),
            conflict: false,
            synced_avatar_hash,
            skipped: false,
            skip_reason: None,
            metadata: BTreeMap::new(),
        })
    }

    async fn send_put(
        &self,
        url: &str,
        username: &str,
        password: &str,
        vcard: &str,
        if_none_match_star: bool,
        if_match_etag: Option<&str>,
    ) -> Result<(u16, Option<String>), SyncError> {
        let retries = self.preset.transient_5xx_retries();
        let mut attempt = 0u32;
        loop {
            let mut req = self
                .client
                .put(url)
                .basic_auth(username, Some(password))
                .header("Content-Type", "text/vcard; charset=utf-8")
                .body(vcard.to_owned());
            if if_none_match_star {
                req = req.header("If-None-Match", "*");
            } else if let Some(etag) = if_match_etag.filter(|s| !s.trim().is_empty()) {
                let header_etag = if etag.starts_with('"') {
                    etag.to_owned()
                } else {
                    format!("\"{etag}\"")
                };
                req = req.header("If-Match", header_etag);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| SyncError::Http(e.to_string()))?;
            let status = resp.status().as_u16();
            if (500..=599).contains(&status) && attempt < retries {
                tokio::time::sleep(retry_backoff(attempt, self.retry_base_ms)).await;
                attempt += 1;
                continue;
            }
            return Ok((status, extract_etag_header(resp.headers())));
        }
    }

    /// Push a `KIND:group` vCard when using [`CardDavGroupMode::VCardGroup`].
    pub async fn push_group(
        &self,
        creds: &ProviderCredentials,
        group_uid: &str,
        name: &str,
        member_uids: &[String],
    ) -> Result<Option<String>, SyncError> {
        match self.preset.group_mode() {
            CardDavGroupMode::None => return Ok(None),
            CardDavGroupMode::Categories => return Ok(Some(name.to_owned())),
            CardDavGroupMode::VCardGroup => {}
        }
        if *self.is_read_only.read().await {
            return Ok(None);
        }
        let (username, password) = self.basic_auth(creds)?;
        let book_url = self.ensure_addressbook_url(creds).await?;
        let canonical_uid = normalize_icloud_uid(Some(group_uid));
        let url = format!("{book_url}/{}.vcf", encode_carddav_segment(&canonical_uid));
        let vcard = serialize_group_vcard(&canonical_uid, name, member_uids);
        let resp = self
            .client
            .put(&url)
            .basic_auth(username, Some(password))
            .header("Content-Type", "text/vcard; charset=utf-8")
            .body(vcard)
            .send()
            .await
            .map_err(|e| SyncError::Http(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(SyncError::Http(format!(
                "{} group PUT failed with HTTP {}",
                self.label(),
                resp.status().as_u16()
            )));
        }
        Ok(Some(canonical_carddav_remote_id(&url)))
    }

    /// Delete a contact or group vCard from CardDAV, optionally guarding with `If-Match`.
    pub async fn delete_resource_with_etag(
        &self,
        creds: &ProviderCredentials,
        remote_id: &str,
        etag: Option<&str>,
    ) -> Result<bool, SyncError> {
        let (username, password) = self.basic_auth(creds)?;
        let book_url = self.ensure_addressbook_url(creds).await?;
        if *self.is_read_only.read().await {
            return Ok(false);
        }
        let trimmed = remote_id.trim();
        let url = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            trimmed.to_owned()
        } else if trimmed.starts_with('/') {
            self.resolve_url(Some(&book_url), trimmed)
        } else {
            let encoded = encode_carddav_segment(strip_vcf_suffix(trimmed));
            format!("{book_url}/{encoded}.vcf")
        };
        validate_carddav_target_url(&book_url, &url)?;
        let retries = self.preset.transient_5xx_retries();
        let mut attempt = 0u32;
        loop {
            let mut req = self
                .client
                .delete(&url)
                .basic_auth(username, Some(password));
            if let Some(tag) = etag.filter(|s| !s.trim().is_empty()) {
                let header_etag = if tag.starts_with('"') {
                    tag.to_owned()
                } else {
                    format!("\"{tag}\"")
                };
                req = req.header("If-Match", header_etag);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| SyncError::Http(e.to_string()))?;
            let code = resp.status().as_u16();
            if (500..=599).contains(&code) && attempt < retries {
                tokio::time::sleep(retry_backoff(attempt, self.retry_base_ms)).await;
                attempt += 1;
                continue;
            }
            if resp.status().is_success() || code == 404 || code == 410 {
                return Ok(true);
            }
            if code == 412 {
                return Err(SyncError::Conflict {
                    provider: self.preset.provider_kind().as_key().to_owned(),
                    remote_id: remote_id.to_owned(),
                    detail: "precondition failed (412) on delete".to_owned(),
                });
            }
            return Err(SyncError::Http(format!(
                "{} DELETE failed with HTTP {code}",
                self.label()
            )));
        }
    }
}

impl ProviderClient for GenericCardDavConnector {
    fn provider(&self) -> ProviderKind {
        self.preset.provider_kind()
    }

    fn pull<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        sync_token: Option<&'a str>,
    ) -> BoxFuture<'a, Result<PullResult, SyncError>> {
        Box::pin(self.pull_addressbook_with_token(creds, sync_token))
    }

    fn push<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        contact: &'a CanonicalContact,
        existing_link: Option<&'a ProviderLink>,
        _existing_remote: &'a [RemoteContactRecord],
        group_names: &'a [String],
    ) -> BoxFuture<'a, Result<PushResult, SyncError>> {
        Box::pin(self.push_contact(creds, contact, existing_link, group_names))
    }

    fn delete_contact<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        remote_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, SyncError>> {
        Box::pin(self.delete_resource_with_etag(creds, remote_id, None))
    }

    fn delete_group<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        remote_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, SyncError>> {
        if self.preset.group_mode() != CardDavGroupMode::VCardGroup {
            return Box::pin(async { Ok(true) });
        }
        Box::pin(self.delete_resource_with_etag(creds, remote_id, None))
    }

    fn push_group<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        group_id: &'a str,
        name: &'a str,
        existing_remote_id: Option<&'a str>,
        member_remote_ids: &'a [String],
    ) -> BoxFuture<'a, Result<Option<String>, SyncError>> {
        let uid = existing_remote_id
            .filter(|s| !s.trim().is_empty())
            .and_then(|rid| rid.rsplit('/').next())
            .map(strip_vcf_suffix)
            .unwrap_or(group_id)
            .to_owned();
        let name_owned = name.to_owned();
        let members = member_remote_ids.to_vec();
        Box::pin(async move { self.push_group(creds, &uid, &name_owned, &members).await })
    }
}
