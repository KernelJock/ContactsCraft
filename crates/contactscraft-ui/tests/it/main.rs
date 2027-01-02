use contactscraft_core::{
    AccountConfig, AccountProfile, BackupProvider, BackupReason, CanonicalContact, EmailEntry,
    GroupProviderKind, PhoneEntry, ProviderKind, SyncDirection,
};
use contactscraft_engine::{Command, CommandOutput, Engine};
use contactscraft_ui::{
    AccountDraft, ActiveModal, AvatarCache, Catalog, ColumnFilterMode, ColumnId, ConfirmAction,
    ContactDraft, ContactsCraftApp, DEFAULT_VISIBLE_COLUMNS, HelpTab, NameFormat, NavSection,
    RowDensity, SortColumn, ThemeMode, compute_rendered_column_widths, contact_initials,
    filtered_contacts, resolve_palette,
};
use craft_theme::Mode;
use egui::{Context, RawInput, Rect, pos2, vec2};
use uuid::Uuid;

fn seeded_app() -> Result<ContactsCraftApp, Box<dyn std::error::Error>> {
    let mut app = ContactsCraftApp::new(Engine::new());
    let c1 = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Ada".to_owned(),
        last_name: "Lovelace".to_owned(),
        company: Some("Analytical Engines".to_owned()),
        title: Some("Chief Mathematician".to_owned()),
        emails: vec![EmailEntry {
            label: "Work".to_owned(),
            email: "ada@example.org".to_owned(),
        }],
        phones: vec![PhoneEntry {
            label: "Mobile".to_owned(),
            number: "(415) 555-0101".to_owned(),
            country_code: None,
        }],
        pinned: true,
        ..CanonicalContact::default()
    };
    let c2 = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Ada".to_owned(),
        last_name: "Lovelace".to_owned(),
        emails: vec![EmailEntry {
            label: "Other".to_owned(),
            email: "ada@example.org".to_owned(),
        }],
        ..CanonicalContact::default()
    };
    let c3 = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Grace".to_owned(),
        last_name: "Hopper".to_owned(),
        company: Some("Compiler Systems".to_owned()),
        ..CanonicalContact::default()
    };

    app.dispatch(Command::CreateContact {
        contact: Box::new(c1),
    })?;
    app.dispatch(Command::CreateContact {
        contact: Box::new(c2),
    })?;
    app.dispatch(Command::CreateContact {
        contact: Box::new(c3.clone()),
    })?;
    app.dispatch(Command::DeleteContact { id: c3.id })?;
    app.dispatch(Command::CreateGroup {
        name: "Core".to_owned(),
        provider: GroupProviderKind::All,
        member_ids: Vec::new(),
    })?;
    app.dispatch(Command::CreateBackup {
        provider: BackupProvider::Unified,
        reason: BackupReason::Manual,
    })?;
    app.dispatch(Command::AddAccount {
        account: AccountConfig {
            id: "google-main".to_owned(),
            name: "Main Google".to_owned(),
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
    Ok(app)
}

fn render_once(ctx: &Context, app: &mut ContactsCraftApp) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
        ..RawInput::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        app.render(ui);
    });
    output.textures_delta.clear();
}

#[test]
fn app_shell_initializes_from_engine() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = ContactsCraftApp::new(Engine::new());
    assert!(app.status_line().contains("ContactsCraft"));
    let out = app.dispatch(Command::SyncPreview)?;
    assert!(matches!(out, CommandOutput::SyncPreview(plan) if plan.total == 0));
    Ok(())
}

#[test]
fn english_catalog_parses_cleanly_via_craft_i18n() -> Result<(), Box<dyn std::error::Error>> {
    let catalog = Catalog::english();
    assert!(
        catalog.parse_problems().is_empty(),
        "catalog parse problems: {:?}",
        catalog.parse_problems()
    );
    assert_eq!(catalog.tr("All Contacts"), "All Contacts");
    assert_eq!(catalog.tr("Untranslated Fallback"), "Untranslated Fallback");
    Ok(())
}

#[test]
fn craft_theme_resolves_light_and_dark_palettes() -> Result<(), Box<dyn std::error::Error>> {
    let light = resolve_palette(Mode::Light, RowDensity::Comfy);
    let dark = resolve_palette(Mode::Dark, RowDensity::Compact);
    assert_ne!(light.bg, dark.bg);
    assert_ne!(light.text, dark.text);
    Ok(())
}

#[test]
fn headless_egui_renders_all_views_and_modals() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = Context::default();
    let mut app = seeded_app()?;

    // Contacts table (Comfy & Compact, A–Z filter, Inspector open)
    render_once(&ctx, &mut app);
    app.ui_state_mut().density = RowDensity::Compact;
    app.ui_state_mut().letter_filter = Some('A');
    app.ui_state_mut().inspector = Some(ContactDraft::new_empty());
    render_once(&ctx, &mut app);
    app.ui_state_mut().inspector = None;
    app.ui_state_mut().letter_filter = None;

    // All primary views
    for nav in [
        NavSection::Dashboard,
        NavSection::Pinned,
        NavSection::MissingPhone,
        NavSection::MissingEmail,
        NavSection::NoCompany,
        NavSection::Source("google-main".to_owned()),
        NavSection::SingleSource,
        NavSection::SyncSources,
        NavSection::Backups,
        NavSection::Trash,
        NavSection::Activity,
        NavSection::AllContacts,
    ] {
        app.set_nav(nav);
        render_once(&ctx, &mut app);
    }

    // All modals
    for modal in [
        ActiveModal::MergeAndFix,
        ActiveModal::DryRunPreview,
        ActiveModal::SmartFill,
        ActiveModal::BulkEdit,
        ActiveModal::CreateGroup,
        ActiveModal::SmartFilterEditor,
        ActiveModal::CommandPalette,
        ActiveModal::AddAccount,
        ActiveModal::Help,
        ActiveModal::None,
    ] {
        app.open_modal(modal);
        render_once(&ctx, &mut app);
    }

    // Exercise AddAccount modal across iCloud App-Password and Local macOS Contacts providers.
    app.open_modal(ActiveModal::AddAccount);
    render_once(&ctx, &mut app);
    for provider in [
        ProviderKind::Google,
        ProviderKind::ICloud,
        ProviderKind::M365,
        ProviderKind::Yahoo,
        ProviderKind::Nextcloud,
        ProviderKind::CardDav,
        ProviderKind::MacOs,
    ] {
        app.ui_state_mut().account_draft.set_provider(provider);
        app.ui_state_mut().account_draft.step = 1;
        render_once(&ctx, &mut app);
    }
    app.open_modal(ActiveModal::None);

    // Exercise Help modal across all 4 documentation tabs.
    app.open_modal(ActiveModal::Help);
    for tab in [
        HelpTab::HowSyncWorks,
        HelpTab::ConnectingAccounts,
        HelpTab::SafetyAndShortcuts,
        HelpTab::About,
    ] {
        app.ui_state_mut().help_tab = tab;
        render_once(&ctx, &mut app);
    }
    app.open_modal(ActiveModal::None);

    assert!(!app.ui_state().duplicates.is_empty());
    assert!(!app.ui_state().trash.is_empty());
    assert!(!app.ui_state().backups.is_empty());
    Ok(())
}

#[test]
fn contact_draft_preserves_secondary_addresses_label_and_country_code() {
    let base = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Elena".to_owned(),
        last_name: "Vance".to_owned(),
        phones: vec![PhoneEntry {
            label: "Mobile".to_owned(),
            number: "(415) 555-0142".to_owned(),
            country_code: Some("US".to_owned()),
        }],
        addresses: vec![
            contactscraft_core::AddressEntry {
                label: "Home".to_owned(),
                street: Some("100 Main St".to_owned()),
                city: Some("Austin".to_owned()),
                state: Some("TX".to_owned()),
                zip: Some("78701".to_owned()),
                country: Some("USA".to_owned()),
                formatted: None,
            },
            contactscraft_core::AddressEntry {
                label: "Vacation".to_owned(),
                street: Some("200 Beach Rd".to_owned()),
                city: Some("Maui".to_owned()),
                state: Some("HI".to_owned()),
                zip: Some("96753".to_owned()),
                country: Some("USA".to_owned()),
                formatted: None,
            },
        ],
        ..CanonicalContact::default()
    };

    let mut draft = ContactDraft::from_contact(&base);
    draft.city = "Dallas".to_owned();
    let updated = draft.to_contact(Some(&base));
    assert_eq!(updated.phones[0].country_code.as_deref(), Some("US"));
    assert_eq!(updated.addresses.len(), 2);
    assert_eq!(updated.addresses[0].label, "Home");
    assert_eq!(updated.addresses[0].city.as_deref(), Some("Dallas"));
    assert_eq!(updated.addresses[1].label, "Vacation");
}

#[test]
fn column_filters_and_hygiene_nav_filter_contacts() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = seeded_app()?;
    app.ui_state_mut()
        .column_filters
        .insert(ColumnId::Company, ColumnFilterMode::Missing);
    assert_eq!(filtered_contacts(app.ui_state()).len(), 1);

    app.ui_state_mut().column_filters.clear();
    app.ui_state_mut()
        .column_filters
        .insert(ColumnId::Company, ColumnFilterMode::Present);
    assert_eq!(filtered_contacts(app.ui_state()).len(), 1);

    app.ui_state_mut().column_filters.clear();
    app.ui_state_mut().column_filters.insert(
        ColumnId::Email,
        ColumnFilterMode::Contains("example.org".to_owned()),
    );
    assert_eq!(filtered_contacts(app.ui_state()).len(), 2);

    app.ui_state_mut().column_filters.clear();
    app.set_nav(NavSection::MissingPhone);
    assert_eq!(filtered_contacts(app.ui_state()).len(), 1);

    app.set_nav(NavSection::NoCompany);
    assert_eq!(filtered_contacts(app.ui_state()).len(), 1);
    Ok(())
}

#[test]
fn apply_and_export_prefs_round_trips_display_settings() {
    let mut app = ContactsCraftApp::new(Engine::new());
    app.ui_state_mut().theme_mode = ThemeMode::Dark;
    app.ui_state_mut().density = RowDensity::Compact;
    app.ui_state_mut().name_format = NameFormat::LastFirst;
    app.ui_state_mut().visible_columns = vec![ColumnId::Name, ColumnId::Email, ColumnId::City];

    let prefs = app.export_prefs();
    let mut restored = ContactsCraftApp::new(Engine::new());
    restored.apply_prefs(&prefs);
    assert_eq!(restored.ui_state().theme_mode, ThemeMode::Dark);
    assert_eq!(restored.ui_state().density, RowDensity::Compact);
    assert_eq!(restored.ui_state().name_format, NameFormat::LastFirst);
    assert_eq!(
        restored.ui_state().visible_columns,
        vec![ColumnId::Name, ColumnId::Email, ColumnId::City]
    );
}

#[test]
fn avatar_cache_decodes_valid_png_and_survives_corrupt_bytes() {
    let ctx = Context::default();
    let mut cache = AvatarCache::default();

    let mut png_bytes = Vec::new();
    let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([20, 120, 220, 255]));
    assert!(
        img.write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png
        )
        .is_ok()
    );

    let valid_contact = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Ada".to_owned(),
        last_name: "Lovelace".to_owned(),
        avatar_hash: Some("valid-hash".to_owned()),
        avatar_bytes: Some(png_bytes),
        ..CanonicalContact::default()
    };
    assert_eq!(contact_initials(&valid_contact), "AL");
    assert!(cache.texture_for(&ctx, &valid_contact).is_some());

    let corrupt_contact = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Grace".to_owned(),
        last_name: "Hopper".to_owned(),
        avatar_hash: Some("corrupt-hash".to_owned()),
        avatar_bytes: Some(b"not-a-valid-image".to_vec()),
        ..CanonicalContact::default()
    };
    assert!(cache.texture_for(&ctx, &corrupt_contact).is_none());
}

#[test]
fn compute_rendered_column_widths_flexes_pins_and_clamps() {
    let cols = DEFAULT_VISIBLE_COLUMNS;
    let empty = std::collections::BTreeMap::new();

    // Wide viewport distributes surplus to fill container width.
    let (wide, wide_total) = compute_rendered_column_widths(cols, &empty, 1280.0);
    assert!((1278.0..=1282.0).contains(&wide_total));
    assert!(wide[&ColumnId::Name] > ColumnId::Name.default_width());

    // Custom resized column stays pinned.
    let mut custom = std::collections::BTreeMap::new();
    custom.insert(ColumnId::Company, 320.0);
    let (with_custom, _) = compute_rendered_column_widths(cols, &custom, 1280.0);
    assert_eq!(with_custom[&ColumnId::Company], 320.0);

    // Narrow viewport holds minimum widths for horizontal scrolling.
    let (narrow, narrow_total) = compute_rendered_column_widths(cols, &empty, 400.0);
    assert!(narrow_total > 400.0);
    assert_eq!(narrow[&ColumnId::Name], ColumnId::Name.min_width());
}

#[test]
fn search_matches_phone_digits_city_notes_and_groups_and_pins_float_first()
-> Result<(), Box<dyn std::error::Error>> {
    let mut app = seeded_app()?;
    let group_id = app.ui_state().groups[0].id;
    let mut extra = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Alan".to_owned(),
        last_name: "Turing".to_owned(),
        phones: vec![PhoneEntry {
            label: "Mobile".to_owned(),
            number: "(212) 555-0142".to_owned(),
            country_code: None,
        }],
        addresses: vec![contactscraft_core::AddressEntry {
            label: "Work".to_owned(),
            street: None,
            city: Some("Bletchley".to_owned()),
            state: None,
            zip: None,
            country: Some("UK".to_owned()),
            formatted: Some("Bletchley, UK".to_owned()),
        }],
        notes: Some("Enigma cryptanalysis".to_owned()),
        groups: vec![group_id],
        pinned: false,
        ..CanonicalContact::default()
    };
    extra.emails.push(EmailEntry {
        label: "Work".to_owned(),
        email: "alan@example.org".to_owned(),
    });
    app.dispatch(Command::CreateContact {
        contact: Box::new(extra),
    })?;

    // Pinned contact ("Ada Lovelace") floats ahead of unpinned "Alan Turing" even when sorting by Name asc.
    let all = filtered_contacts(app.ui_state());
    assert!(all[0].pinned);

    // Digits-only phone search matches formatted phone number.
    app.ui_state_mut().search_query = "2125550142".to_owned();
    assert_eq!(filtered_contacts(app.ui_state()).len(), 1);
    assert_eq!(filtered_contacts(app.ui_state())[0].first_name, "Alan");

    // City search matches address city.
    app.ui_state_mut().search_query = "bletchley".to_owned();
    assert_eq!(filtered_contacts(app.ui_state()).len(), 1);

    // Notes search matches contact notes.
    app.ui_state_mut().search_query = "enigma".to_owned();
    assert_eq!(filtered_contacts(app.ui_state()).len(), 1);

    // Group name search matches member contacts.
    app.ui_state_mut().search_query = "core".to_owned();
    assert_eq!(filtered_contacts(app.ui_state()).len(), 1);

    // Sort by City works cleanly.
    app.ui_state_mut().search_query.clear();
    app.ui_state_mut().sort_column = SortColumn::City;
    assert!(!filtered_contacts(app.ui_state()).is_empty());
    Ok(())
}

#[test]
fn account_draft_auto_fills_and_confirm_and_credentials_modals_render()
-> Result<(), Box<dyn std::error::Error>> {
    let mut draft = AccountDraft::default();
    assert_eq!(draft.name, "Google Contacts");
    draft.set_provider(ProviderKind::MacOs);
    assert_eq!(draft.name, "Local macOS Contacts");
    draft.name = "My Work Account".to_owned();
    draft.set_provider(ProviderKind::ICloud);
    assert_eq!(draft.name, "My Work Account");

    let empty = ContactDraft::new_empty();
    assert!(!empty.has_minimum_identity());
    assert!(!empty.is_dirty(None));
    let mut named = empty.clone();
    named.first_name = "Ada".to_owned();
    assert!(named.has_minimum_identity());
    assert!(named.is_dirty(None));

    let ctx = Context::default();
    let mut app = seeded_app()?;
    let many_ids: Vec<Uuid> = (0..30).map(|_| Uuid::new_v4()).collect();
    for modal in [
        ActiveModal::Confirm(ConfirmAction::EmptyTrash { count: 2 }),
        ActiveModal::Confirm(ConfirmAction::BulkDelete { ids: many_ids }),
        ActiveModal::Confirm(ConfirmAction::RemoveAccount {
            id: "google-main".to_owned(),
            name: "Main Google".to_owned(),
        }),
        ActiveModal::EditCredentials("google-main".to_owned()),
    ] {
        app.open_modal(modal);
        render_once(&ctx, &mut app);
    }

    // Empty workspace onboarding + narrow 960px viewport render cleanly.
    let mut empty_app = ContactsCraftApp::new(Engine::new());
    let narrow = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 620.0))),
        ..RawInput::default()
    };
    let mut out = ctx.run_ui(narrow, |ui| empty_app.render(ui));
    out.textures_delta.clear();
    Ok(())
}

fn render_at_size(ctx: &Context, app: &mut ContactsCraftApp, width: f32, height: f32) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, height))),
        ..RawInput::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        app.render(ui);
    });
    output.textures_delta.clear();
}

#[test]
fn end_to_end_workflows_and_all_screens_at_standard_and_narrow_sizes()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = Context::default();
    let mut app = seeded_app()?;

    // 1. Inspector dirty-draft discard guard: Esc once arms confirmation, Esc twice discards.
    let first = app.ui_state().contacts[0].clone();
    let mut draft = ContactDraft::from_contact(&first);
    draft.company = "Edited Corp".to_owned();
    app.ui_state_mut().inspector = Some(draft);
    let esc_input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1240.0, 780.0))),
        events: vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..RawInput::default()
    };
    let mut out1 = ctx.run_ui(esc_input.clone(), |ui| app.render(ui));
    out1.textures_delta.clear();
    assert!(app.ui_state().inspector.is_some());
    assert!(app.ui_state().inspector_discard_confirm);
    let mut out2 = ctx.run_ui(esc_input, |ui| app.render(ui));
    out2.textures_delta.clear();
    assert!(app.ui_state().inspector.is_none());
    assert!(!app.ui_state().inspector_discard_confirm);

    // 2. Smart Fill signature parsing populates emails & phones and renders preview cleanly.
    app.dispatch(Command::ParseSignature {
        text: "Jordan Lee\nVP Engineering, Orbit Labs\njordan@orbit.example\n+1 (415) 555-0199"
            .to_owned(),
    })?;
    assert!(app.ui_state().smart_fill_result.is_some());
    app.open_modal(ActiveModal::SmartFill);
    render_at_size(&ctx, &mut app, 1240.0, 780.0);
    render_at_size(&ctx, &mut app, 960.0, 620.0);
    app.open_modal(ActiveModal::None);

    // 3. Render every primary screen & key modal at both 1240x780 and 960x620.
    for &(w, h) in &[(1240.0, 780.0), (960.0, 620.0)] {
        for nav in [
            NavSection::Dashboard,
            NavSection::AllContacts,
            NavSection::SyncSources,
            NavSection::Backups,
            NavSection::Trash,
            NavSection::Activity,
        ] {
            app.set_nav(nav);
            render_at_size(&ctx, &mut app, w, h);
        }
        for modal in [
            ActiveModal::MergeAndFix,
            ActiveModal::BulkEdit,
            ActiveModal::AddAccount,
            ActiveModal::LinkedInImport,
            ActiveModal::DryRunPreview,
            ActiveModal::CommandPalette,
            ActiveModal::Help,
            ActiveModal::None,
        ] {
            app.open_modal(modal);
            render_at_size(&ctx, &mut app, w, h);
        }
    }

    // 4. Backup settings round-trip (default 30 -> 45).
    assert_eq!(app.ui_state().backup_retention_count, 30);
    app.dispatch(Command::UpdateBackupSettings {
        retention_count: 45,
        auto_backup_before_sync: false,
    })?;
    assert_eq!(app.ui_state().backup_retention_count, 45);
    assert!(!app.ui_state().auto_backup_before_sync);

    // 5. Merge duplicate cluster with field override reduces contacts and clears cluster.
    let cluster = app.ui_state().duplicates[0].clone();
    app.dispatch(Command::MergeContacts {
        contact_ids: cluster.contacts.clone(),
        primary_id: Some(cluster.contacts[0]),
        overrides: Some(contactscraft_core::MergeFieldOverrides {
            company: Some("Analytical Engines Ltd".to_owned()),
            ..contactscraft_core::MergeFieldOverrides::default()
        }),
    })?;
    assert!(app.ui_state().duplicates.is_empty());
    assert!(
        app.ui_state()
            .contacts
            .iter()
            .any(|c| c.company.as_deref() == Some("Analytical Engines Ltd"))
    );

    // 6. Bulk edit updates company and group membership.
    let cid = app.ui_state().contacts[0].id;
    let gid = app.ui_state().groups[0].id;
    app.dispatch(Command::BulkUpdateContacts {
        contact_ids: vec![cid],
        company: Some("Updated Co".to_owned()),
        title: None,
        profile: Some(contactscraft_core::ContactProfile::Work),
        pinned: Some(true),
        add_group_ids: vec![gid],
        remove_group_ids: Vec::new(),
        clear_notes: false,
        normalize_phones_country: None,
    })?;
    let updated = app
        .ui_state()
        .contacts
        .iter()
        .find(|c| c.id == cid)
        .ok_or("updated contact missing")?;
    assert_eq!(updated.company.as_deref(), Some("Updated Co"));
    assert!(updated.groups.contains(&gid));

    // 7. Trash restore brings Grace Hopper back into active contacts.
    let trashed_id = Uuid::parse_str(&app.ui_state().trash[0].contact_id)?;
    app.dispatch(Command::RestoreTrash {
        contact_id: trashed_id,
    })?;
    assert!(app.ui_state().trash.is_empty());
    assert!(app.ui_state().contacts.iter().any(|c| c.id == trashed_id));
    Ok(())
}

#[test]
fn inspector_width_remains_fixed_across_pointer_moves() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = seeded_app()?;
    let target = app.ui_state().contacts[0].clone();
    let catalog = contactscraft_ui::Catalog::english();
    let palette = contactscraft_ui::resolve_palette(Mode::Dark, RowDensity::Comfy);
    let mut avatars = contactscraft_ui::AvatarCache::default();
    app.ui_state_mut().nav = NavSection::AllContacts;
    app.ui_state_mut().inspector = Some(contactscraft_ui::ContactDraft::from_contact(&target));

    let ctx = Context::default();
    let mut widths = Vec::new();
    for frame in 0..10 {
        let pointer = pos2(900.0 + (frame as f32) * 15.0, 220.0 + (frame as f32) * 10.0);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1240.0, 780.0))),
            events: vec![egui::Event::PointerMoved(pointer)],
            ..RawInput::default()
        };
        let mut reserved = 0.0;
        let mut out = ctx.run_ui(input, |ui| {
            let before = ui.available_width();
            contactscraft_ui::inspector::render_inspector(
                ui,
                app.ui_state_mut(),
                &mut avatars,
                &catalog,
                &palette,
            );
            let after = ui.available_width();
            reserved = before - after;
        });
        out.textures_delta.clear();
        widths.push(reserved);
    }
    let first = widths[0];
    assert!(
        first > 300.0 && first < 400.0,
        "unexpected inspector width {first}: {widths:?}"
    );
    for w in &widths[1..] {
        assert!(
            (*w - first).abs() < 1.0,
            "inspector width drifted from {first} to {w}: {widths:?}"
        );
    }
    Ok(())
}

#[test]
fn inspector_never_overflows_or_shifts_with_long_fields_and_account_names()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_core::{
        AccountConfig, AccountProfile, ProviderKind, ProviderLink, SyncDirection,
    };
    use std::collections::BTreeMap;

    let mut app = seeded_app()?;
    app.dispatch(Command::AddAccount {
        account: AccountConfig {
            id: "m365-long".to_owned(),
            name: "Microsoft 365 (very.long.corporate.address@example.org)".to_owned(),
            provider: ProviderKind::M365,
            enabled: true,
            sync_direction: SyncDirection::TwoWay,
            auto_sync_minutes: 15,
            account_profile: AccountProfile::Work,
            scoped_groups: Vec::new(),
            account_email: Some("very.long.corporate.address@example.org".to_owned()),
            server_url: None,
            carddav_preset: None,
            last_error: None,
        },
    })?;
    let mut links = BTreeMap::new();
    links.insert(
        "m365-long".to_owned(),
        ProviderLink {
            provider: ProviderKind::M365,
            remote_id: "remote-123".to_owned(),
            etag: Some("W/\"long-etag-value-1234567890\"".to_owned()),
            last_synced_hash: None,
            last_synced_avatar_hash: None,
            last_pushed_photo_hash: None,
            last_pushed_at: None,
            raw_vcard: None,
            read_only: false,
            read_only_reason: None,
            metadata: BTreeMap::new(),
        },
    );
    let long_contact = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Michelle".to_owned(),
        last_name: "Hoddinott-Vanderbilt".to_owned(),
        emails: vec![EmailEntry {
            label: "Work".to_owned(),
            email: "michelle.hoddinott.longaddress@example.org".to_owned(),
        }],
        phones: vec![PhoneEntry {
            label: "Mobile".to_owned(),
            number: "+17092472312".to_owned(),
            country_code: Some("US".to_owned()),
        }],
        links,
        ..CanonicalContact::default()
    };
    app.dispatch(Command::CreateContact {
        contact: Box::new(long_contact.clone()),
    })?;

    let catalog = contactscraft_ui::Catalog::english();
    let palette = contactscraft_ui::resolve_palette(Mode::Light, RowDensity::Comfy);
    let mut avatars = contactscraft_ui::AvatarCache::default();
    app.ui_state_mut().inspector_width = 360.0;
    app.ui_state_mut().inspector =
        Some(contactscraft_ui::ContactDraft::from_contact(&long_contact));

    let ctx = Context::default();
    for _ in 0..4 {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 820.0))),
            ..RawInput::default()
        };
        let mut reserved = 0.0;
        let mut out = ctx.run_ui(input, |ui| {
            let before = ui.available_width();
            contactscraft_ui::inspector::render_inspector(
                ui,
                app.ui_state_mut(),
                &mut avatars,
                &catalog,
                &palette,
            );
            reserved = before - ui.available_width();
        });
        out.textures_delta.clear();
        assert!(
            (reserved - 360.0).abs() <= 2.0,
            "inspector reserved {reserved}px instead of exact 360px (overflow would overlap table)"
        );
    }
    Ok(())
}

#[test]
fn sources_column_filter_by_account_and_edit_credentials_prefills_m365_client_id()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_core::{
        AccountConfig, AccountProfile, ProviderKind, ProviderLink, SyncDirection,
    };
    use std::collections::BTreeMap;

    let mut app = seeded_app()?;
    app.dispatch(Command::AddAccount {
        account: AccountConfig {
            id: "google-a".to_owned(),
            name: "Google A".to_owned(),
            provider: ProviderKind::Google,
            enabled: true,
            sync_direction: SyncDirection::TwoWay,
            auto_sync_minutes: 15,
            account_profile: AccountProfile::All,
            scoped_groups: Vec::new(),
            account_email: Some("a@example.org".to_owned()),
            server_url: None,
            carddav_preset: None,
            last_error: None,
        },
    })?;
    app.dispatch(Command::AddAccount {
        account: AccountConfig {
            id: "m365-b".to_owned(),
            name: "Microsoft 365".to_owned(),
            provider: ProviderKind::M365,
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

    let mut c_a = app.ui_state().contacts[0].clone();
    let mut links_a = BTreeMap::new();
    links_a.insert(
        "google-a".to_owned(),
        ProviderLink {
            provider: ProviderKind::Google,
            remote_id: "people/a".to_owned(),
            etag: None,
            last_synced_hash: None,
            last_synced_avatar_hash: None,
            last_pushed_photo_hash: None,
            last_pushed_at: None,
            raw_vcard: None,
            read_only: false,
            read_only_reason: None,
            metadata: BTreeMap::new(),
        },
    );
    c_a.links = links_a;
    app.dispatch(Command::UpdateContact {
        contact: Box::new(c_a.clone()),
    })?;

    app.ui_state_mut().column_filters.insert(
        ColumnId::Sources,
        ColumnFilterMode::EqualsAccount("google-a".to_owned()),
    );
    let matched_len = {
        let matched = filtered_contacts(app.ui_state());
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].id, c_a.id);
        matched.len()
    };

    app.ui_state_mut()
        .column_filters
        .insert(ColumnId::Sources, ColumnFilterMode::SingleSourceOnly);
    let single = filtered_contacts(app.ui_state());
    assert!(single.len() >= matched_len);

    // Opening EditCredentials for M365 must prefill DEFAULT_MICROSOFT_CLIENT_ID.
    app.open_modal(ActiveModal::EditCredentials("m365-b".to_owned()));
    assert_eq!(
        app.ui_state().account_draft.oauth_client_id,
        contactscraft_ui::AccountDraft::DEFAULT_MICROSOFT_CLIENT_ID
    );
    Ok(())
}

#[test]
fn short_source_badge_label_and_inspector_width_prefs() -> Result<(), Box<dyn std::error::Error>> {
    let g1 = contactscraft_core::AccountConfig {
        id: "google-a".to_owned(),
        name: "Google (theron.dekok@gmail.com)".to_owned(),
        provider: contactscraft_core::ProviderKind::Google,
        enabled: true,
        sync_direction: contactscraft_core::SyncDirection::TwoWay,
        auto_sync_minutes: 15,
        account_profile: contactscraft_core::AccountProfile::All,
        scoped_groups: Vec::new(),
        account_email: Some("theron.dekok@gmail.com".to_owned()),
        server_url: None,
        carddav_preset: None,
        last_error: None,
    };
    let g2 = contactscraft_core::AccountConfig {
        id: "google-b".to_owned(),
        name: "Google (dtheo8282@gmail.com)".to_owned(),
        provider: contactscraft_core::ProviderKind::Google,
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
    let mac = contactscraft_core::AccountConfig {
        id: "macos-1".to_owned(),
        name: "Local macOS Contacts".to_owned(),
        provider: contactscraft_core::ProviderKind::MacOs,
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
    assert_eq!(
        contactscraft_ui::short_source_badge_label(&g1, "Google"),
        "theron.dekok"
    );
    assert_eq!(
        contactscraft_ui::short_source_badge_label(&g2, "Google"),
        "dtheo8282"
    );
    assert_eq!(
        contactscraft_ui::short_source_badge_label(&mac, "macOS"),
        "macOS"
    );

    let mut app = ContactsCraftApp::new(Engine::new());
    app.ui_state_mut().inspector_width = 480.0;
    app.ui_state_mut().onboarding_completed = true;
    app.ui_state_mut().ui_font = contactscraft_ui::UiFont::Inter;
    let prefs = app.export_prefs();
    assert_eq!(prefs.inspector_width, 480);
    assert!(prefs.onboarding_completed);
    assert_eq!(prefs.interface_font, "inter");
    let mut restored = ContactsCraftApp::new(Engine::new());
    restored.apply_prefs(&prefs);
    assert!((restored.ui_state().inspector_width - 480.0).abs() < f32::EPSILON);
    assert!(restored.ui_state().onboarding_completed);
    assert_eq!(restored.ui_state().ui_font, contactscraft_ui::UiFont::Inter);

    // Verify First-Run Safety Wizard, Conflict Resolution, and QR Code modals render cleanly.
    let qr_contact = seeded_app()?.ui_state().contacts[0].clone();
    restored.dispatch(Command::CreateContact {
        contact: Box::new(qr_contact.clone()),
    })?;
    let ctx = Context::default();
    for modal in [
        ActiveModal::FirstRunWizard,
        ActiveModal::ConflictResolution(None),
        ActiveModal::QrCode(qr_contact.id),
        ActiveModal::SmartFilterEditor,
    ] {
        restored.ui_state_mut().active_modal = modal;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1240.0, 780.0))),
            ..RawInput::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            restored.render(ui);
        });
        out.textures_delta.clear();
    }

    assert!(
        contactscraft_ui::state::linkedin_search_url("Ada", "Lovelace", Some("Analytical Engines"))
            .contains("Ada%20Lovelace%20Analytical%20Engines")
    );
    assert_eq!(
        contactscraft_ui::state::tel_url("+1 (415) 555-0100"),
        "tel:+14155550100"
    );
    Ok(())
}

#[test]
fn mass_deletion_sync_guard_opens_dry_run_modal_and_bulk_delete_warns_multi_account()
-> Result<(), Box<dyn std::error::Error>> {
    let mut app = seeded_app()?;
    let ctx = Context::default();

    // Opening the mass-deletion sync guard routes directly to DryRunPreview with block context.
    app.open_mass_deletion_sync_guard(297, 25, Some("google-demo".to_owned()));
    assert_eq!(app.ui_state().active_modal, ActiveModal::DryRunPreview);
    assert!(!app.ui_state().force_sync_checked);
    let block = app
        .ui_state()
        .mass_delete_sync_block
        .as_ref()
        .ok_or("expected mass_delete_sync_block to be populated")?;
    assert_eq!(block.planned, 297);
    assert_eq!(block.threshold, 25);
    assert_eq!(block.provider.as_deref(), Some("google-demo"));
    render_at_size(&ctx, &mut app, 1240.0, 780.0);

    // BulkDelete modal renders cleanly with multi-account blast-radius context.
    let ids: Vec<Uuid> = app.ui_state().contacts.iter().map(|c| c.id).collect();
    app.open_modal(ActiveModal::Confirm(ConfirmAction::BulkDelete { ids }));
    render_at_size(&ctx, &mut app, 1240.0, 780.0);

    // About version check semver comparison & state transitions.
    assert!(contactscraft_ui::app::is_newer_semver("0.3.0", "v0.3.1"));
    assert!(contactscraft_ui::app::is_newer_semver("0.3.0", "v1.0.0"));
    assert!(!contactscraft_ui::app::is_newer_semver("0.3.0", "v0.3.0"));
    assert!(!contactscraft_ui::app::is_newer_semver("0.3.0", "v0.2.9"));
    app.set_update_check_result(Ok((
        "v99.0.0".to_owned(),
        "https://github.com/TheronSmash/ContactsCraft/releases/tag/v99.0.0".to_owned(),
    )));
    assert!(matches!(
        app.ui_state().update_check,
        contactscraft_ui::state::UpdateCheckState::UpdateAvailable { .. }
    ));
    app.ui_state_mut().help_tab = contactscraft_ui::state::HelpTab::About;
    app.open_modal(ActiveModal::Help);
    render_at_size(&ctx, &mut app, 1240.0, 780.0);
    Ok(())
}

#[test]
fn last_seen_version_roundtrips_through_prefs() {
    let mut app = ContactsCraftApp::new(Engine::new());
    app.ui_state_mut().last_seen_version = "0.3.0".to_owned();
    let prefs = app.export_prefs();
    assert_eq!(prefs.last_seen_version, "0.3.0");

    let mut restored = ContactsCraftApp::new(Engine::new());
    restored.apply_prefs(&prefs);
    assert_eq!(restored.ui_state().last_seen_version, "0.3.0");

    let ctx = Context::default();
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        restored.ui_state_mut().theme_mode = mode;
        for reason in [
            contactscraft_ui::SupportPromptReason::FirstInstall,
            contactscraft_ui::SupportPromptReason::AppUpdated,
            contactscraft_ui::SupportPromptReason::Manual,
        ] {
            restored.open_modal(ActiveModal::SupportPrompt(reason));
            render_at_size(&ctx, &mut restored, 1240.0, 780.0);
        }
    }

    // Escape closes the support prompt and stamps last_seen_version.
    restored.ui_state_mut().last_seen_version.clear();
    restored.open_modal(ActiveModal::SupportPrompt(
        contactscraft_ui::SupportPromptReason::FirstInstall,
    ));
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1240.0, 780.0))),
        events: vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..RawInput::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        restored.render(ui);
    });
    out.textures_delta.clear();
    assert_eq!(restored.ui_state().active_modal, ActiveModal::None);
    assert_eq!(
        restored.ui_state().last_seen_version,
        env!("CARGO_PKG_VERSION")
    );
}

#[test]
fn enrichment_inspector_ghost_chips_and_prefs_roundtrip() -> Result<(), Box<dyn std::error::Error>>
{
    let mut app = seeded_app()?;
    app.ui_state_mut().enrichment_search_provider = contactscraft_core::ByokSearchProvider::Brave;
    app.ui_state_mut().enrichment_searxng_url = "https://search.example.org".to_owned();
    app.ui_state_mut().local_llm_enabled = true;
    let prefs = app.export_prefs();
    assert_eq!(prefs.enrichment_search_provider, "brave");
    assert_eq!(prefs.enrichment_searxng_url, "https://search.example.org");
    assert!(prefs.local_llm_enabled);

    let mut restored = seeded_app()?;
    restored.apply_prefs(&prefs);
    assert_eq!(
        restored.ui_state().enrichment_search_provider,
        contactscraft_core::ByokSearchProvider::Brave
    );
    assert_eq!(
        restored.ui_state().enrichment_searxng_url,
        "https://search.example.org"
    );
    assert!(restored.ui_state().local_llm_enabled);

    let target = restored.ui_state().contacts[0].clone();
    restored.dispatch(Command::SaveEnrichmentSuggestions {
        suggestions: vec![contactscraft_core::EnrichmentSuggestion::new(
            target.id,
            contactscraft_core::EnrichmentField::Title,
            "Chief Engineer",
            contactscraft_core::EnrichmentSource::BraveSearch,
            82,
            chrono::Utc::now(),
        )],
    })?;
    restored.ui_state_mut().inspector =
        Some(contactscraft_ui::state::ContactDraft::from_contact(&target));
    restored.ui_state_mut().nav = NavSection::SyncSources;

    let ctx = Context::default();
    render_at_size(&ctx, &mut restored, 1240.0, 780.0);
    Ok(())
}

#[test]
fn updater_state_transitions_about_modal_and_prefs_roundtrip()
-> Result<(), Box<dyn std::error::Error>> {
    let mut app = seeded_app()?;
    app.ui_state_mut().auto_check_updates = false;
    let prefs = app.export_prefs();
    assert!(!prefs.auto_check_updates);

    let mut restored = seeded_app()?;
    restored.apply_prefs(&prefs);
    assert!(!restored.ui_state().auto_check_updates);

    let ctx = Context::default();
    restored.ui_state_mut().help_tab = contactscraft_ui::state::HelpTab::About;
    restored.open_modal(ActiveModal::Help);

    restored.set_update_release_result(Ok(contactscraft_ui::state::UpdateReleaseSummary {
        latest: "v99.1.0".to_owned(),
        url: "https://github.com/TheronSmash/ContactsCraft/releases/tag/v99.1.0".to_owned(),
        asset_name: Some("ContactsCraft-99.1.0-macos.dmg".to_owned()),
        asset_url: Some("https://github.com/TheronSmash/ContactsCraft/releases/download/v99.1.0/ContactsCraft-99.1.0-macos.dmg".to_owned()),
        checksums_url: Some("https://github.com/TheronSmash/ContactsCraft/releases/download/v99.1.0/SHA256SUMS.txt".to_owned()),
        release_notes: "Faster sync\nSHA-256 verified updates".to_owned(),
    }));
    assert!(matches!(
        restored.ui_state().update_check,
        contactscraft_ui::state::UpdateCheckState::UpdateAvailable { .. }
    ));
    render_at_size(&ctx, &mut restored, 1240.0, 780.0);

    restored.set_update_downloading(
        "v99.1.0".to_owned(),
        "ContactsCraft-99.1.0-macos.dmg".to_owned(),
    );
    assert!(matches!(
        restored.ui_state().update_check,
        contactscraft_ui::state::UpdateCheckState::Downloading { .. }
    ));
    render_at_size(&ctx, &mut restored, 1240.0, 780.0);

    restored.set_update_downloaded(
        "v99.1.0".to_owned(),
        Ok((
            "/tmp/ContactsCraft-99.1.0-macos.dmg".to_owned(),
            "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789".to_owned(),
            true,
        )),
    );
    assert!(matches!(
        restored.ui_state().update_check,
        contactscraft_ui::state::UpdateCheckState::ReadyToInstall {
            verified_checksum: true,
            ..
        }
    ));
    render_at_size(&ctx, &mut restored, 1240.0, 780.0);
    Ok(())
}

#[test]
fn first_run_wizard_preserves_pull_only_and_provider_when_opening_add_account()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = Context::default();
    let mut app = ContactsCraftApp::new(Engine::new());
    app.open_modal(ActiveModal::FirstRunWizard);
    app.ui_state_mut().wizard_step = 0;

    let mut target_center = None;
    for _ in 0..2 {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
            ..RawInput::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            app.render(ui);
        });
        output.textures_delta.clear();
        if target_center.is_none() {
            for shape in &output.shapes {
                if let egui::Shape::Text(text) = &shape.shape
                    && text.galley.job.text.contains("Connect Apple iCloud")
                {
                    target_center = Some(shape.shape.visual_bounding_rect().center());
                    break;
                }
            }
        }
    }

    let pos = target_center.ok_or("expected 'Connect Apple iCloud' button in FirstRunWizard")?;
    let press = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
        events: vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        ..RawInput::default()
    };
    let mut out1 = ctx.run_ui(press, |ui| app.render(ui));
    out1.textures_delta.clear();

    let release = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
        events: vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..RawInput::default()
    };
    let mut out2 = ctx.run_ui(release, |ui| app.render(ui));
    out2.textures_delta.clear();

    assert_eq!(app.ui_state().active_modal, ActiveModal::AddAccount);
    assert_eq!(app.ui_state().account_draft.provider, ProviderKind::ICloud);
    assert_eq!(
        app.ui_state().account_draft.sync_direction,
        SyncDirection::PullOnly
    );
    assert_eq!(app.ui_state().account_draft.step, 1);
    Ok(())
}

#[test]
fn wave6_inspector_sync_is_dirty_edit_creds_and_pruning() -> Result<(), Box<dyn std::error::Error>>
{
    use contactscraft_core::{AccountConfig, AccountProfile, ProviderKind, SyncDirection};
    use contactscraft_ui::ContactDraft;

    // UI-03: is_dirty(None) catches extended fields.
    let mut new_draft = ContactDraft::new_empty();
    assert!(!new_draft.is_dirty(None));
    new_draft.pronouns = "they/them".to_owned();
    assert!(new_draft.is_dirty(None));

    // UI-03: clean draft refreshes on background update; dirty draft sets warning.
    let mut app = seeded_app()?;
    let orig = app.ui_state().contacts[0].clone();
    app.ui_state_mut().inspector = Some(ContactDraft::from_contact(&orig));
    let mut bg_updated = orig.clone();
    bg_updated.company = Some("SyncedCorp".to_owned());
    app.dispatch(Command::UpdateContact {
        contact: Box::new(bg_updated.clone()),
    })?;
    assert_eq!(
        app.ui_state()
            .inspector
            .as_ref()
            .map(|d| d.company.as_str()),
        Some("SyncedCorp")
    );

    if let Some(d) = app.ui_state_mut().inspector.as_mut() {
        d.title = "Unsaved Title".to_owned();
    }
    let mut bg_updated_2 = bg_updated;
    bg_updated_2.company = Some("SyncedCorp2".to_owned());
    app.dispatch(Command::UpdateContact {
        contact: Box::new(bg_updated_2),
    })?;
    let open = app.ui_state().inspector.as_ref().ok_or("expected draft")?;
    assert_eq!(open.title, "Unsaved Title");
    assert!(open.remote_updated_warning);

    // UI-05: EditCredentials prefills email & server_url.
    app.dispatch(Command::AddAccount {
        account: AccountConfig {
            id: "cd-1".to_owned(),
            name: "Work DAV".to_owned(),
            provider: ProviderKind::CardDav,
            enabled: true,
            sync_direction: SyncDirection::TwoWay,
            auto_sync_minutes: 15,
            account_profile: AccountProfile::Work,
            scoped_groups: Vec::new(),
            account_email: Some("user@example.org".to_owned()),
            server_url: Some("https://dav.example.org".to_owned()),
            carddav_preset: Some("fastmail".to_owned()),
            last_error: None,
        },
    })?;
    app.open_modal(ActiveModal::EditCredentials("cd-1".to_owned()));
    assert_eq!(app.ui_state().account_draft.apple_id, "user@example.org");
    assert_eq!(
        app.ui_state().account_draft.carddav_server_url,
        "https://dav.example.org"
    );

    // UI-08: refresh() prunes stale selected_ids and focused_contact_id.
    let ghost = Uuid::new_v4();
    app.ui_state_mut().selected_ids.insert(ghost);
    app.ui_state_mut().focused_contact_id = Some(ghost);
    app.refresh();
    assert!(!app.ui_state().selected_ids.contains(&ghost));
    assert!(app.ui_state().focused_contact_id.is_none());
    Ok(())
}

#[test]
fn wave7_avatar_cache_is_bounded_and_uses_byte_hash_when_hash_missing() {
    use contactscraft_ui::AvatarCache;
    let ctx = Context::default();
    let mut cache = AvatarCache::default();
    let id = Uuid::new_v4();
    let mut c = CanonicalContact {
        id,
        first_name: "Avatar".to_owned(),
        avatar_bytes: Some(vec![0, 1, 2, 3]),
        avatar_hash: None,
        ..CanonicalContact::default()
    };
    let _ = cache.texture_for(&ctx, &c);
    assert_eq!(cache.len(), 1);
    c.avatar_bytes = Some(vec![4, 5, 6, 7]);
    let _ = cache.texture_for(&ctx, &c);
    assert_eq!(cache.len(), 2);
}

#[test]
fn automated_ui_smoke_shortcuts_esc_focus_and_all_views() -> Result<(), Box<dyn std::error::Error>>
{
    fn press_key(
        ctx: &Context,
        app: &mut ContactsCraftApp,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..RawInput::default()
        };
        let mut output = ctx.run_ui(input, |ui| app.render(ui));
        output.textures_delta.clear();
        render_once(ctx, app);
    }

    let ctx = Context::default();
    let mut app = seeded_app()?;
    render_once(&ctx, &mut app);

    // UI-07: shortcuts do not fire while a modal is open; SEC-07: Esc clears secrets.
    app.open_modal(ActiveModal::AddAccount);
    app.ui_state_mut().account_draft.app_password = "synthetic-app-password".to_owned();
    app.ui_state_mut().account_draft.oauth_client_secret = "synthetic-oauth-secret".to_owned();
    app.ui_state_mut().account_draft.manual_access_token = "synthetic-token".to_owned();
    render_once(&ctx, &mut app);

    press_key(&ctx, &mut app, egui::Key::N, egui::Modifiers::NONE);
    assert!(app.ui_state().inspector.is_none());
    press_key(&ctx, &mut app, egui::Key::Z, egui::Modifiers::COMMAND);
    assert_eq!(app.ui_state().active_modal, ActiveModal::AddAccount);

    press_key(&ctx, &mut app, egui::Key::Escape, egui::Modifiers::NONE);
    assert_eq!(app.ui_state().active_modal, ActiveModal::None);
    assert!(app.ui_state().account_draft.app_password.is_empty());
    assert!(app.ui_state().account_draft.oauth_client_secret.is_empty());
    assert!(app.ui_state().account_draft.manual_access_token.is_empty());

    // UI-07: single-key shortcut ignored when modifier is held.
    press_key(&ctx, &mut app, egui::Key::N, egui::Modifiers::ALT);
    assert!(app.ui_state().inspector.is_none());

    // UI-06: keyboard row navigation moves focus forward/backward and clears scroll_to_focused.
    app.ui_state_mut().nav = NavSection::AllContacts;
    app.ui_state_mut().search_query.clear();
    render_once(&ctx, &mut app);
    assert!(app.ui_state().contacts.len() >= 2);

    press_key(&ctx, &mut app, egui::Key::J, egui::Modifiers::NONE);
    let first_focus = app.ui_state().focused_contact_id;
    assert!(first_focus.is_some());
    assert!(!app.ui_state().scroll_to_focused);

    press_key(&ctx, &mut app, egui::Key::ArrowDown, egui::Modifiers::NONE);
    let second_focus = app.ui_state().focused_contact_id;
    assert!(second_focus.is_some());
    assert_ne!(second_focus, first_focus);
    assert!(!app.ui_state().scroll_to_focused);

    press_key(&ctx, &mut app, egui::Key::K, egui::Modifiers::NONE);
    assert_eq!(app.ui_state().focused_contact_id, first_focus);

    // Full view x theme x viewport smoke matrix.
    let sections = [
        NavSection::AllContacts,
        NavSection::Dashboard,
        NavSection::SyncSources,
        NavSection::Duplicates,
        NavSection::Hygiene,
        NavSection::Backups,
        NavSection::Trash,
        NavSection::Activity,
    ];
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        app.ui_state_mut().theme_mode = mode;
        for (w, h) in [(1280.0, 800.0), (900.0, 640.0)] {
            for section in &sections {
                app.ui_state_mut().nav = section.clone();
                render_at_size(&ctx, &mut app, w, h);
            }
        }
    }
    Ok(())
}
