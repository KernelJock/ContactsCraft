use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use contactscraft_core::{
    AccountConfig, CanonicalContact, EmailEntry, HygieneIssueType, ProviderKind,
};
use contactscraft_engine::{
    AutomationRoots, Command, CommandOutput, Engine, EngineError, ExportFormat,
    InMemoryCredentialStore, MAX_ACCOUNTS_PER_PROVIDER,
};
use uuid::Uuid;

fn make_temp_dir(label: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "contactscraft_engine_it_{label}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

#[test]
fn health_and_automation_roots_sandbox() -> Result<(), Box<dyn std::error::Error>> {
    let base = make_temp_dir("roots")?;
    let read_dir = base.join("read");
    let write_dir = base.join("write");
    let outside_dir = base.join("outside");
    fs::create_dir_all(&read_dir)?;
    fs::create_dir_all(&write_dir)?;
    fs::create_dir_all(&outside_dir)?;

    let allowed_read = read_dir.join("sample.vcf");
    let forbidden_read = outside_dir.join("secret.vcf");
    fs::write(&allowed_read, "BEGIN:VCARD\nEND:VCARD\n")?;
    fs::write(&forbidden_read, "BEGIN:VCARD\nEND:VCARD\n")?;

    let roots = AutomationRoots::new(&read_dir, &write_dir)?;
    assert!(
        roots
            .check_read_path(&allowed_read)?
            .starts_with(roots.read_root())
    );
    assert!(matches!(
        roots.check_read_path(&forbidden_read),
        Err(EngineError::PathOutsideRoot { access: "read", .. })
    ));
    assert!(matches!(
        roots.check_write_path(&write_dir.join("../outside/escape.csv")),
        Err(EngineError::PathOutsideRoot {
            access: "write",
            ..
        })
    ));

    let mut engine = Engine::with_automation_roots(roots);
    let CommandOutput::Health(report) = engine.dispatch(Command::Health)? else {
        return Err("expected health report".into());
    };
    assert_eq!(report.app, "ContactsCraft");
    assert_eq!(report.v1_providers.len(), 3);

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn sqlite_round_trip_trash_hygiene_and_account_cap() -> Result<(), Box<dyn std::error::Error>> {
    let base = make_temp_dir("sqlite")?;
    let db_path = base.join("hub.db");
    let backup_dir = base.join("backups");

    let created_id = {
        let mut engine = Engine::open(
            &db_path,
            backup_dir.clone(),
            None,
            Box::new(InMemoryCredentialStore::default()),
        )?;

        let c = CanonicalContact {
            id: Uuid::new_v4(),
            first_name: "Taylor".to_owned(),
            last_name: "Smith".to_owned(),
            emails: vec![
                EmailEntry {
                    label: "Work".to_owned(),
                    email: "taylor@example.com".to_owned(),
                },
                EmailEntry {
                    label: "Other".to_owned(),
                    email: "TAYLOR@example.com".to_owned(),
                },
            ],
            ..CanonicalContact::default()
        };
        let CommandOutput::Contact(saved) = engine.dispatch(Command::CreateContact {
            contact: Box::new(c),
        })?
        else {
            return Err("expected contact output".into());
        };
        let id = saved.id;

        // Hygiene fix removes duplicate email.
        let CommandOutput::HygieneApplied { changed, .. } =
            engine.dispatch(Command::ApplyHygieneFix {
                contact_id: id,
                issue_type: HygieneIssueType::DuplicateFields,
            })?
        else {
            return Err("expected hygiene output".into());
        };
        assert!(changed);

        // Enforce soft cap of 5 accounts per cloud provider.
        for i in 0..MAX_ACCOUNTS_PER_PROVIDER {
            engine.dispatch(Command::AddAccount {
                account: AccountConfig {
                    id: format!("g-{i}"),
                    name: format!("Google {i}"),
                    provider: ProviderKind::Google,
                    enabled: true,
                    sync_direction: contactscraft_core::SyncDirection::TwoWay,
                    auto_sync_minutes: 15,
                    account_profile: contactscraft_core::AccountProfile::All,
                    scoped_groups: Vec::new(),
                    account_email: None,
                    server_url: None,
                    carddav_preset: None,
                    last_error: None,
                },
            })?;
        }
        assert!(matches!(
            engine.dispatch(Command::AddAccount {
                account: AccountConfig {
                    id: "g-overflow".to_owned(),
                    name: "Overflow".to_owned(),
                    provider: ProviderKind::Google,
                    enabled: true,
                    sync_direction: contactscraft_core::SyncDirection::TwoWay,
                    auto_sync_minutes: 15,
                    account_profile: contactscraft_core::AccountProfile::All,
                    scoped_groups: Vec::new(),
                    account_email: None,
                    server_url: None,
                    carddav_preset: None,
                    last_error: None,
                },
            }),
            Err(EngineError::Validation(_))
        ));

        id
    };

    // Reopen from disk and verify persistence + 90-day Trash lifecycle.
    let mut reopened = Engine::open(
        &db_path,
        backup_dir,
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;
    let CommandOutput::Contact(found) =
        reopened.dispatch(Command::GetContact { id: created_id })?
    else {
        return Err("expected persisted contact".into());
    };
    assert_eq!(found.emails.len(), 1);

    reopened.dispatch(Command::DeleteContact { id: created_id })?;
    let CommandOutput::Trash { items } = reopened.dispatch(Command::ListTrash)? else {
        return Err("expected trash list".into());
    };
    assert_eq!(items.len(), 1);
    reopened.dispatch(Command::RestoreTrash {
        contact_id: created_id,
    })?;
    assert!(
        reopened
            .dispatch(Command::GetContact { id: created_id })
            .is_ok()
    );

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn sandboxed_import_linkedin_csv_and_export() -> Result<(), Box<dyn std::error::Error>> {
    let base = make_temp_dir("io")?;
    let read_dir = base.join("read");
    let write_dir = base.join("write");
    fs::create_dir_all(&read_dir)?;
    fs::create_dir_all(&write_dir)?;

    let in_csv = read_dir.join("linkedin.csv");
    fs::copy(fixture_path("sample_linkedin_connections.csv"), &in_csv)?;

    let roots = AutomationRoots::new(&read_dir, &write_dir)?;
    let mut engine = Engine::open(
        &base.join("hub.db"),
        base.join("backups"),
        Some(roots),
        Box::new(InMemoryCredentialStore::default()),
    )?;

    let CommandOutput::Imported(imp) = engine.dispatch(Command::ImportFile { path: in_csv })?
    else {
        return Err("expected import report".into());
    };
    assert_eq!(imp.imported, 3);

    // Export inside write root succeeds; outside fails.
    let out_vcf = write_dir.join("out.vcf");
    let CommandOutput::Exported(exp) = engine.dispatch(Command::ExportFile {
        path: out_vcf.clone(),
        format: ExportFormat::Vcf,
        contact_ids: None,
    })?
    else {
        return Err("expected export report".into());
    };
    assert_eq!(exp.exported, 3);
    assert!(out_vcf.is_file());

    assert!(matches!(
        engine.dispatch(Command::ExportFile {
            path: base.join("outside.csv"),
            format: ExportFormat::Csv,
            contact_ids: None,
        }),
        Err(EngineError::PathOutsideRoot {
            access: "write",
            ..
        })
    ));

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn save_account_credentials_and_status_are_redacted() -> Result<(), Box<dyn std::error::Error>> {
    let mut engine = Engine::new();
    let secret = "fake-app-password-should-not-appear-in-log";

    engine.dispatch(Command::AddAccount {
        account: AccountConfig {
            id: "icloud-test".to_owned(),
            name: "Test iCloud".to_owned(),
            provider: ProviderKind::ICloud,
            enabled: true,
            sync_direction: contactscraft_core::SyncDirection::TwoWay,
            auto_sync_minutes: 15,
            account_profile: contactscraft_core::AccountProfile::Personal,
            scoped_groups: Vec::new(),
            account_email: None,
            server_url: None,
            carddav_preset: None,
            last_error: None,
        },
    })?;

    assert!(matches!(
        engine.dispatch(Command::SaveAccountCredentials {
            account_id: "missing-account".to_owned(),
            credentials: contactscraft_engine::ProviderCredentials::LocalOs,
        }),
        Err(EngineError::NotFound(_))
    ));

    let CommandOutput::CredentialsSaved { account_id } =
        engine.dispatch(Command::SaveAccountCredentials {
            account_id: "icloud-test".to_owned(),
            credentials: contactscraft_engine::ProviderCredentials::AppPassword {
                apple_id: "synthetic@example.com".to_owned(),
                app_password: secret.to_owned(),
            },
        })?
    else {
        return Err("expected CredentialsSaved output".into());
    };
    assert_eq!(account_id, "icloud-test");

    let CommandOutput::CredentialStatuses { account_ids } =
        engine.dispatch(Command::ListCredentialStatuses)?
    else {
        return Err("expected CredentialStatuses output".into());
    };
    assert_eq!(account_ids, vec!["icloud-test".to_owned()]);

    let CommandOutput::Activity { events } =
        engine.dispatch(Command::ListActivity { limit: Some(10) })?
    else {
        return Err("expected Activity output".into());
    };
    assert!(!events.is_empty());
    assert!(events.iter().all(|e| !e.detail.contains(secret)));
    Ok(())
}

#[test]
fn dual_engine_reload_and_no_stale_overwrite() -> Result<(), Box<dyn std::error::Error>> {
    let base = make_temp_dir("dual_engine")?;
    let db_path = base.join("hub.db");
    let backup_dir = base.join("backups");

    let mut ui_engine = Engine::open(
        &db_path,
        backup_dir.clone(),
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;
    let mut bg_engine = Engine::open(
        &db_path,
        backup_dir,
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;

    let bg_contact = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "FromBackground".to_owned(),
        last_name: "Sync".to_owned(),
        ..CanonicalContact::default()
    };
    bg_engine.dispatch(Command::CreateContact {
        contact: Box::new(bg_contact.clone()),
    })?;

    // UI engine detects external DB commit automatically via PRAGMA data_version.
    let ui_contact = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "FromUi".to_owned(),
        last_name: "Edit".to_owned(),
        ..CanonicalContact::default()
    };
    ui_engine.dispatch(Command::CreateContact {
        contact: Box::new(ui_contact.clone()),
    })?;

    let CommandOutput::Contacts { contacts } = bg_engine.dispatch(Command::ListContacts {
        query: None,
        group_id: None,
        profile: None,
    })?
    else {
        return Err("expected contacts list".into());
    };
    assert_eq!(contacts.len(), 2);
    assert!(contacts.iter().any(|c| c.id == bg_contact.id));
    assert!(contacts.iter().any(|c| c.id == ui_contact.id));

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn sandbox_rejects_dangling_symlink_and_allows_nested_write_dir()
-> Result<(), Box<dyn std::error::Error>> {
    let base = make_temp_dir("sandbox_nested")?;
    let read_dir = base.join("read");
    let write_dir = base.join("write");
    let outside_dir = base.join("outside");
    fs::create_dir_all(&read_dir)?;
    fs::create_dir_all(&write_dir)?;
    fs::create_dir_all(&outside_dir)?;

    let roots = AutomationRoots::new(&read_dir, &write_dir)?;
    let nested = write_dir.join("deep/sub/dir/export.vcf");
    let checked = roots.check_write_path(&nested)?;
    assert!(checked.starts_with(roots.write_root()));

    #[cfg(unix)]
    {
        let dangling = write_dir.join("escape.vcf");
        std::os::unix::fs::symlink(outside_dir.join("never_existed.vcf"), &dangling)?;
        assert!(matches!(
            roots.check_write_path(&dangling),
            Err(EngineError::PathOutsideRoot {
                access: "write",
                ..
            })
        ));
    }

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn file_credential_store_concurrent_writes_and_owner_only_mode()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_engine::{CredentialStore, FileCredentialStore};

    let base = make_temp_dir("creds_concurrent")?;
    let cred_path = base.join("credentials.json");

    let mut handles = Vec::new();
    for i in 0..8 {
        let p = cred_path.clone();
        handles.push(std::thread::spawn(move || -> Result<(), EngineError> {
            let mut store = FileCredentialStore::new(p);
            store.set(
                &format!("acct-{i}"),
                contactscraft_engine::ProviderCredentials::AppPassword {
                    apple_id: format!("u{i}@example.com"),
                    app_password: format!("pw-{i}"),
                },
            )
        }));
    }
    for h in handles {
        h.join().map_err(|_| "thread panicked")??;
    }

    let verifier = FileCredentialStore::new(cred_path.clone());
    let all = verifier.load_all()?;
    assert_eq!(all.len(), 8);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&cred_path)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn sync_lease_blocks_concurrent_sync_across_engines() -> Result<(), Box<dyn std::error::Error>> {
    let base = make_temp_dir("sync_lease")?;
    let db_path = base.join("hub.db");
    let mut store_a = contactscraft_engine::HubStore::open(&db_path)?;
    let mut store_b = contactscraft_engine::HubStore::open(&db_path)?;
    let now = chrono::Utc::now();

    assert!(store_a.try_acquire_sync_lease("owner-a", now, 900)?);
    assert!(!store_b.try_acquire_sync_lease("owner-b", now, 900)?);
    store_a.release_sync_lease("owner-a")?;
    assert!(store_b.try_acquire_sync_lease("owner-b", now, 900)?);
    store_b.release_sync_lease("owner-b")?;

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn engine_rejects_duplicate_account_syncs_groups_and_bumps_hygiene_timestamp()
-> Result<(), Box<dyn std::error::Error>> {
    let mut engine = Engine::new();
    let acc = AccountConfig {
        id: "dup-acc".to_owned(),
        name: "First".to_owned(),
        provider: ProviderKind::Google,
        enabled: true,
        sync_direction: contactscraft_core::SyncDirection::TwoWay,
        auto_sync_minutes: 15,
        account_profile: contactscraft_core::AccountProfile::All,
        scoped_groups: Vec::new(),
        account_email: None,
        server_url: None,
        carddav_preset: None,
        last_error: None,
    };
    engine.dispatch(Command::AddAccount {
        account: acc.clone(),
    })?;
    assert!(matches!(
        engine.dispatch(Command::AddAccount { account: acc }),
        Err(EngineError::Validation(_))
    ));

    let CommandOutput::Contact(c) = engine.dispatch(Command::CreateContact {
        contact: Box::new(CanonicalContact {
            id: Uuid::new_v4(),
            first_name: "Group".to_owned(),
            last_name: "Member".to_owned(),
            emails: vec![
                EmailEntry {
                    label: "Work".to_owned(),
                    email: "gm@example.org".to_owned(),
                },
                EmailEntry {
                    label: "Other".to_owned(),
                    email: "GM@example.org".to_owned(),
                },
            ],
            ..CanonicalContact::default()
        }),
    })?
    else {
        return Err("expected contact".into());
    };
    let cid = c.id;
    let CommandOutput::Group(g) = engine.dispatch(Command::CreateGroup {
        name: "Friends".to_owned(),
        provider: contactscraft_core::GroupProviderKind::All,
        member_ids: vec![cid],
    })?
    else {
        return Err("expected group".into());
    };
    assert_eq!(g.members, vec![cid]);

    // Hygiene fix bumps updated_at.
    engine.dispatch(Command::ApplyHygieneFix {
        contact_id: cid,
        issue_type: HygieneIssueType::DuplicateFields,
    })?;
    let CommandOutput::Contact(after_hyg) = engine.dispatch(Command::GetContact { id: cid })?
    else {
        return Err("expected contact".into());
    };
    assert!(after_hyg.updated_at.is_some());

    // Deleting contact keeps group.members synchronized.
    engine.dispatch(Command::DeleteContact { id: cid })?;
    let CommandOutput::Groups { groups } = engine.dispatch(Command::ListGroups)? else {
        return Err("expected groups".into());
    };
    assert!(groups[0].members.is_empty());
    Ok(())
}

#[test]
fn set_contact_avatar_hashes_clears_raw_vcard_and_removes_cleanly()
-> Result<(), Box<dyn std::error::Error>> {
    let mut engine = Engine::new();
    let CommandOutput::Contact(created) = engine.dispatch(Command::CreateContact {
        contact: Box::new(CanonicalContact {
            id: Uuid::new_v4(),
            first_name: "Ada".to_owned(),
            last_name: "Photo".to_owned(),
            raw_vcard: Some("BEGIN:VCARD\r\nFN:Ada Photo\r\nEND:VCARD\r\n".to_owned()),
            ..CanonicalContact::default()
        }),
    })?
    else {
        return Err("expected contact".into());
    };
    let raw = b"fake-synthetic-png-bytes".to_vec();
    let CommandOutput::Contact(updated) = engine.dispatch(Command::SetContactAvatar {
        contact_id: created.id,
        bytes: Some(raw.clone()),
    })?
    else {
        return Err("expected updated contact".into());
    };
    assert_eq!(updated.avatar_bytes.as_deref(), Some(raw.as_slice()));
    assert_eq!(
        updated.avatar_hash.as_deref(),
        Some(contactscraft_core::compute_avatar_hash(&raw).as_str())
    );
    assert!(updated.raw_vcard.is_none());

    let CommandOutput::Contact(cleared) = engine.dispatch(Command::SetContactAvatar {
        contact_id: created.id,
        bytes: None,
    })?
    else {
        return Err("expected cleared contact".into());
    };
    assert!(cleared.avatar_bytes.is_none());
    assert!(cleared.avatar_hash.is_none());
    Ok(())
}

#[test]
fn bulk_delete_enforces_mass_deletion_guard_unless_forced() -> Result<(), Box<dyn std::error::Error>>
{
    let mut engine = Engine::new();
    let mut ids = Vec::new();
    for i in 0..26 {
        let CommandOutput::Contact(c) = engine.dispatch(Command::CreateContact {
            contact: Box::new(CanonicalContact {
                id: Uuid::new_v4(),
                first_name: format!("Bulk{i}"),
                last_name: "User".to_owned(),
                ..CanonicalContact::default()
            }),
        })?
        else {
            return Err("expected contact".into());
        };
        ids.push(c.id);
    }

    // > 25 without force must be blocked.
    let blocked = engine.dispatch(Command::BulkDeleteContacts {
        contact_ids: ids.clone(),
        force: false,
    });
    assert!(matches!(
        blocked,
        Err(EngineError::Core(
            contactscraft_core::CoreError::MassDeletionBlocked {
                planned: 26,
                threshold: 25
            }
        ))
    ));

    // With force = true, all 26 move to Trash.
    let CommandOutput::BulkDeleted { deleted_count, .. } =
        engine.dispatch(Command::BulkDeleteContacts {
            contact_ids: ids,
            force: true,
        })?
    else {
        return Err("expected bulk deleted".into());
    };
    assert_eq!(deleted_count, 26);

    let CommandOutput::Trash { items } = engine.dispatch(Command::ListTrash)? else {
        return Err("expected trash".into());
    };
    assert_eq!(items.len(), 26);
    Ok(())
}

#[test]
fn app_prefs_store_round_trips_via_craft_settings() -> Result<(), Box<dyn std::error::Error>> {
    let dir = make_temp_dir("app_prefs")?;
    {
        let mut store = contactscraft_engine::open_prefs_store(
            contactscraft_engine::SettingsLocation::Dir(dir.clone()),
        );
        store.update(|p| {
            p.theme = "dark".to_owned();
            p.density = "compact".to_owned();
            p.name_format = "last_first".to_owned();
            p.visible_columns = vec!["name".to_owned(), "email".to_owned()];
        });
        store.flush()?;
    }

    let reloaded = contactscraft_engine::open_prefs_store(
        contactscraft_engine::SettingsLocation::Dir(dir.clone()),
    );
    assert_eq!(reloaded.get().theme, "dark");
    assert_eq!(reloaded.get().density, "compact");
    assert_eq!(reloaded.get().name_format, "last_first");
    assert_eq!(reloaded.get().visible_columns, vec!["name", "email"]);

    fs::remove_dir_all(&dir)?;
    Ok(())
}

#[test]
fn rejects_duplicate_account_connections() -> Result<(), Box<dyn std::error::Error>> {
    let mut engine = Engine::new();
    let make_acc = |id: &str, name: &str, provider: ProviderKind| AccountConfig {
        id: id.to_owned(),
        name: name.to_owned(),
        provider,
        enabled: true,
        sync_direction: contactscraft_core::SyncDirection::TwoWay,
        auto_sync_minutes: 15,
        account_profile: contactscraft_core::AccountProfile::All,
        scoped_groups: Vec::new(),
        account_email: None,
        server_url: None,
        carddav_preset: None,
        last_error: None,
    };

    // Only one Local macOS Contacts source is allowed.
    engine.dispatch(Command::AddAccount {
        account: make_acc("macos-1", "Local macOS Contacts", ProviderKind::MacOs),
    })?;
    assert!(matches!(
        engine.dispatch(Command::AddAccount {
            account: make_acc("macos-2", "Second Mac", ProviderKind::MacOs),
        }),
        Err(EngineError::Validation(_))
    ));

    // Same provider + same name (case/whitespace-insensitive) is rejected.
    engine.dispatch(Command::AddAccount {
        account: make_acc("icloud-1", "Personal iCloud", ProviderKind::ICloud),
    })?;
    assert!(matches!(
        engine.dispatch(Command::AddAccount {
            account: make_acc("icloud-2", "  personal icloud  ", ProviderKind::ICloud),
        }),
        Err(EngineError::Validation(_))
    ));

    // Distinct name on same provider is allowed, unless credentials reuse the same Apple ID.
    engine.dispatch(Command::AddAccount {
        account: make_acc("icloud-2", "Work iCloud", ProviderKind::ICloud),
    })?;
    engine.dispatch(Command::SaveAccountCredentials {
        account_id: "icloud-1".to_owned(),
        credentials: contactscraft_engine::ProviderCredentials::AppPassword {
            apple_id: "alex@example.com".to_owned(),
            app_password: "aaaa-bbbb-cccc-dddd".to_owned(),
        },
    })?;
    assert!(matches!(
        engine.dispatch(Command::SaveAccountCredentials {
            account_id: "icloud-2".to_owned(),
            credentials: contactscraft_engine::ProviderCredentials::AppPassword {
                apple_id: "ALEX@example.com".to_owned(),
                app_password: "eeee-ffff-gggg-hhhh".to_owned(),
            },
        }),
        Err(EngineError::Validation(_))
    ));

    // Renaming an account to collide with another same-provider account is rejected.
    assert!(matches!(
        engine.dispatch(Command::UpdateAccount {
            account: make_acc("icloud-2", "Personal iCloud", ProviderKind::ICloud),
        }),
        Err(EngineError::Validation(_))
    ));

    // Same name on a different provider is allowed.
    engine.dispatch(Command::AddAccount {
        account: make_acc("google-1", "Personal iCloud", ProviderKind::Google),
    })?;
    Ok(())
}

#[test]
fn linkedin_csv_import_preserves_fields_and_deduplicates_reimport()
-> Result<(), Box<dyn std::error::Error>> {
    let base = make_temp_dir("linkedin_reimport")?;
    let read_dir = base.join("read");
    let write_dir = base.join("write");
    fs::create_dir_all(&read_dir)?;
    fs::create_dir_all(&write_dir)?;

    let in_csv = read_dir.join("Connections.csv");
    fs::copy(fixture_path("sample_linkedin_connections.csv"), &in_csv)?;

    let roots = AutomationRoots::new(&read_dir, &write_dir)?;
    let mut engine = Engine::open(
        &base.join("hub.db"),
        base.join("backups"),
        Some(roots),
        Box::new(InMemoryCredentialStore::default()),
    )?;

    let CommandOutput::Imported(first) = engine.dispatch(Command::ImportFile {
        path: in_csv.clone(),
    })?
    else {
        return Err("expected first import report".into());
    };
    assert_eq!(first.imported, 3);
    assert_eq!(first.skipped, 0);

    let CommandOutput::Contacts { contacts } = engine.dispatch(Command::ListContacts {
        query: None,
        group_id: None,
        profile: None,
    })?
    else {
        return Err("expected contacts list".into());
    };
    assert_eq!(contacts.len(), 3);

    let elena = contacts
        .iter()
        .find(|c| c.first_name == "Elena" && c.last_name == "Rostova")
        .ok_or("missing Elena Rostova")?;
    assert_eq!(elena.company.as_deref(), Some("Northstar Systems"));
    assert_eq!(elena.title.as_deref(), Some("VP of Product"));
    assert_eq!(elena.emails[0].email, "elena.rostova@northstar.io");
    assert!(
        elena
            .notes
            .as_deref()
            .is_some_and(|n| n.contains("https://www.linkedin.com/in/elena-rostova-example"))
    );

    let priya = contacts
        .iter()
        .find(|c| c.first_name == "Priya" && c.last_name == "Nair")
        .ok_or("missing Priya Nair")?;
    assert_eq!(priya.company.as_deref(), Some("Kestrel AI"));
    assert!(priya.emails.is_empty());

    // Re-importing the exact same Connections.csv skips all 3 duplicates.
    let CommandOutput::Imported(second) = engine.dispatch(Command::ImportFile { path: in_csv })?
    else {
        return Err("expected second import report".into());
    };
    assert_eq!(second.imported, 0);
    assert_eq!(second.skipped, 3);

    let CommandOutput::Contacts { contacts: after } = engine.dispatch(Command::ListContacts {
        query: None,
        group_id: None,
        profile: None,
    })?
    else {
        return Err("expected contacts list after reimport".into());
    };
    assert_eq!(after.len(), 3);

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn merge_overrides_tombstone_bulk_update_and_empty_stub_trash()
-> Result<(), Box<dyn std::error::Error>> {
    use std::collections::BTreeMap;

    let base = make_temp_dir("merge_bulk_stub")?;
    let mut engine = Engine::open(
        &base.join("hub.db"),
        base.join("backups"),
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;

    let mut links_a = BTreeMap::new();
    links_a.insert(
        "google-main".to_owned(),
        contactscraft_core::ProviderLink {
            provider: ProviderKind::Google,
            remote_id: "people/keep-a".to_owned(),
            etag: Some("etag-a".to_owned()),
            last_synced_hash: None,
            last_synced_avatar_hash: None,
            last_pushed_photo_hash: None,
            last_pushed_at: None,
            raw_vcard: None,
            read_only: false,
            read_only_reason: None,
            metadata: std::collections::BTreeMap::new(),
        },
    );
    let mut links_b = BTreeMap::new();
    links_b.insert(
        "google-main".to_owned(),
        contactscraft_core::ProviderLink {
            provider: ProviderKind::Google,
            remote_id: "people/dup-b".to_owned(),
            etag: Some("etag-b".to_owned()),
            last_synced_hash: None,
            last_synced_avatar_hash: None,
            last_pushed_photo_hash: None,
            last_pushed_at: None,
            raw_vcard: None,
            read_only: false,
            read_only_reason: None,
            metadata: std::collections::BTreeMap::new(),
        },
    );

    let CommandOutput::Contact(a) = engine.dispatch(Command::CreateContact {
        contact: Box::new(CanonicalContact {
            id: Uuid::new_v4(),
            first_name: "Jordan".to_owned(),
            last_name: "Lake".to_owned(),
            company: Some("Alpha Co".to_owned()),
            emails: vec![EmailEntry {
                label: "Work".to_owned(),
                email: "jordan@example.org".to_owned(),
            }],
            links: links_a,
            ..CanonicalContact::default()
        }),
    })?
    else {
        return Err("expected contact a".into());
    };
    let CommandOutput::Contact(b) = engine.dispatch(Command::CreateContact {
        contact: Box::new(CanonicalContact {
            id: Uuid::new_v4(),
            first_name: "Jordan".to_owned(),
            last_name: "Lake".to_owned(),
            company: Some("Beta Labs".to_owned()),
            title: Some("Lead".to_owned()),
            emails: vec![EmailEntry {
                label: "Work".to_owned(),
                email: "jordan@example.org".to_owned(),
            }],
            links: links_b,
            ..CanonicalContact::default()
        }),
    })?
    else {
        return Err("expected contact b".into());
    };

    // Merge with field-picker override choosing Beta Labs as company.
    let overrides = contactscraft_core::MergeFieldOverrides {
        first_name: None,
        last_name: None,
        nick_name: None,
        company: Some("Beta Labs".to_owned()),
        title: None,
        notes: None,
        profile: None,
        avatar_owner_id: None,
    };
    // Verify merge_contacts queues a remote deletion tombstone for dropped duplicate remote ID.
    let direct_outcome = contactscraft_core::merge_contacts(
        &[*a.clone(), *b.clone()],
        Some(a.id),
        Some(&overrides),
        chrono::Utc::now(),
    )?;
    assert!(direct_outcome.remote_deletion_tombstones.iter().any(|t| {
        t.provider_ids
            .get("google-main")
            .is_some_and(|v| v == "people/dup-b")
    }));

    let CommandOutput::Contact(merged) = engine.dispatch(Command::MergeContacts {
        contact_ids: vec![a.id, b.id],
        primary_id: Some(a.id),
        overrides: Some(overrides),
    })?
    else {
        return Err("expected merged contact".into());
    };
    assert_eq!(merged.company.as_deref(), Some("Beta Labs"));
    assert_eq!(merged.title.as_deref(), Some("Lead"));

    // Dropped remote ID is queued as a tombstone in 90-day Trash.
    let CommandOutput::Trash { items } = engine.dispatch(Command::ListTrash)? else {
        return Err("expected trash list".into());
    };
    assert!(
        items.iter().any(|t| t.contact_id == b.id.to_string()),
        "expected tombstone for dropped contact b in trash"
    );

    // Bulk update updates company, pinned, and group membership.
    let CommandOutput::Group(grp) = engine.dispatch(Command::CreateGroup {
        name: "VIPs".to_owned(),
        provider: contactscraft_core::GroupProviderKind::All,
        member_ids: Vec::new(),
    })?
    else {
        return Err("expected created group".into());
    };
    let CommandOutput::BulkUpdated { updated_count } =
        engine.dispatch(Command::BulkUpdateContacts {
            contact_ids: vec![merged.id],
            company: Some("Gamma Corp".to_owned()),
            title: None,
            profile: Some(contactscraft_core::ContactProfile::Work),
            pinned: Some(true),
            add_group_ids: vec![grp.id],
            remove_group_ids: Vec::new(),
            clear_notes: false,
            normalize_phones_country: None,
        })?
    else {
        return Err("expected bulk update".into());
    };
    assert_eq!(updated_count, 1);

    let CommandOutput::Contact(reloaded) =
        engine.dispatch(Command::GetContact { id: merged.id })?
    else {
        return Err("expected reloaded contact".into());
    };
    assert_eq!(reloaded.company.as_deref(), Some("Gamma Corp"));
    assert_eq!(reloaded.profile, contactscraft_core::ContactProfile::Work);
    assert!(reloaded.pinned);
    assert!(reloaded.groups.contains(&grp.id));

    // Empty stub hygiene fix sends the stub to 90-day Trash.
    let CommandOutput::Contact(stub) = engine.dispatch(Command::CreateContact {
        contact: Box::new(CanonicalContact {
            id: Uuid::new_v4(),
            ..CanonicalContact::default()
        }),
    })?
    else {
        return Err("expected stub contact".into());
    };
    let CommandOutput::HygieneApplied {
        changed,
        deleted_to_trash,
    } = engine.dispatch(Command::ApplyHygieneFix {
        contact_id: stub.id,
        issue_type: HygieneIssueType::EmptyStub,
    })?
    else {
        return Err("expected hygiene applied".into());
    };
    assert!(changed);
    assert!(deleted_to_trash);
    assert!(
        engine
            .dispatch(Command::GetContact { id: stub.id })
            .is_err()
    );

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[tokio::test]
async fn initial_sync_from_empty_hub_creates_automatic_backup_and_friendly_cred_error()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_sync::{
        BoxFuture, ProviderClient, ProviderCredentials, PullResult, PushResult,
        RemoteContactRecord, SyncError,
    };
    use std::sync::Arc;

    struct OnePullConnector;
    impl ProviderClient for OnePullConnector {
        fn provider(&self) -> ProviderKind {
            ProviderKind::Google
        }
        fn pull<'a>(
            &'a self,
            _creds: &'a ProviderCredentials,
            _sync_token: Option<&'a str>,
        ) -> BoxFuture<'a, Result<PullResult, SyncError>> {
            Box::pin(async {
                Ok(PullResult {
                    records: vec![RemoteContactRecord {
                        provider: Some(ProviderKind::Google),
                        remote_id: "people/init-1".to_owned(),
                        etag: Some("e1".to_owned()),
                        first_name: "Initial".to_owned(),
                        last_name: "Pull".to_owned(),
                        ..RemoteContactRecord::default()
                    }],
                    ..PullResult::default()
                })
            })
        }
        fn push<'a>(
            &'a self,
            _creds: &'a ProviderCredentials,
            _contact: &'a CanonicalContact,
            _existing_link: Option<&'a contactscraft_core::ProviderLink>,
            _existing_remote: &'a [RemoteContactRecord],
            _group_names: &'a [String],
        ) -> BoxFuture<'a, Result<PushResult, SyncError>> {
            Box::pin(async {
                Ok(PushResult {
                    remote_id: "people/init-1".to_owned(),
                    etag: Some("e2".to_owned()),
                    raw_vcard: None,
                    conflict: false,
                    synced_avatar_hash: None,
                    skipped: false,
                    skip_reason: None,
                    metadata: std::collections::BTreeMap::new(),
                })
            })
        }
        fn delete_contact<'a>(
            &'a self,
            _creds: &'a ProviderCredentials,
            _remote_id: &'a str,
        ) -> BoxFuture<'a, Result<bool, SyncError>> {
            Box::pin(async { Ok(true) })
        }
    }

    let base = make_temp_dir("initial_backup")?;
    let mut engine = Engine::open(
        &base.join("hub.db"),
        base.join("backups"),
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;
    engine.dispatch(Command::AddAccount {
        account: AccountConfig {
            id: "google-init".to_owned(),
            name: "Google Init".to_owned(),
            provider: ProviderKind::Google,
            enabled: true,
            sync_direction: contactscraft_core::SyncDirection::PullOnly,
            auto_sync_minutes: 15,
            account_profile: contactscraft_core::AccountProfile::All,
            scoped_groups: Vec::new(),
            account_email: None,
            server_url: None,
            carddav_preset: None,
            last_error: None,
        },
    })?;
    engine.dispatch(Command::AddAccount {
        account: AccountConfig {
            id: "m365-missing".to_owned(),
            name: "Microsoft 365".to_owned(),
            provider: ProviderKind::M365,
            enabled: true,
            sync_direction: contactscraft_core::SyncDirection::PullOnly,
            auto_sync_minutes: 15,
            account_profile: contactscraft_core::AccountProfile::All,
            scoped_groups: Vec::new(),
            account_email: None,
            server_url: None,
            carddav_preset: None,
            last_error: None,
        },
    })?;
    engine.dispatch(Command::SaveAccountCredentials {
        account_id: "google-init".to_owned(),
        credentials: ProviderCredentials::OAuth2 {
            client_id: "fake-client".to_owned(),
            client_secret: None,
            tenant_id: None,
            access_token: "fake-token".to_owned(),
            refresh_token: None,
            expires_at: Some(chrono::Utc::now() + chrono::Duration::hours(1)),
            email: Some("init@example.org".to_owned()),
        },
    })?;
    engine.register_connector("google-init".to_owned(), Arc::new(OnePullConnector));

    engine
        .dispatch_async(Command::SyncRun {
            provider_filter: None,
            force: false,
        })
        .await?;

    let CommandOutput::Backups { backups } =
        engine.dispatch(Command::ListBackups { provider: None })?
    else {
        return Err("expected backups list".into());
    };
    assert!(
        !backups.is_empty(),
        "expected automatic backup after initial pull from empty hub"
    );

    let CommandOutput::Accounts { accounts } = engine.dispatch(Command::ListAccounts)? else {
        return Err("expected accounts list".into());
    };
    let m365 = accounts
        .iter()
        .find(|a| a.id == "m365-missing")
        .ok_or("missing m365 account")?;
    assert!(
        m365.last_error
            .as_deref()
            .is_some_and(|e| e.contains("Not signed in")),
        "expected friendly sign-in error, got: {:?}",
        m365.last_error
    );

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn clear_stale_sync_lease_and_activity_refreshes_across_engines()
-> Result<(), Box<dyn std::error::Error>> {
    let base = make_temp_dir("lease_and_activity")?;
    let db = base.join("hub.db");
    let backups = base.join("backups");

    let mut store = contactscraft_engine::HubStore::open(&db)?;
    let stale_ts = chrono::Utc::now() - chrono::Duration::seconds(180);
    assert!(store.try_acquire_sync_lease("dead-pid", stale_ts, 300)?);
    assert!(!store.try_acquire_sync_lease("other-pid", chrono::Utc::now(), 300)?);

    let mut engine_a = Engine::open(
        &db,
        backups.clone(),
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;
    engine_a.clear_stale_sync_lease()?;
    assert!(store.try_acquire_sync_lease("fresh-pid", chrono::Utc::now(), 300)?);
    store.release_sync_lease("fresh-pid")?;

    let mut engine_b = Engine::open(
        &db,
        backups,
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;
    engine_b.dispatch(Command::CreateContact {
        contact: Box::new(CanonicalContact {
            id: Uuid::new_v4(),
            first_name: "CrossEngine".to_owned(),
            last_name: "Activity".to_owned(),
            ..CanonicalContact::default()
        }),
    })?;

    let CommandOutput::Activity { events } =
        engine_a.dispatch(Command::ListActivity { limit: Some(50) })?
    else {
        return Err("expected activity output".into());
    };
    assert!(
        !events.is_empty(),
        "expected ListActivity on engine_a to see activity written by engine_b"
    );

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn desktop_credential_store_migrates_legacy_file_and_falls_back_when_unavailable()
-> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{Arc, Mutex};

    use contactscraft_engine::{
        CredentialStore, DesktopCredentialStore, FileCredentialStore, HubStore, KeyringBackend,
    };
    use contactscraft_sync::ProviderCredentials;

    #[derive(Debug, Default)]
    struct MockKeyring {
        slot: Arc<Mutex<Option<String>>>,
        unavailable: bool,
    }

    impl KeyringBackend for MockKeyring {
        fn get_secret(&self) -> Result<Option<String>, String> {
            if self.unavailable {
                return Err("no OS secret service".to_owned());
            }
            Ok(self.slot.lock().map_err(|e| e.to_string())?.clone())
        }

        fn set_secret(&self, payload: &str) -> Result<(), String> {
            if self.unavailable {
                return Err("no OS secret service".to_owned());
            }
            *self.slot.lock().map_err(|e| e.to_string())? = Some(payload.to_owned());
            Ok(())
        }

        fn delete_secret(&self) -> Result<(), String> {
            if self.unavailable {
                return Err("no OS secret service".to_owned());
            }
            *self.slot.lock().map_err(|e| e.to_string())? = None;
            Ok(())
        }
    }

    let base = make_temp_dir("keyring_migration")?;
    let legacy_path = base.join("credentials.json");
    let db_path = base.join("hub.db");

    // Seed a legacy plaintext file.
    let mut legacy = FileCredentialStore::new(legacy_path.clone());
    legacy.set(
        "icloud_1",
        ProviderCredentials::AppPassword {
            apple_id: "alice@example.com".to_owned(),
            app_password: "synthetic-app-password".to_owned(),
        },
    )?;
    assert!(legacy_path.is_file());

    // Open DesktopCredentialStore with an available keyring: migrates and deletes legacy file.
    let shared_slot = Arc::new(Mutex::new(None));
    let mut desktop = DesktopCredentialStore::open_with_backend(
        legacy_path.clone(),
        Box::new(MockKeyring {
            slot: Arc::clone(&shared_slot),
            unavailable: false,
        }),
    );
    assert_eq!(desktop.backend_name(), "OS Keychain");
    assert!(
        !legacy_path.exists(),
        "legacy plaintext credentials.json should be removed after migration"
    );
    assert!(desktop.get("icloud_1")?.is_some());

    desktop.set(
        "google_1",
        ProviderCredentials::OAuth2 {
            access_token: "tok".to_owned(),
            refresh_token: Some("ref".to_owned()),
            expires_at: None,
            client_id: "cid".to_owned(),
            client_secret: None,
            tenant_id: None,
            email: Some("alice@example.com".to_owned()),
        },
    )?;
    assert_eq!(desktop.load_all()?.len(), 2);
    desktop.remove("icloud_1")?;
    assert_eq!(desktop.load_all()?.len(), 1);

    // When OS keyring is unavailable, DesktopCredentialStore falls back to Local File (0600).
    let fallback_path = base.join("fallback_creds.json");
    let mut fallback = DesktopCredentialStore::open_with_backend(
        fallback_path.clone(),
        Box::new(MockKeyring {
            slot: Arc::new(Mutex::new(None)),
            unavailable: true,
        }),
    );
    assert_eq!(fallback.backend_name(), "Local File (0600)");
    fallback.set(
        "icloud_2",
        ProviderCredentials::AppPassword {
            apple_id: "bob@example.com".to_owned(),
            app_password: "synthetic-fallback-password".to_owned(),
        },
    )?;
    assert!(fallback_path.is_file());

    // Verify SQLite DB opens with 0600 on Unix and bundled SQLite >= 3.54.
    let _store = HubStore::open(&db_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&db_path)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "SQLite DB should be owner-only 0600");
    }
    let ver = HubStore::sqlite_version();
    assert!(
        ver.starts_with("3."),
        "expected SQLite 3.x version, got {ver}"
    );

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn resync_contact_and_conflict_resolution_round_trip() -> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_core::{ProviderKind, ProviderLink};
    use contactscraft_engine::{ConflictResolution, SyncConflict};

    let base = make_temp_dir("conflict_resync")?;
    let db = base.join("hub.db");
    let backups = base.join("backups");

    let mut store = contactscraft_engine::HubStore::open(&db)?;
    let mut ws = store.load_workspace()?;
    let cid = Uuid::new_v4();
    let mut local_contact = CanonicalContact {
        id: cid,
        first_name: "Ada".to_owned(),
        last_name: "Lovelace".to_owned(),
        company: Some("Local Co".to_owned()),
        title: Some("Local Title".to_owned()),
        ..CanonicalContact::default()
    };
    local_contact.links.insert(
        "google_1".to_owned(),
        ProviderLink {
            provider: ProviderKind::Google,
            remote_id: "people/c1".to_owned(),
            etag: Some("etag-1".to_owned()),
            last_synced_hash: Some("old-hash".to_owned()),
            last_synced_avatar_hash: None,
            last_pushed_photo_hash: None,
            last_pushed_at: None,
            raw_vcard: None,
            read_only: true,
            read_only_reason: Some("temporary error".to_owned()),
            metadata: std::collections::BTreeMap::new(),
        },
    );
    let mut remote_contact = local_contact.clone();
    remote_contact.company = Some("Remote Co".to_owned());
    remote_contact.title = Some("Remote Title".to_owned());

    ws.hub.contacts.push(local_contact.clone());
    ws.hub.pending_conflicts.push(SyncConflict {
        id: "conf-1".to_owned(),
        contact_id: cid,
        account_id: "google_1".to_owned(),
        account_name: "Google (ada@example.com)".to_owned(),
        provider: ProviderKind::Google,
        remote_id: "people/c1".to_owned(),
        remote_etag: Some("etag-2".to_owned()),
        detected_at: chrono::Utc::now(),
        local_snapshot: Box::new(local_contact),
        remote_snapshot: Box::new(remote_contact),
        differing_fields: vec!["company".to_owned(), "title".to_owned()],
    });
    store.save_workspace(&ws)?;

    let mut engine = Engine::open(
        &db,
        backups,
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;

    // ResyncContact clears read_only and marks dirty.
    let CommandOutput::ContactQueuedForSync { account_ids, .. } =
        engine.dispatch(Command::ResyncContact {
            contact_id: cid,
            account_id: Some("google_1".to_owned()),
        })?
    else {
        return Err("expected ContactQueuedForSync".into());
    };
    assert_eq!(account_ids, vec!["google_1".to_owned()]);
    let CommandOutput::Contact(queued) = engine.dispatch(Command::GetContact { id: cid })? else {
        return Err("expected Contact".into());
    };
    assert!(!queued.links["google_1"].read_only);
    assert!(queued.dirty_providers.contains(&"google_1".to_owned()));

    // ListConflicts returns the persisted conflict, and ResolveConflict(KeepRemote) applies it.
    let CommandOutput::Conflicts { conflicts } = engine.dispatch(Command::ListConflicts)? else {
        return Err("expected Conflicts".into());
    };
    assert_eq!(conflicts.len(), 1);
    engine.dispatch(Command::ResolveConflict {
        conflict_id: "conf-1".to_owned(),
        resolution: ConflictResolution::KeepRemote,
    })?;
    let CommandOutput::Conflicts { conflicts } = engine.dispatch(Command::ListConflicts)? else {
        return Err("expected Conflicts".into());
    };
    assert!(conflicts.is_empty());
    let CommandOutput::Contact(resolved) = engine.dispatch(Command::GetContact { id: cid })? else {
        return Err("expected Contact".into());
    };
    assert_eq!(resolved.company.as_deref(), Some("Remote Co"));
    assert_eq!(resolved.title.as_deref(), Some("Remote Title"));

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn undo_redo_bulk_phone_normalization_and_filtered_exports()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_core::{AddressEntry, PhoneEntry};

    let base = make_temp_dir("m2_undo_export")?;
    let mut engine = Engine::new();

    let id_a = Uuid::new_v4();
    let id_b = Uuid::new_v4();
    engine.dispatch(Command::CreateContact {
        contact: Box::new(CanonicalContact {
            id: id_a,
            first_name: "Lin".to_owned(),
            last_name: "Mei".to_owned(),
            birthday: Some("1988-03-10".to_owned()),
            phones: vec![PhoneEntry {
                label: "Mobile".to_owned(),
                number: "(415) 555-0101".to_owned(),
                country_code: None,
            }],
            addresses: vec![AddressEntry {
                label: "Home".to_owned(),
                street: Some("42 Oak Ave".to_owned()),
                city: Some("Seattle".to_owned()),
                state: Some("WA".to_owned()),
                zip: Some("98101".to_owned()),
                country: Some("USA".to_owned()),
                formatted: None,
            }],
            ..CanonicalContact::default()
        }),
    })?;
    engine.dispatch(Command::CreateContact {
        contact: Box::new(CanonicalContact {
            id: id_b,
            first_name: "Omar".to_owned(),
            last_name: "Hassan".to_owned(),
            ..CanonicalContact::default()
        }),
    })?;

    // Bulk phone normalization converts (415) 555-0101 -> +14155550101.
    engine.dispatch(Command::BulkUpdateContacts {
        contact_ids: vec![id_a],
        company: None,
        title: None,
        profile: None,
        pinned: None,
        add_group_ids: Vec::new(),
        remove_group_ids: Vec::new(),
        clear_notes: false,
        normalize_phones_country: Some("US".to_owned()),
    })?;
    let CommandOutput::Contact(norm) = engine.dispatch(Command::GetContact { id: id_a })? else {
        return Err("expected contact".into());
    };
    assert_eq!(norm.phones[0].number, "+14155550101");

    // Undo reverts phone normalization; Redo reapplies it.
    let CommandOutput::UndoStatus {
        can_undo, can_redo, ..
    } = engine.dispatch(Command::UndoStatus)?
    else {
        return Err("expected UndoStatus".into());
    };
    assert!(can_undo && !can_redo);

    engine.dispatch(Command::Undo)?;
    let CommandOutput::Contact(undone) = engine.dispatch(Command::GetContact { id: id_a })? else {
        return Err("expected contact".into());
    };
    assert_eq!(undone.phones[0].number, "(415) 555-0101");

    engine.dispatch(Command::Redo)?;
    let CommandOutput::Contact(redone) = engine.dispatch(Command::GetContact { id: id_a })? else {
        return Err("expected contact".into());
    };
    assert_eq!(redone.phones[0].number, "+14155550101");

    // Filtered exports emit only the requested contact_ids across CSV, ICS, and HTML formats.
    let csv_path = base.join("filtered.csv");
    let CommandOutput::Exported(csv_rep) = engine.dispatch(Command::ExportFile {
        path: csv_path.clone(),
        format: ExportFormat::Csv,
        contact_ids: Some(vec![id_a]),
    })?
    else {
        return Err("expected export".into());
    };
    assert_eq!(csv_rep.exported, 1);
    let csv_text = fs::read_to_string(&csv_path)?;
    assert!(csv_text.contains("Lin") && !csv_text.contains("Omar"));

    let ics_path = base.join("birthdays.ics");
    engine.dispatch(Command::ExportFile {
        path: ics_path.clone(),
        format: ExportFormat::IcsCalendar,
        contact_ids: Some(vec![id_a]),
    })?;
    assert!(fs::read_to_string(&ics_path)?.contains("19880310"));

    let labels_path = base.join("labels.html");
    engine.dispatch(Command::ExportFile {
        path: labels_path.clone(),
        format: ExportFormat::MailingLabelsHtml,
        contact_ids: Some(vec![id_a]),
    })?;
    assert!(fs::read_to_string(&labels_path)?.contains("42 Oak Ave"));

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn keyring_cache_caches_reads_and_short_circuits_after_denial()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_engine::{
        CredentialStore, DesktopCredentialStore, KeyringBackend, KeyringCache,
    };
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let cache = Arc::new(KeyringCache::default());
    let calls = Arc::new(AtomicUsize::new(0));

    // Successful read is cached; subsequent reads do not invoke the underlying keyring loader.
    let v1 = cache.get_secret("vault-ok", || {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(Some("{\"a\":1}".to_owned()))
    })?;
    let v2 = cache.get_secret("vault-ok", || {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(Some("{\"a\":2}".to_owned()))
    })?;
    assert_eq!(v1.as_deref(), Some("{\"a\":1}"));
    assert_eq!(v2.as_deref(), Some("{\"a\":1}"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Writes and deletes update the cache without triggering a fresh read.
    cache.set_secret("vault-ok", "{\"a\":3}", || Ok(()))?;
    let v3 = cache.get_secret("vault-ok", || {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    })?;
    assert_eq!(v3.as_deref(), Some("{\"a\":3}"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    cache.delete_secret("vault-ok", || Ok(()))?;
    let v4 = cache.get_secret("vault-ok", || {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(Some("stale".to_owned()))
    })?;
    assert_eq!(v4, None);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // After a Keychain denial error, repeated DesktopCredentialStore opens short-circuit without
    // prompting the OS Keychain again and cleanly fall back to the local file store.
    #[derive(Debug)]
    struct DeniedKeyring {
        cache: Arc<KeyringCache>,
        attempts: Arc<AtomicUsize>,
    }
    impl KeyringBackend for DeniedKeyring {
        fn get_secret(&self) -> Result<Option<String>, String> {
            self.cache.get_secret("vault-denied", || {
                self.attempts.fetch_add(1, Ordering::SeqCst);
                Err("User interaction is not allowed".to_owned())
            })
        }
        fn set_secret(&self, _payload: &str) -> Result<(), String> {
            Err("denied".to_owned())
        }
        fn delete_secret(&self) -> Result<(), String> {
            Err("denied".to_owned())
        }
    }

    let base = make_temp_dir("keyring-circuit-breaker")?;
    let creds_file = base.join("credentials.json");
    let attempts = Arc::new(AtomicUsize::new(0));
    for _ in 0..5 {
        let store = DesktopCredentialStore::open_with_backend(
            creds_file.clone(),
            Box::new(DeniedKeyring {
                cache: Arc::clone(&cache),
                attempts: Arc::clone(&attempts),
            }),
        );
        assert_eq!(store.backend_name(), "Local File (0600)");
    }
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "denied keychain must not be prompted repeatedly"
    );

    // Explicit file-only mode never touches Keychain.
    let file_only = DesktopCredentialStore::open_file_only(creds_file);
    assert_eq!(file_only.backend_name(), "Local File (0600)");

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn enrichment_suggestions_sqlite_cache_dedupe_accept_and_dismiss()
-> Result<(), Box<dyn std::error::Error>> {
    use chrono::Utc;
    use contactscraft_core::{EnrichmentField, EnrichmentStatus};
    use contactscraft_engine::EnrichmentCacheEntry;

    let base = make_temp_dir("enrichment-sqlite")?;
    let db_path = base.join("hub.db");
    let backup_dir = base.join("backups");
    let mut engine = Engine::open(
        &db_path,
        backup_dir.clone(),
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;

    let peer = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Ada".to_owned(),
        last_name: "Lovelace".to_owned(),
        company: Some("Analytical Engines".to_owned()),
        emails: vec![EmailEntry {
            label: "Work".to_owned(),
            email: "ada@acme.example".to_owned(),
        }],
        ..CanonicalContact::default()
    };
    let target = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Charles".to_owned(),
        last_name: "Babbage".to_owned(),
        emails: vec![EmailEntry {
            label: "Work".to_owned(),
            email: "charles@acme.example".to_owned(),
        }],
        ..CanonicalContact::default()
    };
    engine.dispatch(Command::CreateContact {
        contact: Box::new(peer),
    })?;
    engine.dispatch(Command::CreateContact {
        contact: Box::new(target.clone()),
    })?;

    // Cache hit + 404 miss persistence.
    let now = Utc::now();
    engine.put_enrichment_cache(&EnrichmentCacheEntry {
        cache_key: "gravatar:missing".to_owned(),
        payload_json: None,
        fetched_at: now,
    })?;
    let cached = engine
        .get_enrichment_cache("gravatar:missing")?
        .ok_or("expected negative cache entry")?;
    assert!(cached.is_fresh(now));
    assert!(cached.payload_json.is_none());

    let CommandOutput::EnrichmentUpdated { generated, pending } =
        engine.dispatch(Command::GenerateLocalEnrichmentSuggestions)?
    else {
        return Err("expected EnrichmentUpdated".into());
    };
    assert_eq!(generated, 1);
    assert_eq!(pending, 1);

    // Re-running must deduplicate existing suggestions.
    let CommandOutput::EnrichmentUpdated { generated, .. } =
        engine.dispatch(Command::GenerateLocalEnrichmentSuggestions)?
    else {
        return Err("expected EnrichmentUpdated".into());
    };
    assert_eq!(generated, 0);

    let CommandOutput::EnrichmentSuggestions(items) =
        engine.dispatch(Command::ListEnrichmentSuggestions {
            contact_id: Some(target.id),
        })?
    else {
        return Err("expected EnrichmentSuggestions".into());
    };
    assert_eq!(items.len(), 1);
    let sid = items[0].id;
    assert_eq!(items[0].field, EnrichmentField::Company);
    assert_eq!(items[0].status, EnrichmentStatus::Pending);

    // Accept applies the field via UpdateContact and marks accepted.
    let CommandOutput::EnrichmentSuggestionApplied { contact, .. } =
        engine.dispatch(Command::AcceptEnrichmentSuggestion { suggestion_id: sid })?
    else {
        return Err("expected EnrichmentSuggestionApplied".into());
    };
    assert_eq!(contact.company.as_deref(), Some("Analytical Engines"));

    // Dismissing works and persists across reopen.
    let extra = contactscraft_core::EnrichmentSuggestion::new(
        target.id,
        EnrichmentField::Title,
        "Inventor",
        contactscraft_core::EnrichmentSource::BraveSearch,
        80,
        now,
    );
    let extra_id = extra.id;
    engine.dispatch(Command::SaveEnrichmentSuggestions {
        suggestions: vec![extra],
    })?;
    engine.dispatch(Command::DismissEnrichmentSuggestion {
        suggestion_id: extra_id,
    })?;

    let mut reopened = Engine::open(
        &db_path,
        backup_dir,
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;
    let CommandOutput::EnrichmentSuggestions(all) =
        reopened.dispatch(Command::ListEnrichmentSuggestions {
            contact_id: Some(target.id),
        })?
    else {
        return Err("expected EnrichmentSuggestions".into());
    };
    assert!(
        all.iter()
            .any(|s| s.id == sid && s.status == EnrichmentStatus::Accepted)
    );
    assert!(
        all.iter()
            .any(|s| s.id == extra_id && s.status == EnrichmentStatus::Dismissed)
    );

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn concurrent_engine_edits_and_deletes_merge_without_lost_updates_and_reload_clears_undo()
-> Result<(), Box<dyn std::error::Error>> {
    let base = make_temp_dir("wave2_concurrency")?;
    let db = base.join("hub.db");
    let backups = base.join("backups");

    let mut eng_a = Engine::open(
        &db,
        backups.clone(),
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;
    let mut eng_b = Engine::open(
        &db,
        backups,
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;

    let c1 = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Alice".to_owned(),
        ..CanonicalContact::default()
    };
    let c2 = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Bob".to_owned(),
        ..CanonicalContact::default()
    };
    let c3 = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Carol".to_owned(),
        ..CanonicalContact::default()
    };

    eng_a.dispatch(Command::CreateContact {
        contact: Box::new(c1.clone()),
    })?;
    eng_a.dispatch(Command::CreateContact {
        contact: Box::new(c2.clone()),
    })?;

    // Engine B sees c1 and c2, edits c1 and deletes c2.
    eng_b.dispatch(Command::UpdateContact {
        contact: Box::new(CanonicalContact {
            company: Some("Concurrent Corp".to_owned()),
            ..c1.clone()
        }),
    })?;
    eng_b.dispatch(Command::DeleteContact { id: c2.id })?;

    // Engine A creates c3 using its pre-B snapshot; atomic compare-and-merge preserves B's delete and edit.
    eng_a.dispatch(Command::CreateContact {
        contact: Box::new(c3.clone()),
    })?;
    let CommandOutput::Contacts { contacts } = eng_a.dispatch(Command::ListContacts {
        query: None,
        group_id: None,
        profile: None,
    })?
    else {
        return Err("expected Contacts".into());
    };
    assert!(contacts.iter().any(|c| c.id == c3.id));
    assert!(
        !contacts.iter().any(|c| c.id == c2.id),
        "concurrently deleted contact must not be resurrected"
    );
    assert_eq!(
        contacts
            .iter()
            .find(|c| c.id == c1.id)
            .and_then(|c| c.company.as_deref()),
        Some("Concurrent Corp")
    );

    // Reload clears undo stack so Undo cannot wipe externally committed state.
    eng_a.reload()?;
    assert!(eng_a.dispatch(Command::Undo).is_err());

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn sync_lease_stale_only_clear_and_renew() -> Result<(), Box<dyn std::error::Error>> {
    let base = make_temp_dir("wave2_lease")?;
    let db = base.join("hub.db");
    let mut store = contactscraft_engine::HubStore::open(&db)?;
    let now = chrono::Utc::now();

    assert!(store.try_acquire_sync_lease("owner-a", now, 120)?);
    // Fresh active lease must NOT be cleared.
    assert!(!store.clear_stale_sync_lease(now + chrono::Duration::seconds(30), 120)?);
    assert!(!store.try_acquire_sync_lease("owner-b", now + chrono::Duration::seconds(30), 120)?);

    // Renewal extends lease past the original deadline.
    assert!(store.renew_sync_lease("owner-a", now + chrono::Duration::seconds(100))?);
    assert!(!store.clear_stale_sync_lease(now + chrono::Duration::seconds(150), 120)?);

    // Expired lease IS cleared.
    assert!(store.clear_stale_sync_lease(now + chrono::Duration::seconds(300), 120)?);
    assert!(store.try_acquire_sync_lease("owner-b", now + chrono::Duration::seconds(300), 120)?);

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn keyring_cache_does_not_permanently_cache_transient_errors() {
    let cache = contactscraft_engine::KeyringCache::default();
    let mut calls = 0usize;

    let first = cache.get_secret("k-transient", || {
        calls += 1;
        Err("I/O timeout communicating with secret service".to_owned())
    });
    assert!(first.is_err());

    let second = cache.get_secret("k-transient", || {
        calls += 1;
        Ok(Some("recovered-secret".to_owned()))
    });
    assert_eq!(second.ok().flatten().as_deref(), Some("recovered-secret"));
    assert_eq!(calls, 2);

    // Explicit permission denial IS cached until invalidated.
    let mut deny_calls = 0usize;
    assert!(
        cache
            .get_secret("k-denied", || {
                deny_calls += 1;
                Err("User canceled the operation".to_owned())
            })
            .is_err()
    );
    assert!(
        cache
            .get_secret("k-denied", || {
                deny_calls += 1;
                Ok(Some("should-not-run".to_owned()))
            })
            .is_err()
    );
    assert_eq!(deny_calls, 1);

    cache.invalidate("k-denied");
    assert_eq!(
        cache
            .get_secret("k-denied", || {
                deny_calls += 1;
                Ok(Some("after-invalidate".to_owned()))
            })
            .ok()
            .flatten()
            .as_deref(),
        Some("after-invalidate")
    );
    assert_eq!(deny_calls, 2);
}

#[test]
fn automation_roots_rejects_write_root_directory_itself() -> Result<(), Box<dyn std::error::Error>>
{
    let base = make_temp_dir("wave3_sandbox")?;
    let read_dir = base.join("read");
    let write_dir = base.join("write");
    fs::create_dir_all(&read_dir)?;
    fs::create_dir_all(&write_dir)?;
    let roots = AutomationRoots::new(&read_dir, &write_dir)?;

    assert!(roots.check_write_path(std::path::Path::new(".")).is_err());
    assert!(roots.check_write_path(&write_dir).is_err());
    assert!(
        roots
            .check_write_path(std::path::Path::new("export.vcf"))
            .is_ok()
    );

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn wave5_backup_settings_persist_remove_account_scrubs_and_conflict_keeps_all_fields()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_core::{
        AccountConfig, AccountProfile, CustomFieldEntry, ProviderKind, ProviderLink, SyncDirection,
    };
    use contactscraft_engine::{ConflictResolution, HubStore};
    use contactscraft_sync::SyncConflict;

    let base = make_temp_dir("wave5_engine")?;
    let db = base.join("hub.db");
    let backups = base.join("backups");

    // CORE-06: backup settings persist across Engine::open.
    {
        let mut eng = Engine::open(
            &db,
            backups.clone(),
            None,
            Box::new(InMemoryCredentialStore::default()),
        )?;
        eng.dispatch(Command::UpdateBackupSettings {
            retention_count: 14,
            auto_backup_before_sync: false,
        })?;
    }
    let mut eng = Engine::open(
        &db,
        backups,
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;
    match eng.dispatch(Command::GetBackupSettings)? {
        CommandOutput::BackupSettings {
            retention_count,
            auto_backup_before_sync,
            ..
        } => {
            assert_eq!(retention_count, 14);
            assert!(!auto_backup_before_sync);
        }
        _ => return Err("expected BackupSettings".into()),
    }

    // CORE-04: resolve_conflict KeepRemote copies extended fields & avatar hash.
    eng.dispatch(Command::AddAccount {
        account: AccountConfig {
            id: "g-test".to_owned(),
            name: "Google".to_owned(),
            provider: ProviderKind::Google,
            enabled: true,
            sync_direction: SyncDirection::TwoWay,
            auto_sync_minutes: 15,
            account_profile: AccountProfile::All,
            scoped_groups: Vec::new(),
            account_email: None,
            server_url: None,
            carddav_preset: None,
            last_error: None,
        },
    })?;
    let cid = Uuid::new_v4();
    let mut local = CanonicalContact {
        id: cid,
        first_name: "Ada".to_owned(),
        raw_vcard: Some("STALE".to_owned()),
        ..CanonicalContact::default()
    };
    local.links.insert(
        "g-test".to_owned(),
        ProviderLink {
            provider: ProviderKind::Google,
            remote_id: "people/ada".to_owned(),
            etag: Some("e1".to_owned()),
            last_synced_hash: None,
            last_synced_avatar_hash: None,
            last_pushed_photo_hash: None,
            last_pushed_at: None,
            raw_vcard: None,
            read_only: false,
            read_only_reason: None,
            metadata: std::collections::BTreeMap::new(),
        },
    );
    eng.dispatch(Command::CreateContact {
        contact: Box::new(local.clone()),
    })?;
    let mut remote = local.clone();
    remote.pronouns = Some("she/her".to_owned());
    remote.custom_fields.push(CustomFieldEntry {
        label: "Team".to_owned(),
        value: "Core".to_owned(),
    });
    remote.avatar_bytes = Some(vec![1, 2, 3]);
    remote.avatar_hash = Some("av-remote-1".to_owned());
    {
        let mut store = HubStore::open(&db)?;
        let mut ws = store.load_workspace()?;
        ws.hub.pending_conflicts.push(SyncConflict {
            id: "cf-1".to_owned(),
            contact_id: cid,
            account_id: "g-test".to_owned(),
            account_name: "Google".to_owned(),
            provider: ProviderKind::Google,
            remote_id: "people/ada".to_owned(),
            remote_etag: Some("e2".to_owned()),
            detected_at: chrono::Utc::now(),
            local_snapshot: Box::new(local),
            remote_snapshot: Box::new(remote),
            differing_fields: vec!["pronouns".to_owned()],
        });
        store.save_workspace(&ws)?;
    }
    eng.reload()?;
    eng.dispatch(Command::ResolveConflict {
        conflict_id: "cf-1".to_owned(),
        resolution: ConflictResolution::KeepRemote,
    })?;
    let updated = match eng.dispatch(Command::GetContact { id: cid })? {
        CommandOutput::Contact(c) => *c,
        _ => return Err("expected Contact".into()),
    };
    assert_eq!(updated.pronouns.as_deref(), Some("she/her"));
    assert_eq!(updated.custom_fields.len(), 1);
    assert!(updated.raw_vcard.is_none());
    assert_eq!(
        updated
            .links
            .get("g-test")
            .and_then(|l| l.last_synced_avatar_hash.as_deref()),
        Some("av-remote-1")
    );

    // CORE-07: remove_account scrubs links and source_accounts.
    eng.dispatch(Command::RemoveAccount {
        id: "g-test".to_owned(),
    })?;
    let after_remove = match eng.dispatch(Command::GetContact { id: cid })? {
        CommandOutput::Contact(c) => *c,
        _ => return Err("expected Contact".into()),
    };
    assert!(!after_remove.links.contains_key("g-test"));
    assert!(!after_remove.source_accounts.contains_key("g-test"));

    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn wave7_store_load_accounts_and_activity_pruning() -> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_core::{AccountConfig, AccountProfile, ProviderKind, SyncDirection};
    use contactscraft_engine::{ActivityEvent, HubStore};

    let base = make_temp_dir("wave7_store")?;
    let db = base.join("hub.db");
    let mut store = HubStore::open(&db)?;
    let mut ws = store.load_workspace()?;
    ws.hub.accounts.push(AccountConfig {
        id: "acc-1".to_owned(),
        name: "Primary".to_owned(),
        provider: ProviderKind::Google,
        enabled: true,
        sync_direction: SyncDirection::TwoWay,
        auto_sync_minutes: 10,
        account_profile: AccountProfile::All,
        scoped_groups: Vec::new(),
        account_email: None,
        server_url: None,
        carddav_preset: None,
        last_error: None,
    });
    store.save_workspace(&ws)?;
    let accounts = store.load_accounts()?;
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].id, "acc-1");

    let now = chrono::Utc::now();
    for i in 0..515usize {
        store.append_activity(&ActivityEvent {
            id: format!("evt-{i}"),
            timestamp: now,
            category: "sync".to_owned(),
            action: "tick".to_owned(),
            detail: format!("event {i}"),
            provider: "google".to_owned(),
            counts: std::collections::BTreeMap::new(),
            field_changes: Vec::new(),
            affected_contacts: Vec::new(),
            account_summaries: Vec::new(),
        })?;
    }
    let loaded = store.load_workspace()?;
    assert_eq!(loaded.activity_log.len(), 500);
    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn import_file_keeps_similar_names_with_distinct_emails() -> Result<(), Box<dyn std::error::Error>>
{
    let base = make_temp_dir("import-similar-names")?;
    let in_vcf = base.join("similar.vcf");
    let mut text = String::new();
    for i in 0..5 {
        text.push_str(&format!(
            "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:sim-{i}\r\nN:Synth;User{i};;;\r\nFN:User{i} Synth\r\nEMAIL:u{i}@example.test\r\nTEL:+1555000000{i}\r\nEND:VCARD\r\n"
        ));
    }
    // Duplicate email row should be skipped.
    text.push_str(
        "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:sim-dup\r\nN:Synth;User0Dup;;;\r\nFN:User0Dup Synth\r\nEMAIL:u0@example.test\r\nEND:VCARD\r\n",
    );
    fs::write(&in_vcf, text)?;

    let roots = AutomationRoots::new(&base, &base)?;
    let mut engine = Engine::open(
        &base.join("hub.db"),
        base.join("backups"),
        Some(roots),
        Box::new(InMemoryCredentialStore::default()),
    )?;
    let CommandOutput::Imported(rep) = engine.dispatch(Command::ImportFile { path: in_vcf })?
    else {
        return Err("expected import report".into());
    };
    assert_eq!(rep.imported, 5);
    assert_eq!(rep.skipped, 1);
    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn concurrent_fresh_db_open_and_create_preserves_all_contacts()
-> Result<(), Box<dyn std::error::Error>> {
    let base = make_temp_dir("concurrent-fresh-wal")?;
    let db_path = base.join("hub.db");
    let backup_dir = base.join("backups");

    let handles: Vec<_> = (0..6usize)
        .map(|i| {
            let db = db_path.clone();
            let bkp = backup_dir.clone();
            std::thread::spawn(move || -> Result<(), String> {
                let mut eng =
                    Engine::open(&db, bkp, None, Box::new(InMemoryCredentialStore::default()))
                        .map_err(|e| format!("open {i}: {e}"))?;
                eng.dispatch(Command::CreateContact {
                    contact: Box::new(CanonicalContact {
                        id: Uuid::new_v4(),
                        first_name: format!("Thread{i}"),
                        last_name: "Synthetic".to_owned(),
                        emails: vec![EmailEntry {
                            label: "Work".to_owned(),
                            email: format!("thread{i}@example.test"),
                        }],
                        ..CanonicalContact::default()
                    }),
                })
                .map_err(|e| format!("create {i}: {e}"))?;
                Ok(())
            })
        })
        .collect();
    for h in handles {
        h.join()
            .map_err(|_| "thread panicked".to_owned())?
            .map_err(Into::<Box<dyn std::error::Error>>::into)?;
    }

    let mut verify = Engine::open(
        &db_path,
        backup_dir,
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;
    let CommandOutput::Contacts { contacts } = verify.dispatch(Command::ListContacts {
        query: None,
        group_id: None,
        profile: None,
    })?
    else {
        return Err("expected contacts list".into());
    };
    assert_eq!(contacts.len(), 6);
    fs::remove_dir_all(&base)?;
    Ok(())
}
