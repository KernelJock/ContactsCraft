//! Live end-to-end smoke test for ContactsCraft against the local CardDAV dev server.
//!
//! Exercises:
//! 1. RFC 6352 discovery + initial pull
//! 2. 3-way baseline idempotency (0 pulled / 0 pushed)
//! 3. Create + update + JPEG photo + `KIND:group` push & photo idempotency
//! 4. Independent second-hub pull verifying contact, photo, and group
//! 5. True 3-way conflict detection (two hubs editing the same contact)
//! 6. Mass-deletion guard (`> 25`) pause & forced override
//! 7. Clean server teardown
//!
//! Run with:
//! ```sh
//! CONTACTSCRAFT_CARDDAV_BASE_URL=http://127.0.0.1:5232 \
//!   cargo run -p contactscraft-engine --example carddav_smoke
//! ```

use std::error::Error;
use std::path::Path;

use contactscraft_core::{
    AccountConfig, AccountProfile, CanonicalContact, EmailEntry, GroupProviderKind,
    MASS_DELETE_THRESHOLD, ProviderKind, SyncDirection,
};
use contactscraft_engine::{Command, CommandOutput, Engine, InMemoryCredentialStore};
use contactscraft_sync::{ProviderCredentials, SyncCycleReport};
use uuid::Uuid;

fn report_errors(report: &SyncCycleReport) -> Vec<String> {
    report
        .accounts
        .iter()
        .filter_map(|(id, acc)| acc.error.as_ref().map(|err| format!("{id}: {err}")))
        .collect()
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn push_png_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], payload: &[u8]) {
    let len = u32::try_from(payload.len()).unwrap_or(0);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(payload);
    let mut crc_buf = Vec::with_capacity(4 + payload.len());
    crc_buf.extend_from_slice(&chunk_type);
    crc_buf.extend_from_slice(payload);
    out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
}

fn make_solid_png_1x1(r: u8, g: u8, b: u8) -> Vec<u8> {
    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    let ihdr = [0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0];
    push_png_chunk(&mut png, *b"IHDR", &ihdr);
    let raw = [0_u8, r, g, b];
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for &byte in &raw {
        s1 = (s1 + u32::from(byte)) % 65_521;
        s2 = (s2 + s1) % 65_521;
    }
    let adler = (s2 << 16) | s1;
    let mut idat = vec![0x78, 0x01, 0x01, 0x04, 0x00, 0xFB, 0xFF];
    idat.extend_from_slice(&raw);
    idat.extend_from_slice(&adler.to_be_bytes());
    push_png_chunk(&mut png, *b"IDAT", &idat);
    push_png_chunk(&mut png, *b"IEND", &[]);
    png
}

fn open_carddav_engine(
    tmp_dir: &Path,
    db_name: &str,
    backup_name: &str,
    label: &str,
) -> Result<Engine, Box<dyn Error>> {
    let mut engine = Engine::open(
        &tmp_dir.join(db_name),
        tmp_dir.join(backup_name),
        None,
        Box::new(InMemoryCredentialStore::default()),
    )?;
    engine.dispatch(Command::AddAccount {
        account: AccountConfig {
            id: "carddav-dev".to_owned(),
            name: label.to_owned(),
            provider: ProviderKind::ICloud,
            enabled: true,
            sync_direction: SyncDirection::TwoWay,
            auto_sync_minutes: 0,
            account_profile: AccountProfile::All,
            scoped_groups: Vec::new(),
            account_email: Some("demo".to_owned()),
            server_url: None,
            carddav_preset: None,
            last_error: None,
        },
    })?;
    engine.dispatch(Command::SaveAccountCredentials {
        account_id: "carddav-dev".to_owned(),
        credentials: ProviderCredentials::AppPassword {
            apple_id: "demo".to_owned(),
            app_password: "demo".to_owned(),
        },
    })?;
    Ok(engine)
}

async fn sync_carddav(
    engine: &mut Engine,
    force: bool,
) -> Result<Box<SyncCycleReport>, Box<dyn Error>> {
    let out = engine
        .dispatch_async(Command::SyncRun {
            provider_filter: Some("carddav-dev".to_owned()),
            force,
        })
        .await?;
    let CommandOutput::SyncResult(report) = out else {
        return Err("expected SyncResult from SyncRun".into());
    };
    let errs = report_errors(&report);
    if !errs.is_empty() {
        return Err(format!("sync errors: {errs:?}").into());
    }
    Ok(report)
}

fn find_elena(engine: &mut Engine) -> Result<CanonicalContact, Box<dyn Error>> {
    let CommandOutput::Contacts { contacts } = engine.dispatch(Command::ListContacts {
        query: Some("Elena Rostova".to_owned()),
        group_id: None,
        profile: None,
    })?
    else {
        return Err("expected Contacts from ListContacts".into());
    };
    contacts
        .into_iter()
        .next()
        .ok_or_else(|| "Elena Rostova not found".into())
}

async fn verify_second_hub_and_conflict(
    tmp_dir: &Path,
    engine1: &mut Engine,
) -> Result<(), Box<dyn Error>> {
    let mut engine2 = open_carddav_engine(tmp_dir, "hub2.sqlite", "backups2", "Local CardDAV 2")?;
    let r4 = sync_carddav(&mut engine2, false).await?;
    let CommandOutput::Contacts { contacts: hub2 } = engine2.dispatch(Command::ListContacts {
        query: None,
        group_id: None,
        profile: None,
    })?
    else {
        return Err("expected Contacts from hub2".into());
    };
    let CommandOutput::Groups {
        groups: hub2_groups,
    } = engine2.dispatch(Command::ListGroups)?
    else {
        return Err("expected Groups from hub2".into());
    };

    let has_sora = hub2
        .iter()
        .any(|c| c.first_name == "Sora" && c.last_name == "Takahashi");
    let elena_ok = hub2.iter().any(|c| {
        c.first_name == "Elena"
            && c.last_name == "Rostova"
            && c.title.as_deref() == Some("Chief Technology Officer")
            && c.avatar_bytes.as_ref().is_some_and(|b| !b.is_empty())
    });
    let has_group = hub2_groups.iter().any(|g| g.name == "CardDAV Smoke Team");
    println!(
        "[4] Second-hub check: pulled={}, has_sora={has_sora}, elena_title_and_photo={elena_ok}, has_group={has_group}",
        r4.pulled
    );
    if !has_sora || !elena_ok || !has_group {
        return Err("second hub missing pushed contact, photo, or KIND:group".into());
    }

    // 5. True 3-way conflict: hub2 pushes a remote title change while hub1 edits title locally.
    let mut elena2 = find_elena(&mut engine2)?;
    elena2.title = Some("Remote CTO Edit".to_owned());
    engine2.dispatch(Command::UpdateContact {
        contact: Box::new(elena2),
    })?;
    sync_carddav(&mut engine2, false).await?;

    let mut elena1 = find_elena(engine1)?;
    elena1.title = Some("Local CTO Edit".to_owned());
    engine1.dispatch(Command::UpdateContact {
        contact: Box::new(elena1),
    })?;
    let r_conflict = sync_carddav(engine1, false).await?;
    println!(
        "[5] 3-way conflict check: conflicts={}, pulled={}, pushed={}",
        r_conflict.conflicts, r_conflict.pulled, r_conflict.pushed
    );
    if r_conflict.conflicts < 1 {
        return Err("expected >=1 conflict when both hubs edited Elena Rostova".into());
    }
    Ok(())
}

async fn verify_mass_delete_guard(engine: &mut Engine) -> Result<(), Box<dyn Error>> {
    let count = MASS_DELETE_THRESHOLD + 2;
    let mut stress_ids: Vec<Uuid> = Vec::with_capacity(count);
    for idx in 0..count {
        let contact = CanonicalContact {
            first_name: "Batch".to_owned(),
            last_name: format!("Guard{idx:02}"),
            emails: vec![EmailEntry {
                label: "work".to_owned(),
                email: format!("batch.guard.{idx:02}@example.com"),
            }],
            ..CanonicalContact::default()
        };
        let CommandOutput::Contact(saved) = engine.dispatch(Command::CreateContact {
            contact: Box::new(contact),
        })?
        else {
            return Err("expected Contact from CreateContact".into());
        };
        stress_ids.push(saved.id);
    }
    let r_push = sync_carddav(engine, false).await?;
    if r_push.pushed < count {
        return Err(format!(
            "expected {count} stress contacts pushed, got {}",
            r_push.pushed
        )
        .into());
    }

    // Delete all 27 locally (force bulk delete) and confirm unforced sync pauses on Mass-Deletion Guard.
    engine.dispatch(Command::BulkDeleteContacts {
        contact_ids: stress_ids,
        force: true,
    })?;
    let blocked = engine
        .dispatch_async(Command::SyncRun {
            provider_filter: Some("carddav-dev".to_owned()),
            force: false,
        })
        .await;
    let blocked_ok = match blocked {
        Err(err) => {
            err.to_string().to_lowercase().contains("mass")
                || err.to_string().to_lowercase().contains("delet")
        }
        Ok(CommandOutput::SyncResult(rep)) => report_errors(&rep)
            .iter()
            .any(|e| e.to_lowercase().contains("delet") || e.to_lowercase().contains("mass")),
        Ok(_) => false,
    };
    if !blocked_ok {
        return Err(
            "expected unforced sync with >25 deletions to trigger mass-deletion guard".into(),
        );
    }

    // Now force sync so all 27 stress contacts are cleanly removed from Radicale.
    let r_force = sync_carddav(engine, true).await?;
    println!(
        "[6] Mass-deletion guard: unforced blocked=true, forced deleted={}",
        r_force.deleted
    );
    if r_force.deleted < count {
        return Err(format!(
            "expected >= {count} remote deletions on forced sync, got {}",
            r_force.deleted
        )
        .into());
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let base_url = std::env::var("CONTACTSCRAFT_CARDDAV_BASE_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:5232".to_owned());
    println!("Running live CardDAV smoke test against {base_url}...");

    let tmp_dir =
        std::env::temp_dir().join(format!("contactscraft-carddav-smoke-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&tmp_dir)?;

    let result = run_smoke(&tmp_dir).await;
    let _ = std::fs::remove_dir_all(&tmp_dir);
    result
}

async fn run_smoke(tmp_dir: &Path) -> Result<(), Box<dyn Error>> {
    let mut engine = open_carddav_engine(tmp_dir, "hub.sqlite", "backups", "Local CardDAV Dev")?;

    // 1. Initial pull
    let r1 = sync_carddav(&mut engine, false).await?;
    println!(
        "[1] Initial pull: pulled={}, pushed={}, conflicts={}",
        r1.pulled, r1.pushed, r1.conflicts
    );
    if r1.pulled < 4 {
        return Err(format!("expected >=4 contacts pulled, got {}", r1.pulled).into());
    }

    // 2. Idempotency check
    let r2 = sync_carddav(&mut engine, false).await?;
    println!(
        "[2] Idempotency sync: pulled={}, pushed={}, conflicts={}",
        r2.pulled, r2.pushed, r2.conflicts
    );
    if r2.pulled != 0 || r2.pushed != 0 {
        return Err(format!("expected 0 pulled / 0 pushed on idempotency check: {r2:?}").into());
    }

    // 3. Create contact + update Elena + attach JPEG-convertible PNG photo + create KIND:group
    let created = CanonicalContact {
        first_name: "Sora".to_owned(),
        last_name: "Takahashi".to_owned(),
        company: Some("Kestrel Labs".to_owned()),
        title: Some("Staff Engineer".to_owned()),
        emails: vec![EmailEntry {
            label: "work".to_owned(),
            email: "sora.takahashi@example.com".to_owned(),
        }],
        ..CanonicalContact::default()
    };
    let CommandOutput::Contact(saved) = engine.dispatch(Command::CreateContact {
        contact: Box::new(created),
    })?
    else {
        return Err("expected Contact from CreateContact".into());
    };
    let created_id = saved.id;

    let mut elena = find_elena(&mut engine)?;
    let original_title = elena.title.clone();
    elena.title = Some("Chief Technology Officer".to_owned());
    engine.dispatch(Command::UpdateContact {
        contact: Box::new(elena.clone()),
    })?;
    engine.dispatch(Command::SetContactAvatar {
        contact_id: elena.id,
        bytes: Some(make_solid_png_1x1(59, 130, 246)),
    })?;
    let CommandOutput::Group(smoke_group) = engine.dispatch(Command::CreateGroup {
        name: "CardDAV Smoke Team".to_owned(),
        member_ids: vec![elena.id],
        provider: GroupProviderKind::ICloud,
    })?
    else {
        return Err("expected Group from CreateGroup".into());
    };

    let r3 = sync_carddav(&mut engine, false).await?;
    let r3_idem = sync_carddav(&mut engine, false).await?;
    println!(
        "[3] Push create+update+photo+group: pushed={}, post-photo idempotency pushed={}",
        r3.pushed, r3_idem.pushed
    );
    if r3.pushed < 2 || r3_idem.pushed != 0 {
        return Err(format!(
            "unexpected push counts: initial={r3:?}, post-photo idempotency={r3_idem:?}"
        )
        .into());
    }

    // 4 & 5. Second-hub verification + 3-way conflict test
    verify_second_hub_and_conflict(tmp_dir, &mut engine).await?;

    // 6. Mass-deletion guard (>25) live test
    verify_mass_delete_guard(&mut engine).await?;

    // 7. Clean up server state
    engine.dispatch(Command::DeleteContact { id: created_id })?;
    engine.dispatch(Command::DeleteGroup { id: smoke_group.id })?;
    let mut elena_reset = find_elena(&mut engine)?;
    elena_reset.title = original_title;
    engine.dispatch(Command::UpdateContact {
        contact: Box::new(elena_reset.clone()),
    })?;
    engine.dispatch(Command::SetContactAvatar {
        contact_id: elena_reset.id,
        bytes: None,
    })?;
    let r7 = sync_carddav(&mut engine, true).await?;
    println!("[7] Cleanup: pushed={}, deleted={}", r7.pushed, r7.deleted);

    println!("ALL 7 LIVE CARDDAV SYNC CHECKS PASSED!");
    Ok(())
}
