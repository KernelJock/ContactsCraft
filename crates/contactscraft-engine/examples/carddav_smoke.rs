//! Live end-to-end smoke test for ContactsCraft against the local CardDAV dev server.
//!
//! Run with:
//! ```sh
//! CONTACTSCRAFT_CARDDAV_BASE_URL=http://127.0.0.1:5232 \
//!   cargo run -p contactscraft-engine --example carddav_smoke
//! ```

use std::error::Error;
use std::path::Path;

use contactscraft_core::{
    AccountConfig, AccountProfile, CanonicalContact, EmailEntry, ProviderKind, SyncDirection,
};
use contactscraft_engine::{Command, CommandOutput, Engine, InMemoryCredentialStore};
use contactscraft_sync::{ProviderCredentials, SyncCycleReport};

fn report_errors(report: &SyncCycleReport) -> Vec<String> {
    report
        .accounts
        .iter()
        .filter_map(|(id, acc)| acc.error.as_ref().map(|err| format!("{id}: {err}")))
        .collect()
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

async fn sync_carddav(engine: &mut Engine) -> Result<Box<SyncCycleReport>, Box<dyn Error>> {
    let out = engine
        .dispatch_async(Command::SyncRun {
            provider_filter: Some("carddav-dev".to_owned()),
            force: false,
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

async fn verify_second_hub(tmp_dir: &Path) -> Result<(), Box<dyn Error>> {
    let mut engine2 = open_carddav_engine(tmp_dir, "hub2.sqlite", "backups2", "Local CardDAV 2")?;
    let r4 = sync_carddav(&mut engine2).await?;
    let CommandOutput::Contacts { contacts: hub2 } = engine2.dispatch(Command::ListContacts {
        query: None,
        group_id: None,
        profile: None,
    })?
    else {
        return Err("expected Contacts from hub2".into());
    };
    let has_sora = hub2
        .iter()
        .any(|c| c.first_name == "Sora" && c.last_name == "Takahashi");
    let elena_updated = hub2.iter().any(|c| {
        c.first_name == "Elena"
            && c.last_name == "Rostova"
            && c.title.as_deref() == Some("Chief Technology Officer")
    });
    println!(
        "[4] Second-hub verification: pulled={}, total={}, has_sora={}, elena_updated={}",
        r4.pulled,
        hub2.len(),
        has_sora,
        elena_updated
    );
    if !has_sora || !elena_updated {
        return Err("second hub did not observe pushed create/update from CardDAV".into());
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let base_url = std::env::var("CONTACTSCRAFT_CARDDAV_BASE_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:5232".to_owned());
    println!("Running live CardDAV smoke test against {base_url}...");

    let tmp_dir = std::env::temp_dir().join(format!(
        "contactscraft-carddav-smoke-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&tmp_dir)?;

    let result = run_smoke(&tmp_dir).await;
    let _ = std::fs::remove_dir_all(&tmp_dir);
    result
}

async fn run_smoke(tmp_dir: &Path) -> Result<(), Box<dyn Error>> {
    let mut engine = open_carddav_engine(tmp_dir, "hub.sqlite", "backups", "Local CardDAV Dev")?;

    // 1. Initial pull from Radicale
    let r1 = sync_carddav(&mut engine).await?;
    println!(
        "[1] Initial pull: pulled={}, pushed={}, conflicts={}",
        r1.pulled, r1.pushed, r1.conflicts
    );
    if r1.pulled < 4 {
        return Err(format!("expected >=4 contacts pulled, got {}", r1.pulled).into());
    }

    // 2. Verify idempotency (second sync with no changes should be 0 pulled / 0 pushed)
    let r2 = sync_carddav(&mut engine).await?;
    println!(
        "[2] Idempotency sync: pulled={}, pushed={}, conflicts={}",
        r2.pulled, r2.pushed, r2.conflicts
    );
    if r2.pulled != 0 || r2.pushed != 0 {
        return Err(format!("expected 0 pulled / 0 pushed on idempotency check: {r2:?}").into());
    }

    // 3. Create a new local contact and update an existing one, then push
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

    let CommandOutput::Contacts { contacts } = engine.dispatch(Command::ListContacts {
        query: Some("Elena Rostova".to_owned()),
        group_id: None,
        profile: None,
    })?
    else {
        return Err("expected Contacts from ListContacts".into());
    };
    let mut elena = contacts
        .into_iter()
        .next()
        .ok_or("Elena Rostova not found after initial pull")?;
    let original_title = elena.title.clone();
    elena.title = Some("Chief Technology Officer".to_owned());
    engine.dispatch(Command::UpdateContact {
        contact: Box::new(elena.clone()),
    })?;

    let r3 = sync_carddav(&mut engine).await?;
    println!(
        "[3] Push create + update: pulled={}, pushed={}, conflicts={}",
        r3.pulled, r3.pushed, r3.conflicts
    );
    if r3.pushed < 2 {
        return Err(format!("expected >=2 pushed on create+update: {r3:?}").into());
    }

    // 4. Independent second-hub pull verifies pushed changes on server
    verify_second_hub(tmp_dir).await?;

    // 5. Clean up: delete Sora Takahashi and restore Elena's title on the server
    engine.dispatch(Command::DeleteContact { id: created_id })?;
    elena.title = original_title;
    engine.dispatch(Command::UpdateContact {
        contact: Box::new(elena),
    })?;
    let r5 = sync_carddav(&mut engine).await?;
    println!(
        "[5] Cleanup delete + restore: pulled={}, pushed={}, deleted={}",
        r5.pulled, r5.pushed, r5.deleted
    );

    println!("ALL LIVE CARDDAV SYNC CHECKS PASSED!");
    Ok(())
}
