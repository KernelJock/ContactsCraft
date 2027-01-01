//! Secondary workspace views: Sync Sources, Backups, 90-Day Trash, and Activity Log.

use contactscraft_core::{
    AccountProfile, BackupProvider, BackupReason, ByokSearchProvider, ProviderKind, SyncDirection,
};
use contactscraft_engine::{
    Command, ENRICHMENT_SEARCH_CREDENTIAL_ID, ExportFormat, ProviderCredentials,
};
use egui::{ComboBox, Margin, RichText, ScrollArea, Ui};
use uuid::Uuid;

use crate::header::render_pending_changes_popover;
use crate::i18n::Catalog;
use crate::icons::{
    UiIcon, paint_backup_provider_icon, paint_linkedin_badge, paint_provider_icon, paint_spinner,
    paint_ui_icon_in_rect, toggle_switch,
};
use crate::state::{ActiveModal, ActivityFilter, ConfirmAction, HelpTab, HostAction, UiState};
use crate::theme::{
    ThemePalette, card_frame, craft_tab_button, danger_button, pill_badge, primary_button,
    semibold_font, subtle_card_frame,
};

/// Output emitted by secondary views.
#[derive(Default)]
pub struct ViewOutput {
    pub commands: Vec<Command>,
    pub host_actions: Vec<HostAction>,
    pub open_modal: Option<ActiveModal>,
    pub open_help_tab: Option<HelpTab>,
    pub open_add_account: Option<ProviderKind>,
}

fn sync_direction_label(dir: SyncDirection, catalog: &Catalog) -> &str {
    match dir {
        SyncDirection::TwoWay => catalog.tr("Two-Way Sync"),
        SyncDirection::PullOnly => catalog.tr("Download Only"),
        SyncDirection::PushOnly => catalog.tr("Upload Only"),
    }
}

fn account_profile_label(profile: AccountProfile) -> &'static str {
    match profile {
        AccountProfile::All => "All",
        AccountProfile::Work => "Work",
        AccountProfile::Personal => "Personal",
    }
}

fn provider_description(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::MacOs => {
            "Syncs with this Mac's Contacts app while skipping accounts already connected directly."
        }
        ProviderKind::ICloud => "Syncs contacts, photos, and lists with Apple iCloud.",
        ProviderKind::Yahoo => "Syncs contacts and photos with Yahoo Mail & Contacts.",
        ProviderKind::Nextcloud => {
            "Syncs contacts and groups with your self-hosted Nextcloud server."
        }
        ProviderKind::CardDav => {
            "Syncs contacts and groups with Fastmail, Mailbox.org, Posteo, or a custom CardDAV server."
        }
        ProviderKind::Google => "Syncs contacts, labels, and photos with Google Contacts.",
        ProviderKind::M365 => {
            "Syncs contacts, categories, and photos with Outlook & Microsoft 365."
        }
        ProviderKind::Local => "Stored locally in ContactsCraft.",
    }
}

fn auto_sync_label(minutes: u32) -> &'static str {
    match minutes {
        0 => "Manual only",
        5 => "Every 5 min",
        15 => "Every 15 min",
        30 => "Every 30 min",
        60 => "Every 60 min",
        _ => "Custom",
    }
}

fn render_syncing_pill(ui: &mut Ui, label: &str, palette: &ThemePalette) {
    egui::Frame::NONE
        .fill(palette.accent_soft)
        .stroke(egui::Stroke::new(1.0, palette.accent))
        .corner_radius(egui::CornerRadius::same(7))
        .inner_margin(Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                paint_spinner(ui, 12.0, palette.accent_text);
                ui.label(
                    RichText::new(label)
                        .font(semibold_font(12.0))
                        .color(palette.accent_text),
                );
            });
        });
}

fn is_account_syncing(state: &UiState, acc_id: &str, enabled: bool) -> bool {
    if !state.sync_running {
        return false;
    }
    match state.syncing_target.as_deref() {
        None | Some("all") => enabled,
        Some(target) => target == acc_id,
    }
}

/// Render Sync Sources account management view.
pub fn render_sync_sources(
    ui: &mut Ui,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
) -> ViewOutput {
    let mut out = ViewOutput::default();
    egui::Frame::NONE
        .fill(palette.panel)
        .inner_margin(Margin::same(20))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(catalog.tr("Sync Sources"))
                                .font(semibold_font(20.0))
                                .color(palette.text),
                        );
                        render_pending_changes_popover(
                            ui,
                            state,
                            catalog,
                            palette,
                            &mut out.host_actions,
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        ui.label(
                            RichText::new(
                                "Manage connected address books and cloud providers. Credentials stay local on your machine.",
                            )
                            .small()
                            .color(palette.text_muted),
                        );
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("How Sync Works →")
                                        .small()
                                        .color(palette.accent_text),
                                )
                                .frame(false),
                            )
                            .clicked()
                        {
                            out.open_help_tab = Some(HelpTab::HowSyncWorks);
                        }
                    });
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary_button(ui, "+ Add Source", palette).clicked() {
                        out.open_modal = Some(ActiveModal::AddAccount);
                    }
                    if !state.conflicts.is_empty()
                        && danger_button(
                            ui,
                            &format!("Conflicts ({})", state.conflicts.len()),
                            palette,
                        )
                        .clicked()
                    {
                        out.open_modal = Some(ActiveModal::ConflictResolution(None));
                    }
                    if ui
                        .button("Setup Wizard")
                        .on_hover_text("Open the guided first-run safety wizard")
                        .clicked()
                    {
                        state.wizard_step = 0;
                        out.open_modal = Some(ActiveModal::FirstRunWizard);
                    }
                    if !state.accounts.is_empty()
                        && ui
                            .add_enabled(!state.sync_running, egui::Button::new("Sync All"))
                            .clicked()
                    {
                        out.host_actions.push(HostAction::TriggerSync {
                            provider: None,
                            force: false,
                        });
                    }
                });
            });
            ui.add_space(14.0);

            ScrollArea::vertical().show(ui, |ui| {
                let accounts_snapshot = state.accounts.clone();
                let active_accounts: Vec<_> = accounts_snapshot
                    .iter()
                    .filter(|a| {
                        a.enabled
                            && (a.provider == ProviderKind::MacOs
                                || state.configured_credential_ids.contains(&a.id))
                    })
                    .collect();
                let paused_accounts: Vec<_> = accounts_snapshot
                    .iter()
                    .filter(|a| {
                        !a.enabled
                            || (a.provider != ProviderKind::MacOs
                                && !state.configured_credential_ids.contains(&a.id))
                    })
                    .collect();

                ui.horizontal(|ui| {
                    let (dot_rect, _) =
                        ui.allocate_exact_size(egui::Vec2::splat(8.0), egui::Sense::hover());
                    ui.painter().circle_filled(
                        dot_rect.center(),
                        3.5,
                        if !active_accounts.is_empty() {
                            palette.good
                        } else {
                            palette.text_muted
                        },
                    );
                    ui.label(
                        RichText::new(format!("SYNCING CONTACTS WITH ({})", active_accounts.len()))
                            .font(semibold_font(10.5))
                            .color(palette.text_muted),
                    );
                });
                ui.add_space(6.0);

                if accounts_snapshot.is_empty() {
                    egui::Frame::NONE
                        .fill(palette.raised)
                        .stroke(egui::Stroke::new(1.0, palette.border))
                        .corner_radius(egui::CornerRadius::same(10))
                        .inner_margin(Margin::same(16))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let btn_reserve = if cfg!(target_os = "macos") { 295.0 } else { 145.0 };
                                let text_w = (ui.available_width() - btn_reserve).max(200.0);
                                ui.vertical(|ui| {
                                    ui.set_max_width(text_w);
                                    ui.label(
                                        RichText::new("No active source is syncing contacts")
                                            .font(semibold_font(14.0))
                                            .color(palette.text),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(
                                                "Contacts are stored locally in this workspace. Click + Add Source to connect Google, Microsoft 365, iCloud, or Local macOS Contacts.",
                                            )
                                            .small()
                                            .color(palette.text_muted),
                                        )
                                        .wrap(),
                                    );
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if cfg!(target_os = "macos") {
                                            if primary_button(
                                                ui,
                                                "Connect Local macOS Contacts (1-Click)",
                                                palette,
                                            )
                                            .clicked()
                                            {
                                                out.open_add_account = Some(ProviderKind::MacOs);
                                            }
                                        } else if primary_button(ui, "+ Add Source", palette)
                                            .clicked()
                                        {
                                            out.open_modal = Some(ActiveModal::AddAccount);
                                        }
                                    },
                                );
                            });
                        });
                }

                for acc in &active_accounts {
                    render_account_card(ui, acc, state, &accounts_snapshot, catalog, palette, &mut out);
                }

                if !paused_accounts.is_empty() {
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        let (dot_rect, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(8.0), egui::Sense::hover());
                        ui.painter()
                            .circle_filled(dot_rect.center(), 3.5, palette.warn);
                        ui.label(
                            RichText::new(format!(
                                "PAUSED & DISCONNECTED ({})",
                                paused_accounts.len()
                            ))
                            .font(semibold_font(10.5))
                            .color(palette.text_muted),
                        );
                    });
                    ui.add_space(6.0);
                    for acc in &paused_accounts {
                        render_account_card(
                            ui,
                            acc,
                            state,
                            &accounts_snapshot,
                            catalog,
                            palette,
                            &mut out,
                        );
                    }
                }

                render_import_from_files_section(ui, palette, &mut out);
                render_enrichment_settings_section(ui, state, catalog, palette, &mut out);
            });
        });
    out
}

fn render_enrichment_settings_section(
    ui: &mut Ui,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ViewOutput,
) {
    ui.add_space(18.0);
    ui.horizontal(|ui| {
        let (dot_rect, _) = ui.allocate_exact_size(egui::Vec2::splat(8.0), egui::Sense::hover());
        ui.painter()
            .circle_filled(dot_rect.center(), 3.5, palette.accent);
        ui.label(
            RichText::new("ENRICHMENT & OPTIONAL SEARCH")
                .font(semibold_font(10.5))
                .color(palette.text_muted),
        );
    });
    ui.add_space(6.0);
    card_frame(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(catalog.tr("Contact Enrichment & Optional Search API"))
                    .font(semibold_font(13.5))
                    .color(palette.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button(catalog.tr("Run Local Domain Inference"))
                    .on_hover_text(
                        "Infer missing Company and Work Address from peers sharing a non-consumer email domain",
                    )
                    .clicked()
                {
                    out.commands
                        .push(Command::GenerateLocalEnrichmentSuggestions);
                }
            });
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(
                "Suggestions are stored separately as inline ghost chips and never overwrite synced fields without approval. Optionally configure a free-tier BYOK search provider for manual LinkedIn title lookups.",
            )
            .small()
            .color(palette.text_muted),
        );
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Search Provider").small().color(palette.text));
            ComboBox::from_id_salt("cc_enrichment_search_provider")
                .selected_text(state.enrichment_search_provider.label())
                .show_ui(ui, |ui| {
                    for provider in [
                        ByokSearchProvider::Disabled,
                        ByokSearchProvider::Brave,
                        ByokSearchProvider::TinySearch,
                        ByokSearchProvider::SearXng,
                    ] {
                        ui.selectable_value(
                            &mut state.enrichment_search_provider,
                            provider,
                            provider.label(),
                        );
                    }
                });
            if state.enrichment_api_key_configured {
                pill_badge(
                    ui,
                    "Key Saved",
                    palette.good,
                    palette.good_soft,
                    palette.border,
                );
            }
        });
        if state.enrichment_search_provider == ByokSearchProvider::SearXng {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("SearXNG URL").small().color(palette.text));
                ui.add(
                    egui::TextEdit::singleline(&mut state.enrichment_searxng_url)
                        .hint_text("https://search.example.org")
                        .desired_width(280.0),
                );
            });
        }
        if matches!(
            state.enrichment_search_provider,
            ByokSearchProvider::Brave | ByokSearchProvider::TinySearch
        ) {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("API Key").small().color(palette.text));
                ui.add(
                    egui::TextEdit::singleline(&mut state.enrichment_api_key_draft)
                        .password(true)
                        .hint_text("Stored securely in OS Keychain")
                        .desired_width(240.0),
                );
                if ui.button(catalog.tr("Save Key")).clicked() {
                    let key = state.enrichment_api_key_draft.trim().to_owned();
                    if !key.is_empty() {
                        out.commands.push(Command::SaveAccountCredentials {
                            account_id: ENRICHMENT_SEARCH_CREDENTIAL_ID.to_owned(),
                            credentials: ProviderCredentials::ApiKey { key },
                        });
                        state.enrichment_api_key_draft.clear();
                    }
                }
                if state.enrichment_api_key_configured
                    && ui.button(catalog.tr("Clear Key")).clicked()
                {
                    out.commands.push(Command::DeleteAccountCredentials {
                        account_id: ENRICHMENT_SEARCH_CREDENTIAL_ID.to_owned(),
                    });
                }
            });
        }
        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if toggle_switch(
                ui,
                &mut state.local_llm_enabled,
                catalog.tr("Local HTTP LLM (Ollama / LM Studio / Foundry Local)"),
                palette,
            )
            .changed()
                && state.local_llm_enabled
            {
                out.host_actions.push(HostAction::ProbeLocalLlm);
            }
            if let Some(ref detected) = state.detected_local_llm {
                pill_badge(
                    ui,
                    detected,
                    palette.good,
                    palette.good_soft,
                    palette.border,
                );
            } else {
                pill_badge(
                    ui,
                    "Not detected",
                    palette.text_muted,
                    palette.control,
                    palette.border,
                );
            }
            if ui.button(catalog.tr("Probe Now")).clicked() {
                out.host_actions.push(HostAction::ProbeLocalLlm);
            }
        });
    });
}

fn render_import_from_files_section(ui: &mut Ui, palette: &ThemePalette, out: &mut ViewOutput) {
    ui.add_space(18.0);
    ui.horizontal(|ui| {
        let (dot_rect, _) = ui.allocate_exact_size(egui::Vec2::splat(8.0), egui::Sense::hover());
        ui.painter()
            .circle_filled(dot_rect.center(), 3.5, palette.accent);
        ui.label(
            RichText::new("IMPORT FROM FILES")
                .font(semibold_font(10.5))
                .color(palette.text_muted),
        );
    });
    ui.add_space(6.0);

    ui.columns(2, |cols| {
        // Left card: CSV & vCard import/export
        card_frame(palette).show(&mut cols[0], |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (box_rect, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(32.0), egui::Sense::hover());
                ui.painter().rect(
                    box_rect,
                    egui::CornerRadius::same(8),
                    palette.accent_soft,
                    egui::Stroke::new(1.0, palette.border),
                    egui::StrokeKind::Inside,
                );
                paint_ui_icon_in_rect(ui, box_rect.shrink(8.0), UiIcon::Upload, palette.accent_text);
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("CSV & vCard")
                            .font(semibold_font(14.0))
                            .color(palette.text),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "Import contacts locally from standard .vcf or .csv files with automatic duplicate detection, or export your hub.",
                            )
                            .small()
                            .color(palette.text_muted),
                        )
                        .wrap(),
                    );
                });
            });
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button("Import .vcf / .csv").clicked() {
                    out.host_actions.push(HostAction::PickImportFile);
                }
                if ui.button("Export CSV").clicked() {
                    out.host_actions.push(HostAction::PickExportFile {
                        format: ExportFormat::Csv,
                        contact_ids: None,
                    });
                }
                if ui.button("Export vCard").clicked() {
                    out.host_actions.push(HostAction::PickExportFile {
                        format: ExportFormat::Vcf,
                        contact_ids: None,
                    });
                }
            });
        });

        // Right card: LinkedIn Connections CSV import
        card_frame(palette).show(&mut cols[1], |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                paint_linkedin_badge(ui, 32.0);
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("LinkedIn Connections")
                            .font(semibold_font(14.0))
                            .color(palette.text),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "Import your LinkedIn network safely via official Connections.csv export with automatic deduplication.",
                            )
                            .small()
                            .color(palette.text_muted),
                        )
                        .wrap(),
                    );
                });
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Import LinkedIn CSV").clicked() {
                    out.open_modal = Some(ActiveModal::LinkedInImport);
                }
            });
        });
    });
}

fn render_account_card(
    ui: &mut Ui,
    acc: &contactscraft_core::AccountConfig,
    state: &mut UiState,
    accounts_snapshot: &[contactscraft_core::AccountConfig],
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ViewOutput,
) {
    let mut updated = acc.clone();
    let mut changed = false;
    let is_connected =
        acc.provider == ProviderKind::MacOs || state.configured_credential_ids.contains(&acc.id);
    let card_syncing = is_account_syncing(state, &acc.id, acc.enabled);
    let provider_key = acc.provider.as_key();
    let single_of_kind = accounts_snapshot
        .iter()
        .filter(|other| other.provider == acc.provider)
        .count()
        == 1;
    let contact_count = state
        .contacts
        .iter()
        .filter(|c| {
            c.links.contains_key(&acc.id)
                || c.source_accounts.contains_key(&acc.id)
                || (single_of_kind
                    && (c.links.contains_key(provider_key)
                        || c.source_accounts.contains_key(provider_key)))
        })
        .count();
    let is_renaming = state
        .renaming_account
        .as_ref()
        .is_some_and(|(id, _)| id == &acc.id);
    card_frame(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            paint_provider_icon(ui, acc.provider, 26.0, palette);
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    if is_renaming {
                        if let Some((_, ref mut draft_name)) = state.renaming_account {
                            ui.add(
                                egui::TextEdit::singleline(draft_name)
                                    .desired_width(180.0)
                                    .hint_text("Account name"),
                            );
                            if primary_button(ui, "Save", palette).clicked() {
                                let trimmed = draft_name.trim().to_owned();
                                if !trimmed.is_empty() {
                                    updated.name = trimmed;
                                    changed = true;
                                }
                                state.renaming_account = None;
                            } else if ui.small_button("Cancel").clicked() {
                                state.renaming_account = None;
                            }
                        }
                    } else {
                        let heading = match acc.account_email.as_deref().map(str::trim) {
                            Some(email)
                                if !email.is_empty()
                                    && acc
                                        .name
                                        .to_ascii_lowercase()
                                        .contains(&email.to_ascii_lowercase()) =>
                            {
                                match acc.provider {
                                    ProviderKind::Google => "Google Contacts",
                                    ProviderKind::M365 => "Microsoft 365",
                                    ProviderKind::ICloud => "Apple iCloud",
                                    ProviderKind::Yahoo => "Yahoo Contacts",
                                    ProviderKind::Nextcloud => "Nextcloud",
                                    ProviderKind::CardDav => "CardDAV Server",
                                    _ => acc.name.as_str(),
                                }
                            }
                            _ => acc.name.as_str(),
                        };
                        ui.label(RichText::new(heading).font(semibold_font(14.0)));
                    }
                    if card_syncing {
                        render_syncing_pill(ui, "Syncing...", palette);
                    } else if !acc.enabled {
                        pill_badge(
                            ui,
                            "Paused",
                            palette.warn,
                            palette.warn_soft,
                            palette.border,
                        );
                    } else if is_connected {
                        pill_badge(
                            ui,
                            catalog.tr("Connected"),
                            palette.good,
                            palette.good_soft,
                            palette.border,
                        );
                    } else if state.oauth_in_progress.as_deref() == Some(acc.id.as_str()) {
                        pill_badge(
                            ui,
                            "Signing in...",
                            palette.warn,
                            palette.warn_soft,
                            palette.border,
                        );
                    } else {
                        pill_badge(
                            ui,
                            catalog.tr("Not connected"),
                            palette.warn,
                            palette.warn_soft,
                            palette.border,
                        );
                    }
                    pill_badge(
                        ui,
                        &format!("{contact_count} contacts"),
                        palette.text,
                        palette.control,
                        palette.border,
                    );
                });
                if let Some(email) = acc
                    .account_email
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    ui.label(RichText::new(email).small().color(palette.text_muted));
                }
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let overflow_resp = ui
                    .add(
                        egui::Button::new(
                            RichText::new("•••")
                                .font(semibold_font(11.5))
                                .color(palette.text_muted),
                        )
                        .fill(palette.control)
                        .stroke(egui::Stroke::new(1.0, palette.border))
                        .corner_radius(egui::CornerRadius::same(4))
                        .min_size(egui::Vec2::new(30.0, 28.0)),
                    )
                    .on_hover_text("Source actions");
                overflow_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Button,
                        true,
                        format!("{} actions", acc.name),
                    )
                });
                egui::Popup::menu(&overflow_resp).show(|ui| {
                    ui.set_min_width(170.0);
                    if ui.button("Rename").clicked() {
                        state.renaming_account = Some((acc.id.clone(), acc.name.clone()));
                        ui.close();
                    }
                    if acc.provider != ProviderKind::MacOs {
                        let cred_label = if is_connected {
                            "Credentials / Reconnect"
                        } else {
                            "Sign in"
                        };
                        if ui.button(cred_label).clicked() {
                            out.open_modal = Some(ActiveModal::EditCredentials(acc.id.clone()));
                            ui.close();
                        }
                    }
                    ui.separator();
                    if ui
                        .button(RichText::new("Remove source").color(palette.bad))
                        .clicked()
                    {
                        out.open_modal = Some(ActiveModal::Confirm(ConfirmAction::RemoveAccount {
                            id: acc.id.clone(),
                            name: acc.name.clone(),
                        }));
                        ui.close();
                    }
                });

                if acc.provider != ProviderKind::MacOs && !is_connected {
                    if primary_button(ui, "Sign in", palette).clicked() {
                        out.open_modal = Some(ActiveModal::EditCredentials(acc.id.clone()));
                    }
                } else if ui
                    .add_enabled(
                        !state.sync_running,
                        egui::Button::new(catalog.tr("Sync Now")),
                    )
                    .clicked()
                {
                    out.host_actions.push(HostAction::TriggerSync {
                        provider: Some(acc.id.clone()),
                        force: false,
                    });
                }
                if toggle_switch(ui, &mut updated.enabled, "Enabled", palette).changed() {
                    changed = true;
                }
            });
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(provider_description(acc.provider))
                .small()
                .color(palette.text_muted),
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ComboBox::from_id_salt(format!("dir_{}", acc.id))
                .selected_text(sync_direction_label(updated.sync_direction, catalog))
                .show_ui(ui, |ui| {
                    changed |= ui
                        .selectable_value(
                            &mut updated.sync_direction,
                            SyncDirection::TwoWay,
                            catalog.tr("Two-Way Sync"),
                        )
                        .changed();
                    changed |= ui
                        .selectable_value(
                            &mut updated.sync_direction,
                            SyncDirection::PullOnly,
                            catalog.tr("Download Only"),
                        )
                        .changed();
                    changed |= ui
                        .selectable_value(
                            &mut updated.sync_direction,
                            SyncDirection::PushOnly,
                            catalog.tr("Upload Only"),
                        )
                        .changed();
                });
            ComboBox::from_id_salt(format!("prof_{}", acc.id))
                .selected_text(format!(
                    "Profile: {}",
                    account_profile_label(updated.account_profile)
                ))
                .show_ui(ui, |ui| {
                    changed |= ui
                        .selectable_value(&mut updated.account_profile, AccountProfile::All, "All")
                        .changed();
                    changed |= ui
                        .selectable_value(
                            &mut updated.account_profile,
                            AccountProfile::Work,
                            "Work",
                        )
                        .changed();
                    changed |= ui
                        .selectable_value(
                            &mut updated.account_profile,
                            AccountProfile::Personal,
                            "Personal",
                        )
                        .changed();
                });
            ComboBox::from_id_salt(format!("auto_{}", acc.id))
                .selected_text(format!(
                    "Auto-sync: {}",
                    auto_sync_label(updated.auto_sync_minutes)
                ))
                .show_ui(ui, |ui| {
                    for mins in [0u32, 5, 15, 30, 60] {
                        changed |= ui
                            .selectable_value(
                                &mut updated.auto_sync_minutes,
                                mins,
                                auto_sync_label(mins),
                            )
                            .changed();
                    }
                });
        });
        if let Some(err) = &acc.last_error {
            ui.add_space(4.0);
            ui.label(RichText::new(err).small().color(palette.bad));
        }
    });
    ui.add_space(8.0);
    if changed {
        out.commands
            .push(Command::UpdateAccount { account: updated });
    }
}

fn backup_provider_label(provider: BackupProvider) -> &'static str {
    match provider {
        BackupProvider::Unified => "All / Unified",
        BackupProvider::ICloud => "iCloud",
        BackupProvider::Google => "Google",
        BackupProvider::M365 => "Microsoft 365",
        BackupProvider::Yahoo => "Yahoo",
        BackupProvider::Nextcloud => "Nextcloud",
        BackupProvider::CardDav => "CardDAV",
        BackupProvider::MacOs => "macOS",
    }
}

fn backup_reason_badge(
    reason: BackupReason,
    palette: &ThemePalette,
) -> (&'static str, egui::Color32, egui::Color32) {
    match reason {
        BackupReason::PreSync => ("Pre-Sync", palette.accent_text, palette.accent_soft),
        BackupReason::PreMerge => ("Pre-Merge", palette.warn, palette.warn_soft),
        BackupReason::PreImport => ("Pre-Import", palette.good, palette.good_soft),
        BackupReason::Manual => ("Manual", palette.text_muted, palette.control),
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Render `.vcf` Backups archive view matching V1's 4-card + tabbed snapshot table layout.
pub fn render_backups(
    ui: &mut Ui,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
) -> ViewOutput {
    let mut out = ViewOutput::default();
    egui::Frame::NONE
        .fill(palette.panel)
        .inner_margin(Margin::same(20))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(catalog.tr("Backups"))
                            .font(semibold_font(20.0))
                            .color(palette.text),
                    );
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        ui.label(
                            RichText::new(
                                "Automatic pre-sync, pre-merge, pre-import, and on-demand .vcf snapshots",
                            )
                            .small()
                            .color(palette.text_muted),
                        );
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Backups & Safety Guide →")
                                        .small()
                                        .color(palette.accent_text),
                                )
                                .frame(false),
                            )
                            .clicked()
                        {
                            out.open_help_tab = Some(HelpTab::SafetyAndShortcuts);
                        }
                    });
                });
            });
            ui.add_space(14.0);

            // 4 provider quick-backup cards matching V1.
            let card_providers = [
                (BackupProvider::Unified, "All / Unified"),
                (BackupProvider::ICloud, "iCloud Contacts"),
                (BackupProvider::Google, "Google Contacts"),
                (BackupProvider::M365, "Microsoft 365"),
            ];
            ui.columns(4, |cols| {
                for (idx, (provider, title)) in card_providers.iter().enumerate() {
                    let latest = state.backups.iter().find(|b| b.provider == *provider);
                    let live_count = match provider {
                        BackupProvider::Unified => state.contacts.len(),
                        p => {
                            let slug = backup_provider_slug(*p);
                            state
                                .contacts
                                .iter()
                                .filter(|c| {
                                    c.links.keys().any(|k| k.contains(slug))
                                        || c.source_accounts.keys().any(|k| k.contains(slug))
                                })
                                .count()
                        }
                    };
                    card_frame(palette).show(&mut cols[idx], |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            paint_backup_provider_icon(ui, *provider, 20.0, palette);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(*title)
                                        .font(semibold_font(12.5))
                                        .color(palette.text),
                                )
                                .truncate(),
                            );
                        });
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "{} contacts",
                                latest.map_or(live_count, |b| b.contact_count)
                            ))
                            .font(semibold_font(12.5))
                            .color(palette.text),
                        );
                        ui.label(
                            RichText::new(latest.map_or_else(
                                || "No snapshots yet".to_owned(),
                                |b| format!("Latest: {}", format_backup_timestamp(&b.created_at, true)),
                            ))
                            .small()
                            .color(palette.text_muted),
                        );
                        ui.add_space(8.0);
                        if ui
                            .add_sized(
                                [ui.available_width(), 28.0],
                                egui::Button::new(
                                    RichText::new("Backup Now")
                                        .font(semibold_font(12.0))
                                        .color(palette.on_accent),
                                )
                                .fill(palette.accent)
                                .stroke(egui::Stroke::new(1.0, palette.accent))
                                .corner_radius(egui::CornerRadius::same(7)),
                            )
                            .clicked()
                        {
                            out.commands.push(Command::CreateBackup {
                                provider: *provider,
                                reason: BackupReason::Manual,
                            });
                        }
                    });
                }
            });

            ui.add_space(14.0);

            // V1-style Backup Configuration bar (auto-backup toggle + retention limit defaulting to 30).
            card_frame(palette).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    if toggle_switch(
                        ui,
                        &mut state.auto_backup_before_sync,
                        "Auto-backup before every sync",
                        palette,
                    )
                    .changed()
                    {
                        out.commands.push(Command::UpdateBackupSettings {
                            retention_count: state.backup_retention_count,
                            auto_backup_before_sync: state.auto_backup_before_sync,
                        });
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary_button(ui, "Save", palette).clicked() {
                            let parsed = state
                                .backup_retention_draft
                                .trim()
                                .parse::<usize>()
                                .unwrap_or(30)
                                .clamp(1, 500);
                            state.backup_retention_count = parsed;
                            state.backup_retention_draft = parsed.to_string();
                            out.commands.push(Command::UpdateBackupSettings {
                                retention_count: parsed,
                                auto_backup_before_sync: state.auto_backup_before_sync,
                            });
                            state.live_status =
                                format!("Backup retention updated to {parsed} days / snapshots");
                        }
                        ui.label(
                            RichText::new("days daily · 3d all · 12m monthly")
                                .small()
                                .color(palette.text_muted),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut state.backup_retention_draft)
                                .desired_width(48.0),
                        );
                        ui.label(
                            RichText::new("Keep max")
                                .small()
                                .color(palette.text_muted),
                        );
                    });
                });
                if !state.backup_dir_display.is_empty() {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Folder:")
                                .small()
                                .color(palette.text_muted),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(&state.backup_dir_display)
                                    .small()
                                    .monospace()
                                    .color(palette.text_muted),
                            )
                            .truncate(),
                        );
                    });
                }
            });

            ui.add_space(12.0);

            // Filter tabs + snapshot table inside an elevated card.
            let tabs: &[(Option<BackupProvider>, &str)] = &[
                (None, "All"),
                (Some(BackupProvider::Unified), "Unified"),
                (Some(BackupProvider::ICloud), "iCloud"),
                (Some(BackupProvider::Google), "Google"),
                (Some(BackupProvider::M365), "Microsoft 365"),
                (Some(BackupProvider::Yahoo), "Yahoo"),
                (Some(BackupProvider::Nextcloud), "Nextcloud"),
                (Some(BackupProvider::CardDav), "CardDAV"),
                (Some(BackupProvider::MacOs), "macOS"),
            ];
            let filtered: Vec<_> = state
                .backups
                .iter()
                .filter(|b| {
                    state
                        .backup_filter_tab
                        .is_none_or(|tab| b.provider == tab)
                })
                .cloned()
                .collect();

            card_frame(palette).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    for &(tab, label) in tabs {
                        let count = match tab {
                            None => state.backups.len(),
                            Some(p) => state.backups.iter().filter(|b| b.provider == p).count(),
                        };
                        let active = state.backup_filter_tab == tab;
                        if craft_tab_button(ui, &format!("{label} ({count})"), active, palette)
                            .clicked()
                        {
                            state.backup_filter_tab = tab;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{} snapshot(s)", filtered.len()))
                                .small()
                                .color(palette.text_muted),
                        );
                    });
                });
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);

                ScrollArea::vertical().show(ui, |ui| {
                    if filtered.is_empty() {
                        ui.add_space(16.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(
                                    "No snapshots for this filter yet. Click Backup Now above to capture one.",
                                )
                                .small()
                                .color(palette.text_muted),
                            );
                        });
                        ui.add_space(16.0);
                        return;
                    }
                    for b in &filtered {
                        let (reason_lbl, reason_fg, reason_bg) =
                            backup_reason_badge(b.reason, palette);
                        subtle_card_frame(palette).show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal(|ui| {
                                paint_backup_provider_icon(ui, b.provider, 20.0, palette);
                                ui.add_space(4.0);
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format_backup_timestamp(
                                                &b.created_at,
                                                false,
                                            ))
                                            .font(semibold_font(12.5))
                                            .color(palette.text),
                                        );
                                        pill_badge(
                                            ui,
                                            backup_provider_label(b.provider),
                                            palette.text,
                                            palette.control,
                                            palette.border,
                                        );
                                        pill_badge(
                                            ui,
                                            reason_lbl,
                                            reason_fg,
                                            reason_bg,
                                            palette.border,
                                        );
                                    });
                                    ui.label(
                                        RichText::new(format!(
                                            "{} · {} contacts · {}",
                                            b.filename,
                                            b.contact_count,
                                            format_bytes(b.size_bytes),
                                        ))
                                        .small()
                                        .color(palette.text_muted),
                                    );
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.button(catalog.tr("Push to Cloud")).clicked() {
                                            out.open_modal = Some(ActiveModal::Confirm(
                                                ConfirmAction::RestoreBackup {
                                                    provider: b.provider,
                                                    filename: b.filename.clone(),
                                                    push_to_cloud: true,
                                                },
                                            ));
                                        }
                                        if ui.button(catalog.tr("Local Only")).clicked() {
                                            out.open_modal = Some(ActiveModal::Confirm(
                                                ConfirmAction::RestoreBackup {
                                                    provider: b.provider,
                                                    filename: b.filename.clone(),
                                                    push_to_cloud: false,
                                                },
                                            ));
                                        }
                                    },
                                );
                            });
                        });
                        ui.add_space(6.0);
                    }
                });
            });
        });
    out
}

/// Render 90-Day Trash recovery view.
pub fn render_trash(
    ui: &mut Ui,
    state: &UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
) -> ViewOutput {
    let mut out = ViewOutput::default();
    egui::Frame::NONE
        .fill(palette.panel)
        .inner_margin(Margin::same(20))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(catalog.tr("90-Day Trash"))
                            .font(semibold_font(20.0))
                            .color(palette.text),
                    );
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        ui.label(
                            RichText::new(
                                "Deleted contacts remain recoverable for 90 days before permanent purge",
                            )
                            .small()
                            .color(palette.text_muted),
                        );
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Backups & Safety Guide →")
                                        .small()
                                        .color(palette.accent_text),
                                )
                                .frame(false),
                            )
                            .clicked()
                        {
                            out.open_help_tab = Some(HelpTab::SafetyAndShortcuts);
                        }
                    });
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !state.trash.is_empty()
                        && danger_button(ui, catalog.tr("Empty Trash"), palette).clicked()
                    {
                        out.open_modal = Some(ActiveModal::Confirm(ConfirmAction::EmptyTrash {
                            count: state.trash.len(),
                        }));
                    }
                });
            });
            ui.add_space(14.0);

            ScrollArea::vertical().show(ui, |ui| {
                if state.trash.is_empty() {
                    card_frame(palette).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(RichText::new("Trash is empty.").color(palette.text_muted));
                    });
                }
                for item in &state.trash {
                    card_frame(palette).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&item.display_name).font(semibold_font(13.0)));
                            pill_badge(
                                ui,
                                &format!("{} days left", item.days_remaining),
                                palette.warn,
                                palette.warn_soft,
                                palette.border,
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if let Ok(id) = Uuid::parse_str(&item.contact_id) {
                                    if danger_button(ui, catalog.tr("Delete Permanently"), palette)
                                        .clicked()
                                    {
                                        out.open_modal = Some(ActiveModal::Confirm(
                                            ConfirmAction::PurgeContact {
                                                id,
                                                name: item.display_name.clone(),
                                            },
                                        ));
                                    }
                                    if ui.button(catalog.tr("Restore")).clicked() {
                                        out.commands.push(Command::RestoreTrash { contact_id: id });
                                    }
                                }
                            });
                        });
                    });
                    ui.add_space(6.0);
                }
            });
        });
    out
}

fn format_opt_value(val: Option<&str>) -> &str {
    match val.map(str::trim) {
        Some(s) if !s.is_empty() => s,
        _ => "(empty)",
    }
}

fn infer_activity_filter(category: &str, action: &str) -> ActivityFilter {
    let cat = category.to_ascii_lowercase();
    let act = action.to_ascii_lowercase();
    if cat == "merge" || act.contains("merge") {
        ActivityFilter::Merge
    } else if cat == "details"
        || cat == "contact"
        || cat == "group"
        || act.contains("edit")
        || act.contains("avatar")
        || act.contains("photo")
    {
        ActivityFilter::Details
    } else {
        ActivityFilter::Sync
    }
}

fn format_diagnostics_text(
    entries: &[contactscraft_engine::ActivityEvent],
    filter: ActivityFilter,
) -> String {
    let filter_name = match filter {
        ActivityFilter::All => "ALL",
        ActivityFilter::Merge => "MERGES",
        ActivityFilter::Sync => "SYNC",
        ActivityFilter::Details => "DETAILS",
    };
    let mut lines = vec![
        format!(
            "ContactsCraft Sync & Audit Diagnostics ({})",
            chrono::Utc::now().to_rfc3339()
        ),
        format!(
            "Filter: {filter_name} | Entries: {} | Tokens & Secrets Redacted",
            entries.len()
        ),
        "---".to_owned(),
    ];
    if entries.is_empty() {
        lines.push("(no log entries)".to_owned());
    } else {
        for e in entries {
            lines.push(format!(
                "{} [{}] [{}] ({}) {}",
                e.timestamp.to_rfc3339(),
                e.category,
                e.provider,
                e.action,
                e.detail
            ));
            for acc in &e.account_summaries {
                if let Some(err) = &acc.error {
                    lines.push(format!(
                        "    account [{}] {}: ERROR — {err}",
                        acc.provider, acc.account_name
                    ));
                } else {
                    lines.push(format!(
                        "    account [{}] {}: {} pulled, {} pushed, {} deleted, {} conflicts",
                        acc.provider,
                        acc.account_name,
                        acc.pulled,
                        acc.pushed,
                        acc.deleted,
                        acc.conflicts
                    ));
                }
            }
            for c in &e.affected_contacts {
                lines.push(format!("    contact [{}]: {}", c.action, c.contact_name));
            }
            for fc in &e.field_changes {
                lines.push(format!(
                    "    diff: {} · {}: {} -> {}",
                    fc.contact_name,
                    fc.field,
                    format_opt_value(fc.old_value.as_deref()),
                    format_opt_value(fc.new_value.as_deref())
                ));
            }
        }
    }
    lines.join("\n")
}

fn date_group_label(ts: chrono::DateTime<chrono::Utc>) -> String {
    let today = chrono::Local::now().date_naive();
    let local_ts = ts.with_timezone(&chrono::Local);
    let target = local_ts.date_naive();
    let diff = today.signed_duration_since(target).num_days();
    if diff == 0 {
        "Today".to_owned()
    } else if diff == 1 {
        "Yesterday".to_owned()
    } else {
        local_ts.format("%b %d, %Y").to_string()
    }
}

fn activity_has_meaningful_changes(evt: &contactscraft_engine::ActivityEvent) -> bool {
    evt.action == "sync_error"
        || !evt.field_changes.is_empty()
        || !evt.affected_contacts.is_empty()
        || evt.counts.values().any(|&v| v > 0)
        || evt.account_summaries.iter().any(|a| {
            a.error.is_some() || a.pulled > 0 || a.pushed > 0 || a.deleted > 0 || a.conflicts > 0
        })
        || evt.category != "sync"
}

fn activity_category_label(category: &str) -> String {
    match category.to_ascii_lowercase().as_str() {
        "sync" => "Sync".to_owned(),
        "merge" => "Merge".to_owned(),
        "contact" => "Contact".to_owned(),
        "group" => "Group".to_owned(),
        "backup" => "Backup".to_owned(),
        "account" => "Account".to_owned(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => "Event".to_owned(),
            }
        }
    }
}

/// Render redacted Activity Log view with filters, date grouping, expandable details, copy, and export.
pub fn render_activity(
    ui: &mut Ui,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
) -> ViewOutput {
    let mut out = ViewOutput::default();
    let mut c_merge = 0usize;
    let mut c_sync = 0usize;
    let mut c_details = 0usize;
    for evt in &state.activity {
        match infer_activity_filter(&evt.category, &evt.action) {
            ActivityFilter::Merge => c_merge += 1,
            ActivityFilter::Details => c_details += 1,
            ActivityFilter::Sync | ActivityFilter::All => c_sync += 1,
        }
    }
    let query = state.activity_search.trim().to_ascii_lowercase();
    let filtered: Vec<_> = state
        .activity
        .iter()
        .filter(|evt| {
            let cat_ok = state.activity_filter == ActivityFilter::All
                || infer_activity_filter(&evt.category, &evt.action) == state.activity_filter;
            let changes_ok = !state.activity_changes_only || activity_has_meaningful_changes(evt);
            let q_ok = query.is_empty()
                || evt.detail.to_ascii_lowercase().contains(&query)
                || evt.provider.to_ascii_lowercase().contains(&query)
                || evt.action.to_ascii_lowercase().contains(&query)
                || evt.field_changes.iter().any(|fc| {
                    fc.contact_name.to_ascii_lowercase().contains(&query)
                        || fc.field.to_ascii_lowercase().contains(&query)
                })
                || evt
                    .affected_contacts
                    .iter()
                    .any(|c| c.contact_name.to_ascii_lowercase().contains(&query))
                || evt
                    .account_summaries
                    .iter()
                    .any(|a| a.account_name.to_ascii_lowercase().contains(&query));
            cat_ok && changes_ok && q_ok
        })
        .cloned()
        .collect();

    let grouped = group_activity_events(&filtered);
    let expandable_ids: Vec<(String, bool)> = grouped
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            let has_details = activity_item_has_details(item);
            if has_details {
                Some((
                    item.event.id.clone(),
                    activity_item_default_expanded(item, idx == 0),
                ))
            } else {
                None
            }
        })
        .collect();

    egui::Frame::NONE
        .fill(palette.panel)
        .inner_margin(Margin::same(20))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(catalog.tr("Activity Log"))
                                .font(semibold_font(20.0))
                                .color(palette.text),
                        );
                        pill_badge(
                            ui,
                            "Secrets Redacted",
                            palette.good,
                            palette.good_soft,
                            palette.border,
                        );
                    });
                    ui.label(
                        RichText::new(
                            "Timeline of local edits, merges, backups, and sync runs — click any row with details to expand",
                        )
                        .small()
                        .color(palette.text_muted),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary_button(ui, "Export (.txt)", palette).clicked() {
                        let text = format_diagnostics_text(&filtered, state.activity_filter);
                        out.host_actions.push(HostAction::ExportDiagnostics(text));
                    }
                    let copy_lbl = if state.diagnostics_copied {
                        "Copied!"
                    } else {
                        "Copy Diagnostics"
                    };
                    if ui.button(copy_lbl).clicked() {
                        let text = format_diagnostics_text(&filtered, state.activity_filter);
                        ui.ctx().copy_text(text);
                        state.diagnostics_copied = true;
                        state.live_status = "Copied sync diagnostics to clipboard".to_owned();
                    }
                    if ui.button("Refresh").clicked() {
                        out.commands
                            .push(Command::ListActivity { limit: Some(200) });
                        state.diagnostics_copied = false;
                    }
                });
            });
            ui.add_space(12.0);

            // Filter pills + changes-only + expand/collapse + search input
            card_frame(palette).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    let pills = [
                        (ActivityFilter::All, "All", state.activity.len()),
                        (ActivityFilter::Merge, "Merges", c_merge),
                        (ActivityFilter::Sync, "Sync", c_sync),
                        (ActivityFilter::Details, "Edits & Details", c_details),
                    ];
                    for (tab, label, count) in pills {
                        let active = state.activity_filter == tab;
                        let fill = if active {
                            palette.accent
                        } else {
                            palette.control
                        };
                        let fg = if active {
                            palette.on_accent
                        } else {
                            palette.text_muted
                        };
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(format!("{label} ({count})"))
                                        .font(crate::theme::medium_font(12.0))
                                        .color(fg),
                                )
                                .fill(fill)
                                .stroke(egui::Stroke::NONE)
                                .corner_radius(egui::CornerRadius::same(7)),
                            )
                            .clicked()
                        {
                            state.activity_filter = tab;
                            state.diagnostics_copied = false;
                        }
                    }

                    ui.add_space(4.0);
                    let changes_fill = if state.activity_changes_only {
                        palette.accent_soft
                    } else {
                        palette.panel
                    };
                    let changes_fg = if state.activity_changes_only {
                        palette.accent_text
                    } else {
                        palette.text_muted
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Changes only")
                                    .font(crate::theme::medium_font(11.5))
                                    .color(changes_fg),
                            )
                            .fill(changes_fill)
                            .stroke(egui::Stroke::new(
                                1.0,
                                if state.activity_changes_only {
                                    palette.accent
                                } else {
                                    palette.border
                                },
                            ))
                            .corner_radius(egui::CornerRadius::same(7)),
                        )
                        .on_hover_text("Hide quiet sync runs with 0 changes")
                        .clicked()
                    {
                        state.activity_changes_only = !state.activity_changes_only;
                    }

                    if !expandable_ids.is_empty() {
                        let any_collapsed = expandable_ids
                            .iter()
                            .any(|(id, def)| !(*def ^ state.activity_toggled_ids.contains(id)));
                        let toggle_label = if any_collapsed {
                            "Expand All"
                        } else {
                            "Collapse All"
                        };
                        if ui.small_button(toggle_label).clicked() {
                            for (id, def) in &expandable_ids {
                                let want_expanded = any_collapsed;
                                let need_toggle = want_expanded != *def;
                                if need_toggle {
                                    state.activity_toggled_ids.insert(id.clone());
                                } else {
                                    state.activity_toggled_ids.remove(id);
                                }
                            }
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut state.activity_search)
                                .hint_text("Filter activity...")
                                .desired_width(200.0),
                        );
                    });
                });
            });
            ui.add_space(10.0);

            ScrollArea::vertical().show(ui, |ui| {
                if grouped.is_empty() {
                    card_frame(palette).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(
                            RichText::new(if state.activity_changes_only {
                                "No activity entries with changes match the current filter."
                            } else {
                                "No matching activity entries."
                            })
                            .color(palette.text_muted),
                        );
                    });
                    return;
                }
                let mut current_day = String::new();
                for (idx, item) in grouped.iter().enumerate() {
                    let day = date_group_label(item.event.timestamp);
                    if day != current_day {
                        if !current_day.is_empty() {
                            ui.add_space(8.0);
                        }
                        ui.label(
                            RichText::new(&day)
                                .font(semibold_font(11.0))
                                .color(palette.text_muted),
                        );
                        ui.add_space(4.0);
                        current_day = day;
                    }
                    render_activity_card(
                        ui,
                        item,
                        idx == 0,
                        &mut state.activity_toggled_ids,
                        palette,
                    );
                    ui.add_space(6.0);
                }
            });
        });
    out
}

struct GroupedActivityItem<'a> {
    event: &'a contactscraft_engine::ActivityEvent,
    legacy_children: Vec<&'a contactscraft_engine::ActivityEvent>,
}

fn activity_item_has_details(item: &GroupedActivityItem<'_>) -> bool {
    let evt = item.event;
    !evt.account_summaries.is_empty()
        || !item.legacy_children.is_empty()
        || !evt.affected_contacts.is_empty()
        || !evt.field_changes.is_empty()
}

fn activity_item_has_error(item: &GroupedActivityItem<'_>) -> bool {
    let evt = item.event;
    evt.action == "sync_error"
        || evt.account_summaries.iter().any(|a| a.error.is_some())
        || item
            .legacy_children
            .iter()
            .any(|c| c.action == "sync_error")
}

fn activity_item_default_expanded(item: &GroupedActivityItem<'_>, is_first: bool) -> bool {
    activity_item_has_error(item) || (is_first && activity_item_has_details(item))
}

fn group_activity_events(
    events: &[contactscraft_engine::ActivityEvent],
) -> Vec<GroupedActivityItem<'_>> {
    let mut out: Vec<GroupedActivityItem<'_>> = Vec::with_capacity(events.len());
    let mut i = 0;
    while i < events.len() {
        let evt = &events[i];
        if evt.action == "sync_completed" && evt.account_summaries.is_empty() {
            let mut children = Vec::new();
            let mut j = i + 1;
            while j < events.len() {
                let next = &events[j];
                let is_child = matches!(next.action.as_str(), "account_synced" | "sync_error");
                let delta_secs = (evt.timestamp - next.timestamp).num_seconds().abs();
                if is_child && delta_secs <= 3 {
                    children.push(next);
                    j += 1;
                } else {
                    break;
                }
            }
            out.push(GroupedActivityItem {
                event: evt,
                legacy_children: children,
            });
            i = j;
        } else {
            out.push(GroupedActivityItem {
                event: evt,
                legacy_children: Vec::new(),
            });
            i += 1;
        }
    }
    out
}

fn count_badge_colors(key: &str, palette: &ThemePalette) -> (egui::Color32, egui::Color32) {
    match key {
        "errors" | "conflicts" => (palette.bad, palette.bad_soft),
        "deleted" => (palette.warn, palette.warn_soft),
        "pushed" => (palette.good, palette.good_soft),
        _ => (palette.accent_text, palette.control),
    }
}

fn render_activity_card(
    ui: &mut Ui,
    item: &GroupedActivityItem<'_>,
    is_first: bool,
    toggled_ids: &mut std::collections::BTreeSet<String>,
    palette: &ThemePalette,
) {
    let evt = item.event;
    let has_details = activity_item_has_details(item);
    let has_error = activity_item_has_error(item);
    let default_expanded = activity_item_default_expanded(item, is_first);
    let expanded = has_details && (default_expanded ^ toggled_ids.contains(&evt.id));
    let local_time = evt.timestamp.with_timezone(&chrono::Local);
    let time_short = local_time.format("%-I:%M %p").to_string();
    let time_full = local_time.format("%Y-%m-%d %H:%M:%S %Z").to_string();
    let detail_count = evt.field_changes.len()
        + evt.affected_contacts.len()
        + evt.account_summaries.len()
        + item.legacy_children.len();

    card_frame(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        let header_resp = ui
            .horizontal_wrapped(|ui| {
                if has_details {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                    let icon = if expanded {
                        UiIcon::ChevronDown
                    } else {
                        UiIcon::ChevronRight
                    };
                    crate::icons::paint_ui_icon_in_rect(
                        ui,
                        rect.shrink(2.0),
                        icon,
                        palette.text_muted,
                    );
                }
                ui.label(RichText::new(&time_short).small().color(palette.text_muted))
                    .on_hover_text(&time_full);
                pill_badge(
                    ui,
                    &activity_category_label(&evt.category),
                    if has_error {
                        palette.bad
                    } else {
                        palette.accent_text
                    },
                    if has_error {
                        palette.bad_soft
                    } else {
                        palette.accent_soft
                    },
                    palette.border,
                );
                if !evt.provider.is_empty() && evt.provider != "all" {
                    let (p_lbl, p_fg, p_bg) =
                        crate::theme::provider_badge_style(&evt.provider, palette);
                    pill_badge(ui, p_lbl, p_fg, p_bg, palette.border);
                }
                ui.label(
                    RichText::new(&evt.detail)
                        .font(semibold_font(12.5))
                        .color(if has_error { palette.bad } else { palette.text }),
                );
                for (k, v) in &evt.counts {
                    if *v > 0 {
                        let (fg, bg) = count_badge_colors(k, palette);
                        pill_badge(ui, &format!("{v} {k}"), fg, bg, palette.border);
                    }
                }
                if has_details {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let hint = if expanded {
                            "Hide details".to_owned()
                        } else {
                            format!("Details ({detail_count})")
                        };
                        ui.label(RichText::new(hint).small().color(palette.text_muted));
                    });
                }
            })
            .response;

        if has_details
            && header_resp
                .interact(egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            && !toggled_ids.remove(&evt.id)
        {
            toggled_ids.insert(evt.id.clone());
        }

        if expanded {
            ui.add_space(8.0);
            render_activity_details(ui, item, palette);
        }
    });
}

fn render_activity_details(ui: &mut Ui, item: &GroupedActivityItem<'_>, palette: &ThemePalette) {
    const MAX_INLINE_NAMES: usize = 8;
    let evt = item.event;
    subtle_card_frame(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        if !evt.account_summaries.is_empty() {
            for acc in &evt.account_summaries {
                ui.horizontal_wrapped(|ui| {
                    let (p_lbl, p_fg, p_bg) =
                        crate::theme::provider_badge_style(&acc.provider, palette);
                    pill_badge(ui, p_lbl, p_fg, p_bg, palette.border);
                    ui.label(
                        RichText::new(&acc.account_name)
                            .small()
                            .font(semibold_font(12.0))
                            .color(palette.text),
                    );
                    if let Some(err) = &acc.error {
                        ui.label(RichText::new(format!("— {err}")).small().color(palette.bad));
                    } else {
                        let summary = format!(
                            "{} pulled · {} pushed · {} deleted{}",
                            acc.pulled,
                            acc.pushed,
                            acc.deleted,
                            if acc.conflicts > 0 {
                                format!(" · {} conflicts", acc.conflicts)
                            } else {
                                String::new()
                            }
                        );
                        ui.label(RichText::new(summary).small().color(palette.text_muted));
                    }
                });
            }
        } else if !item.legacy_children.is_empty() {
            for child in &item.legacy_children {
                ui.horizontal_wrapped(|ui| {
                    if !child.provider.is_empty() {
                        let (p_lbl, p_fg, p_bg) =
                            crate::theme::provider_badge_style(&child.provider, palette);
                        pill_badge(ui, p_lbl, p_fg, p_bg, palette.border);
                    }
                    let color = if child.action == "sync_error" {
                        palette.bad
                    } else {
                        palette.text_muted
                    };
                    ui.label(RichText::new(&child.detail).small().color(color));
                });
            }
        }

        if !evt.affected_contacts.is_empty() {
            if !evt.account_summaries.is_empty() || !item.legacy_children.is_empty() {
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);
            }
            for (action_key, heading, fg, bg) in [
                ("deleted", "Deleted", palette.warn, palette.warn_soft),
                ("created", "Created", palette.good, palette.good_soft),
                (
                    "updated",
                    "Updated",
                    palette.accent_text,
                    palette.accent_soft,
                ),
            ] {
                let names: Vec<&str> = evt
                    .affected_contacts
                    .iter()
                    .filter(|c| c.action == action_key)
                    .map(|c| c.contact_name.as_str())
                    .collect();
                if !names.is_empty() {
                    let preview = if names.len() > MAX_INLINE_NAMES {
                        format!(
                            "{}, +{} more",
                            names[..MAX_INLINE_NAMES].join(", "),
                            names.len() - MAX_INLINE_NAMES
                        )
                    } else {
                        names.join(", ")
                    };
                    ui.horizontal_wrapped(|ui| {
                        pill_badge(
                            ui,
                            &format!("{heading} ({})", names.len()),
                            fg,
                            bg,
                            palette.border,
                        );
                        ui.label(RichText::new(preview).small().color(palette.text));
                    });
                }
            }
        }

        if !evt.field_changes.is_empty() {
            if !evt.account_summaries.is_empty()
                || !item.legacy_children.is_empty()
                || !evt.affected_contacts.is_empty()
            {
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);
            }
            for change in &evt.field_changes {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(&change.contact_name)
                            .small()
                            .font(semibold_font(12.0))
                            .color(palette.text),
                    );
                    ui.label(
                        RichText::new(format!("· {}", change.field))
                            .small()
                            .color(palette.text_muted),
                    );
                    pill_badge(
                        ui,
                        format_opt_value(change.old_value.as_deref()),
                        palette.bad,
                        palette.bad_soft,
                        palette.border,
                    );
                    ui.label(RichText::new("→").small().color(palette.text_muted));
                    pill_badge(
                        ui,
                        format_opt_value(change.new_value.as_deref()),
                        palette.good,
                        palette.good_soft,
                        palette.border,
                    );
                });
            }
        }
    });
}

fn backup_provider_slug(provider: BackupProvider) -> &'static str {
    match provider {
        BackupProvider::Unified => "unified",
        BackupProvider::Google => "google",
        BackupProvider::ICloud => "icloud",
        BackupProvider::M365 => "m365",
        BackupProvider::Yahoo => "yahoo",
        BackupProvider::Nextcloud => "nextcloud",
        BackupProvider::CardDav => "carddav",
        BackupProvider::MacOs => "macos",
    }
}

fn format_backup_timestamp(raw: &str, short: bool) -> String {
    let dt_utc = chrono::DateTime::parse_from_rfc3339(raw)
        .map(|d| d.with_timezone(&chrono::Utc))
        .ok()
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(raw, "%Y%m%d_%H%M%S_%3f")
                .or_else(|_| chrono::NaiveDateTime::parse_from_str(raw, "%Y%m%d_%H%M%S"))
                .ok()
                .map(|naive| naive.and_utc())
        });
    if let Some(dt) = dt_utc {
        if short {
            dt.format("%b %d, %H:%M UTC").to_string()
        } else {
            dt.format("%Y-%m-%d %H:%M:%S UTC").to_string()
        }
    } else {
        raw.to_owned()
    }
}
