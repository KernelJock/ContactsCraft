//! Pure-Rust newline-delimited JSON-RPC 2.0 MCP stdio server.
//!
//! Every tool dispatches identically through `contactscraft_engine::Engine` under the
//! caller-supplied `AutomationRoots` sandbox (ArtCraft Rule 18).

use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use contactscraft_core::{
    BackupProvider, BackupReason, CanonicalContact, ContactProfile, EmailEntry, GroupProviderKind,
    HygieneIssueType, MergeFieldOverrides, PhoneEntry, SmartFilter, contact_display_name,
    extract_work_domain,
};
use contactscraft_engine::{Command, CommandOutput, ConflictResolution, Engine, ExportFormat};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

const MAX_MCP_LINE_BYTES: u64 = 2 * 1024 * 1024;

fn tool_with_annotations(
    name: &str,
    description: &str,
    input_schema: Value,
    read_only: bool,
    destructive: bool,
    idempotent: bool,
    open_world: bool,
) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema,
        "annotations": {
            "readOnlyHint": read_only,
            "destructiveHint": destructive,
            "idempotentHint": idempotent,
            "openWorldHint": open_world,
        }
    })
}

fn ro_tool(name: &str, description: &str, input_schema: Value) -> Value {
    tool_with_annotations(name, description, input_schema, true, false, true, false)
}

fn write_tool(name: &str, description: &str, input_schema: Value, idempotent: bool) -> Value {
    tool_with_annotations(
        name,
        description,
        input_schema,
        false,
        false,
        idempotent,
        false,
    )
}

fn destructive_tool(name: &str, description: &str, input_schema: Value, idempotent: bool) -> Value {
    tool_with_annotations(
        name,
        description,
        input_schema,
        false,
        true,
        idempotent,
        false,
    )
}

fn network_tool(name: &str, description: &str, input_schema: Value, destructive: bool) -> Value {
    tool_with_annotations(
        name,
        description,
        input_schema,
        false,
        destructive,
        false,
        true,
    )
}

fn contact_and_group_tools() -> Vec<Value> {
    vec![
        ro_tool(
            "health",
            "Return workspace health and safety constants.",
            json!({ "type": "object", "properties": {} }),
        ),
        ro_tool(
            "list_contacts",
            "List contacts with optional search query.",
            json!({ "type": "object", "properties": { "query": { "type": "string" } } }),
        ),
        ro_tool(
            "get_contact",
            "Get a contact by UUID.",
            json!({ "type": "object", "required": ["id"], "properties": { "id": { "type": "string" } } }),
        ),
        write_tool(
            "create_contact",
            "Create a new canonical contact.",
            json!({
                "type": "object",
                "required": ["first_name"],
                "properties": {
                    "first_name": { "type": "string" },
                    "last_name": { "type": "string" },
                    "email": { "type": "string" },
                    "phone": { "type": "string" },
                    "company": { "type": "string" }
                }
            }),
            false,
        ),
        write_tool(
            "update_contact",
            "Replace an existing canonical contact JSON payload.",
            json!({ "type": "object", "required": ["contact"], "properties": { "contact": { "type": "object" } } }),
            true,
        ),
        write_tool(
            "patch_contact",
            "Update specific fields on an existing contact without sending the full contact JSON.",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string" },
                    "first_name": { "type": "string" },
                    "last_name": { "type": "string" },
                    "nick_name": { "type": ["string", "null"] },
                    "pronouns": { "type": ["string", "null"] },
                    "company": { "type": ["string", "null"] },
                    "title": { "type": ["string", "null"] },
                    "birthday": { "type": ["string", "null"] },
                    "anniversary": { "type": ["string", "null"] },
                    "notes": { "type": ["string", "null"] },
                    "profile": { "type": "string", "enum": ["work", "personal", "shared"] },
                    "pinned": { "type": "boolean" },
                    "add_email": { "type": "string" },
                    "email_label": { "type": "string" },
                    "add_phone": { "type": "string" },
                    "phone_label": { "type": "string" }
                }
            }),
            true,
        ),
        write_tool(
            "bulk_update_contacts",
            "Bulk update fields on multiple contact UUIDs.",
            json!({
                "type": "object",
                "required": ["contact_ids"],
                "properties": {
                    "contact_ids": { "type": "array", "items": { "type": "string" } },
                    "company": { "type": "string" },
                    "title": { "type": "string" },
                    "profile": { "type": "string" },
                    "pinned": { "type": "boolean" },
                    "clear_notes": { "type": "boolean" }
                }
            }),
            true,
        ),
        destructive_tool(
            "delete_contact",
            "Move a contact into 90-day Trash.",
            json!({ "type": "object", "required": ["id"], "properties": { "id": { "type": "string" } } }),
            true,
        ),
        destructive_tool(
            "bulk_delete_contacts",
            "Move multiple contacts into 90-day Trash (enforces mass-deletion guard unless force=true).",
            json!({
                "type": "object",
                "required": ["contact_ids"],
                "properties": {
                    "contact_ids": { "type": "array", "items": { "type": "string" } },
                    "force": { "type": "boolean" }
                }
            }),
            true,
        ),
        write_tool(
            "set_contact_avatar",
            "Set or clear a contact photo (base64-encoded image bytes, or null to remove).",
            json!({
                "type": "object",
                "required": ["contact_id"],
                "properties": {
                    "contact_id": { "type": "string" },
                    "base64_bytes": { "type": ["string", "null"] }
                }
            }),
            true,
        ),
        ro_tool(
            "parse_signature",
            "Extract contact fields from raw signature text.",
            json!({ "type": "object", "required": ["text"], "properties": { "text": { "type": "string" } } }),
        ),
        ro_tool(
            "list_groups",
            "List unified contact groups.",
            json!({ "type": "object", "properties": {} }),
        ),
        write_tool(
            "create_group",
            "Create a contact group.",
            json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string" },
                    "member_ids": { "type": "array", "items": { "type": "string" } }
                }
            }),
            false,
        ),
        write_tool(
            "update_group",
            "Rename or update members on a contact group.",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string" },
                    "name": { "type": "string" },
                    "member_ids": { "type": "array", "items": { "type": "string" } }
                }
            }),
            true,
        ),
        destructive_tool(
            "delete_group",
            "Delete a contact group.",
            json!({ "type": "object", "required": ["id"], "properties": { "id": { "type": "string" } } }),
            true,
        ),
        ro_tool(
            "list_smart_filters",
            "List saved Smart Filters.",
            json!({ "type": "object", "properties": {} }),
        ),
        write_tool(
            "save_smart_filter",
            "Create or update a Smart Filter.",
            json!({ "type": "object", "required": ["filter"], "properties": { "filter": { "type": "object" } } }),
            true,
        ),
        destructive_tool(
            "delete_smart_filter",
            "Delete a Smart Filter by ID.",
            json!({ "type": "object", "required": ["id"], "properties": { "id": { "type": "string" } } }),
            true,
        ),
        ro_tool(
            "evaluate_smart_filter",
            "Return matching contact UUIDs for a Smart Filter.",
            json!({ "type": "object", "required": ["id"], "properties": { "id": { "type": "string" } } }),
        ),
    ]
}

fn sync_and_maintenance_tools() -> Vec<Value> {
    vec![
        ro_tool(
            "scan_duplicates",
            "Run Union-Find duplicate clustering.",
            json!({ "type": "object", "properties": {} }),
        ),
        destructive_tool(
            "merge_contacts",
            "Merge two or more duplicate contacts.",
            json!({
                "type": "object",
                "required": ["contact_ids"],
                "properties": {
                    "contact_ids": { "type": "array", "items": { "type": "string" } },
                    "primary_id": { "type": "string" },
                    "overrides": { "type": "object" }
                }
            }),
            false,
        ),
        destructive_tool(
            "merge_all_exact",
            "Batch-merge all exact-match duplicate clusters.",
            json!({ "type": "object", "properties": {} }),
            true,
        ),
        write_tool(
            "ignore_duplicate_pair",
            "Ignore a pair of contact UUIDs in future duplicate scans.",
            json!({ "type": "object", "required": ["a", "b"], "properties": { "a": { "type": "string" }, "b": { "type": "string" } } }),
            true,
        ),
        ro_tool(
            "scan_hygiene",
            "Scan for duplicate fields, unformatted phones, and empty stubs.",
            json!({ "type": "object", "properties": {} }),
        ),
        write_tool(
            "apply_hygiene_fix",
            "Apply one hygiene fix to a contact.",
            json!({
                "type": "object",
                "required": ["contact_id", "issue_type"],
                "properties": {
                    "contact_id": { "type": "string" },
                    "issue_type": { "type": "string" }
                }
            }),
            true,
        ),
        ro_tool(
            "list_accounts",
            "List configured sync accounts.",
            json!({ "type": "object", "properties": {} }),
        ),
        ro_tool(
            "sync_preview",
            "Compute read-only outbound Sync Dry-Run Preview.",
            json!({ "type": "object", "properties": {} }),
        ),
        network_tool(
            "sync_run",
            "Run an async sync cycle across enabled accounts.",
            json!({
                "type": "object",
                "properties": {
                    "provider": { "type": "string" },
                    "force": { "type": "boolean" }
                }
            }),
            true,
        ),
        ro_tool(
            "list_conflicts",
            "List unresolved 3-way sync conflicts awaiting resolution.",
            json!({ "type": "object", "properties": {} }),
        ),
        write_tool(
            "resolve_conflict",
            "Resolve a 3-way sync conflict using keep_local, keep_remote, or custom contact payload.",
            json!({
                "type": "object",
                "required": ["conflict_id", "strategy"],
                "properties": {
                    "conflict_id": { "type": "string" },
                    "strategy": { "type": "string", "enum": ["keep_local", "keep_remote", "custom"] },
                    "contact": { "type": "object" }
                }
            }),
            true,
        ),
        write_tool(
            "resync_contact",
            "Queue a single contact for re-sync on one or all linked accounts.",
            json!({
                "type": "object",
                "required": ["contact_id"],
                "properties": {
                    "contact_id": { "type": "string" },
                    "account_id": { "type": "string" }
                }
            }),
            true,
        ),
        ro_tool(
            "list_trash",
            "List recoverable contacts in 90-day Trash.",
            json!({ "type": "object", "properties": {} }),
        ),
        write_tool(
            "restore_trash",
            "Restore a contact from 90-day Trash.",
            json!({ "type": "object", "required": ["contact_id"], "properties": { "contact_id": { "type": "string" } } }),
            true,
        ),
        destructive_tool(
            "purge_trash",
            "Permanently purge one contact (or all Trash when omitted).",
            json!({ "type": "object", "properties": { "contact_id": { "type": "string" } } }),
            true,
        ),
        ro_tool(
            "list_backups",
            "List saved .vcf backup snapshots.",
            json!({ "type": "object", "properties": {} }),
        ),
        write_tool(
            "create_backup",
            "Create a manual unified .vcf backup snapshot.",
            json!({ "type": "object", "properties": {} }),
            false,
        ),
        network_tool(
            "restore_backup",
            "Restore contacts from a named .vcf snapshot (optionally pushing to cloud).",
            json!({
                "type": "object",
                "required": ["provider", "filename"],
                "properties": {
                    "provider": { "type": "string" },
                    "filename": { "type": "string" },
                    "push_to_cloud": { "type": "boolean" }
                }
            }),
            true,
        ),
        write_tool(
            "import_file",
            "Import a .vcf or .csv file inside --automation-read-root.",
            json!({ "type": "object", "required": ["path"], "properties": { "path": { "type": "string" } } }),
            false,
        ),
        write_tool(
            "export_file",
            "Export contacts inside --automation-write-root as vcf, csv, ics, printable_list_html, or mailing_labels_html.",
            json!({
                "type": "object",
                "required": ["path", "format"],
                "properties": {
                    "path": { "type": "string" },
                    "format": {
                        "type": "string",
                        "enum": ["vcf", "csv", "ics", "printable_list_html", "mailing_labels_html"]
                    },
                    "contact_ids": { "type": "array", "items": { "type": "string" } }
                }
            }),
            true,
        ),
        ro_tool(
            "list_activity",
            "List redacted audit/activity events.",
            json!({ "type": "object", "properties": { "limit": { "type": "integer" } } }),
        ),
        ro_tool(
            "get_enrichment_context",
            "Return contact summary, work domain, domain peers, and stored enrichment suggestions.",
            json!({
                "type": "object",
                "required": ["contact_id"],
                "properties": { "contact_id": { "type": "string" } }
            }),
        ),
    ]
}

fn tool_definitions() -> Value {
    let mut tools = contact_and_group_tools();
    tools.extend(sync_and_maintenance_tools());
    Value::Array(tools)
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("missing required string argument '{key}'"))
}

fn req_uuid(args: &Value, key: &str) -> Result<Uuid, String> {
    let raw = req_str(args, key)?;
    Uuid::parse_str(raw).map_err(|e| format!("invalid UUID for '{key}': {e}"))
}

fn parse_uuid_vec(args: &Value, key: &str) -> Result<Vec<Uuid>, String> {
    let Some(arr) = args.get(key).and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| format!("'{key}' items must be UUID strings"))?;
        out.push(Uuid::parse_str(s).map_err(|e| format!("invalid UUID in '{key}': {e}"))?);
    }
    Ok(out)
}

fn map_contact_tool(name: &str, args: &Value) -> Result<Option<Command>, String> {
    let cmd = match name {
        "list_contacts" => Command::ListContacts {
            query: args.get("query").and_then(Value::as_str).map(str::to_owned),
            group_id: None,
            profile: None,
        },
        "get_contact" => Command::GetContact {
            id: req_uuid(args, "id")?,
        },
        "create_contact" => {
            let mut contact = CanonicalContact {
                id: Uuid::new_v4(),
                first_name: req_str(args, "first_name")?.trim().to_owned(),
                last_name: args
                    .get("last_name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned(),
                company: args
                    .get("company")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                ..CanonicalContact::default()
            };
            if let Some(email) = args
                .get("email")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                contact.emails.push(EmailEntry {
                    label: "Work".to_owned(),
                    email: email.to_owned(),
                });
            }
            if let Some(phone) = args
                .get("phone")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                contact.phones.push(PhoneEntry {
                    label: "Mobile".to_owned(),
                    number: phone.to_owned(),
                    country_code: None,
                });
            }
            Command::CreateContact {
                contact: Box::new(contact),
            }
        }
        "update_contact" => {
            let val = args
                .get("contact")
                .cloned()
                .ok_or_else(|| "missing required object argument 'contact'".to_owned())?;
            let contact: CanonicalContact =
                serde_json::from_value(val).map_err(|e| format!("invalid contact: {e}"))?;
            Command::UpdateContact {
                contact: Box::new(contact),
            }
        }
        "bulk_update_contacts" => {
            let profile = match args.get("profile").and_then(Value::as_str) {
                Some(raw) => Some(
                    serde_json::from_value::<ContactProfile>(Value::String(raw.to_owned()))
                        .map_err(|e| format!("invalid profile: {e}"))?,
                ),
                None => None,
            };
            Command::BulkUpdateContacts {
                contact_ids: parse_uuid_vec(args, "contact_ids")?,
                company: args
                    .get("company")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                title: args.get("title").and_then(Value::as_str).map(str::to_owned),
                profile,
                pinned: args.get("pinned").and_then(Value::as_bool),
                add_group_ids: parse_uuid_vec(args, "add_group_ids")?,
                remove_group_ids: parse_uuid_vec(args, "remove_group_ids")?,
                clear_notes: args
                    .get("clear_notes")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                normalize_phones_country: args
                    .get("normalize_phones_country")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            }
        }
        "delete_contact" => Command::DeleteContact {
            id: req_uuid(args, "id")?,
        },
        "bulk_delete_contacts" => Command::BulkDeleteContacts {
            contact_ids: parse_uuid_vec(args, "contact_ids")?,
            force: args.get("force").and_then(Value::as_bool).unwrap_or(false),
        },
        "set_contact_avatar" => {
            let contact_id = req_uuid(args, "contact_id")?;
            let bytes = match args.get("base64_bytes") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s.trim().is_empty() => None,
                Some(Value::String(s)) => Some(
                    BASE64_STANDARD
                        .decode(s.trim())
                        .map_err(|e| format!("invalid base64_bytes: {e}"))?,
                ),
                Some(_) => {
                    return Err("'base64_bytes' must be a base64 string or null".to_owned());
                }
            };
            Command::SetContactAvatar { contact_id, bytes }
        }
        "parse_signature" => Command::ParseSignature {
            text: req_str(args, "text")?.to_owned(),
        },
        _ => return Ok(None),
    };
    Ok(Some(cmd))
}

fn map_group_filter_tool(name: &str, args: &Value) -> Result<Option<Command>, String> {
    let cmd = match name {
        "list_groups" => Command::ListGroups,
        "create_group" => Command::CreateGroup {
            name: req_str(args, "name")?.to_owned(),
            provider: GroupProviderKind::All,
            member_ids: parse_uuid_vec(args, "member_ids")?,
        },
        "update_group" => Command::UpdateGroup {
            id: req_uuid(args, "id")?,
            name: args.get("name").and_then(Value::as_str).map(str::to_owned),
            member_ids: if args.get("member_ids").is_some() {
                Some(parse_uuid_vec(args, "member_ids")?)
            } else {
                None
            },
        },
        "delete_group" => Command::DeleteGroup {
            id: req_uuid(args, "id")?,
        },
        "list_smart_filters" => Command::ListSmartFilters,
        "save_smart_filter" => {
            let val = args
                .get("filter")
                .cloned()
                .ok_or_else(|| "missing required object argument 'filter'".to_owned())?;
            let filter: SmartFilter =
                serde_json::from_value(val).map_err(|e| format!("invalid smart filter: {e}"))?;
            Command::SaveSmartFilter { filter }
        }
        "delete_smart_filter" => Command::DeleteSmartFilter {
            id: req_str(args, "id")?.to_owned(),
        },
        "evaluate_smart_filter" => Command::EvaluateSmartFilter {
            id: req_str(args, "id")?.to_owned(),
        },
        _ => return Ok(None),
    };
    Ok(Some(cmd))
}

fn map_dedupe_sync_tool(name: &str, args: &Value) -> Result<Option<Command>, String> {
    let cmd = match name {
        "scan_duplicates" => Command::ScanDuplicates,
        "merge_contacts" => {
            let primary_id = match args.get("primary_id").and_then(Value::as_str) {
                Some(raw) if !raw.is_empty() => {
                    Some(Uuid::parse_str(raw).map_err(|e| format!("invalid primary_id: {e}"))?)
                }
                _ => None,
            };
            let overrides = match args.get("overrides") {
                Some(val) if !val.is_null() => Some(
                    serde_json::from_value::<MergeFieldOverrides>(val.clone())
                        .map_err(|e| format!("invalid overrides: {e}"))?,
                ),
                _ => None,
            };
            Command::MergeContacts {
                contact_ids: parse_uuid_vec(args, "contact_ids")?,
                primary_id,
                overrides,
            }
        }
        "merge_all_exact" => Command::MergeAllExact,
        "ignore_duplicate_pair" => Command::IgnoreDuplicatePair {
            a: req_uuid(args, "a")?,
            b: req_uuid(args, "b")?,
        },
        "scan_hygiene" => Command::ScanHygiene,
        "apply_hygiene_fix" => {
            let issue_raw = req_str(args, "issue_type")?;
            let issue_type: HygieneIssueType =
                serde_json::from_value(Value::String(issue_raw.to_owned()))
                    .map_err(|e| format!("invalid issue_type: {e}"))?;
            Command::ApplyHygieneFix {
                contact_id: req_uuid(args, "contact_id")?,
                issue_type,
            }
        }
        "list_accounts" => Command::ListAccounts,
        "sync_preview" => Command::SyncPreview,
        "sync_run" => Command::SyncRun {
            provider_filter: args
                .get("provider")
                .and_then(Value::as_str)
                .map(str::to_owned),
            force: args.get("force").and_then(Value::as_bool).unwrap_or(false),
        },
        "list_conflicts" => Command::ListConflicts,
        "resolve_conflict" => {
            let conflict_id = req_str(args, "conflict_id")?.to_owned();
            let strategy = req_str(args, "strategy")?;
            let resolution = match strategy {
                "keep_local" => ConflictResolution::KeepLocal,
                "keep_remote" => ConflictResolution::KeepRemote,
                "custom" => {
                    let val = args.get("contact").cloned().ok_or_else(|| {
                        "missing required object argument 'contact' for custom strategy".to_owned()
                    })?;
                    let contact: CanonicalContact = serde_json::from_value(val)
                        .map_err(|e| format!("invalid custom contact: {e}"))?;
                    ConflictResolution::Custom {
                        contact: Box::new(contact),
                    }
                }
                other => {
                    return Err(format!(
                        "invalid strategy '{other}': expected keep_local, keep_remote, or custom"
                    ));
                }
            };
            Command::ResolveConflict {
                conflict_id,
                resolution,
            }
        }
        "resync_contact" => Command::ResyncContact {
            contact_id: req_uuid(args, "contact_id")?,
            account_id: args
                .get("account_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        },
        _ => return Ok(None),
    };
    Ok(Some(cmd))
}

fn map_tool_to_command(name: &str, args: &Value) -> Result<Command, String> {
    if name == "health" {
        return Ok(Command::Health);
    }
    if let Some(cmd) = map_contact_tool(name, args)? {
        return Ok(cmd);
    }
    if let Some(cmd) = map_group_filter_tool(name, args)? {
        return Ok(cmd);
    }
    if let Some(cmd) = map_dedupe_sync_tool(name, args)? {
        return Ok(cmd);
    }
    match name {
        "list_trash" => Ok(Command::ListTrash),
        "restore_trash" => Ok(Command::RestoreTrash {
            contact_id: req_uuid(args, "contact_id")?,
        }),
        "purge_trash" => {
            let contact_id = match args.get("contact_id").and_then(Value::as_str) {
                Some(raw) if !raw.is_empty() => {
                    Some(Uuid::parse_str(raw).map_err(|e| format!("invalid contact_id: {e}"))?)
                }
                _ => None,
            };
            Ok(Command::PurgeTrash { contact_id })
        }
        "list_backups" => Ok(Command::ListBackups { provider: None }),
        "create_backup" => Ok(Command::CreateBackup {
            provider: BackupProvider::Unified,
            reason: BackupReason::Manual,
        }),
        "restore_backup" => {
            let prov_raw = req_str(args, "provider")?;
            let provider = BackupProvider::from_dir_name(prov_raw)
                .ok_or_else(|| format!("invalid backup provider '{prov_raw}'"))?;
            Ok(Command::RestoreBackup {
                provider,
                filename: req_str(args, "filename")?.to_owned(),
                push_to_cloud: args
                    .get("push_to_cloud")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        }
        "import_file" => Ok(Command::ImportFile {
            path: PathBuf::from(req_str(args, "path")?),
        }),
        "export_file" => {
            let format = match req_str(args, "format")?.to_ascii_lowercase().as_str() {
                "vcf" => ExportFormat::Vcf,
                "csv" => ExportFormat::Csv,
                "ics" | "ics_calendar" => ExportFormat::IcsCalendar,
                "printable_html" | "printable_list_html" => ExportFormat::PrintableListHtml,
                "mailing_labels_html" | "labels_html" => ExportFormat::MailingLabelsHtml,
                other => return Err(format!("unsupported export format '{other}'")),
            };
            let contact_ids = if args.get("contact_ids").is_some() {
                Some(parse_uuid_vec(args, "contact_ids")?)
            } else {
                None
            };
            Ok(Command::ExportFile {
                path: PathBuf::from(req_str(args, "path")?),
                format,
                contact_ids,
            })
        }
        "list_activity" => Ok(Command::ListActivity {
            limit: args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| usize::try_from(n).unwrap_or(usize::MAX)),
        }),
        other => Err(format!("unknown tool '{other}'")),
    }
}

fn apply_optional_string_patch(args: &Value, key: &str, target: &mut Option<String>) {
    match args.get(key) {
        Some(Value::Null) => *target = None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            *target = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        }
        _ => {}
    }
}

fn apply_contact_patch(contact: &mut CanonicalContact, args: &Value) -> Result<(), String> {
    if let Some(s) = args.get("first_name").and_then(Value::as_str) {
        contact.first_name = s.trim().to_owned();
    }
    if let Some(s) = args.get("last_name").and_then(Value::as_str) {
        contact.last_name = s.trim().to_owned();
    }
    apply_optional_string_patch(args, "nick_name", &mut contact.nick_name);
    apply_optional_string_patch(args, "pronouns", &mut contact.pronouns);
    apply_optional_string_patch(args, "company", &mut contact.company);
    apply_optional_string_patch(args, "title", &mut contact.title);
    apply_optional_string_patch(args, "birthday", &mut contact.birthday);
    apply_optional_string_patch(args, "anniversary", &mut contact.anniversary);
    apply_optional_string_patch(args, "notes", &mut contact.notes);
    if let Some(raw) = args.get("profile").and_then(Value::as_str) {
        contact.profile = serde_json::from_value::<ContactProfile>(Value::String(raw.to_owned()))
            .map_err(|e| format!("invalid profile: {e}"))?;
    }
    if let Some(pinned) = args.get("pinned").and_then(Value::as_bool) {
        contact.pinned = pinned;
    }
    if let Some(email) = args
        .get("add_email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let label = args
            .get("email_label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Work");
        contact.emails.push(EmailEntry {
            label: label.to_owned(),
            email: email.to_owned(),
        });
    }
    if let Some(phone) = args
        .get("add_phone")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let label = args
            .get("phone_label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Mobile");
        contact.phones.push(PhoneEntry {
            label: label.to_owned(),
            number: phone.to_owned(),
            country_code: None,
        });
    }
    Ok(())
}

async fn execute_tool_call(engine: &mut Engine, tool_name: &str, args: &Value) -> Value {
    let result = if tool_name == "patch_contact" {
        execute_patch_contact(engine, args)
            .await
            .and_then(|out| serde_json::to_value(out).map_err(|e| e.to_string()))
    } else if tool_name == "get_enrichment_context" {
        execute_get_enrichment_context(engine, args).await
    } else {
        match map_tool_to_command(tool_name, args) {
            Ok(cmd) => engine
                .dispatch_async(cmd)
                .await
                .map_err(|err| err.to_string())
                .and_then(|out| serde_json::to_value(out).map_err(|e| e.to_string())),
            Err(err_msg) => Err(err_msg),
        }
    };
    match result {
        Ok(value) => {
            let text = serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_owned());
            json!({
                "content": [{ "type": "text", "text": text }],
                "isError": false
            })
        }
        Err(err_msg) => json!({
            "content": [{ "type": "text", "text": err_msg }],
            "isError": true
        }),
    }
}

async fn execute_get_enrichment_context(
    engine: &mut Engine,
    args: &Value,
) -> Result<Value, String> {
    let contact_id = req_uuid(args, "contact_id")?;
    let target = match engine
        .dispatch_async(Command::GetContact { id: contact_id })
        .await
        .map_err(|e| e.to_string())?
    {
        CommandOutput::Contact(c) => *c,
        _ => return Err(format!("contact '{contact_id}' not found")),
    };
    let work_domain = extract_work_domain(&target);
    let peers: Vec<Value> = match (
        work_domain.as_deref(),
        engine
            .dispatch_async(Command::ListContacts {
                query: None,
                group_id: None,
                profile: None,
            })
            .await,
    ) {
        (Some(domain), Ok(CommandOutput::Contacts { contacts })) => contacts
            .into_iter()
            .filter(|c| c.id != contact_id && extract_work_domain(c).as_deref() == Some(domain))
            .map(|c| {
                json!({
                    "id": c.id.to_string(),
                    "name": contact_display_name(&c),
                    "company": c.company,
                    "title": c.title,
                })
            })
            .collect(),
        _ => Vec::new(),
    };
    let suggestions = match engine
        .dispatch_async(Command::ListEnrichmentSuggestions {
            contact_id: Some(contact_id),
        })
        .await
        .map_err(|e| e.to_string())?
    {
        CommandOutput::EnrichmentSuggestions(items) => items,
        _ => Vec::new(),
    };
    Ok(json!({
        "contact": {
            "id": target.id.to_string(),
            "name": contact_display_name(&target),
            "company": target.company,
            "title": target.title,
            "emails": target.emails.iter().map(|e| e.email.as_str()).collect::<Vec<_>>(),
        },
        "work_domain": work_domain,
        "domain_peers": peers,
        "suggestions": suggestions,
    }))
}

async fn execute_patch_contact(engine: &mut Engine, args: &Value) -> Result<CommandOutput, String> {
    let id = req_uuid(args, "id")?;
    let existing = engine
        .dispatch_async(Command::GetContact { id })
        .await
        .map_err(|err| err.to_string())?;
    let CommandOutput::Contact(mut contact) = existing else {
        return Err(format!("contact '{id}' not found"));
    };
    apply_contact_patch(&mut contact, args)?;
    engine
        .dispatch_async(Command::UpdateContact { contact })
        .await
        .map_err(|err| err.to_string())
}

fn invalid_request(id: Value, msg: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32600, "message": format!("Invalid Request: {msg}") }
    })
}

async fn handle_request(engine: &mut Engine, req: &Value) -> Option<Value> {
    let Some(obj) = req.as_object() else {
        return Some(invalid_request(Value::Null, "request must be an object"));
    };
    let id = obj.get("id").cloned();
    let method = match obj.get("method").and_then(Value::as_str) {
        Some(m) => m,
        None => {
            let resp_id = id.unwrap_or(Value::Null);
            return Some(invalid_request(resp_id, "missing or non-string method"));
        }
    };

    // Notifications carry no `id` and expect no reply.
    let resp_id = id?;
    if method == "notifications/initialized" {
        return (!resp_id.is_null())
            .then(|| json!({ "jsonrpc": "2.0", "id": resp_id, "result": {} }));
    }

    let response = match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": resp_id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "contactscraft-cli",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }
        }),
        "ping" => json!({ "jsonrpc": "2.0", "id": resp_id, "result": {} }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": resp_id,
            "result": { "tools": tool_definitions() }
        }),
        "tools/call" => {
            let params = obj.get("params").unwrap_or(&Value::Null);
            let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").unwrap_or(&Value::Null);
            let tool_result = execute_tool_call(engine, tool_name, args).await;
            json!({
                "jsonrpc": "2.0",
                "id": resp_id,
                "result": tool_result
            })
        }
        other => json!({
            "jsonrpc": "2.0",
            "id": resp_id,
            "error": { "code": -32601, "message": format!("method not found: {other}") }
        }),
    };
    Some(response)
}

async fn read_bounded_line(
    reader: &mut BufReader<tokio::io::Stdin>,
) -> Result<Option<Vec<u8>>, std::io::Error> {
    let mut buf = Vec::new();
    let read = reader
        .take(MAX_MCP_LINE_BYTES + 1)
        .read_until(b'\n', &mut buf)
        .await?;
    if read == 0 {
        return Ok(None);
    }
    if (buf.len() as u64) > MAX_MCP_LINE_BYTES {
        // Drain rest of oversized line so framing stays aligned.
        let mut discard = Vec::new();
        while !buf.ends_with(b"\n") {
            buf.clear();
            let n = reader.take(8192).read_until(b'\n', &mut discard).await?;
            if n == 0 || discard.ends_with(b"\n") {
                break;
            }
            discard.clear();
        }
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "MCP request line exceeds 2 MiB limit",
        ));
    }
    Ok(Some(buf))
}

async fn write_json_line(
    stdout: &mut tokio::io::Stdout,
    value: &Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut buf = serde_json::to_vec(value)?;
    buf.push(b'\n');
    stdout.write_all(&buf).await?;
    stdout.flush().await?;
    Ok(())
}

/// Serve newline-delimited JSON-RPC 2.0 MCP requests over stdin/stdout until EOF.
pub async fn serve_stdio(mut engine: Engine) -> Result<(), Box<dyn std::error::Error>> {
    let mut reader = BufReader::new(tokio::io::stdin());
    let mut stdout = tokio::io::stdout();

    loop {
        let bytes = match read_bounded_line(&mut reader).await {
            Ok(Some(b)) => b,
            Ok(None) => break,
            Err(err) => {
                let err_resp = invalid_request(Value::Null, &err.to_string());
                write_json_line(&mut stdout, &err_resp).await?;
                continue;
            }
        };
        let line = String::from_utf8_lossy(&bytes);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("parse error: {err}") }
                });
                write_json_line(&mut stdout, &err_resp).await?;
                continue;
            }
        };
        if let Some(resp) = handle_request(&mut engine, &req).await {
            write_json_line(&mut stdout, &resp).await?;
        }
    }
    Ok(())
}

/// Serve JSON-RPC 2.0 MCP requests over loopback-only Streamable HTTP (`POST /mcp`).
pub async fn serve_http(engine: Engine, bind_addr: std::net::SocketAddr) -> Result<(), String> {
    if !bind_addr.ip().is_loopback() {
        return Err(format!(
            "refusing to bind MCP HTTP endpoint to non-loopback address {bind_addr}"
        ));
    }
    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .map_err(|e| format!("failed binding MCP HTTP listener on {bind_addr}: {e}"))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| format!("failed reading bound MCP HTTP address: {e}"))?;
    eprintln!("ContactsCraft MCP HTTP listening on http://{local_addr}/mcp");

    let shared_engine = std::sync::Arc::new(tokio::sync::Mutex::new(engine));
    let conn_limit = std::sync::Arc::new(tokio::sync::Semaphore::new(32));
    loop {
        let (stream, _peer) = listener
            .accept()
            .await
            .map_err(|e| format!("MCP HTTP accept failed: {e}"))?;
        let Ok(permit) = std::sync::Arc::clone(&conn_limit).try_acquire_owned() else {
            let _ = stream;
            continue;
        };
        let eng = std::sync::Arc::clone(&shared_engine);
        tokio::spawn(async move {
            let _permit = permit;
            let _ = handle_http_connection(stream, eng).await;
        });
    }
}

fn is_loopback_host_header(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let host = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split_once(']').map(|(h, _)| h).unwrap_or("")
    } else if let Some((h, port)) = trimmed.rsplit_once(':') {
        if port.bytes().all(|b| b.is_ascii_digit()) {
            h
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    host.eq_ignore_ascii_case("localhost")
        || host == "127.0.0.1"
        || host == "::1"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn is_loopback_origin_header(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("null") {
        return false;
    }
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"));
    let Some(after_scheme) = rest else {
        return false;
    };
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    !authority.contains('@') && is_loopback_host_header(authority)
}

fn is_json_content_type(raw: &str) -> bool {
    raw.split(';')
        .next()
        .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/json"))
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await?;
    let _ = stream.shutdown().await;
    Ok(())
}

fn parse_mcp_http_headers<'a>(
    lines: impl Iterator<Item = &'a str>,
) -> Result<usize, (&'static str, &'static str)> {
    let mut content_length: Option<usize> = None;
    let mut has_host = false;
    let mut valid_host = false;
    let mut invalid_origin = false;
    let mut content_type_ok = false;
    let mut has_chunked = false;
    for line in lines {
        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        let hdr = name.trim();
        if hdr.eq_ignore_ascii_case("host") {
            has_host = true;
            valid_host = is_loopback_host_header(val);
        } else if hdr.eq_ignore_ascii_case("origin") {
            invalid_origin |= !is_loopback_origin_header(val);
        } else if hdr.eq_ignore_ascii_case("content-type") {
            content_type_ok = is_json_content_type(val);
        } else if hdr.eq_ignore_ascii_case("transfer-encoding") {
            has_chunked |= val.to_ascii_lowercase().contains("chunked");
        } else if hdr.eq_ignore_ascii_case("content-length") {
            match val.trim().parse::<u64>() {
                Ok(n) if n <= MAX_MCP_LINE_BYTES => {
                    content_length = usize::try_from(n).ok();
                }
                Ok(_) => return Err(("413 Payload Too Large", "request body exceeds 2 MiB limit")),
                Err(_) => return Err(("400 Bad Request", "invalid Content-Length")),
            }
        }
    }
    if has_host && !valid_host {
        return Err(("403 Forbidden", "non-loopback Host rejected"));
    }
    if invalid_origin {
        return Err(("403 Forbidden", "cross-origin request rejected"));
    }
    if !content_type_ok {
        return Err((
            "415 Unsupported Media Type",
            "expected Content-Type: application/json",
        ));
    }
    if has_chunked {
        return Err((
            "501 Not Implemented",
            "chunked Transfer-Encoding is not supported",
        ));
    }
    content_length.ok_or(("411 Length Required", "Content-Length header is required"))
}

async fn handle_http_connection(
    mut stream: tokio::net::TcpStream,
    engine: std::sync::Arc<tokio::sync::Mutex<Engine>>,
) -> std::io::Result<()> {
    const MAX_HEADER_BYTES: usize = 32 * 1024;
    const HTTP_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];

    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return write_http_response(
                &mut stream,
                "413 Payload Too Large",
                "text/plain",
                b"headers too large",
            )
            .await;
        }
        let read_res = tokio::time::timeout(HTTP_IO_TIMEOUT, stream.read(&mut chunk)).await;
        let Ok(Ok(n)) = read_res else {
            return Ok(());
        };
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
    };

    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut req_parts = request_line.split_whitespace();
    let method = req_parts.next().unwrap_or_default();
    let target = req_parts.next().unwrap_or_default();
    let path = target.split('?').next().unwrap_or(target);

    if path != "/mcp" {
        return write_http_response(&mut stream, "404 Not Found", "text/plain", b"not found").await;
    }
    if method != "POST" {
        return write_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain",
            b"method not allowed",
        )
        .await;
    }

    let content_length = match parse_mcp_http_headers(lines) {
        Ok(n) => n,
        Err((status, msg)) => {
            return write_http_response(&mut stream, status, "text/plain", msg.as_bytes()).await;
        }
    };

    let body_start = header_end + 4;
    let mut body = buf[body_start..].to_vec();
    if body.len() as u64 > MAX_MCP_LINE_BYTES {
        return write_http_response(
            &mut stream,
            "413 Payload Too Large",
            "text/plain",
            b"request body exceeds 2 MiB limit",
        )
        .await;
    }
    while body.len() < content_length {
        let Ok(Ok(n)) = tokio::time::timeout(HTTP_IO_TIMEOUT, stream.read(&mut chunk)).await else {
            return Ok(());
        };
        if n == 0 {
            break;
        }
        if (body.len() + n) as u64 > MAX_MCP_LINE_BYTES {
            return write_http_response(
                &mut stream,
                "413 Payload Too Large",
                "text/plain",
                b"request body exceeds 2 MiB limit",
            )
            .await;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    if content_length > 0 && body.len() > content_length {
        body.truncate(content_length);
    }

    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            let err_resp = json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("parse error: {err}") }
            });
            let bytes = serde_json::to_vec(&err_resp).unwrap_or_default();
            return write_http_response(&mut stream, "400 Bad Request", "application/json", &bytes)
                .await;
        }
    };

    let mut guard = engine.lock().await;
    match handle_request(&mut guard, &req).await {
        Some(resp) => {
            let bytes = serde_json::to_vec(&resp).unwrap_or_default();
            write_http_response(&mut stream, "200 OK", "application/json", &bytes).await
        }
        None => write_http_response(&mut stream, "202 Accepted", "application/json", &[]).await,
    }
}
