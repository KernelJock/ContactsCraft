//! Google People API connector enforcing ETag source filtering, batch dedup,
//! HTTP status checking on batchDelete, 429 backoff, and photo loop protection.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use contactscraft_core::{
    AddressEntry, CanonicalContact, EmailEntry, PhoneEntry, ProviderKind, ProviderLink,
    normalize_email, normalize_phone_e164, phone_match_keys,
};
use serde_json::{Value, json};

use crate::log::{sync_log_error, sync_log_info, sync_log_warn};
use crate::oauth::build_sync_http_client;
use crate::photo::compute_photo_sha256;
use crate::types::{
    BoxFuture, ProviderClient, ProviderCredentials, PullResult, PushBatchItem, PushResult,
    RemoteContactRecord, RemoteGroupRecord, SyncError,
};

/// Default Google People API v1 base URL.
pub const GOOGLE_PEOPLE_API_BASE: &str = "https://people.googleapis.com/v1";

/// Batch size limits documented by Google People API.
pub const GOOGLE_BATCH_CREATE_CHUNK_SIZE: usize = 200;
pub const GOOGLE_BATCH_UPDATE_CHUNK_SIZE: usize = 200;
pub const GOOGLE_BATCH_GET_CHUNK_SIZE: usize = 50;
pub const GOOGLE_BATCH_DELETE_CHUNK_SIZE: usize = 500;
const PHOTO_DOWNLOAD_CONCURRENCY: usize = 8;
const GOOGLE_MAX_PHOTOS_PER_SYNC: usize = 20;
const GOOGLE_MAX_PHOTO_BYTES: u64 = 10 * 1024 * 1024;
const GOOGLE_MAX_SYNC_PAGES: usize = 500;
const GOOGLE_MAX_GROUP_MEMBERS_CHUNK: usize = 1000;
const GOOGLE_METADATA_KEY: &str = "google_contact_metadata";

/// Person fields requested during `connections.list`.
pub const GOOGLE_PERSON_FIELDS: &str = "names,nicknames,emailAddresses,phoneNumbers,organizations,addresses,biographies,birthdays,photos,memberships,metadata";

const SYSTEM_GROUPS: &[&str] = &[
    "contactGroups/myContacts",
    "contactGroups/starred",
    "contactGroups/all",
    "contactGroups/friends",
    "contactGroups/family",
    "contactGroups/coworkers",
    "contactGroups/blocked",
    "contactGroups/chatBuddies",
    "contactGroups/chatContacts",
];

/// Return `true` if the Google contactGroup resource name is a system group.
#[must_use]
pub fn is_system_group_resource(resource_name: &str) -> bool {
    SYSTEM_GROUPS.contains(&resource_name.trim())
}

/// Extract ETag strictly from `metadata.sources[]` entries with `type == "CONTACT"`.
#[must_use]
pub fn extract_google_contact_source_etag(person: &Value) -> Option<String> {
    let sources = person.get("metadata")?.get("sources")?.as_array()?;
    for src in sources {
        let src_type = src.get("type").and_then(Value::as_str).unwrap_or("");
        if src_type.eq_ignore_ascii_case("CONTACT")
            && let Some(etag) = src.get("etag").and_then(Value::as_str)
            && !etag.trim().is_empty()
        {
            return Some(etag.trim().to_owned());
        }
    }
    None
}

/// Extract the best ETag for a Google Person payload: prefer top-level `person.etag`,
/// falling back to the `type == "CONTACT"` entry in `metadata.sources`.
#[must_use]
pub fn extract_google_person_etag(person: &Value) -> Option<String> {
    if let Some(etag) = person
        .get("etag")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(etag.to_owned());
    }
    extract_google_contact_source_etag(person)
}

/// Filter a Google Person payload's `metadata.sources` strictly to `type == "CONTACT"`
/// entries so read-only `PROFILE` / `DOMAIN_PROFILE` sources are never sent back on update.
#[must_use]
pub fn sanitize_google_contact_metadata(person: &Value) -> Option<Value> {
    let sources = person.get("metadata")?.get("sources")?.as_array()?;
    let contact_sources: Vec<Value> = sources
        .iter()
        .filter(|src| {
            src.get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("CONTACT"))
        })
        .cloned()
        .collect();
    if contact_sources.is_empty() {
        None
    } else {
        Some(json!({ "sources": contact_sources }))
    }
}

fn parse_stored_google_metadata(raw: &str) -> Option<Value> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let wrapped = json!({ "metadata": parsed });
    sanitize_google_contact_metadata(&wrapped)
}

fn apply_google_etag_and_metadata(
    person: &mut Value,
    etag: Option<&str>,
    metadata: Option<&Value>,
) {
    let Some(obj) = person.as_object_mut() else {
        return;
    };
    let clean_meta = metadata
        .map(|m| json!({ "metadata": m }))
        .and_then(|w| sanitize_google_contact_metadata(&w));
    obj.remove("metadata");
    let clean_etag = etag
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            clean_meta
                .as_ref()
                .and_then(|m| extract_google_contact_source_etag(&json!({ "metadata": m })))
        });
    if let Some(et) = clean_etag {
        obj.insert("etag".to_owned(), json!(et));
    }
    if let Some(meta) = clean_meta {
        obj.insert("metadata".to_owned(), meta);
    }
}

/// Parse a Google People API `person` JSON object into a `RemoteContactRecord`.
#[must_use]
pub fn person_json_to_record(person: &Value) -> Option<RemoteContactRecord> {
    let remote_id = person.get("resourceName")?.as_str()?.trim().to_owned();
    if remote_id.is_empty() {
        return None;
    }
    let deleted = person
        .get("metadata")
        .and_then(|m| m.get("deleted"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let etag = extract_google_person_etag(person);
    let contact_meta = sanitize_google_contact_metadata(person);

    let (first_name, last_name) = person
        .get("names")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .map(|n| {
            (
                n.get("givenName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                n.get("familyName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            )
        })
        .unwrap_or_default();

    let nick_name = person
        .get("nicknames")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|n| n.get("value"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    let (company, title) = person
        .get("organizations")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .map(|o| {
            (
                o.get("name").and_then(Value::as_str).map(str::to_owned),
                o.get("title").and_then(Value::as_str).map(str::to_owned),
            )
        })
        .unwrap_or((None, None));

    let emails = person
        .get("emailAddresses")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|e| {
                    let val = e.get("value")?.as_str()?.trim();
                    if val.is_empty() {
                        return None;
                    }
                    let label = e.get("type").and_then(Value::as_str).unwrap_or("Other");
                    Some(EmailEntry {
                        label: label.to_owned(),
                        email: val.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let phones = person
        .get("phoneNumbers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|p| {
                    let val = p.get("value")?.as_str()?.trim();
                    if val.is_empty() {
                        return None;
                    }
                    let label = p.get("type").and_then(Value::as_str).unwrap_or("Mobile");
                    Some(PhoneEntry {
                        label: label.to_owned(),
                        number: val.to_owned(),
                        country_code: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let addresses = person
        .get("addresses")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|a| AddressEntry {
                    label: a
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("Other")
                        .to_owned(),
                    street: a
                        .get("streetAddress")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    city: a.get("city").and_then(Value::as_str).map(str::to_owned),
                    state: a.get("region").and_then(Value::as_str).map(str::to_owned),
                    zip: a
                        .get("postalCode")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    country: a.get("country").and_then(Value::as_str).map(str::to_owned),
                    formatted: a
                        .get("formattedValue")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
                .collect()
        })
        .unwrap_or_default();

    let notes = person
        .get("biographies")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|b| b.get("value"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    let birthday = person
        .get("birthdays")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|b| b.get("date"))
        .and_then(|d| {
            let m = d.get("month").and_then(Value::as_u64)?;
            let day = d.get("day").and_then(Value::as_u64)?;
            match d.get("year").and_then(Value::as_u64) {
                Some(y) if y > 0 => Some(format!("{y:04}-{m:02}-{day:02}")),
                _ => Some(format!("--{m:02}-{day:02}")),
            }
        });

    let group_refs = person
        .get("memberships")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| {
                    m.get("contactGroupMembership")
                        .and_then(|g| g.get("contactGroupResourceName"))
                        .and_then(Value::as_str)
                        .filter(|rn| !is_system_group_resource(rn))
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();

    let mut metadata = BTreeMap::new();
    if let Some(meta) = contact_meta {
        metadata.insert(GOOGLE_METADATA_KEY.to_owned(), meta.to_string());
    }
    if let Some(photo_url) = person
        .get("photos")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter().find(|p| {
                !p.get("default").and_then(Value::as_bool).unwrap_or(false)
                    && p.get("url")
                        .and_then(Value::as_str)
                        .is_some_and(|u| !u.is_empty())
            })
        })
        .and_then(|p| p.get("url"))
        .and_then(Value::as_str)
    {
        metadata.insert("photo_url".to_owned(), photo_url.to_owned());
    }

    Some(RemoteContactRecord {
        provider: Some(ProviderKind::Google),
        remote_id,
        etag,
        deleted,
        first_name,
        last_name,
        nick_name,
        company,
        title,
        emails,
        phones,
        addresses,
        birthday,
        notes,
        group_refs,
        metadata,
        ..RemoteContactRecord::default()
    })
}

fn clean_google_type(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-'))
        .collect();
    let lower = cleaned.trim().to_ascii_lowercase();
    if lower.is_empty() {
        None
    } else if lower == "cell" {
        Some("mobile".to_owned())
    } else {
        Some(lower.chars().take(32).collect())
    }
}

/// Serialize a `CanonicalContact` into a sanitized Google People API `person` JSON payload.
/// Strips empty entries and never emits `null` subfields.
#[must_use]
pub fn canonical_to_google_person_payload(contact: &CanonicalContact, etag: Option<&str>) -> Value {
    let mut body = serde_json::Map::new();

    let first = contact.first_name.trim();
    let last = contact.last_name.trim();
    if !first.is_empty() || !last.is_empty() {
        let mut name_obj = serde_json::Map::new();
        if !first.is_empty() {
            name_obj.insert("givenName".to_owned(), json!(first));
        }
        if !last.is_empty() {
            name_obj.insert("familyName".to_owned(), json!(last));
        }
        body.insert(
            "names".to_owned(),
            Value::Array(vec![Value::Object(name_obj)]),
        );
    }

    let emails: Vec<Value> = contact
        .emails
        .iter()
        .filter_map(|e| {
            let val = e.email.trim();
            if val.is_empty() {
                return None;
            }
            let mut obj = serde_json::Map::new();
            obj.insert("value".to_owned(), json!(val));
            if let Some(t) = clean_google_type(&e.label) {
                obj.insert("type".to_owned(), json!(t));
            }
            Some(Value::Object(obj))
        })
        .collect();
    if !emails.is_empty() {
        body.insert("emailAddresses".to_owned(), Value::Array(emails));
    }

    let phones: Vec<Value> = contact
        .phones
        .iter()
        .filter_map(|p| {
            let raw = p.number.trim();
            if raw.is_empty() {
                return None;
            }
            let normalized = normalize_phone_e164(raw, p.country_code.as_deref());
            if normalized.trim().is_empty() {
                return None;
            }
            let mut obj = serde_json::Map::new();
            obj.insert("value".to_owned(), json!(normalized));
            if let Some(t) = clean_google_type(&p.label) {
                obj.insert("type".to_owned(), json!(t));
            }
            Some(Value::Object(obj))
        })
        .collect();
    if !phones.is_empty() {
        body.insert("phoneNumbers".to_owned(), Value::Array(phones));
    }

    let addresses: Vec<Value> = contact
        .addresses
        .iter()
        .filter_map(|a| {
            let mut obj = serde_json::Map::new();
            for (key, val) in [
                ("streetAddress", a.street.as_deref()),
                ("city", a.city.as_deref()),
                ("region", a.state.as_deref()),
                ("postalCode", a.zip.as_deref()),
                ("country", a.country.as_deref()),
            ] {
                if let Some(s) = val.map(str::trim).filter(|s| !s.is_empty()) {
                    obj.insert(key.to_owned(), json!(s));
                }
            }
            if obj.is_empty() {
                return None;
            }
            if let Some(t) = clean_google_type(&a.label) {
                obj.insert("type".to_owned(), json!(t));
            }
            Some(Value::Object(obj))
        })
        .collect();
    if !addresses.is_empty() {
        body.insert("addresses".to_owned(), Value::Array(addresses));
    }

    if let Some(nick) = contact
        .nick_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body.insert("nicknames".to_owned(), json!([{ "value": nick }]));
    }
    let company = contact
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let title = contact
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if company.is_some() || title.is_some() {
        let mut org = serde_json::Map::new();
        if let Some(c) = company {
            org.insert("name".to_owned(), json!(c));
        }
        if let Some(t) = title {
            org.insert("title".to_owned(), json!(t));
        }
        body.insert(
            "organizations".to_owned(),
            Value::Array(vec![Value::Object(org)]),
        );
    }
    if let Some(notes) = contact
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body.insert(
            "biographies".to_owned(),
            json!([{ "value": notes, "contentType": "TEXT_PLAIN" }]),
        );
    }
    if let Some(bday) = contact.birthday.as_deref()
        && let Some(date_obj) = parse_google_birthday(bday)
    {
        body.insert("birthdays".to_owned(), json!([{ "date": date_obj }]));
    }
    if let Some(et) = etag.map(str::trim).filter(|s| !s.is_empty()) {
        body.insert("etag".to_owned(), json!(et));
    }
    Value::Object(body)
}

fn parse_google_birthday(bday: &str) -> Option<Value> {
    let trimmed = bday.trim();
    if let Some(rest) = trimmed.strip_prefix("--") {
        let (m, d) = rest.split_once('-')?;
        let month = m.parse::<u32>().ok()?;
        let day = d.parse::<u32>().ok()?;
        chrono::NaiveDate::from_ymd_opt(2000, month, day)?;
        return Some(json!({ "month": month, "day": day }));
    }
    let parts: Vec<&str> = trimmed.split('-').collect();
    if parts.len() == 3 {
        let year = parts[0].parse::<i32>().ok()?;
        let month = parts[1].parse::<u32>().ok()?;
        let day = parts[2].parse::<u32>().ok()?;
        if year <= 0 {
            return None;
        }
        chrono::NaiveDate::from_ymd_opt(year, month, day)?;
        return Some(json!({ "year": year, "month": month, "day": day }));
    }
    None
}

fn extract_google_field_violations(err_obj: &Value) -> Vec<String> {
    let mut parts = Vec::new();
    let Some(details) = err_obj.get("details").and_then(Value::as_array) else {
        return parts;
    };
    for item in details {
        let Some(violations) = item.get("fieldViolations").and_then(Value::as_array) else {
            continue;
        };
        for fv in violations {
            let fld = fv.get("field").and_then(Value::as_str).unwrap_or("").trim();
            let desc = fv
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if !fld.is_empty() && !desc.is_empty() {
                parts.push(format!("{fld}: {desc}"));
            } else if !fld.is_empty() {
                parts.push(fld.to_owned());
            } else if !desc.is_empty() {
                parts.push(desc.to_owned());
            }
            if parts.len() >= 3 {
                return parts;
            }
        }
    }
    parts
}

fn is_stale_etag_error(msg: &str) -> bool {
    let has_status =
        msg.contains("HTTP 400") || msg.contains("HTTP 409") || msg.contains("HTTP 412");
    if !has_status {
        return false;
    }
    let low = msg.to_ascii_lowercase();
    ["etag", "precondition", "out of date", "must be set"]
        .iter()
        .any(|tok| low.contains(tok))
}

async fn format_google_http_error(op: &str, resp: reqwest::Response) -> SyncError {
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    let mut api_status = String::new();
    let parsed_msg = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| {
            let err_obj = v.get("error")?;
            if let Some(st) = err_obj.get("status").and_then(Value::as_str) {
                api_status = st.trim().to_owned();
            }
            let msg = err_obj
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let violations = extract_google_field_violations(err_obj);
            if !msg.is_empty() && !violations.is_empty() {
                Some(format!("{msg} ({})", violations.join("; ")))
            } else if !msg.is_empty() {
                Some(msg.to_owned())
            } else if !violations.is_empty() {
                Some(violations.join("; "))
            } else {
                None
            }
        })
        .filter(|s| !s.trim().is_empty());
    let detail = parsed_msg
        .unwrap_or_else(|| text.trim().to_owned())
        .chars()
        .take(600)
        .collect::<String>();
    let status_part = if api_status.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status} {api_status}")
    };
    if detail.is_empty() {
        SyncError::Http(format!("Google {op} {status_part}"))
    } else {
        SyncError::Http(format!("Google {op} {status_part}: {detail}"))
    }
}

fn normalize_resource_name(rn: &str) -> String {
    let trimmed = rn.trim();
    if trimmed.starts_with("people/") {
        trimmed.to_owned()
    } else {
        format!("people/{trimmed}")
    }
}

fn encode_resource_name_path(rn: &str) -> String {
    rn.trim_matches('/')
        .split('/')
        .map(|seg| {
            let mut out = String::with_capacity(seg.len());
            for byte in seg.bytes() {
                let safe =
                    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
                if safe {
                    out.push(byte as char);
                } else {
                    out.push_str(&format!("%{byte:02X}"));
                }
            }
            out
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn is_allowed_photo_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw.trim()) else {
        return false;
    };
    match parsed.scheme() {
        "https" => true,
        "http" => {
            matches!(
                parsed.host_str(),
                Some("localhost") | Some("127.0.0.1") | Some("::1") | Some("[::1]")
            )
        }
        _ => false,
    }
}

/// Match an unlinked canonical contact against existing Google connections by normalized email,
/// last-10-digit phone, or normalized full name (when emails/phones do not conflict) to prevent
/// duplicate `batchCreateContacts`.
#[must_use]
pub fn find_existing_google_match(
    contact: &CanonicalContact,
    existing: &[RemoteContactRecord],
) -> Option<String> {
    let emails: HashSet<String> = contact
        .emails
        .iter()
        .map(|e| normalize_email(&e.email))
        .filter(|s| !s.is_empty())
        .collect();
    let phones: HashSet<String> = contact
        .phones
        .iter()
        .flat_map(|p| phone_match_keys(&p.number, p.country_code.as_deref()))
        .collect();
    let full_name = format!("{} {}", contact.first_name.trim(), contact.last_name.trim())
        .trim()
        .to_ascii_lowercase();

    for rec in existing {
        if rec.deleted {
            continue;
        }
        let rec_emails: HashSet<String> = rec
            .emails
            .iter()
            .map(|e| normalize_email(&e.email))
            .filter(|s| !s.is_empty())
            .collect();
        if !emails.is_empty() && rec_emails.iter().any(|e| emails.contains(e)) {
            return Some(rec.remote_id.clone());
        }
        let rec_phones: HashSet<String> = rec
            .phones
            .iter()
            .flat_map(|p| phone_match_keys(&p.number, p.country_code.as_deref()))
            .collect();
        if !phones.is_empty() && rec_phones.iter().any(|k| phones.contains(k)) {
            return Some(rec.remote_id.clone());
        }
        if !full_name.is_empty() && full_name != "unknown" {
            let emails_conflict = !emails.is_empty() && !rec_emails.is_empty();
            let phones_conflict = !phones.is_empty() && !rec_phones.is_empty();
            if emails_conflict || phones_conflict {
                continue;
            }
            let rname = format!("{} {}", rec.first_name.trim(), rec.last_name.trim())
                .trim()
                .to_ascii_lowercase();
            if rname == full_name {
                return Some(rec.remote_id.clone());
            }
        }
    }
    None
}

/// Pure-Rust Google People API v1 connector.
#[derive(Clone)]
pub struct GoogleConnector {
    client: reqwest::Client,
    api_base: String,
    backoff_ms: Vec<u64>,
}

impl Default for GoogleConnector {
    fn default() -> Self {
        Self::new(GOOGLE_PEOPLE_API_BASE)
    }
}

impl GoogleConnector {
    /// Construct a Google connector targeting `api_base` with default `(5, 15, 35, 65)`s 429 backoff.
    #[must_use]
    pub fn new(api_base: &str) -> Self {
        Self {
            client: build_sync_http_client(),
            api_base: api_base.trim_end_matches('/').to_owned(),
            backoff_ms: vec![5_000, 15_000, 35_000, 65_000],
        }
    }

    /// Override retry backoff schedule (primarily for fast mock-HTTP tests).
    #[must_use]
    pub fn with_backoff_ms(mut self, backoff_ms: Vec<u64>) -> Self {
        self.backoff_ms = backoff_ms;
        self
    }

    fn bearer(creds: &ProviderCredentials) -> Result<&str, SyncError> {
        creds
            .access_token()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| SyncError::Auth("Google connector requires OAuth2 token".to_owned()))
    }

    async fn send_with_backoff(
        &self,
        make_req: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, SyncError> {
        let mut attempt = 0usize;
        loop {
            let resp = make_req()
                .send()
                .await
                .map_err(|e| SyncError::Http(e.to_string()))?;
            if resp.status().as_u16() == 429 && attempt < self.backoff_ms.len() {
                let retry_after_ms = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .map(|secs| secs.clamp(1, 120) * 1000);
                let wait_ms = retry_after_ms.unwrap_or(self.backoff_ms[attempt]);
                attempt += 1;
                sync_log_warn(&format!(
                    "Google API HTTP 429 rate limited; backing off {}ms (attempt {attempt}/{})",
                    wait_ms,
                    self.backoff_ms.len()
                ));
                tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                continue;
            }
            return Ok(resp);
        }
    }

    /// Pull paginated connections and user contact groups, automatically recovering once
    /// from HTTP `410 Gone` expired sync tokens.
    pub async fn pull_connections(
        &self,
        creds: &ProviderCredentials,
        sync_token: Option<&str>,
    ) -> Result<PullResult, SyncError> {
        let token = Self::bearer(creds)?;
        let mut active_sync_token = sync_token.filter(|s| !s.trim().is_empty());
        let mut retried_full = false;
        let mut records = Vec::new();
        let mut deleted_remote_ids = Vec::new();
        let mut page_token: Option<String> = None;
        let mut next_sync_token: Option<String> = None;

        let mut page_index = 0usize;
        let mut seen_page_tokens: HashSet<String> = HashSet::new();
        loop {
            if page_index >= GOOGLE_MAX_SYNC_PAGES {
                sync_log_warn("Google connections.list hit max page cap; stopping pagination");
                break;
            }
            page_index += 1;
            let url = format!("{}/people/me/connections", self.api_base);
            let resp = self
                .send_with_backoff(|| {
                    let mut req = self.client.get(&url).bearer_auth(token).query(&[
                        ("personFields", GOOGLE_PERSON_FIELDS),
                        ("pageSize", "1000"),
                        ("requestSyncToken", "true"),
                    ]);
                    if let Some(st) = active_sync_token {
                        req = req.query(&[("syncToken", st)]);
                    }
                    if let Some(pt) = page_token.as_deref() {
                        req = req.query(&[("pageToken", pt)]);
                    }
                    req
                })
                .await?;
            if resp.status().as_u16() == 410 && active_sync_token.is_some() && !retried_full {
                sync_log_warn(
                    "Google connections.list returned HTTP 410 sync token expired; retrying full pull",
                );
                active_sync_token = None;
                page_token = None;
                seen_page_tokens.clear();
                page_index = 0;
                records.clear();
                deleted_remote_ids.clear();
                retried_full = true;
                continue;
            }
            if !resp.status().is_success() {
                return Err(format_google_http_error("connections.list", resp).await);
            }
            let body: Value = resp
                .json()
                .await
                .map_err(|e| SyncError::Http(e.to_string()))?;
            let mut page_records = 0usize;
            if let Some(conns) = body.get("connections").and_then(Value::as_array) {
                for person in conns {
                    if let Some(rec) = person_json_to_record(person) {
                        if rec.deleted {
                            deleted_remote_ids.push(rec.remote_id);
                        } else {
                            records.push(rec);
                            page_records += 1;
                        }
                    }
                }
            }
            sync_log_info(&format!(
                "Google connections.list page {page_index}: records={page_records}, total={}, deleted={}",
                records.len(),
                deleted_remote_ids.len()
            ));
            if let Some(nst) = body.get("nextSyncToken").and_then(Value::as_str) {
                next_sync_token = Some(nst.to_owned());
            }
            match body.get("nextPageToken").and_then(Value::as_str) {
                Some(pt) if !pt.is_empty() && seen_page_tokens.insert(pt.to_owned()) => {
                    page_token = Some(pt.to_owned());
                }
                _ => break,
            }
        }

        self.download_photos_concurrently(&mut records).await;

        let groups = self.pull_groups(token).await.unwrap_or_default();
        Ok(PullResult {
            records,
            deleted_remote_ids,
            next_sync_token,
            groups,
        })
    }

    async fn download_photos_concurrently(&self, records: &mut [RemoteContactRecord]) {
        let targets: Vec<(usize, String)> = records
            .iter()
            .enumerate()
            .filter_map(|(idx, rec)| Some((idx, rec.metadata.get("photo_url")?.clone())))
            .collect();
        if targets.is_empty() {
            return;
        }
        for chunk in targets.chunks(PHOTO_DOWNLOAD_CONCURRENCY) {
            let mut set = tokio::task::JoinSet::new();
            for (idx, url) in chunk {
                if !is_allowed_photo_url(url) {
                    continue;
                }
                let idx = *idx;
                let url = url.clone();
                let client = self.client.clone();
                set.spawn(async move {
                    let mut resp = client.get(&url).send().await.ok()?;
                    if !resp.status().is_success() {
                        return None;
                    }
                    if resp
                        .content_length()
                        .is_some_and(|len| len > GOOGLE_MAX_PHOTO_BYTES)
                    {
                        return None;
                    }
                    let mut vec = Vec::new();
                    while let Ok(Some(part)) = resp.chunk().await {
                        if (vec.len() as u64).saturating_add(part.len() as u64)
                            > GOOGLE_MAX_PHOTO_BYTES
                        {
                            return None;
                        }
                        vec.extend_from_slice(&part);
                    }
                    if vec.is_empty() {
                        return None;
                    }
                    let hash = compute_photo_sha256(&vec);
                    Some((idx, vec, hash))
                });
            }
            while let Some(joined) = set.join_next().await {
                if let Ok(Some((idx, bytes, hash))) = joined {
                    records[idx].avatar_hash = Some(hash);
                    records[idx].avatar_bytes = Some(bytes);
                }
            }
        }
    }

    async fn pull_groups(&self, token: &str) -> Result<Vec<RemoteGroupRecord>, SyncError> {
        let mut groups = Vec::new();
        let mut page_token: Option<String> = None;
        let mut seen_tokens: HashSet<String> = HashSet::new();
        let mut page_index = 0usize;
        let url = format!("{}/contactGroups", self.api_base);

        loop {
            if page_index >= GOOGLE_MAX_SYNC_PAGES {
                sync_log_warn("Google contactGroups.list hit max page cap; stopping pagination");
                break;
            }
            page_index += 1;
            let resp = self
                .send_with_backoff(|| {
                    let mut req = self
                        .client
                        .get(&url)
                        .bearer_auth(token)
                        .query(&[("pageSize", "1000")]);
                    if let Some(pt) = page_token.as_deref() {
                        req = req.query(&[("pageToken", pt)]);
                    }
                    req
                })
                .await?;
            if !resp.status().is_success() {
                break;
            }
            let body: Value = resp
                .json()
                .await
                .map_err(|e| SyncError::Http(e.to_string()))?;
            if let Some(arr) = body.get("contactGroups").and_then(Value::as_array) {
                for g in arr {
                    let Some(rn) = g.get("resourceName").and_then(Value::as_str) else {
                        continue;
                    };
                    if is_system_group_resource(rn) {
                        continue;
                    }
                    let gtype = g.get("groupType").and_then(Value::as_str).unwrap_or("");
                    if gtype == "SYSTEM_CONTACT_GROUP" {
                        continue;
                    }
                    let name = g.get("name").and_then(Value::as_str).unwrap_or(rn);
                    groups.push(RemoteGroupRecord {
                        remote_id: rn.to_owned(),
                        name: name.to_owned(),
                        member_remote_ids: Vec::new(),
                    });
                }
            }
            match body.get("nextPageToken").and_then(Value::as_str) {
                Some(pt) if !pt.is_empty() && seen_tokens.insert(pt.to_owned()) => {
                    page_token = Some(pt.to_owned());
                }
                _ => break,
            }
        }
        Ok(groups)
    }

    async fn fetch_person_snapshot(
        &self,
        token: &str,
        resource_name: &str,
    ) -> (Option<String>, Option<Value>, Option<RemoteContactRecord>) {
        let rn = normalize_resource_name(resource_name);
        let url = format!("{}/{}", self.api_base, encode_resource_name_path(&rn));
        let Ok(resp) = self
            .send_with_backoff(|| {
                self.client
                    .get(&url)
                    .bearer_auth(token)
                    .query(&[("personFields", GOOGLE_PERSON_FIELDS)])
            })
            .await
        else {
            return (None, None, None);
        };
        if !resp.status().is_success() {
            return (None, None, None);
        }
        let Ok(body) = resp.json::<Value>().await else {
            return (None, None, None);
        };
        (
            extract_google_person_etag(&body),
            sanitize_google_contact_metadata(&body),
            person_json_to_record(&body),
        )
    }

    async fn fetch_person_snapshots_batch(
        &self,
        token: &str,
        resource_names: &[String],
        person_fields: &str,
    ) -> BTreeMap<String, (Option<String>, Option<Value>, Option<RemoteContactRecord>)> {
        let mut results = BTreeMap::new();
        let mut unique: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for rn in resource_names {
            let norm = normalize_resource_name(rn);
            if seen.insert(norm.clone()) {
                unique.push(norm);
            }
        }
        if unique.is_empty() {
            return results;
        }
        for chunk in unique.chunks(GOOGLE_BATCH_GET_CHUNK_SIZE) {
            let url = format!("{}/people:batchGet", self.api_base);
            let Ok(resp) = self
                .send_with_backoff(|| {
                    let mut req = self
                        .client
                        .get(&url)
                        .bearer_auth(token)
                        .query(&[("personFields", person_fields)]);
                    for rn in chunk {
                        req = req.query(&[("resourceNames", rn.as_str())]);
                    }
                    req
                })
                .await
            else {
                sync_log_warn(&format!(
                    "Google people:batchGet transport error for chunk of {}",
                    chunk.len()
                ));
                continue;
            };
            if !resp.status().is_success() {
                sync_log_warn(&format!(
                    "Google people:batchGet returned HTTP {} for chunk of {}",
                    resp.status().as_u16(),
                    chunk.len()
                ));
                continue;
            }
            let Ok(body) = resp.json::<Value>().await else {
                continue;
            };
            if let Some(responses) = body.get("responses").and_then(Value::as_array) {
                for entry in responses {
                    let Some(person) = entry.get("person") else {
                        continue;
                    };
                    let Some(rn) = person
                        .get("resourceName")
                        .and_then(Value::as_str)
                        .or_else(|| entry.get("requestedResourceName").and_then(Value::as_str))
                    else {
                        continue;
                    };
                    let norm = normalize_resource_name(rn);
                    let etag = extract_google_person_etag(person);
                    let meta = sanitize_google_contact_metadata(person);
                    let snap = person_json_to_record(person);
                    results.insert(norm, (etag, meta, snap));
                }
            }
        }
        results
    }

    async fn search_remote_match(
        &self,
        token: &str,
        contact: &CanonicalContact,
    ) -> Option<RemoteContactRecord> {
        let query = contact
            .emails
            .first()
            .map(|e| e.email.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                let full = format!("{} {}", contact.first_name.trim(), contact.last_name.trim())
                    .trim()
                    .to_owned();
                (!full.is_empty()).then_some(full)
            })?;
        let url = format!("{}/people:searchContacts", self.api_base);
        let resp = self
            .client
            .get(&url)
            .bearer_auth(token)
            .query(&[
                ("query", query.as_str()),
                ("readMask", GOOGLE_PERSON_FIELDS),
                ("pageSize", "10"),
            ])
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let body: Value = resp.json().await.ok()?;
        let candidates: Vec<RemoteContactRecord> = body
            .get("results")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.get("person").and_then(person_json_to_record))
                    .collect()
            })
            .unwrap_or_default();
        let matched_rn = find_existing_google_match(contact, &candidates)?;
        candidates.into_iter().find(|r| r.remote_id == matched_rn)
    }

    /// Batch-fetch fresh ETags and `CONTACT`-only `metadata` via `people:batchGet` in chunks of 50.
    pub async fn fetch_person_etags_batch(
        &self,
        token: &str,
        resource_names: &[String],
    ) -> GoogleEtagMetaMap {
        self.fetch_person_snapshots_batch(token, resource_names, "metadata")
            .await
            .into_iter()
            .map(|(k, (etag, meta, _))| (k, (etag, meta)))
            .collect()
    }

    fn parse_google_item_error(entry: &Value) -> Option<String> {
        let http_code = entry.get("httpStatusCode").and_then(Value::as_i64);
        let status_obj = entry.get("status");
        let status_code = status_obj
            .and_then(|s| s.get("code"))
            .and_then(Value::as_i64);
        let status_msg = status_obj
            .and_then(|s| s.get("message"))
            .and_then(Value::as_str);
        if let Some(code) = http_code
            && !(200..300).contains(&code)
        {
            return Some(match status_msg {
                Some(m) => format!("HTTP {code}: {m}"),
                None => format!("HTTP {code}"),
            });
        }
        if let Some(code) = status_code
            && code != 0
        {
            return Some(match status_msg {
                Some(m) => format!("status {code}: {m}"),
                None => format!("status {code}"),
            });
        }
        None
    }

    async fn batch_update_contacts_with_meta(
        &self,
        creds: &ProviderCredentials,
        updates: &[(String, Value)],
    ) -> Result<GoogleUpdateResultMap, SyncError> {
        let token = Self::bearer(creds)?;
        let mut deduped: BTreeMap<String, Value> = BTreeMap::new();
        for (rn, payload) in updates {
            let norm_rn = normalize_resource_name(rn);
            let mut person = payload.clone();
            if let Some(obj) = person.as_object_mut() {
                obj.insert("resourceName".to_owned(), json!(norm_rn));
                let clean_meta = obj
                    .get("metadata")
                    .map(|m| json!({ "metadata": m }))
                    .and_then(|w| sanitize_google_contact_metadata(&w));
                if let Some(meta) = clean_meta {
                    obj.insert("metadata".to_owned(), meta);
                } else {
                    obj.remove("metadata");
                }
            }
            deduped.insert(norm_rn, person);
        }

        let entries: Vec<(String, Value)> = deduped.into_iter().collect();
        let mut out = BTreeMap::new();
        for chunk in entries.chunks(GOOGLE_BATCH_UPDATE_CHUNK_SIZE) {
            let mut contacts_map = serde_json::Map::new();
            for (rn, payload) in chunk {
                contacts_map.insert(rn.clone(), payload.clone());
            }
            let body = json!({
                "contacts": contacts_map,
                "updateMask": "names,nicknames,emailAddresses,phoneNumbers,organizations,addresses,biographies,birthdays",
                "readMask": "metadata",
            });
            let url = format!("{}/people:batchUpdateContacts", self.api_base);
            let resp = self
                .send_with_backoff(|| self.client.post(&url).bearer_auth(token).json(&body))
                .await?;
            if !resp.status().is_success() {
                return Err(format_google_http_error("batchUpdateContacts", resp).await);
            }
            let json_body: Value = resp
                .json()
                .await
                .map_err(|e| SyncError::Http(e.to_string()))?;
            if let Some(results) = json_body.get("updateResult").and_then(Value::as_object) {
                for (rn, entry) in results {
                    let norm = normalize_resource_name(rn);
                    if let Some(err_msg) = Self::parse_google_item_error(entry) {
                        out.insert(norm, Err(err_msg));
                        continue;
                    }
                    let Some(person) = entry.get("person") else {
                        out.insert(
                            norm,
                            Err("Google batchUpdateContacts returned no person payload".to_owned()),
                        );
                        continue;
                    };
                    let etag = extract_google_person_etag(person);
                    let meta = sanitize_google_contact_metadata(person);
                    out.insert(norm, Ok((etag, meta)));
                }
            }
        }
        Ok(out)
    }

    /// Deduplicate updates by `resourceName` and execute `people:batchUpdateContacts` in chunks of 200.
    pub async fn batch_update_contacts(
        &self,
        creds: &ProviderCredentials,
        updates: &[(String, Value)],
    ) -> Result<BTreeMap<String, Option<String>>, SyncError> {
        let map = self.batch_update_contacts_with_meta(creds, updates).await?;
        Ok(map
            .into_iter()
            .filter_map(|(rn, res)| res.ok().map(|(etag, _)| (rn, etag)))
            .collect())
    }

    async fn batch_create_contacts_with_meta(
        &self,
        creds: &ProviderCredentials,
        payloads: &[Value],
    ) -> Result<Vec<Result<(String, Option<String>, Option<Value>), String>>, SyncError> {
        let token = Self::bearer(creds)?;
        let mut created = Vec::with_capacity(payloads.len());
        for chunk in payloads.chunks(GOOGLE_BATCH_CREATE_CHUNK_SIZE) {
            let body = json!({
                "contacts": chunk.iter().map(|p| json!({ "contactPerson": p })).collect::<Vec<_>>(),
                "readMask": "metadata",
            });
            let url = format!("{}/people:batchCreateContacts", self.api_base);
            let resp = self
                .send_with_backoff(|| self.client.post(&url).bearer_auth(token).json(&body))
                .await?;
            if !resp.status().is_success() {
                return Err(format_google_http_error("batchCreateContacts", resp).await);
            }
            let json_body: Value = resp
                .json()
                .await
                .map_err(|e| SyncError::Http(e.to_string()))?;
            let chunk_start = created.len();
            if let Some(arr) = json_body.get("createdPeople").and_then(Value::as_array) {
                for item in arr.iter().take(chunk.len()) {
                    if let Some(err_msg) = Self::parse_google_item_error(item) {
                        created.push(Err(err_msg));
                        continue;
                    }
                    if let Some(person) = item.get("person")
                        && let Some(rn) = person.get("resourceName").and_then(Value::as_str)
                    {
                        created.push(Ok((
                            normalize_resource_name(rn),
                            extract_google_person_etag(person),
                            sanitize_google_contact_metadata(person),
                        )));
                    } else {
                        created.push(Err(
                            "Google batchCreateContacts entry missing person resourceName"
                                .to_owned(),
                        ));
                    }
                }
            }
            while created.len() - chunk_start < chunk.len() {
                created.push(Err(
                    "Google batchCreateContacts returned fewer entries than requested".to_owned(),
                ));
            }
        }
        Ok(created)
    }

    /// Create unlinked contacts via `people:batchCreateContacts` in chunks of 200.
    pub async fn batch_create_contacts(
        &self,
        creds: &ProviderCredentials,
        payloads: &[Value],
    ) -> Result<Vec<(String, Option<String>)>, SyncError> {
        let created = self
            .batch_create_contacts_with_meta(creds, payloads)
            .await?;
        Ok(created
            .into_iter()
            .filter_map(Result::ok)
            .map(|(rn, etag, _)| (rn, etag))
            .collect())
    }

    /// Delete contacts via `people:batchDeleteContacts` in chunks of 500, verifying HTTP status.
    pub async fn batch_delete_contacts(
        &self,
        creds: &ProviderCredentials,
        resource_names: &[String],
    ) -> Result<(), SyncError> {
        let token = Self::bearer(creds)?;
        let normalized: Vec<String> = resource_names
            .iter()
            .map(|rn| normalize_resource_name(rn))
            .collect();
        for chunk in normalized.chunks(GOOGLE_BATCH_DELETE_CHUNK_SIZE) {
            let body = json!({ "resourceNames": chunk });
            let url = format!("{}/people:batchDeleteContacts", self.api_base);
            let resp = self
                .send_with_backoff(|| self.client.post(&url).bearer_auth(token).json(&body))
                .await?;
            if !resp.status().is_success() {
                return Err(format_google_http_error("batchDeleteContacts", resp).await);
            }
        }
        Ok(())
    }

    /// Upload a contact photo via `updateContactPhoto`, requesting `personFields=metadata`
    /// and returning `(local_avatar_hash, fresh_etag, sanitized_metadata)`.
    pub async fn update_contact_photo_with_meta(
        &self,
        creds: &ProviderCredentials,
        resource_name: &str,
        jpeg_bytes: &[u8],
        local_avatar_hash: Option<&str>,
    ) -> Result<(Option<String>, Option<String>, Option<Value>), SyncError> {
        let token = Self::bearer(creds)?;
        let norm_rn = normalize_resource_name(resource_name);
        let url = format!(
            "{}/{}:updateContactPhoto",
            self.api_base,
            encode_resource_name_path(&norm_rn)
        );
        let body = json!({
            "photoBytes": BASE64_STANDARD.encode(jpeg_bytes),
            "personFields": "metadata",
        });
        let resp = self
            .send_with_backoff(|| self.client.patch(&url).bearer_auth(token).json(&body))
            .await?;
        if !resp.status().is_success() {
            return Err(format_google_http_error("updateContactPhoto", resp).await);
        }
        let json_body: Value = resp.json().await.unwrap_or(Value::Null);
        let person = json_body.get("person");
        let fresh_etag = person.and_then(extract_google_person_etag);
        let fresh_meta = person.and_then(sanitize_google_contact_metadata);
        Ok((local_avatar_hash.map(str::to_owned), fresh_etag, fresh_meta))
    }

    /// Upload a contact photo via `updateContactPhoto`, returning the local `avatar_hash` on success
    /// so Google's JPEG re-encoding does not trigger infinite re-upload loops.
    pub async fn update_contact_photo(
        &self,
        creds: &ProviderCredentials,
        resource_name: &str,
        jpeg_bytes: &[u8],
        local_avatar_hash: Option<&str>,
    ) -> Result<Option<String>, SyncError> {
        let (av, _, _) = self
            .update_contact_photo_with_meta(creds, resource_name, jpeg_bytes, local_avatar_hash)
            .await?;
        Ok(av)
    }
}

fn metadata_map_from_google_meta(meta: Option<&Value>) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Some(m) = meta {
        map.insert(GOOGLE_METADATA_KEY.to_owned(), m.to_string());
    }
    map
}

fn stored_meta_from_link_or_remote(
    norm_rn: &str,
    existing_link: Option<&ProviderLink>,
    existing_remote: &[RemoteContactRecord],
) -> (Option<String>, Option<Value>) {
    let etag = existing_link
        .and_then(|l| l.etag.clone())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            existing_remote
                .iter()
                .find(|r| normalize_resource_name(&r.remote_id) == norm_rn)
                .and_then(|r| r.etag.clone())
                .filter(|s| !s.trim().is_empty())
        });
    let meta = existing_link
        .and_then(|l| l.metadata.get(GOOGLE_METADATA_KEY))
        .and_then(|raw| parse_stored_google_metadata(raw))
        .or_else(|| {
            existing_remote
                .iter()
                .find(|r| normalize_resource_name(&r.remote_id) == norm_rn)
                .and_then(|r| r.metadata.get(GOOGLE_METADATA_KEY))
                .and_then(|raw| parse_stored_google_metadata(raw))
        });
    (etag, meta)
}

type GoogleEtagMeta = (Option<String>, Option<Value>);
type GoogleEtagMetaMap = BTreeMap<String, GoogleEtagMeta>;
type GoogleUpdateResultMap = BTreeMap<String, Result<GoogleEtagMeta, String>>;

enum UpdateChunkOutcome {
    Updated(GoogleUpdateResultMap),
    /// Per-item conflict detections from stale-ETag refresh when remote diverged from baseline.
    WithConflicts {
        updated: GoogleUpdateResultMap,
        conflicts: BTreeMap<String, Option<String>>,
    },
}

struct PendingGoogleUpdate {
    primary_idx: usize,
    dup_indices: Vec<usize>,
    remote_id: String,
    etag: Option<String>,
    metadata: Option<Value>,
}

struct PendingGoogleCreate {
    idx: usize,
}

impl GoogleConnector {
    fn partition_batch_items(
        items: &[PushBatchItem<'_>],
        existing_remote: &[RemoteContactRecord],
    ) -> (Vec<PendingGoogleUpdate>, Vec<PendingGoogleCreate>) {
        let mut updates: Vec<PendingGoogleUpdate> = Vec::new();
        let mut update_pos_by_rn: BTreeMap<String, usize> = BTreeMap::new();
        let mut creates: Vec<PendingGoogleCreate> = Vec::new();

        for (idx, item) in items.iter().enumerate() {
            let matched_rn = item
                .existing_link
                .map(|l| l.remote_id.clone())
                .filter(|id| !id.trim().is_empty())
                .or_else(|| find_existing_google_match(item.contact, existing_remote));
            if let Some(rn) = matched_rn {
                let norm_rn = normalize_resource_name(&rn);
                if let Some(&pos) = update_pos_by_rn.get(&norm_rn) {
                    updates[pos].dup_indices.push(idx);
                } else {
                    let (etag, metadata) = stored_meta_from_link_or_remote(
                        &norm_rn,
                        item.existing_link,
                        existing_remote,
                    );
                    let pos = updates.len();
                    updates.push(PendingGoogleUpdate {
                        primary_idx: idx,
                        dup_indices: Vec::new(),
                        remote_id: norm_rn.clone(),
                        etag,
                        metadata,
                    });
                    update_pos_by_rn.insert(norm_rn, pos);
                }
            } else {
                creates.push(PendingGoogleCreate { idx });
            }
        }
        (updates, creates)
    }

    async fn resolve_missing_update_etags(&self, token: &str, updates: &mut [PendingGoogleUpdate]) {
        let missing: Vec<String> = updates
            .iter()
            .filter(|u| u.etag.is_none() || u.metadata.is_none())
            .map(|u| u.remote_id.clone())
            .collect();
        if missing.is_empty() {
            return;
        }
        sync_log_info(&format!(
            "Google push fetching missing ETags/metadata via people:batchGet (count={})",
            missing.len()
        ));
        let fetched = self.fetch_person_etags_batch(token, &missing).await;
        for u in updates.iter_mut() {
            if let Some((fresh_etag, fresh_meta)) = fetched.get(&u.remote_id) {
                if fresh_etag.is_some() {
                    u.etag = fresh_etag.clone();
                }
                if fresh_meta.is_some() {
                    u.metadata = fresh_meta.clone();
                }
            }
        }
    }

    async fn execute_update_chunk(
        &self,
        creds: &ProviderCredentials,
        items: &[PushBatchItem<'_>],
        chunk: &[PendingGoogleUpdate],
    ) -> Result<UpdateChunkOutcome, SyncError> {
        let payloads: Vec<(String, Value)> = chunk
            .iter()
            .map(|u| {
                let mut payload = canonical_to_google_person_payload(
                    items[u.primary_idx].contact,
                    u.etag.as_deref(),
                );
                apply_google_etag_and_metadata(
                    &mut payload,
                    u.etag.as_deref(),
                    u.metadata.as_ref(),
                );
                (u.remote_id.clone(), payload)
            })
            .collect();

        match self.batch_update_contacts_with_meta(creds, &payloads).await {
            Ok(map) => Ok(UpdateChunkOutcome::Updated(map)),
            Err(SyncError::Http(msg)) if is_stale_etag_error(&msg) => {
                sync_log_warn(&format!(
                    "Google batchUpdateContacts hit stale ETag ({msg}); refreshing chunk of {} via people:batchGet",
                    chunk.len()
                ));
                let token = Self::bearer(creds)?;
                let rns: Vec<String> = chunk.iter().map(|u| u.remote_id.clone()).collect();
                let refreshed = self
                    .fetch_person_snapshots_batch(token, &rns, GOOGLE_PERSON_FIELDS)
                    .await;
                let mut conflicts: BTreeMap<String, Option<String>> = BTreeMap::new();
                let mut retry_payloads: Vec<(String, Value)> = Vec::new();
                for u in chunk {
                    let (fresh_etag, fresh_meta, snap) = refreshed
                        .get(&u.remote_id)
                        .cloned()
                        .unwrap_or_else(|| (u.etag.clone(), u.metadata.clone(), None));
                    if let Some(ref remote_rec) = snap
                        && crate::hub::remote_matches_baseline(
                            items[u.primary_idx].existing_link,
                            remote_rec,
                        ) == Some(false)
                    {
                        conflicts.insert(u.remote_id.clone(), fresh_etag);
                        continue;
                    }
                    let mut payload = canonical_to_google_person_payload(
                        items[u.primary_idx].contact,
                        fresh_etag.as_deref(),
                    );
                    apply_google_etag_and_metadata(
                        &mut payload,
                        fresh_etag.as_deref(),
                        fresh_meta.as_ref(),
                    );
                    retry_payloads.push((u.remote_id.clone(), payload));
                }
                let mut updated = if retry_payloads.is_empty() {
                    BTreeMap::new()
                } else {
                    self.batch_update_contacts_with_meta(creds, &retry_payloads)
                        .await?
                };
                for (rn, (etag, meta, _)) in refreshed {
                    if let Some(Ok(entry)) = updated.get_mut(&rn) {
                        if entry.0.is_none() {
                            entry.0 = etag;
                        }
                        if entry.1.is_none() {
                            entry.1 = meta;
                        }
                    }
                }
                if conflicts.is_empty() {
                    Ok(UpdateChunkOutcome::Updated(updated))
                } else {
                    Ok(UpdateChunkOutcome::WithConflicts { updated, conflicts })
                }
            }
            Err(err) => Err(err),
        }
    }

    /// Upload a contact photo via `updateContactPhoto` without retrying on HTTP 429,
    /// requesting `personFields=metadata` so the updated ETag is preserved.
    async fn update_contact_photo_once(
        &self,
        creds: &ProviderCredentials,
        resource_name: &str,
        jpeg_bytes: &[u8],
        local_avatar_hash: Option<&str>,
    ) -> Result<(Option<String>, Option<String>, Option<Value>), SyncError> {
        let token = Self::bearer(creds)?;
        let norm_rn = normalize_resource_name(resource_name);
        let url = format!(
            "{}/{}:updateContactPhoto",
            self.api_base,
            encode_resource_name_path(&norm_rn)
        );
        let body = json!({
            "photoBytes": BASE64_STANDARD.encode(jpeg_bytes),
            "personFields": "metadata",
        });
        let resp = self
            .client
            .patch(&url)
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .map_err(|e| SyncError::Http(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(format_google_http_error("updateContactPhoto", resp).await);
        }
        let json_body: Value = resp.json().await.unwrap_or(Value::Null);
        let person = json_body.get("person");
        let fresh_etag = person.and_then(extract_google_person_etag);
        let fresh_meta = person.and_then(sanitize_google_contact_metadata);
        Ok((local_avatar_hash.map(str::to_owned), fresh_etag, fresh_meta))
    }

    async fn upload_changed_photos_for_results(
        &self,
        creds: &ProviderCredentials,
        items: &[PushBatchItem<'_>],
        results: &mut [Option<Result<PushResult, SyncError>>],
    ) {
        let mut uploaded = 0usize;
        let mut deferred = 0usize;
        let mut photo_rate_limited = false;
        for (idx, item) in items.iter().enumerate() {
            let Some(photo_bytes) = item.contact.avatar_bytes.as_deref() else {
                continue;
            };
            let existing_av_hash = item
                .existing_link
                .and_then(|l| l.last_synced_avatar_hash.as_deref());
            let existing_pushed_hash = item
                .existing_link
                .and_then(|l| l.last_pushed_photo_hash.as_deref());
            if item.contact.avatar_hash.as_deref() == existing_av_hash
                || item.contact.avatar_hash.as_deref() == existing_pushed_hash
            {
                continue;
            }
            if photo_rate_limited || uploaded >= GOOGLE_MAX_PHOTOS_PER_SYNC {
                deferred += 1;
                continue;
            }
            let Some(Some(Ok(res))) = results.get_mut(idx) else {
                continue;
            };
            if res.conflict || res.skipped {
                continue;
            }
            match self
                .update_contact_photo_once(
                    creds,
                    &res.remote_id,
                    photo_bytes,
                    item.contact.avatar_hash.as_deref(),
                )
                .await
            {
                Ok((new_hash, fresh_etag, fresh_meta)) => {
                    res.synced_avatar_hash = new_hash;
                    if let Some(et) = fresh_etag {
                        res.etag = Some(et);
                    }
                    if let Some(m) = fresh_meta {
                        res.metadata
                            .insert(GOOGLE_METADATA_KEY.to_owned(), m.to_string());
                    }
                    uploaded += 1;
                }
                Err(SyncError::Http(msg)) if msg.contains("HTTP 429") => {
                    sync_log_warn(
                        "Google updateContactPhoto hit HTTP 429; deferring remaining photo uploads to next sync",
                    );
                    photo_rate_limited = true;
                    deferred += 1;
                }
                Err(err) => {
                    sync_log_warn(&format!(
                        "Google updateContactPhoto failed for {}: {err}",
                        res.remote_id
                    ));
                    deferred += 1;
                }
            }
        }
        if uploaded > 0 || deferred > 0 {
            sync_log_info(&format!(
                "Google photo uploads finished (uploaded={uploaded}, deferred={deferred})"
            ));
        }
    }

    fn record_update_chunk_results(
        chunk: &[PendingGoogleUpdate],
        items: &[PushBatchItem<'_>],
        outcome: Result<UpdateChunkOutcome, SyncError>,
        results: &mut [Option<Result<PushResult, SyncError>>],
    ) {
        match outcome {
            Ok(chunk_outcome) => {
                let (updated_map, conflicts) = match chunk_outcome {
                    UpdateChunkOutcome::Updated(map) => (map, BTreeMap::new()),
                    UpdateChunkOutcome::WithConflicts { updated, conflicts } => {
                        (updated, conflicts)
                    }
                };
                for u in chunk {
                    let all_indices =
                        std::iter::once(u.primary_idx).chain(u.dup_indices.iter().copied());
                    if let Some(fresh_etag) = conflicts.get(&u.remote_id) {
                        for idx in all_indices {
                            results[idx] = Some(Ok(PushResult {
                                remote_id: u.remote_id.clone(),
                                etag: fresh_etag.clone().or_else(|| u.etag.clone()),
                                raw_vcard: None,
                                conflict: true,
                                synced_avatar_hash: None,
                                skipped: false,
                                skip_reason: None,
                                metadata: metadata_map_from_google_meta(u.metadata.as_ref()),
                            }));
                        }
                        continue;
                    }
                    match updated_map.get(&u.remote_id) {
                        Some(Ok((etag, meta))) => {
                            let final_etag = etag.clone().or_else(|| u.etag.clone());
                            let final_meta = meta.clone().or_else(|| u.metadata.clone());
                            let meta_map = metadata_map_from_google_meta(final_meta.as_ref());
                            for idx in all_indices {
                                let av_hash = items[idx]
                                    .existing_link
                                    .and_then(|l| l.last_synced_avatar_hash.clone());
                                results[idx] = Some(Ok(PushResult {
                                    remote_id: u.remote_id.clone(),
                                    etag: final_etag.clone(),
                                    raw_vcard: None,
                                    conflict: false,
                                    synced_avatar_hash: av_hash,
                                    skipped: false,
                                    skip_reason: None,
                                    metadata: meta_map.clone(),
                                }));
                            }
                        }
                        Some(Err(err_msg)) => {
                            sync_log_error(&format!(
                                "Google batchUpdateContacts item failed ({}): {err_msg}",
                                u.remote_id
                            ));
                            for idx in all_indices {
                                results[idx] = Some(Err(SyncError::Http(err_msg.clone())));
                            }
                        }
                        None => {
                            let err_msg = format!(
                                "Google batchUpdateContacts omitted result for {}",
                                u.remote_id
                            );
                            sync_log_error(&err_msg);
                            for idx in all_indices {
                                results[idx] = Some(Err(SyncError::Http(err_msg.clone())));
                            }
                        }
                    }
                }
            }
            Err(err) => {
                let is_auth = matches!(&err, SyncError::Auth(_));
                let err_msg = err.to_string();
                let auth_msg = match err {
                    SyncError::Auth(m) => Some(m),
                    _ => None,
                };
                sync_log_error(&format!(
                    "Google batchUpdateContacts chunk failed (size={}): {err_msg}",
                    chunk.len()
                ));
                for u in chunk {
                    let all_indices =
                        std::iter::once(u.primary_idx).chain(u.dup_indices.iter().copied());
                    for idx in all_indices {
                        results[idx] = Some(Err(if is_auth {
                            SyncError::Auth(auth_msg.clone().unwrap_or_else(|| err_msg.clone()))
                        } else {
                            SyncError::Http(err_msg.clone())
                        }));
                    }
                }
            }
        }
    }

    async fn execute_create_chunks(
        &self,
        creds: &ProviderCredentials,
        items: &[PushBatchItem<'_>],
        creates: &[PendingGoogleCreate],
        results: &mut [Option<Result<PushResult, SyncError>>],
    ) {
        for chunk in creates.chunks(GOOGLE_BATCH_CREATE_CHUNK_SIZE) {
            let payloads: Vec<Value> = chunk
                .iter()
                .map(|c| canonical_to_google_person_payload(items[c.idx].contact, None))
                .collect();
            match self.batch_create_contacts_with_meta(creds, &payloads).await {
                Ok(created) => {
                    for (c, entry) in chunk
                        .iter()
                        .zip(created.into_iter().map(Some).chain(std::iter::repeat(None)))
                    {
                        match entry {
                            Some(Ok((rn, etag, meta))) => {
                                results[c.idx] = Some(Ok(PushResult {
                                    remote_id: rn,
                                    etag,
                                    raw_vcard: None,
                                    conflict: false,
                                    synced_avatar_hash: None,
                                    skipped: false,
                                    skip_reason: None,
                                    metadata: metadata_map_from_google_meta(meta.as_ref()),
                                }));
                            }
                            Some(Err(err_msg)) => {
                                results[c.idx] = Some(Err(SyncError::Http(err_msg)));
                            }
                            None => {
                                results[c.idx] = Some(Err(SyncError::Http(
                                    "Google batchCreateContacts returned fewer entries than requested"
                                        .to_owned(),
                                )));
                            }
                        }
                    }
                }
                Err(err) => {
                    let auth_msg = match &err {
                        SyncError::Auth(m) => Some(m.clone()),
                        _ => None,
                    };
                    let err_msg = err.to_string();
                    sync_log_error(&format!(
                        "Google batchCreateContacts chunk failed (size={}): {err_msg}",
                        chunk.len()
                    ));
                    for c in chunk {
                        results[c.idx] = Some(Err(match &auth_msg {
                            Some(m) => SyncError::Auth(m.clone()),
                            None => SyncError::Http(err_msg.clone()),
                        }));
                    }
                }
            }
        }
    }
}

impl ProviderClient for GoogleConnector {
    fn provider(&self) -> ProviderKind {
        ProviderKind::Google
    }

    fn pull<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        sync_token: Option<&'a str>,
    ) -> BoxFuture<'a, Result<PullResult, SyncError>> {
        Box::pin(self.pull_connections(creds, sync_token))
    }

    fn push<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        contact: &'a CanonicalContact,
        existing_link: Option<&'a ProviderLink>,
        existing_remote: &'a [RemoteContactRecord],
        _group_names: &'a [String],
    ) -> BoxFuture<'a, Result<PushResult, SyncError>> {
        Box::pin(async move {
            let matched_rn = existing_link
                .map(|l| l.remote_id.clone())
                .filter(|id| !id.trim().is_empty())
                .or_else(|| find_existing_google_match(contact, existing_remote));
            let matched_rn = if matched_rn.is_none()
                && existing_remote.is_empty()
                && let Ok(token) = Self::bearer(creds)
            {
                self.search_remote_match(token, contact)
                    .await
                    .map(|r| r.remote_id)
            } else {
                matched_rn
            };

            let (remote_id, mut etag, mut meta) = if let Some(rn) = matched_rn {
                let norm_rn = normalize_resource_name(&rn);
                let (mut known_etag, mut known_meta) =
                    stored_meta_from_link_or_remote(&norm_rn, existing_link, existing_remote);
                if (known_etag.is_none() || known_meta.is_none())
                    && let Ok(token) = Self::bearer(creds)
                {
                    let (fetched_etag, fetched_meta, _) =
                        self.fetch_person_snapshot(token, &norm_rn).await;
                    if fetched_etag.is_some() {
                        known_etag = fetched_etag;
                    }
                    if fetched_meta.is_some() {
                        known_meta = fetched_meta;
                    }
                }
                let mut payload =
                    canonical_to_google_person_payload(contact, known_etag.as_deref());
                apply_google_etag_and_metadata(
                    &mut payload,
                    known_etag.as_deref(),
                    known_meta.as_ref(),
                );
                let map = match self
                    .batch_update_contacts_with_meta(creds, &[(norm_rn.clone(), payload)])
                    .await
                {
                    Ok(m) => m,
                    Err(SyncError::Http(msg)) if is_stale_etag_error(&msg) => {
                        let token = Self::bearer(creds)?;
                        let (fresh_etag, fresh_meta, snap) =
                            self.fetch_person_snapshot(token, &norm_rn).await;
                        if let Some(ref remote_rec) = snap
                            && crate::hub::remote_matches_baseline(existing_link, remote_rec)
                                == Some(false)
                        {
                            return Ok(PushResult {
                                remote_id: norm_rn,
                                etag: fresh_etag.or(known_etag),
                                raw_vcard: None,
                                conflict: true,
                                synced_avatar_hash: None,
                                skipped: false,
                                skip_reason: None,
                                metadata: metadata_map_from_google_meta(
                                    fresh_meta.as_ref().or(known_meta.as_ref()),
                                ),
                            });
                        }
                        if fresh_etag.is_none() && fresh_meta.is_none() {
                            return Err(SyncError::Http(msg));
                        }
                        let mut retry_payload =
                            canonical_to_google_person_payload(contact, fresh_etag.as_deref());
                        apply_google_etag_and_metadata(
                            &mut retry_payload,
                            fresh_etag.as_deref(),
                            fresh_meta.as_ref(),
                        );
                        self.batch_update_contacts_with_meta(
                            creds,
                            &[(norm_rn.clone(), retry_payload)],
                        )
                        .await?
                    }
                    Err(err) => return Err(err),
                };
                let (next_etag, next_meta) = match map.get(&norm_rn) {
                    Some(Ok((e, m))) => (e.clone().or(known_etag), m.clone().or(known_meta)),
                    Some(Err(err_msg)) => return Err(SyncError::Http(err_msg.clone())),
                    None => {
                        return Err(SyncError::Http(format!(
                            "Google batchUpdateContacts omitted result for {norm_rn}"
                        )));
                    }
                };
                (norm_rn, next_etag, next_meta)
            } else {
                let payload = canonical_to_google_person_payload(contact, None);
                let created = self
                    .batch_create_contacts_with_meta(creds, &[payload])
                    .await?;
                match created.into_iter().next() {
                    Some(Ok(person)) => person,
                    Some(Err(err_msg)) => return Err(SyncError::Http(err_msg)),
                    None => {
                        return Err(SyncError::Http(
                            "Google batchCreateContacts returned empty response".to_owned(),
                        ));
                    }
                }
            };

            let mut synced_avatar_hash =
                existing_link.and_then(|l| l.last_synced_avatar_hash.clone());
            let pushed_photo_hash = existing_link.and_then(|l| l.last_pushed_photo_hash.clone());
            if let Some(photo_bytes) = contact.avatar_bytes.as_deref()
                && contact.avatar_hash.as_deref() != synced_avatar_hash.as_deref()
                && contact.avatar_hash.as_deref() != pushed_photo_hash.as_deref()
            {
                let (new_av, photo_etag, photo_meta) = self
                    .update_contact_photo_with_meta(
                        creds,
                        &remote_id,
                        photo_bytes,
                        contact.avatar_hash.as_deref(),
                    )
                    .await?;
                synced_avatar_hash = new_av;
                if photo_etag.is_some() {
                    etag = photo_etag;
                }
                if photo_meta.is_some() {
                    meta = photo_meta;
                }
            }

            Ok(PushResult {
                remote_id,
                etag,
                raw_vcard: None,
                conflict: false,
                synced_avatar_hash,
                skipped: false,
                skip_reason: None,
                metadata: metadata_map_from_google_meta(meta.as_ref()),
            })
        })
    }

    fn push_batch<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        items: &'a [PushBatchItem<'a>],
        existing_remote: &'a [RemoteContactRecord],
    ) -> BoxFuture<'a, Vec<Result<PushResult, SyncError>>> {
        Box::pin(async move {
            if items.is_empty() {
                return Vec::new();
            }
            let (mut updates, mut creates) = Self::partition_batch_items(items, existing_remote);
            if existing_remote.is_empty()
                && !creates.is_empty()
                && let Ok(token) = Self::bearer(creds)
            {
                let mut still_creating = Vec::new();
                for c in creates {
                    if let Some(found) = self.search_remote_match(token, items[c.idx].contact).await
                    {
                        let norm_rn = normalize_resource_name(&found.remote_id);
                        updates.push(PendingGoogleUpdate {
                            primary_idx: c.idx,
                            dup_indices: Vec::new(),
                            remote_id: norm_rn,
                            etag: found.etag,
                            metadata: found
                                .metadata
                                .get(GOOGLE_METADATA_KEY)
                                .and_then(|raw| parse_stored_google_metadata(raw)),
                        });
                    } else {
                        still_creating.push(c);
                    }
                }
                creates = still_creating;
            }
            sync_log_info(&format!(
                "Google push_batch starting (items={}, updates={}, creates={})",
                items.len(),
                updates.len(),
                creates.len()
            ));
            let mut results: Vec<Option<Result<PushResult, SyncError>>> =
                std::iter::repeat_with(|| None).take(items.len()).collect();

            if let Ok(token) = Self::bearer(creds) {
                self.resolve_missing_update_etags(token, &mut updates).await;
            }
            for chunk in updates.chunks(GOOGLE_BATCH_UPDATE_CHUNK_SIZE) {
                let outcome = self.execute_update_chunk(creds, items, chunk).await;
                Self::record_update_chunk_results(chunk, items, outcome, &mut results);
            }
            if !creates.is_empty() {
                self.execute_create_chunks(creds, items, &creates, &mut results)
                    .await;
            }
            self.upload_changed_photos_for_results(creds, items, &mut results)
                .await;

            results
                .into_iter()
                .map(|opt| {
                    opt.unwrap_or_else(|| {
                        Err(SyncError::Http(
                            "Google push_batch produced no result".to_owned(),
                        ))
                    })
                })
                .collect()
        })
    }

    fn delete_contact<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        remote_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, SyncError>> {
        Box::pin(async move {
            self.batch_delete_contacts(creds, &[remote_id.to_owned()])
                .await?;
            Ok(true)
        })
    }

    fn delete_group<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        remote_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, SyncError>> {
        let rid = encode_resource_name_path(remote_id);
        Box::pin(async move {
            let token = Self::bearer(creds)?;
            let url = format!("{}/{rid}", self.api_base);
            let resp = self
                .send_with_backoff(|| self.client.delete(&url).bearer_auth(token))
                .await?;
            let code = resp.status().as_u16();
            if resp.status().is_success() || code == 404 {
                Ok(true)
            } else {
                Err(SyncError::Http(format!(
                    "Google delete contactGroup HTTP {code}"
                )))
            }
        })
    }

    fn push_group<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        _group_id: &'a str,
        name: &'a str,
        existing_remote_id: Option<&'a str>,
        member_remote_ids: &'a [String],
    ) -> BoxFuture<'a, Result<Option<String>, SyncError>> {
        let name_owned = name.to_owned();
        let existing_owned = existing_remote_id.map(str::to_owned);
        let members = member_remote_ids.to_vec();
        Box::pin(async move {
            let token = Self::bearer(creds)?;
            let mut current_members: HashSet<String> = HashSet::new();
            let resource_name = if let Some(rn) = existing_owned.filter(|s| !s.is_empty()) {
                let get_url = format!("{}/{}", self.api_base, encode_resource_name_path(&rn));
                if let Ok(resp) = self
                    .send_with_backoff(|| {
                        self.client
                            .get(&get_url)
                            .bearer_auth(token)
                            .query(&[("maxMembers", "10000")])
                    })
                    .await
                    && resp.status().is_success()
                    && let Ok(existing_group) = resp.json::<Value>().await
                {
                    if let Some(arr) = existing_group
                        .get("memberResourceNames")
                        .and_then(Value::as_array)
                    {
                        for m in arr.iter().filter_map(Value::as_str) {
                            current_members.insert(normalize_resource_name(m));
                        }
                    }
                    let remote_name = existing_group
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if !remote_name.is_empty() && remote_name != name_owned.trim() {
                        let mut updated_group = existing_group.clone();
                        if let Some(obj) = updated_group.as_object_mut() {
                            obj.insert("name".to_owned(), json!(name_owned));
                        }
                        let body = json!({
                            "contactGroup": updated_group,
                            "updateGroupFields": "name",
                        });
                        let put_resp = self
                            .send_with_backoff(|| {
                                self.client.put(&get_url).bearer_auth(token).json(&body)
                            })
                            .await?;
                        if !put_resp.status().is_success() {
                            return Err(
                                format_google_http_error("update contactGroup", put_resp).await
                            );
                        }
                    }
                }
                rn
            } else {
                let url = format!("{}/contactGroups", self.api_base);
                let body = json!({ "contactGroup": { "name": name_owned } });
                let resp = self
                    .send_with_backoff(|| self.client.post(&url).bearer_auth(token).json(&body))
                    .await?;
                if !resp.status().is_success() {
                    return Err(SyncError::Http(format!(
                        "Google create contactGroup HTTP {}",
                        resp.status().as_u16()
                    )));
                }
                let created: Value = resp
                    .json()
                    .await
                    .map_err(|e| SyncError::Http(e.to_string()))?;
                let Some(rn) = created.get("resourceName").and_then(Value::as_str) else {
                    return Ok(None);
                };
                rn.to_owned()
            };

            let desired: HashSet<String> =
                members.iter().map(|m| normalize_resource_name(m)).collect();
            let to_add: Vec<String> = desired
                .iter()
                .filter(|m| !current_members.contains(*m))
                .cloned()
                .collect();
            let to_remove: Vec<String> = current_members
                .iter()
                .filter(|m| !desired.contains(*m))
                .cloned()
                .collect();
            let encoded_rn = encode_resource_name_path(&resource_name);
            let url = format!("{}/{encoded_rn}/members:modify", self.api_base);
            for chunk in to_add.chunks(GOOGLE_MAX_GROUP_MEMBERS_CHUNK) {
                let body = json!({ "resourceNamesToAdd": chunk });
                let resp = self
                    .send_with_backoff(|| self.client.post(&url).bearer_auth(token).json(&body))
                    .await?;
                if !resp.status().is_success() {
                    return Err(format_google_http_error("members:modify (add)", resp).await);
                }
            }
            for chunk in to_remove.chunks(GOOGLE_MAX_GROUP_MEMBERS_CHUNK) {
                let body = json!({ "resourceNamesToRemove": chunk });
                let resp = self
                    .send_with_backoff(|| self.client.post(&url).bearer_auth(token).json(&body))
                    .await?;
                if !resp.status().is_success() {
                    return Err(format_google_http_error("members:modify (remove)", resp).await);
                }
            }
            Ok(Some(resource_name))
        })
    }
}
