//! Opt-in loopback-only local HTTP LLM auto-detection (Ollama, LM Studio, Foundry Local)
//! and strict JSON-schema structured-output helpers for signature parsing and borderline
//! duplicate adjudication.

use std::time::Duration;

use contactscraft_core::{CanonicalContact, contact_display_name};
use contactscraft_vcard::{ParsedEmail, ParsedPhone, ParsedSignature};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::types::SyncError;

/// Supported local OpenAI-compatible HTTP inference runtimes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalLlmRuntimeKind {
    Ollama,
    LmStudio,
    FoundryLocal,
    Custom,
}

impl LocalLlmRuntimeKind {
    /// Human-readable runtime label for Settings badges.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama",
            Self::LmStudio => "LM Studio",
            Self::FoundryLocal => "Foundry Local",
            Self::Custom => "Local LLM",
        }
    }

    /// Default loopback base URL for each known runtime.
    #[must_use]
    pub const fn default_base_url(self) -> &'static str {
        match self {
            Self::Ollama => "http://127.0.0.1:11434",
            Self::LmStudio => "http://127.0.0.1:1234",
            Self::FoundryLocal => "http://127.0.0.1:5272",
            Self::Custom => "http://127.0.0.1:11434",
        }
    }
}

/// Active local LLM endpoint discovered via non-blocking loopback probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedLocalLlm {
    pub kind: LocalLlmRuntimeKind,
    pub base_url: String,
    pub model: String,
}

impl DetectedLocalLlm {
    /// Compact label displayed in UI status pills (e.g. `"Ollama · llama3.2"`).
    #[must_use]
    pub fn display_label(&self) -> String {
        format!("{} · {}", self.kind.label(), self.model)
    }
}

/// Advisory-only verdict emitted when adjudicating borderline duplicates (`0.65–0.85`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BorderlineDuplicateVerdict {
    pub is_same_person: bool,
    pub confidence: u8,
    pub reason: String,
}

const PROBE_TIMEOUT_MS: u64 = 800;
const COMPLETION_TIMEOUT_SECS: u64 = 15;

fn is_loopback_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return false;
    }
    match parsed.host_str() {
        Some("localhost") | Some("127.0.0.1") | Some("::1") | Some("[::1]") => true,
        Some(host) => host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()),
        None => false,
    }
}

/// Build an HTTP client configured for fast loopback-only local LLM calls.
pub fn build_local_llm_http_client() -> Result<reqwest::Client, SyncError> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_millis(PROBE_TIMEOUT_MS))
        .timeout(Duration::from_secs(COMPLETION_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("ContactsCraft/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| SyncError::Http(format!("failed building local LLM HTTP client: {e}")))
}

/// Probe the supplied loopback endpoints (`GET /v1/models`) and return the first runtime
/// reporting at least one model ID. Non-loopback URLs are skipped.
pub async fn probe_local_llm_endpoints(
    client: &reqwest::Client,
    endpoints: &[(LocalLlmRuntimeKind, String)],
) -> Option<DetectedLocalLlm> {
    let mut set = tokio::task::JoinSet::new();
    for (priority, (kind, raw_base)) in endpoints.iter().enumerate() {
        let base = raw_base.trim().trim_end_matches('/').to_owned();
        if !is_loopback_url(&base) {
            continue;
        }
        let client = client.clone();
        let kind = *kind;
        set.spawn(async move {
            let url = format!("{base}/v1/models");
            let resp = client
                .get(&url)
                .timeout(Duration::from_millis(PROBE_TIMEOUT_MS))
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let payload = resp.json::<serde_json::Value>().await.ok()?;
            let model_id = payload
                .get("data")
                .and_then(|d| d.as_array())
                .and_then(|arr| arr.first())
                .and_then(|item| item.get("id"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            Some((
                priority,
                DetectedLocalLlm {
                    kind,
                    base_url: base,
                    model: model_id.to_owned(),
                },
            ))
        });
    }
    let mut best: Option<(usize, DetectedLocalLlm)> = None;
    while let Some(joined) = set.join_next().await {
        if let Ok(Some((priority, llm))) = joined
            && best.as_ref().is_none_or(|(bp, _)| priority < *bp)
        {
            best = Some((priority, llm));
        }
    }
    best.map(|(_, llm)| llm)
}

/// Probe default loopback endpoints for Ollama, LM Studio, and Microsoft Foundry Local.
pub async fn detect_local_llm(client: &reqwest::Client) -> Option<DetectedLocalLlm> {
    let defaults = [
        (
            LocalLlmRuntimeKind::Ollama,
            LocalLlmRuntimeKind::Ollama.default_base_url().to_owned(),
        ),
        (
            LocalLlmRuntimeKind::LmStudio,
            LocalLlmRuntimeKind::LmStudio.default_base_url().to_owned(),
        ),
        (
            LocalLlmRuntimeKind::FoundryLocal,
            LocalLlmRuntimeKind::FoundryLocal
                .default_base_url()
                .to_owned(),
        ),
    ];
    probe_local_llm_endpoints(client, &defaults).await
}

fn strip_code_fences(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let after_lang = rest.split_once('\n').map(|(_, body)| body).unwrap_or(rest);
        return after_lang
            .trim()
            .strip_suffix("```")
            .unwrap_or(after_lang)
            .trim();
    }
    trimmed
}

async fn call_structured_completion(
    client: &reqwest::Client,
    runtime: &DetectedLocalLlm,
    system_prompt: &str,
    user_prompt: &str,
    schema_name: &str,
    schema: serde_json::Value,
) -> Result<serde_json::Value, SyncError> {
    let base = runtime.base_url.trim().trim_end_matches('/');
    if !is_loopback_url(base) {
        return Err(SyncError::Http(
            "local LLM endpoint must be a loopback address".to_owned(),
        ));
    }
    let body = serde_json::json!({
        "model": runtime.model,
        "temperature": 0.0,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": user_prompt }
        ],
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": schema_name,
                "strict": true,
                "schema": schema
            }
        }
    });
    let resp = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&body)
        .timeout(Duration::from_secs(COMPLETION_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| SyncError::Http(format!("local LLM request failed: {e}")))?;
    if !resp.status().is_success() {
        return Err(SyncError::Http(format!(
            "local LLM returned HTTP {}",
            resp.status().as_u16()
        )));
    }
    let json: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| SyncError::Http(format!("failed decoding local LLM response: {e}")))?;
    let content = json
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| SyncError::Http("local LLM response missing message content".to_owned()))?;
    let cleaned = strip_code_fences(content);
    serde_json::from_str(cleaned)
        .map_err(|e| SyncError::Http(format!("failed parsing structured local LLM JSON: {e}")))
}

/// Parse an unstructured email signature or bio into a [`ParsedSignature`] via a local LLM.
pub async fn parse_signature_with_local_llm(
    client: &reqwest::Client,
    runtime: &DetectedLocalLlm,
    raw_text: &str,
) -> Result<ParsedSignature, SyncError> {
    let schema = serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["first_name", "last_name", "company", "title", "emails", "phones"],
        "properties": {
            "first_name": { "type": ["string", "null"] },
            "last_name": { "type": ["string", "null"] },
            "company": { "type": ["string", "null"] },
            "title": { "type": ["string", "null"] },
            "emails": { "type": "array", "items": { "type": "string" } },
            "phones": { "type": "array", "items": { "type": "string" } }
        }
    });
    let value = call_structured_completion(
        client,
        runtime,
        "Extract contact fields from the signature text. Return JSON matching the schema only.",
        raw_text,
        "parsed_signature",
        schema,
    )
    .await?;

    let opt_str = |key: &str| {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let emails = value
        .get("emails")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|email| ParsedEmail {
                    label: "Work".to_owned(),
                    email: email.to_owned(),
                })
                .collect()
        })
        .unwrap_or_default();
    let phones = value
        .get("phones")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|number| ParsedPhone {
                    label: "Work".to_owned(),
                    number: number.to_owned(),
                    country_code: None,
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(ParsedSignature {
        first_name: opt_str("first_name"),
        last_name: opt_str("last_name"),
        company: opt_str("company"),
        title: opt_str("title"),
        emails,
        phones,
    })
}

/// Ask a local LLM to adjudicate whether two borderline contact records represent the same
/// person. Advisory only — never mutates contacts.
pub async fn adjudicate_borderline_duplicate(
    client: &reqwest::Client,
    runtime: &DetectedLocalLlm,
    left: &CanonicalContact,
    right: &CanonicalContact,
) -> Result<BorderlineDuplicateVerdict, SyncError> {
    let schema = serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["is_same_person", "confidence", "reason"],
        "properties": {
            "is_same_person": { "type": "boolean" },
            "confidence": { "type": "integer", "minimum": 0, "maximum": 100 },
            "reason": { "type": "string" }
        }
    });
    let summarize = |c: &CanonicalContact| {
        serde_json::json!({
            "name": contact_display_name(c),
            "company": c.company,
            "title": c.title,
            "emails": c.emails.iter().map(|e| e.email.as_str()).collect::<Vec<_>>(),
            "phones": c.phones.iter().map(|p| p.number.as_str()).collect::<Vec<_>>(),
        })
    };
    let prompt = serde_json::json!({
        "left": summarize(left),
        "right": summarize(right),
    })
    .to_string();

    let value = call_structured_completion(
        client,
        runtime,
        "Determine whether these two contact records represent the same person. Return JSON matching the schema only.",
        &prompt,
        "duplicate_verdict",
        schema,
    )
    .await?;

    let is_same_person = value
        .get("is_same_person")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let confidence = value
        .get("confidence")
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
        .min(100) as u8;
    let reason = value
        .get("reason")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_owned();

    Ok(BorderlineDuplicateVerdict {
        is_same_person,
        confidence,
        reason,
    })
}
