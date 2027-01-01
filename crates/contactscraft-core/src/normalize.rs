//! Phone normalization (E.164), email normalization, notes hygiene, hashing, and Jaro-Winkler.

use std::collections::BTreeSet;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::model::CanonicalContact;

/// Normalize an email address to trimmed lowercase.
#[must_use]
pub fn normalize_email(email: &str) -> String {
    email.trim().to_ascii_lowercase()
}

fn country_calling_code(country_code: &str) -> Option<&'static str> {
    match country_code.trim().to_ascii_uppercase().as_str() {
        "US" | "CA" => Some("1"),
        "GB" | "UK" => Some("44"),
        "DE" => Some("49"),
        "FR" => Some("33"),
        "AU" => Some("61"),
        "IN" => Some("91"),
        "JP" => Some("81"),
        "NL" => Some("31"),
        "ES" => Some("34"),
        "IT" => Some("39"),
        "BR" => Some("55"),
        "MX" => Some("52"),
        "NZ" => Some("64"),
        "IE" => Some("353"),
        "CH" => Some("41"),
        "SE" => Some("46"),
        "NO" => Some("47"),
        "DK" => Some("45"),
        "FI" => Some("358"),
        "SG" => Some("65"),
        "ZA" => Some("27"),
        "KR" => Some("82"),
        "CN" => Some("86"),
        _ => None,
    }
}

fn strip_extension(raw: &str) -> &str {
    let lower = raw.to_ascii_lowercase();
    for marker in [" ext.", " ext", " x"] {
        if let Some(pos) = lower.find(marker) {
            return &raw[..pos];
        }
    }
    raw
}

fn valid_e164_digits(digits: &str) -> bool {
    (7..=15).contains(&digits.len()) && digits.starts_with(|c: char| ('1'..='9').contains(&c))
}

/// Normalize a phone number to E.164 format when possible (defaults to `US` when unprefixed).
#[must_use]
pub fn normalize_phone_e164(number: &str, country_code: Option<&str>) -> String {
    let raw = strip_extension(number.trim()).trim();
    if raw.is_empty() {
        return String::new();
    }

    let has_plus = raw.starts_with('+');
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return raw.to_owned();
    }

    if has_plus && valid_e164_digits(&digits) {
        return format!("+{digits}");
    }
    if let Some(rest) = digits.strip_prefix("00")
        && valid_e164_digits(rest)
    {
        return format!("+{rest}");
    }

    let region = country_code.unwrap_or("US").trim().to_ascii_uppercase();
    if region == "US" || region == "CA" {
        if digits.len() == 10 && digits.starts_with(|c: char| ('2'..='9').contains(&c)) {
            return format!("+1{digits}");
        }
        if digits.len() == 11
            && let Some(rest) = digits.strip_prefix('1')
            && rest.starts_with(|c: char| ('2'..='9').contains(&c))
        {
            return format!("+{digits}");
        }
    } else if let Some(cc) = country_calling_code(&region) {
        if digits.starts_with(cc) && valid_e164_digits(&digits) && digits.len() > cc.len() + 6 {
            return format!("+{digits}");
        }
        // Italian landlines require their leading '0' in E.164 format.
        let national = if region == "IT" {
            digits.as_str()
        } else {
            digits.strip_prefix('0').unwrap_or(&digits)
        };
        let candidate = format!("{cc}{national}");
        if valid_e164_digits(&candidate) {
            return format!("+{candidate}");
        }
    }

    if has_plus {
        format!("+{digits}")
    } else {
        digits
    }
}

/// Return normalized E.164 and digit-suffix keys for reliable phone duplicate matching.
#[must_use]
pub fn phone_match_keys(number: &str, country_code: Option<&str>) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let raw = number.trim();
    if raw.is_empty() {
        return keys;
    }
    let e164 = normalize_phone_e164(raw, country_code);
    if e164.starts_with('+') {
        keys.insert(e164.clone());
    }
    let source = if e164.starts_with('+') { &e164 } else { raw };
    let digits: String = source.chars().filter(char::is_ascii_digit).collect();
    if digits.len() >= 10 {
        let suffix = &digits[digits.len() - 10..];
        keys.insert(format!("d10:{suffix}"));
    } else if digits.len() >= 7 {
        keys.insert(format!("d:{digits}"));
    }
    keys
}

fn is_synthetic_account_note_line(line: &str) -> bool {
    const SYNTHETIC_VALUES: &[&str] = &[
        "icloud",
        "google",
        "gmail",
        "m365",
        "microsoft 365",
        "office 365",
        "exchange",
        "outlook",
        "local",
        "on my mac",
        "card",
        "macos",
    ];
    let stripped = line.trim();
    let lower = stripped.to_ascii_lowercase();
    if !lower.starts_with("account:") {
        return false;
    }
    let val = stripped
        .split_once(':')
        .map_or("", |(_k, v)| v.trim())
        .to_ascii_lowercase();
    if val.is_empty() || SYNTHETIC_VALUES.contains(&val.as_str()) {
        return true;
    }
    val.contains('@') && !val.contains(' ')
}

/// Strip legacy synthetic `Account:` / duplicate `Company:` / `Title:` lines from notes.
#[must_use]
pub fn normalize_contact_notes(
    notes: Option<&str>,
    company: Option<&str>,
    title: Option<&str>,
) -> Option<String> {
    let raw = notes?;
    let clean_company = company.unwrap_or("").trim().to_ascii_lowercase();
    let clean_title = title.unwrap_or("").trim().to_ascii_lowercase();
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");

    let mut kept: Vec<&str> = Vec::new();
    for line in normalized.split('\n') {
        let stripped = line.trim();
        if is_synthetic_account_note_line(stripped) {
            continue;
        }
        let low = stripped.to_ascii_lowercase();
        if !clean_company.is_empty()
            && let Some(val) = low.strip_prefix("company:")
            && val.trim() == clean_company
        {
            continue;
        }
        if !clean_title.is_empty()
            && let Some(val) = low.strip_prefix("title:")
            && val.trim() == clean_title
        {
            continue;
        }
        kept.push(line);
    }

    let start = kept
        .iter()
        .position(|l| !l.trim().is_empty())
        .unwrap_or(kept.len());
    let mut end = kept.len();
    while end > start && kept[end - 1].trim().is_empty() {
        end -= 1;
    }

    let joined = kept[start..end].join("\n").trim().to_owned();
    (!joined.is_empty()).then_some(joined)
}

#[derive(Serialize)]
struct NormalizedPayload<'a> {
    first_name: String,
    last_name: String,
    nick_name: String,
    pronouns: String,
    phonetic_first_name: String,
    phonetic_last_name: String,
    company: String,
    title: String,
    birthday: String,
    anniversary: String,
    notes: String,
    emails: Vec<(String, String)>,
    phones: Vec<(String, String)>,
    addresses: Vec<(String, String, String, String, String, String)>,
    urls: Vec<(String, String)>,
    relations: Vec<(String, String)>,
    custom_fields: Vec<(String, String)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_hash: Option<&'a str>,
}

fn compute_hash_inner(contact: &CanonicalContact, avatar_override: Option<&str>) -> String {
    let mut emails: Vec<(String, String)> = contact
        .emails
        .iter()
        .map(|e| {
            (
                e.label.trim().to_ascii_lowercase(),
                normalize_email(&e.email),
            )
        })
        .collect();
    emails.sort();

    let mut phones: Vec<(String, String)> = contact
        .phones
        .iter()
        .map(|p| {
            (
                p.label.trim().to_ascii_lowercase(),
                normalize_phone_e164(&p.number, p.country_code.as_deref()),
            )
        })
        .collect();
    phones.sort();

    let mut addresses: Vec<(String, String, String, String, String, String)> = contact
        .addresses
        .iter()
        .map(|a| {
            (
                a.label.trim().to_ascii_lowercase(),
                a.street
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase(),
                a.city.as_deref().unwrap_or("").trim().to_ascii_lowercase(),
                a.state.as_deref().unwrap_or("").trim().to_ascii_lowercase(),
                a.zip.as_deref().unwrap_or("").trim().to_ascii_lowercase(),
                a.country
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase(),
            )
        })
        .collect();
    addresses.sort();

    let mut urls: Vec<(String, String)> = contact
        .urls
        .iter()
        .map(|u| {
            (
                u.label.trim().to_ascii_lowercase(),
                u.url.trim().to_ascii_lowercase(),
            )
        })
        .collect();
    urls.sort();

    let mut relations: Vec<(String, String)> = contact
        .relations
        .iter()
        .map(|r| {
            (
                r.relation.trim().to_ascii_lowercase(),
                r.name.trim().to_ascii_lowercase(),
            )
        })
        .collect();
    relations.sort();

    let mut custom_fields: Vec<(String, String)> = contact
        .custom_fields
        .iter()
        .map(|f| {
            (
                f.label.trim().to_ascii_lowercase(),
                f.value.trim().to_owned(),
            )
        })
        .collect();
    custom_fields.sort();

    let norm_opt = |opt: Option<&str>| opt.unwrap_or("").trim().to_ascii_lowercase();

    let payload = NormalizedPayload {
        first_name: contact.first_name.trim().to_ascii_lowercase(),
        last_name: contact.last_name.trim().to_ascii_lowercase(),
        nick_name: norm_opt(contact.nick_name.as_deref()),
        pronouns: norm_opt(contact.pronouns.as_deref()),
        phonetic_first_name: norm_opt(contact.phonetic_first_name.as_deref()),
        phonetic_last_name: norm_opt(contact.phonetic_last_name.as_deref()),
        company: norm_opt(contact.company.as_deref()),
        title: norm_opt(contact.title.as_deref()),
        birthday: norm_opt(contact.birthday.as_deref()),
        anniversary: norm_opt(contact.anniversary.as_deref()),
        notes: normalize_contact_notes(
            contact.notes.as_deref(),
            contact.company.as_deref(),
            contact.title.as_deref(),
        )
        .unwrap_or_default()
        .to_ascii_lowercase(),
        emails,
        phones,
        addresses,
        urls,
        relations,
        custom_fields,
        avatar_hash: avatar_override,
    };

    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    hex::encode(Sha256::digest(bytes))
}

/// Compute SHA-256 hash of a canonical contact including `avatar_hash`.
#[must_use]
pub fn compute_contact_hash(contact: &CanonicalContact) -> String {
    compute_hash_inner(contact, Some(contact.avatar_hash.as_deref().unwrap_or("")))
}

/// Compute SHA-256 hash of a canonical contact substituting an explicit `avatar_hash`
/// (used by dry-run planning to detect photo-only updates accurately).
#[must_use]
pub fn compute_contact_hash_with_avatar(
    contact: &CanonicalContact,
    avatar_hash: Option<&str>,
) -> String {
    compute_hash_inner(contact, Some(avatar_hash.unwrap_or("")))
}

/// Compute SHA-256 content hash of a canonical contact excluding avatar metadata.
#[must_use]
pub fn compute_contact_content_hash(contact: &CanonicalContact) -> String {
    compute_hash_inner(contact, None)
}

/// Compute SHA-256 hex digest of raw contact avatar bytes.
#[must_use]
pub fn compute_avatar_hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Compute Jaro-Winkler string similarity (`0.0..=1.0`, prefix weight `0.1`, max prefix `4`).
#[must_use]
pub fn jaro_winkler_similarity(s1: &str, s2: &str) -> f64 {
    if s1 == s2 {
        return 1.0;
    }
    let a: Vec<char> = s1.chars().collect();
    let b: Vec<char> = s2.chars().collect();
    let len1 = a.len();
    let len2 = b.len();
    if len1 == 0 || len2 == 0 {
        return 0.0;
    }

    let match_dist = (len1.max(len2) / 2).saturating_sub(1);
    let mut a_matched = vec![false; len1];
    let mut b_matched = vec![false; len2];
    let mut matches: usize = 0;

    for i in 0..len1 {
        let start = i.saturating_sub(match_dist);
        let end = (i + match_dist + 1).min(len2);
        for j in start..end {
            if b_matched[j] || a[i] != b[j] {
                continue;
            }
            a_matched[i] = true;
            b_matched[j] = true;
            matches += 1;
            break;
        }
    }
    if matches == 0 {
        return 0.0;
    }

    let mut transpositions: usize = 0;
    let mut k: usize = 0;
    for i in 0..len1 {
        if !a_matched[i] {
            continue;
        }
        while k < len2 && !b_matched[k] {
            k += 1;
        }
        if k < len2 && a[i] != b[k] {
            transpositions += 1;
        }
        k += 1;
    }

    let m = matches as f64;
    let jaro = (m / len1 as f64 + m / len2 as f64 + (m - (transpositions as f64) / 2.0) / m) / 3.0;
    let max_prefix = 4.min(len1).min(len2);
    let mut prefix = 0usize;
    for i in 0..max_prefix {
        if a[i] == b[i] {
            prefix += 1;
        } else {
            break;
        }
    }
    jaro + (prefix as f64) * 0.1 * (1.0 - jaro)
}
