//! Seeds an isolated ContactsCraft hub with realistic 100% synthetic demo data
//! (contacts, duplicate clusters, hygiene issues, groups, avatars, and activity history).
//!
//! Usage:
//! ```sh
//! cargo run -p contactscraft-engine --example seed_demo -- \
//!   --db /tmp/cc-demo/hub.sqlite \
//!   --backup-dir /tmp/cc-demo/backups \
//!   [--with-carddav] [--reset]
//! ```

use std::error::Error;
use std::path::{Path, PathBuf};

use contactscraft_core::{
    AccountConfig, AccountProfile, AddressEntry, BackupProvider, BackupReason, CanonicalContact,
    ContactProfile, EmailEntry, GroupProviderKind, PhoneEntry, ProviderKind, SyncDirection,
};
use contactscraft_engine::{Command, CommandOutput, Engine, FileCredentialStore};
use contactscraft_sync::ProviderCredentials;
use uuid::Uuid;

struct DemoArgs {
    db: PathBuf,
    backup_dir: PathBuf,
    with_carddav: bool,
    with_solid_avatars: bool,
    reset: bool,
}

fn parse_args() -> DemoArgs {
    let mut db = PathBuf::from("/tmp/cc-demo/hub.sqlite");
    let mut backup_dir = PathBuf::from("/tmp/cc-demo/backups");
    let mut with_carddav = false;
    let mut with_solid_avatars = false;
    let mut reset = false;

    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--db" => {
                if let Some(val) = iter.next() {
                    db = PathBuf::from(val);
                }
            }
            "--backup-dir" => {
                if let Some(val) = iter.next() {
                    backup_dir = PathBuf::from(val);
                }
            }
            "--with-carddav" => with_carddav = true,
            "--with-solid-avatars" => with_solid_avatars = true,
            "--reset" => reset = true,
            _ => {}
        }
    }
    DemoArgs {
        db,
        backup_dir,
        with_carddav,
        with_solid_avatars,
        reset,
    }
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

/// Build a minimal valid 1x1 solid-color RGB PNG in pure Rust (zero extra dependencies).
fn make_solid_png_1x1(r: u8, g: u8, b: u8) -> Vec<u8> {
    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    // IHDR: 1x1, 8-bit RGB (color type 2)
    let ihdr = [0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0];
    push_png_chunk(&mut png, *b"IHDR", &ihdr);

    // Uncompressed zlib stream containing 1 scanline: [filter=0, r, g, b]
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

struct DemoSpec<'a> {
    first: &'a str,
    last: &'a str,
    company: Option<&'a str>,
    title: Option<&'a str>,
    email: Option<&'a str>,
    phone: Option<&'a str>,
    city: Option<&'a str>,
    profile: ContactProfile,
    pinned: bool,
    group_ids: Vec<Uuid>,
}

fn build_contact(spec: DemoSpec<'_>) -> CanonicalContact {
    let mut contact = CanonicalContact {
        first_name: spec.first.to_owned(),
        last_name: spec.last.to_owned(),
        company: spec.company.map(str::to_owned),
        title: spec.title.map(str::to_owned),
        profile: spec.profile,
        pinned: spec.pinned,
        groups: spec.group_ids,
        ..CanonicalContact::default()
    };
    if let Some(addr) = spec.email {
        contact.emails.push(EmailEntry {
            label: "work".to_owned(),
            email: addr.to_owned(),
        });
    }
    if let Some(num) = spec.phone {
        contact.phones.push(PhoneEntry {
            label: "mobile".to_owned(),
            number: num.to_owned(),
            country_code: None,
        });
    }
    if let Some(city) = spec.city {
        contact.addresses.push(AddressEntry {
            label: "work".to_owned(),
            street: None,
            city: Some(city.to_owned()),
            state: None,
            zip: None,
            country: Some("United States".to_owned()),
            formatted: None,
        });
    }
    contact
}

fn create_group(engine: &mut Engine, name: &str) -> Result<Uuid, Box<dyn Error>> {
    let CommandOutput::Group(group) = engine.dispatch(Command::CreateGroup {
        name: name.to_owned(),
        member_ids: Vec::new(),
        provider: GroupProviderKind::All,
    })?
    else {
        return Err("expected Group output".into());
    };
    Ok(group.id)
}

fn demo_specs(g_lead: Uuid, g_design: Uuid, g_family: Uuid) -> Vec<DemoSpec<'static>> {
    vec![
        // Pinned leadership + Duplicate cluster #1 (Elena Rostova)
        DemoSpec {
            first: "Elena",
            last: "Rostova",
            company: Some("Northstar Robotics"),
            title: Some("VP of Engineering"),
            email: Some("elena.rostova@example.com"),
            phone: Some("+14155550101"),
            city: Some("San Francisco"),
            profile: ContactProfile::Work,
            pinned: true,
            group_ids: vec![g_lead],
        },
        DemoSpec {
            first: "Elena",
            last: "Rostova",
            company: Some("Northstar Robotics"),
            title: None,
            email: Some("elena.rostova@example.com"),
            phone: Some("415-555-0101"),
            city: Some("San Francisco"),
            profile: ContactProfile::Work,
            pinned: false,
            group_ids: vec![],
        },
        // Duplicate cluster #2 + Hygiene issue (ALL CAPS)
        DemoSpec {
            first: "MARCUS",
            last: "CHEN",
            company: Some("Cascade Logistics"),
            title: Some("Operations Director"),
            email: Some("marcus.chen@example.com"),
            phone: Some("2065550142"),
            city: Some("Seattle"),
            profile: ContactProfile::Work,
            pinned: true,
            group_ids: vec![g_lead],
        },
        DemoSpec {
            first: "Marcus",
            last: "Chen",
            company: Some("Cascade Logistics"),
            title: Some("Director of Ops"),
            email: Some("marcus.chen@example.com"),
            phone: Some("+12065550142"),
            city: Some("Seattle"),
            profile: ContactProfile::Work,
            pinned: false,
            group_ids: vec![],
        },
        // Duplicate cluster #3 (Priya Patel)
        DemoSpec {
            first: "Priya",
            last: "Patel",
            company: Some("Meridian Health"),
            title: Some("Chief Product Officer"),
            email: Some("priya.patel@example.com"),
            phone: Some("+16175550188"),
            city: Some("Boston"),
            profile: ContactProfile::Work,
            pinned: false,
            group_ids: vec![g_lead],
        },
        DemoSpec {
            first: "Priya",
            last: "Patel",
            company: Some("Meridian Health"),
            title: None,
            email: Some("priya.patel@example.com"),
            phone: None,
            city: Some("Boston"),
            profile: ContactProfile::Work,
            pinned: false,
            group_ids: vec![],
        },
        // Hygiene issues (lowercase + unformatted phone, ALL CAPS)
        DemoSpec {
            first: "nadia",
            last: "okafor",
            company: Some("Helios Design Studio"),
            title: Some("Principal Designer"),
            email: Some("nadia.okafor@example.com"),
            phone: Some("(312) 555-0198"),
            city: Some("Chicago"),
            profile: ContactProfile::Work,
            pinned: true,
            group_ids: vec![g_design],
        },
        DemoSpec {
            first: "DEVON",
            last: "BROOKS",
            company: Some("APEX CLOUD"),
            title: Some("Staff Architect"),
            email: Some("devon.brooks@example.com"),
            phone: Some("512-555-0163"),
            city: Some("Austin"),
            profile: ContactProfile::Work,
            pinned: false,
            group_ids: vec![],
        },
        // Clean work & design contacts
        DemoSpec {
            first: "Julian",
            last: "Vance",
            company: Some("Vance Architecture"),
            title: Some("Managing Partner"),
            email: Some("julian.vance@example.com"),
            phone: Some("+16465550177"),
            city: Some("New York"),
            profile: ContactProfile::Work,
            pinned: false,
            group_ids: vec![g_design],
        },
        DemoSpec {
            first: "Sora",
            last: "Takahashi",
            company: Some("Kestrel Labs"),
            title: Some("Staff Systems Engineer"),
            email: Some("sora.takahashi@example.com"),
            phone: Some("+14155550129"),
            city: Some("San Francisco"),
            profile: ContactProfile::Work,
            pinned: false,
            group_ids: vec![g_lead],
        },
        DemoSpec {
            first: "Clara",
            last: "Lindqvist",
            company: Some("Nordic Freight"),
            title: Some("Head of Design"),
            email: Some("clara.lindqvist@example.com"),
            phone: Some("+12125550154"),
            city: Some("New York"),
            profile: ContactProfile::Work,
            pinned: false,
            group_ids: vec![g_design],
        },
        DemoSpec {
            first: "Mateo",
            last: "Alvarez",
            company: Some("Solstice Energy"),
            title: Some("VP Sales"),
            email: Some("mateo.alvarez@example.com"),
            phone: Some("+13035550112"),
            city: Some("Denver"),
            profile: ContactProfile::Work,
            pinned: false,
            group_ids: vec![g_lead],
        },
        DemoSpec {
            first: "Hannah",
            last: "Kowalski",
            company: Some("Redwood Capital"),
            title: Some("General Partner"),
            email: Some("hannah.kowalski@example.com"),
            phone: Some("+16505550191"),
            city: Some("Palo Alto"),
            profile: ContactProfile::Work,
            pinned: false,
            group_ids: vec![g_lead],
        },
        DemoSpec {
            first: "Omar",
            last: "Farooq",
            company: Some("Harbor Security"),
            title: Some("Security Researcher"),
            email: Some("omar.farooq@example.com"),
            phone: Some("+14085550134"),
            city: Some("San Jose"),
            profile: ContactProfile::Work,
            pinned: false,
            group_ids: vec![],
        },
        DemoSpec {
            first: "Tessa",
            last: "Moreau",
            company: Some("Atelier Moreau"),
            title: Some("Creative Director"),
            email: Some("tessa.moreau@example.com"),
            phone: Some("+13105550172"),
            city: Some("Los Angeles"),
            profile: ContactProfile::Work,
            pinned: false,
            group_ids: vec![g_design],
        },
        // Missing Phone / Missing Email / No Company smart views
        DemoSpec {
            first: "Liam",
            last: "Gallagher",
            company: Some("Cobalt Analytics"),
            title: Some("Data Lead"),
            email: Some("liam.g@example.com"),
            phone: None,
            city: Some("Portland"),
            profile: ContactProfile::Work,
            pinned: false,
            group_ids: vec![],
        },
        DemoSpec {
            first: "Maya",
            last: "Desai",
            company: Some("Lumen Bio"),
            title: Some("Research Scientist"),
            email: None,
            phone: Some("+16175550147"),
            city: Some("Cambridge"),
            profile: ContactProfile::Work,
            pinned: false,
            group_ids: vec![],
        },
        DemoSpec {
            first: "Noah",
            last: "Bennet",
            company: None,
            title: None,
            email: Some("noah.bennet@example.org"),
            phone: Some("+15035550183"),
            city: Some("Portland"),
            profile: ContactProfile::Personal,
            pinned: false,
            group_ids: vec![g_family],
        },
        DemoSpec {
            first: "Chloe",
            last: "Bennet",
            company: None,
            title: None,
            email: Some("chloe.bennet@example.org"),
            phone: Some("+15035550184"),
            city: Some("Portland"),
            profile: ContactProfile::Personal,
            pinned: false,
            group_ids: vec![g_family],
        },
        DemoSpec {
            first: "Samira",
            last: "Haddad",
            company: None,
            title: None,
            email: Some("samira.haddad@example.org"),
            phone: Some("+14155550199"),
            city: Some("Oakland"),
            profile: ContactProfile::Personal,
            pinned: false,
            group_ids: vec![g_family],
        },
    ]
}

fn seed_contacts(
    engine: &mut Engine,
    g_lead: Uuid,
    g_design: Uuid,
    g_family: Uuid,
) -> Result<Vec<Uuid>, Box<dyn Error>> {
    let mut ids = Vec::new();
    for spec in demo_specs(g_lead, g_design, g_family) {
        let CommandOutput::Contact(saved) = engine.dispatch(Command::CreateContact {
            contact: Box::new(build_contact(spec)),
        })?
        else {
            return Err("expected Contact from CreateContact".into());
        };
        ids.push(saved.id);
    }
    Ok(ids)
}

fn attach_demo_avatars(engine: &mut Engine, ids: &[Uuid]) -> Result<(), Box<dyn Error>> {
    let swatches = [(59, 130, 246), (16, 185, 129), (139, 92, 246)];
    for (idx, (r, g, b)) in swatches.into_iter().enumerate() {
        if let Some(&contact_id) = ids.get(idx) {
            engine.dispatch(Command::SetContactAvatar {
                contact_id,
                bytes: Some(make_solid_png_1x1(r, g, b)),
            })?;
        }
    }
    Ok(())
}

fn configure_carddav_account(engine: &mut Engine) -> Result<(), Box<dyn Error>> {
    engine.dispatch(Command::AddAccount {
        account: AccountConfig {
            id: "carddav-dev".to_owned(),
            name: "Local CardDAV Dev".to_owned(),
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
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = parse_args();
    if args.reset {
        let _ = std::fs::remove_file(&args.db);
        if let Some(parent) = args.db.parent() {
            let _ = std::fs::remove_file(parent.join("credentials.json"));
        }
    }
    if let Some(parent) = args.db.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::create_dir_all(&args.backup_dir)?;

    let cred_path = args
        .db
        .parent()
        .unwrap_or_else(|| Path::new("/tmp/cc-demo"))
        .join("credentials.json");
    let mut engine = Engine::open(
        &args.db,
        args.backup_dir.clone(),
        None,
        Box::new(FileCredentialStore::new(cred_path)),
    )?;

    let g_lead = create_group(&mut engine, "Leadership")?;
    let g_design = create_group(&mut engine, "Design")?;
    let g_family = create_group(&mut engine, "Family")?;

    let ids = seed_contacts(&mut engine, g_lead, g_design, g_family)?;
    if args.with_solid_avatars {
        attach_demo_avatars(&mut engine, &ids)?;
    }

    if let Some(&first_id) = ids.first()
        && let CommandOutput::Contact(mut elena) =
            engine.dispatch(Command::GetContact { id: first_id })?
    {
        elena.notes = Some("Met at Robotics Summit — follow up on Q3 roadmap.".to_owned());
        engine.dispatch(Command::UpdateContact {
            contact: Box::new(*elena),
        })?;
    }
    engine.dispatch(Command::CreateBackup {
        provider: BackupProvider::Unified,
        reason: BackupReason::Manual,
    })?;

    if args.with_carddav {
        configure_carddav_account(&mut engine)?;
    }

    println!(
        "Seeded {} synthetic contacts, 3 groups, 3 duplicate clusters, and hygiene fixtures into {}",
        ids.len(),
        args.db.display()
    );
    Ok(())
}
