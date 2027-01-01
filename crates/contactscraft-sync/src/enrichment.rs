//! Zero-cost public metadata fetchers (Gravatar JSON, corporate domain OpenGraph/favicon)
//! and optional BYOK free-tier search API connectors (Brave Search, TinySearch, SearXNG).

use std::time::Duration;

use chrono::{DateTime, Utc};
use contactscraft_core::{
    ByokSearchProvider, CanonicalContact, EnrichmentField, EnrichmentSource, EnrichmentSuggestion,
    contact_display_name, extract_work_domain, parse_linkedin_serp_result,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

use crate::types::SyncError;

/// Default TTL for cached enrichment hits and `404` misses in SQLite.
pub const ENRICHMENT_CACHE_TTL_DAYS: i64 = 30;

/// Default Gravatar public profile endpoint base URL.
pub const GRAVATAR_API_BASE: &str = "https://gravatar.com";

/// Default Brave Search API base URL.
pub const BRAVE_SEARCH_API_BASE: &str = "https://api.search.brave.com";

/// Default TinySearch API base URL.
pub const TINYSEARCH_API_BASE: &str = "https://api.tinysearch.dev";

const ENRICHMENT_TIMEOUT_SECS: u64 = 5;
const MAX_DOMAIN_HTML_BYTES: usize = 128 * 1024;

/// Cached result (or negative `404` miss) stored in SQLite `enrichment_cache`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrichmentCacheEntry {
    pub cache_key: String,
    pub payload_json: Option<String>,
    pub fetched_at: DateTime<Utc>,
}

impl EnrichmentCacheEntry {
    /// Return `true` when this cache entry is younger than [`ENRICHMENT_CACHE_TTL_DAYS`].
    #[must_use]
    pub fn is_fresh(&self, now: DateTime<Utc>) -> bool {
        now.signed_duration_since(self.fetched_at).num_days() < ENRICHMENT_CACHE_TTL_DAYS
    }
}

/// Subset of fields extracted from Gravatar's public `<sha256>.json` profile API.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GravatarProfile {
    pub display_name: Option<String>,
    pub job_title: Option<String>,
    pub company: Option<String>,
    pub profile_url: Option<String>,
    pub thumbnail_url: Option<String>,
}

impl GravatarProfile {
    /// Serialize this profile for SQLite `enrichment_cache` storage.
    #[must_use]
    pub fn to_cache_json(&self) -> Option<String> {
        serde_json::to_string(self).ok()
    }

    /// Deserialize a cached profile JSON payload.
    #[must_use]
    pub fn from_cache_json(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }
}

/// Lightweight public metadata extracted from a corporate domain homepage.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DomainMetadata {
    pub site_name: Option<String>,
    pub title: Option<String>,
    pub og_image: Option<String>,
    pub favicon_url: Option<String>,
}

impl DomainMetadata {
    /// Serialize this metadata for SQLite `enrichment_cache` storage.
    #[must_use]
    pub fn to_cache_json(&self) -> Option<String> {
        serde_json::to_string(self).ok()
    }

    /// Deserialize a cached metadata JSON payload.
    #[must_use]
    pub fn from_cache_json(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }
}

/// Runtime configuration for optional BYOK search API enrichment queries.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ByokSearchConfig {
    pub provider: ByokSearchProvider,
    pub api_key: Option<String>,
    pub searxng_url: Option<String>,
    pub brave_base_url: Option<String>,
    pub tinysearch_base_url: Option<String>,
}

impl std::fmt::Debug for ByokSearchConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ByokSearchConfig")
            .field("provider", &self.provider)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("searxng_url", &self.searxng_url)
            .field("brave_base_url", &self.brave_base_url)
            .field("tinysearch_base_url", &self.tinysearch_base_url)
            .finish()
    }
}

fn is_disallowed_metadata_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_link_local(),
        std::net::IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

fn is_private_or_loopback_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        std::net::IpAddr::V6(v6) => v6.is_loopback() || (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Build an HTTP client configured with a short 5-second timeout and SSRF-safe redirects.
pub fn build_enrichment_http_client() -> Result<reqwest::Client, SyncError> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("too many HTTP redirects");
        }
        let target_host = attempt.url().host_str().unwrap_or("");
        let prev_is_loopback = attempt
            .previous()
            .last()
            .and_then(|u| u.host_str())
            .is_some_and(is_loopback_host);
        if !prev_is_loopback
            && (target_host.eq_ignore_ascii_case("localhost")
                || target_host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(is_private_or_loopback_ip))
        {
            return attempt.error("refusing redirect to private or loopback address");
        }
        attempt.follow()
    });
    reqwest::Client::builder()
        .timeout(Duration::from_secs(ENRICHMENT_TIMEOUT_SECS))
        .redirect(policy)
        .user_agent(concat!("ContactsCraft/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| SyncError::Http(format!("failed building enrichment HTTP client: {e}")))
}

fn decode_html_entities(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}

/// Return the lowercase SHA-256 hex digest expected by Gravatar's JSON profile API.
#[must_use]
pub fn gravatar_email_hash(email: &str) -> String {
    let normalized = email.trim().to_ascii_lowercase();
    let mut hasher = Sha256::new();
    hasher.update(normalized.as_bytes());
    hex::encode(hasher.finalize())
}

fn non_empty_trimmed(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Fetch a public Gravatar profile JSON document. Returns `Ok(None)` on HTTP `404`.
pub async fn fetch_gravatar_profile(
    client: &reqwest::Client,
    base_url: &str,
    email: &str,
) -> Result<Option<GravatarProfile>, SyncError> {
    let hash = gravatar_email_hash(email);
    let url = format!("{}/{hash}.json", base_url.trim_end_matches('/'));
    let resp = client
        .get(&url)
        .timeout(Duration::from_secs(ENRICHMENT_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| SyncError::Http(format!("Gravatar lookup failed: {e}")))?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(SyncError::Http(format!(
            "Gravatar lookup returned HTTP {}",
            resp.status().as_u16()
        )));
    }

    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| SyncError::Http(format!("failed decoding Gravatar JSON: {e}")))?;
    let Some(entry) = body
        .get("entry")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
    else {
        return Ok(None);
    };

    Ok(Some(GravatarProfile {
        display_name: non_empty_trimmed(entry.get("displayName").and_then(|v| v.as_str())),
        job_title: non_empty_trimmed(entry.get("job_title").and_then(|v| v.as_str())),
        company: non_empty_trimmed(entry.get("company").and_then(|v| v.as_str())),
        profile_url: non_empty_trimmed(entry.get("profileUrl").and_then(|v| v.as_str())),
        thumbnail_url: non_empty_trimmed(entry.get("thumbnailUrl").and_then(|v| v.as_str())),
    }))
}

/// Fetch homepage HTML metadata (`<title>`, `og:site_name`, `og:title`, `og:image`, favicon)
/// capped at 128 KB. Returns `Ok(None)` on HTTP `404`.
pub async fn fetch_domain_metadata(
    client: &reqwest::Client,
    base_url: &str,
) -> Result<Option<DomainMetadata>, SyncError> {
    let parsed_check =
        Url::parse(base_url).map_err(|e| SyncError::Http(format!("invalid domain URL: {e}")))?;
    if !matches!(parsed_check.scheme(), "http" | "https") {
        return Err(SyncError::Http(
            "unsupported domain metadata URL scheme".to_owned(),
        ));
    }
    if parsed_check
        .host_str()
        .and_then(|h| h.parse::<std::net::IpAddr>().ok())
        .is_some_and(is_disallowed_metadata_ip)
    {
        return Err(SyncError::Http(
            "refusing link-local metadata IP address".to_owned(),
        ));
    }
    let mut resp = client
        .get(base_url)
        .timeout(Duration::from_secs(ENRICHMENT_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| SyncError::Http(format!("domain metadata fetch failed: {e}")))?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(SyncError::Http(format!(
            "domain metadata fetch returned HTTP {}",
            resp.status().as_u16()
        )));
    }

    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| SyncError::Http(format!("failed reading domain HTML body: {e}")))?
    {
        let remaining = MAX_DOMAIN_HTML_BYTES.saturating_sub(bytes.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        bytes.extend_from_slice(&chunk[..take]);
        if bytes.len() >= MAX_DOMAIN_HTML_BYTES {
            break;
        }
    }

    let html = String::from_utf8_lossy(&bytes);
    let parsed_base = Url::parse(base_url).ok();
    let resolve_url = |raw: Option<String>| -> Option<String> {
        let candidate = raw?;
        let joined = if let Some(base) = parsed_base.as_ref() {
            base.join(&candidate).ok()
        } else {
            Url::parse(&candidate).ok()
        }?;
        matches!(joined.scheme(), "http" | "https").then(|| joined.to_string())
    };

    let og_title = extract_meta_content(&html, "og:title").map(|s| decode_html_entities(&s));
    let raw_title = extract_title_tag(&html).map(|s| decode_html_entities(&s));
    let meta = DomainMetadata {
        site_name: extract_meta_content(&html, "og:site_name").map(|s| decode_html_entities(&s)),
        title: og_title.or(raw_title),
        og_image: resolve_url(extract_meta_content(&html, "og:image")),
        favicon_url: resolve_url(extract_icon_href(&html)),
    };

    if meta.site_name.is_none()
        && meta.title.is_none()
        && meta.og_image.is_none()
        && meta.favicon_url.is_none()
    {
        Ok(None)
    } else {
        Ok(Some(meta))
    }
}

/// Convert a [`GravatarProfile`] into candidate [`EnrichmentSuggestion`] rows for `contact`.
#[must_use]
pub fn suggestions_from_gravatar(
    contact: &CanonicalContact,
    profile: &GravatarProfile,
    now: DateTime<Utc>,
) -> Vec<EnrichmentSuggestion> {
    let mut out = Vec::new();
    let name_blank = contact.first_name.trim().is_empty() && contact.last_name.trim().is_empty();
    if name_blank && let Some(ref display_name) = profile.display_name {
        out.push(EnrichmentSuggestion::new(
            contact.id,
            EnrichmentField::DisplayName,
            display_name.clone(),
            EnrichmentSource::Gravatar,
            70,
            now,
        ));
    }
    if contact.title.as_deref().is_none_or(|t| t.trim().is_empty())
        && let Some(ref job_title) = profile.job_title
    {
        out.push(EnrichmentSuggestion::new(
            contact.id,
            EnrichmentField::Title,
            job_title.clone(),
            EnrichmentSource::Gravatar,
            75,
            now,
        ));
    }
    if contact
        .company
        .as_deref()
        .is_none_or(|c| c.trim().is_empty())
        && let Some(ref company) = profile.company
    {
        out.push(EnrichmentSuggestion::new(
            contact.id,
            EnrichmentField::Company,
            company.clone(),
            EnrichmentSource::Gravatar,
            75,
            now,
        ));
    }
    if let Some(ref thumb) = profile.thumbnail_url {
        out.push(EnrichmentSuggestion::new(
            contact.id,
            EnrichmentField::AvatarUrl,
            thumb.clone(),
            EnrichmentSource::Gravatar,
            72,
            now,
        ));
    }
    out
}

/// Convert [`DomainMetadata`] into candidate [`EnrichmentSuggestion`] rows for `contact`.
#[must_use]
pub fn suggestions_from_domain_metadata(
    contact: &CanonicalContact,
    domain: &str,
    meta: &DomainMetadata,
    now: DateTime<Utc>,
) -> Vec<EnrichmentSuggestion> {
    let mut out = Vec::new();
    let domain_url = format!("https://{domain}");
    if !contact
        .urls
        .iter()
        .any(|u| u.url.trim().eq_ignore_ascii_case(&domain_url))
    {
        out.push(EnrichmentSuggestion::new(
            contact.id,
            EnrichmentField::Website,
            domain_url,
            EnrichmentSource::DomainMetadata,
            80,
            now,
        ));
    }
    let missing_company = contact
        .company
        .as_deref()
        .is_none_or(|c| c.trim().is_empty());
    if missing_company && let Some(name) = meta.site_name.as_ref().or(meta.title.as_ref()) {
        out.push(EnrichmentSuggestion::new(
            contact.id,
            EnrichmentField::Company,
            name.clone(),
            EnrichmentSource::DomainMetadata,
            68,
            now,
        ));
    }
    out
}

/// Build the manual BYOK LinkedIn SERP query for `contact`.
#[must_use]
pub fn build_linkedin_search_query(contact: &CanonicalContact) -> String {
    let full_name = contact_display_name(contact);
    let org_hint = contact
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| extract_work_domain(contact));

    match org_hint {
        Some(org) if !full_name.is_empty() => {
            format!("\"{full_name}\" \"{org}\" site:linkedin.com/in")
        }
        _ if !full_name.is_empty() => format!("\"{full_name}\" site:linkedin.com/in"),
        _ => String::new(),
    }
}

/// Query the configured BYOK search provider for LinkedIn profile title/company suggestions.
pub async fn fetch_byok_search_suggestions(
    client: &reqwest::Client,
    config: &ByokSearchConfig,
    contact: &CanonicalContact,
    now: DateTime<Utc>,
) -> Result<Vec<EnrichmentSuggestion>, SyncError> {
    let Some(source) = config.provider.as_source() else {
        return Ok(Vec::new());
    };
    let query = build_linkedin_search_query(contact);
    if query.is_empty() {
        return Ok(Vec::new());
    }

    let payload: serde_json::Value = match config.provider {
        ByokSearchProvider::Disabled => return Ok(Vec::new()),
        ByokSearchProvider::Brave => {
            let api_key = config
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| SyncError::Auth("Brave Search API key is missing".to_owned()))?;
            let base = config
                .brave_base_url
                .as_deref()
                .unwrap_or(BRAVE_SEARCH_API_BASE)
                .trim_end_matches('/');
            crate::carddav::validate_carddav_transport_url(base)?;
            let resp = client
                .get(format!("{base}/res/v1/web/search"))
                .query(&[("q", query.as_str()), ("count", "3")])
                .header("X-Subscription-Token", api_key)
                .timeout(Duration::from_secs(ENRICHMENT_TIMEOUT_SECS))
                .send()
                .await
                .map_err(|e| SyncError::Http(format!("Brave Search request failed: {e}")))?;
            if !resp.status().is_success() {
                return Err(SyncError::Http(format!(
                    "Brave Search returned HTTP {}",
                    resp.status().as_u16()
                )));
            }
            resp.json()
                .await
                .map_err(|e| SyncError::Http(format!("failed decoding Brave Search JSON: {e}")))?
        }
        ByokSearchProvider::TinySearch => {
            let api_key = config
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| SyncError::Auth("TinySearch API key is missing".to_owned()))?;
            let base = config
                .tinysearch_base_url
                .as_deref()
                .unwrap_or(TINYSEARCH_API_BASE)
                .trim_end_matches('/');
            crate::carddav::validate_carddav_transport_url(base)?;
            let resp = client
                .get(format!("{base}/v1/search"))
                .query(&[("q", query.as_str()), ("limit", "3")])
                .bearer_auth(api_key)
                .timeout(Duration::from_secs(ENRICHMENT_TIMEOUT_SECS))
                .send()
                .await
                .map_err(|e| SyncError::Http(format!("TinySearch request failed: {e}")))?;
            if !resp.status().is_success() {
                return Err(SyncError::Http(format!(
                    "TinySearch returned HTTP {}",
                    resp.status().as_u16()
                )));
            }
            resp.json()
                .await
                .map_err(|e| SyncError::Http(format!("failed decoding TinySearch JSON: {e}")))?
        }
        ByokSearchProvider::SearXng => {
            let base = config
                .searxng_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| SyncError::Http("SearXNG base URL is not configured".to_owned()))?
                .trim_end_matches('/');
            let resp = client
                .get(format!("{base}/search"))
                .query(&[("q", query.as_str()), ("format", "json")])
                .timeout(Duration::from_secs(ENRICHMENT_TIMEOUT_SECS))
                .send()
                .await
                .map_err(|e| SyncError::Http(format!("SearXNG request failed: {e}")))?;
            if !resp.status().is_success() {
                return Err(SyncError::Http(format!(
                    "SearXNG returned HTTP {}",
                    resp.status().as_u16()
                )));
            }
            resp.json()
                .await
                .map_err(|e| SyncError::Http(format!("failed decoding SearXNG JSON: {e}")))?
        }
    };

    let results = match config.provider {
        ByokSearchProvider::Brave => payload
            .get("web")
            .and_then(|w| w.get("results"))
            .and_then(|r| r.as_array()),
        ByokSearchProvider::TinySearch | ByokSearchProvider::SearXng => {
            payload.get("results").and_then(|r| r.as_array())
        }
        ByokSearchProvider::Disabled => None,
    };

    let mut suggestions = Vec::new();
    let Some(items) = results else {
        return Ok(suggestions);
    };

    for item in items.iter().take(3) {
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let url = item.get("url").and_then(|v| v.as_str()).unwrap_or_default();
        let snippet = item
            .get("description")
            .or_else(|| item.get("content"))
            .or_else(|| item.get("snippet"))
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        for (field, value, confidence) in parse_linkedin_serp_result(title, url, snippet) {
            suggestions.push(EnrichmentSuggestion::new(
                contact.id, field, value, source, confidence, now,
            ));
        }
    }
    Ok(suggestions)
}

fn extract_title_tag(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let open_idx = lower.find("<title")?;
    let after_open = html.get(open_idx..)?;
    let close_bracket = after_open.find('>')?;
    let inner = after_open.get(close_bracket + 1..)?;
    let inner_lower = inner.to_ascii_lowercase();
    let end_idx = inner_lower.find("</title>")?;
    let raw = inner.get(..end_idx)?.trim();
    non_empty_trimmed(Some(raw))
}

fn extract_meta_content(html: &str, property_name: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let target = property_name.to_ascii_lowercase();
    let mut offset = 0;
    while let Some(rel) = lower.get(offset..).and_then(|s| s.find("<meta")) {
        let start = offset + rel;
        let Some(end_rel) = lower.get(start..).and_then(|s| s.find('>')) else {
            break;
        };
        let tag = html.get(start..start + end_rel + 1).unwrap_or_default();
        let prop = extract_html_attr(tag, "property").or_else(|| extract_html_attr(tag, "name"));
        if prop.is_some_and(|p| p.eq_ignore_ascii_case(&target))
            && let Some(content) = extract_html_attr(tag, "content")
        {
            return non_empty_trimmed(Some(&content));
        }
        offset = start + end_rel + 1;
    }
    None
}

fn extract_icon_href(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut offset = 0;
    while let Some(rel) = lower.get(offset..).and_then(|s| s.find("<link")) {
        let start = offset + rel;
        let Some(end_rel) = lower.get(start..).and_then(|s| s.find('>')) else {
            break;
        };
        let tag = html.get(start..start + end_rel + 1).unwrap_or_default();
        let rel_attr = extract_html_attr(tag, "rel")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if rel_attr.contains("icon")
            && let Some(href) = extract_html_attr(tag, "href")
        {
            return non_empty_trimmed(Some(&href));
        }
        offset = start + end_rel + 1;
    }
    None
}

fn extract_html_attr(tag: &str, attr_name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = attr_name.to_ascii_lowercase();
    let mut offset = 0;
    while let Some(rel) = lower.get(offset..).and_then(|s| s.find(&needle)) {
        let pos = offset + rel;
        let prev = if pos == 0 {
            ' '
        } else {
            lower
                .get(..pos)
                .and_then(|s| s.chars().next_back())
                .unwrap_or(' ')
        };
        if !prev.is_ascii_whitespace() && prev != '<' {
            offset = pos + needle.len();
            continue;
        }
        let rest = tag.get(pos + needle.len()..)?;
        let rest_trimmed = rest.trim_start();
        let Some(after_eq) = rest_trimmed.strip_prefix('=') else {
            offset = pos + needle.len();
            continue;
        };
        let val_start = after_eq.trim_start();
        if let Some(quoted) = val_start.strip_prefix('"') {
            let end = quoted.find('"')?;
            return Some(quoted[..end].to_owned());
        }
        if let Some(quoted) = val_start.strip_prefix('\'') {
            let end = quoted.find('\'')?;
            return Some(quoted[..end].to_owned());
        }
        let end = val_start
            .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
            .unwrap_or(val_start.len());
        return Some(val_start[..end].to_owned());
    }
    None
}
