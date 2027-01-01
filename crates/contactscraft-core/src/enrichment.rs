//! Zero-cost contact enrichment models, consumer-domain filtering, cross-contact domain
//! propagation, LinkedIn SERP title parsing, and safe suggestion application.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::{AddressEntry, CanonicalContact, UrlEntry};

/// Consumer email domains excluded from cross-contact company/address propagation.
const CONSUMER_EMAIL_DOMAINS: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "icloud.com",
    "me.com",
    "mac.com",
    "outlook.com",
    "hotmail.com",
    "live.com",
    "msn.com",
    "yahoo.com",
    "ymail.com",
    "aol.com",
    "proton.me",
    "protonmail.com",
    "pm.me",
    "fastmail.com",
    "gmx.com",
    "gmx.net",
    "mail.com",
    "zoho.com",
    "yandex.com",
    "hey.com",
    "tutanota.com",
    "tuta.io",
    "tuta.com",
    "comcast.net",
    "verizon.net",
    "att.net",
    "sbcglobal.net",
    "cox.net",
];

/// Canonical contact field targeted by an [`EnrichmentSuggestion`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnrichmentField {
    Company,
    Title,
    WorkAddress,
    Website,
    LinkedInUrl,
    AvatarUrl,
    DisplayName,
}

impl EnrichmentField {
    /// Stable lowercase identifier used in SQLite and JSON APIs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Company => "company",
            Self::Title => "title",
            Self::WorkAddress => "work_address",
            Self::Website => "website",
            Self::LinkedInUrl => "linkedin_url",
            Self::AvatarUrl => "avatar_url",
            Self::DisplayName => "display_name",
        }
    }

    /// Parse a persisted field identifier back into an [`EnrichmentField`].
    #[must_use]
    pub fn from_str_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "company" => Some(Self::Company),
            "title" => Some(Self::Title),
            "work_address" | "workaddress" => Some(Self::WorkAddress),
            "website" => Some(Self::Website),
            "linkedin_url" | "linkedinurl" | "linkedin" => Some(Self::LinkedInUrl),
            "avatar_url" | "avatarurl" | "avatar" | "photo" => Some(Self::AvatarUrl),
            "display_name" | "displayname" | "name" => Some(Self::DisplayName),
            _ => None,
        }
    }

    /// Human-readable field label for UI ghost chips.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Company => "Company",
            Self::Title => "Title",
            Self::WorkAddress => "Work Address",
            Self::Website => "Website",
            Self::LinkedInUrl => "LinkedIn",
            Self::AvatarUrl => "Photo URL",
            Self::DisplayName => "Name",
        }
    }
}

/// Origin source that produced an [`EnrichmentSuggestion`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnrichmentSource {
    DomainPropagation,
    DomainMetadata,
    Gravatar,
    BraveSearch,
    TinySearch,
    SearXng,
}

impl EnrichmentSource {
    /// Stable lowercase identifier used in SQLite and JSON APIs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DomainPropagation => "domain_propagation",
            Self::DomainMetadata => "domain_metadata",
            Self::Gravatar => "gravatar",
            Self::BraveSearch => "brave_search",
            Self::TinySearch => "tiny_search",
            Self::SearXng => "searxng",
        }
    }

    /// Parse a persisted source identifier back into an [`EnrichmentSource`].
    #[must_use]
    pub fn from_str_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "domain_propagation" => Some(Self::DomainPropagation),
            "domain_metadata" => Some(Self::DomainMetadata),
            "gravatar" => Some(Self::Gravatar),
            "brave_search" | "brave" => Some(Self::BraveSearch),
            "tiny_search" | "tinysearch" => Some(Self::TinySearch),
            "searxng" => Some(Self::SearXng),
            _ => None,
        }
    }

    /// Compact source pill label for UI ghost chips.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DomainPropagation => "Domain",
            Self::DomainMetadata => "Web",
            Self::Gravatar => "Gravatar",
            Self::BraveSearch => "Brave",
            Self::TinySearch => "TinySearch",
            Self::SearXng => "SearXNG",
        }
    }
}

/// Lifecycle state of an [`EnrichmentSuggestion`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnrichmentStatus {
    #[default]
    Pending,
    Accepted,
    Dismissed,
}

impl EnrichmentStatus {
    /// Stable lowercase identifier used in SQLite and JSON APIs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::Dismissed => "dismissed",
        }
    }

    /// Parse a persisted status identifier back into an [`EnrichmentStatus`].
    #[must_use]
    pub fn from_str_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Some(Self::Pending),
            "accepted" => Some(Self::Accepted),
            "dismissed" => Some(Self::Dismissed),
            _ => None,
        }
    }
}

/// Optional user-supplied free-tier search provider for manual enrichment lookups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ByokSearchProvider {
    #[default]
    Disabled,
    Brave,
    TinySearch,
    SearXng,
}

impl ByokSearchProvider {
    /// Stable slug stored in `AppPrefs`.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Brave => "brave",
            Self::TinySearch => "tinysearch",
            Self::SearXng => "searxng",
        }
    }

    /// Parse a slug from `AppPrefs` or CLI config.
    #[must_use]
    pub fn from_slug(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "brave" | "brave_search" => Self::Brave,
            "tinysearch" | "tiny_search" => Self::TinySearch,
            "searxng" => Self::SearXng,
            _ => Self::Disabled,
        }
    }

    /// Display label for Settings dropdowns.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Brave => "Brave Search API",
            Self::TinySearch => "TinySearch",
            Self::SearXng => "SearXNG",
        }
    }

    /// Corresponding [`EnrichmentSource`] for active search providers.
    #[must_use]
    pub const fn as_source(self) -> Option<EnrichmentSource> {
        match self {
            Self::Disabled => None,
            Self::Brave => Some(EnrichmentSource::BraveSearch),
            Self::TinySearch => Some(EnrichmentSource::TinySearch),
            Self::SearXng => Some(EnrichmentSource::SearXng),
        }
    }
}

/// Non-destructive contact enrichment proposal stored outside canonical contacts until approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrichmentSuggestion {
    pub id: Uuid,
    pub contact_id: Uuid,
    pub field: EnrichmentField,
    pub suggested_value: String,
    pub source: EnrichmentSource,
    pub confidence: u8,
    pub fetched_at: DateTime<Utc>,
    #[serde(default)]
    pub status: EnrichmentStatus,
}

impl EnrichmentSuggestion {
    /// Construct a new pending [`EnrichmentSuggestion`].
    #[must_use]
    pub fn new(
        contact_id: Uuid,
        field: EnrichmentField,
        suggested_value: impl Into<String>,
        source: EnrichmentSource,
        confidence: u8,
        fetched_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            contact_id,
            field,
            suggested_value: suggested_value.into(),
            source,
            confidence,
            fetched_at,
            status: EnrichmentStatus::Pending,
        }
    }

    /// Case-insensitive deduplication key preventing re-suggestion of pending, accepted,
    /// or dismissed values.
    #[must_use]
    pub fn dedupe_key(&self) -> (Uuid, EnrichmentField, String) {
        (
            self.contact_id,
            self.field,
            self.suggested_value.trim().to_ascii_lowercase(),
        )
    }
}

/// Return `true` when `domain` belongs to a common free/consumer email provider.
#[must_use]
pub fn is_consumer_email_domain(domain: &str) -> bool {
    let cleaned = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if cleaned.is_empty() {
        return true;
    }
    CONSUMER_EMAIL_DOMAINS.contains(&cleaned.as_str())
}

/// Extract the first non-consumer email domain (lowercased) from `contact`.
#[must_use]
pub fn extract_work_domain(contact: &CanonicalContact) -> Option<String> {
    for entry in &contact.emails {
        let email = entry.email.trim();
        let Some((_, domain_raw)) = email.rsplit_once('@') else {
            continue;
        };
        let domain = domain_raw.trim().trim_end_matches('.').to_ascii_lowercase();
        if !domain.is_empty() && domain.contains('.') && !is_consumer_email_domain(&domain) {
            return Some(domain);
        }
    }
    None
}

fn address_display_string(addr: &AddressEntry) -> Option<String> {
    if let Some(formatted) = addr.formatted.as_deref() {
        let trimmed = formatted.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let mut parts = Vec::new();
    for raw in [
        addr.street.as_deref(),
        addr.city.as_deref(),
        addr.state.as_deref(),
        addr.zip.as_deref(),
        addr.country.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

fn most_common_value(values: &[String]) -> Option<String> {
    let mut counts: BTreeMap<String, (usize, String)> = BTreeMap::new();
    for val in values {
        let trimmed = val.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_ascii_lowercase();
        let entry = counts.entry(key).or_insert_with(|| (0, trimmed.to_owned()));
        entry.0 += 1;
    }
    counts
        .into_values()
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)))
        .map(|(_, value)| value)
}

/// Infer missing `Company` and `WorkAddress` fields across contacts sharing a non-consumer
/// email domain.
#[must_use]
pub fn generate_domain_propagation_suggestions(
    contacts: &[CanonicalContact],
    now: DateTime<Utc>,
) -> Vec<EnrichmentSuggestion> {
    let mut by_domain: BTreeMap<String, Vec<&CanonicalContact>> = BTreeMap::new();
    for contact in contacts {
        if let Some(domain) = extract_work_domain(contact) {
            by_domain.entry(domain).or_default().push(contact);
        }
    }

    let mut suggestions = Vec::new();
    for peers in by_domain.into_values() {
        if peers.len() < 2 {
            continue;
        }

        let companies: Vec<String> = peers
            .iter()
            .filter_map(|c| c.company.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let best_company = most_common_value(&companies);

        let addresses: Vec<String> = peers
            .iter()
            .filter_map(|c| {
                c.addresses
                    .iter()
                    .find(|a| {
                        a.label.eq_ignore_ascii_case("work")
                            || a.label.eq_ignore_ascii_case("business")
                    })
                    .and_then(address_display_string)
            })
            .collect();
        let best_address = most_common_value(&addresses);

        for contact in peers {
            let missing_company = contact
                .company
                .as_deref()
                .is_none_or(|c| c.trim().is_empty());
            if missing_company && let Some(ref company) = best_company {
                suggestions.push(EnrichmentSuggestion::new(
                    contact.id,
                    EnrichmentField::Company,
                    company.clone(),
                    EnrichmentSource::DomainPropagation,
                    85,
                    now,
                ));
            }
            if contact.addresses.is_empty()
                && let Some(ref addr) = best_address
            {
                suggestions.push(EnrichmentSuggestion::new(
                    contact.id,
                    EnrichmentField::WorkAddress,
                    addr.clone(),
                    EnrichmentSource::DomainPropagation,
                    75,
                    now,
                ));
            }
        }
    }
    suggestions
}

fn normalize_linkedin_profile_url(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    let lower = trimmed.to_ascii_lowercase();
    let marker = "linkedin.com/in/";
    let idx = lower.find(marker)?;
    let rest = &trimmed[idx + marker.len()..];
    let slug = rest
        .split(['?', '#', '/'])
        .next()
        .unwrap_or_default()
        .trim();
    if slug.is_empty() {
        return None;
    }
    Some(format!("https://www.linkedin.com/in/{slug}"))
}

fn strip_linkedin_suffix(title: &str) -> &str {
    let trimmed = title.trim();
    for suffix in ["| LinkedIn", "- LinkedIn", "– LinkedIn", "— LinkedIn"] {
        if let Some(stripped) = trimmed.strip_suffix(suffix) {
            return stripped.trim();
        }
    }
    trimmed
}

fn split_title_and_company(segment: &str) -> Option<(String, String)> {
    let cleaned = segment.trim();
    for sep in [" at ", " @ "] {
        if let Some((title, company)) = cleaned.split_once(sep) {
            let t = title.trim();
            let c = company.trim();
            if !t.is_empty() && !c.is_empty() {
                return Some((t.to_owned(), c.to_owned()));
            }
        }
    }
    None
}

/// Parse a LinkedIn search result (`title`, `url`, `snippet`) into candidate enrichment tuples
/// `(field, value, confidence)`.
#[must_use]
pub fn parse_linkedin_serp_result(
    title: &str,
    url: &str,
    snippet: &str,
) -> Vec<(EnrichmentField, String, u8)> {
    let mut out = Vec::new();
    let Some(canonical_url) = normalize_linkedin_profile_url(url) else {
        return out;
    };
    out.push((EnrichmentField::LinkedInUrl, canonical_url, 90));

    let mut parsed_title: Option<String> = None;
    let mut parsed_company: Option<String> = None;

    let base_title = strip_linkedin_suffix(title);
    let mut parts: Vec<&str> = Vec::new();
    for segment in base_title.split(['|', '–', '—']) {
        for sub in segment.split(" - ") {
            let trimmed = sub.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed);
            }
        }
    }

    if parts.len() >= 3 {
        let role = parts[1];
        let org = parts[2];
        if !role.is_empty() {
            parsed_title = Some(role.to_owned());
        }
        if !org.is_empty() && !org.eq_ignore_ascii_case("linkedin") {
            parsed_company = Some(org.to_owned());
        }
    } else if parts.len() == 2 {
        if let Some((t, c)) = split_title_and_company(parts[1]) {
            parsed_title = Some(t);
            parsed_company = Some(c);
        } else if !parts[1].is_empty() && !parts[1].eq_ignore_ascii_case("linkedin") {
            parsed_title = Some(parts[1].to_owned());
        }
    }

    if parsed_title.is_none() || parsed_company.is_none() {
        for chunk in snippet.split(['·', '•', '|', '.', '\n']) {
            if let Some((t, c)) = split_title_and_company(chunk) {
                if parsed_title.is_none() {
                    parsed_title = Some(t);
                }
                if parsed_company.is_none() {
                    parsed_company = Some(c);
                }
                break;
            }
        }
    }

    if let Some(t) = parsed_title {
        out.push((EnrichmentField::Title, t, 80));
    }
    if let Some(c) = parsed_company {
        out.push((EnrichmentField::Company, c, 78));
    }
    out
}

fn push_unique_url(contact: &mut CanonicalContact, label: &str, url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return false;
    }
    if contact
        .urls
        .iter()
        .any(|u| u.url.trim().eq_ignore_ascii_case(trimmed))
    {
        return false;
    }
    contact.urls.push(UrlEntry {
        label: label.to_owned(),
        url: trimmed.to_owned(),
    });
    true
}

/// Apply an accepted [`EnrichmentSuggestion`] to `contact`. Returns `true` if `contact` changed.
pub fn apply_enrichment_suggestion(
    contact: &mut CanonicalContact,
    suggestion: &EnrichmentSuggestion,
) -> bool {
    let value = suggestion.suggested_value.trim();
    if value.is_empty() {
        return false;
    }
    match suggestion.field {
        EnrichmentField::Company => {
            if contact
                .company
                .as_deref()
                .is_some_and(|c| c.trim().eq_ignore_ascii_case(value))
            {
                return false;
            }
            contact.company = Some(value.to_owned());
            true
        }
        EnrichmentField::Title => {
            if contact
                .title
                .as_deref()
                .is_some_and(|t| t.trim().eq_ignore_ascii_case(value))
            {
                return false;
            }
            contact.title = Some(value.to_owned());
            true
        }
        EnrichmentField::WorkAddress => {
            let exists = contact
                .addresses
                .iter()
                .any(|a| address_display_string(a).is_some_and(|d| d.eq_ignore_ascii_case(value)));
            if exists {
                return false;
            }
            contact.addresses.push(AddressEntry {
                label: "Work".to_owned(),
                formatted: Some(value.to_owned()),
                ..AddressEntry::default()
            });
            true
        }
        EnrichmentField::Website => push_unique_url(contact, "Work", value),
        EnrichmentField::LinkedInUrl => push_unique_url(contact, "LinkedIn", value),
        EnrichmentField::AvatarUrl => push_unique_url(contact, "Photo", value),
        EnrichmentField::DisplayName => {
            if !contact.first_name.trim().is_empty() || !contact.last_name.trim().is_empty() {
                return false;
            }
            let mut parts = value.split_whitespace();
            let first = parts.next().unwrap_or_default().to_owned();
            let rest = parts.collect::<Vec<_>>().join(" ");
            if first.is_empty() {
                return false;
            }
            contact.first_name = first;
            contact.last_name = rest;
            true
        }
    }
}
