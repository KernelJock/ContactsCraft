//! Modal dialogs: Merge & Fix, Sync Dry-Run Preview, Smart Fill, Bulk Edit,
//! Command Palette, Create Group, Smart Filter Editor, and Add Sync Source.

use contactscraft_core::{
    AccountConfig, AccountProfile, BackupProvider, BackupReason, CanonicalContact, ContactProfile,
    GroupProviderKind, HygieneIssueType, MASS_DELETE_THRESHOLD, MatchMode, MergeFieldOverrides,
    ProviderKind, SmartFilter, SmartFilterField, SmartFilterOperator, SmartFilterRule,
    SyncDirection, contact_display_name,
};
use contactscraft_engine::{Command, ConflictResolution, ProviderCredentials, SyncConflict};
use egui::{Align2, ComboBox, Context, RichText, ScrollArea, TextEdit, Ui, Window};
use uuid::Uuid;

use crate::avatar::{AvatarCache, paint_avatar};
use crate::i18n::Catalog;
use crate::icons::{
    UiIcon, paint_provider_icon, paint_provider_icon_in_rect, paint_ui_icon, paint_ui_icon_in_rect,
};
use crate::sidebar::contact_source_keys;
use crate::state::{
    ActiveModal, BulkEditDraft, BulkFieldMode, ConfirmAction, ContactDraft, HelpTab, HostAction,
    MergeClusterSelection, MergeTab, NavSection, UiState,
};
use crate::theme::{
    ThemePalette, card_frame, craft_tab_button, danger_button, medium_font, pill_badge,
    primary_button, semibold_font, subtle_card_frame,
};

/// Actions emitted from active modals.
#[derive(Default)]
pub struct ModalOutput {
    pub commands: Vec<Command>,
    pub host_actions: Vec<HostAction>,
    pub close: bool,
    pub open_inspector: Option<ContactDraft>,
    pub navigate: Option<NavSection>,
    pub open_modal: Option<ActiveModal>,
    pub open_add_account: Option<(ProviderKind, SyncDirection)>,
}

/// Render whichever modal dialog is currently active.
pub fn render_modals(
    ctx: &Context,
    state: &mut UiState,
    avatar_cache: &mut AvatarCache,
    catalog: &Catalog,
    palette: &ThemePalette,
) -> ModalOutput {
    let mut out = ModalOutput::default();
    let scrim_clicked = if state.active_modal != ActiveModal::None {
        render_modal_scrim(ctx, palette)
    } else {
        false
    };
    match state.active_modal.clone() {
        ActiveModal::None => {}
        ActiveModal::MergeAndFix => {
            render_merge_modal(ctx, state, avatar_cache, catalog, palette, &mut out);
        }
        ActiveModal::DryRunPreview => render_dry_run_modal(ctx, state, catalog, palette, &mut out),
        ActiveModal::SmartFill => render_smart_fill_modal(ctx, state, catalog, palette, &mut out),
        ActiveModal::BulkEdit => render_bulk_edit_modal(ctx, state, catalog, palette, &mut out),
        ActiveModal::CreateGroup => {
            render_create_group_modal(ctx, state, catalog, palette, &mut out);
        }
        ActiveModal::SmartFilterEditor => {
            render_smart_filter_modal(ctx, state, catalog, palette, &mut out);
        }
        ActiveModal::CommandPalette => {
            render_command_palette(ctx, state, catalog, palette, &mut out);
        }
        ActiveModal::AddAccount => render_add_account_modal(ctx, state, catalog, palette, &mut out),
        ActiveModal::EditCredentials(account_id) => {
            render_edit_credentials_modal(ctx, state, &account_id, catalog, palette, &mut out);
        }
        ActiveModal::Confirm(action) => {
            render_confirm_modal(ctx, state, &action, palette, &mut out);
        }
        ActiveModal::LinkedInImport => {
            render_linkedin_import_modal(ctx, catalog, palette, &mut out);
        }
        ActiveModal::Help => render_help_modal(ctx, state, catalog, palette, &mut out),
        ActiveModal::ConflictResolution(selected_id) => {
            render_conflict_resolution_modal(ctx, state, selected_id.as_deref(), palette, &mut out);
        }
        ActiveModal::FirstRunWizard => {
            render_first_run_wizard_modal(ctx, state, palette, &mut out);
        }
        ActiveModal::QrCode(contact_id) => {
            render_qr_code_modal(ctx, state, contact_id, palette, &mut out);
        }
        ActiveModal::SupportPrompt(reason) => {
            render_support_prompt_modal(ctx, reason, catalog, palette, &mut out)
        }
    }
    if scrim_clicked && !matches!(state.active_modal, ActiveModal::Confirm(_)) {
        state.account_draft.clear_secrets();
        out.close = true;
    }
    out
}

fn render_modal_scrim(ctx: &Context, palette: &ThemePalette) -> bool {
    let screen = ctx.content_rect();
    let scrim_color = egui::Color32::from_black_alpha(if palette.is_dark { 125 } else { 60 });
    let mut clicked = false;
    egui::Area::new(egui::Id::unique("cc_modal_scrim"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::ZERO, scrim_color);
            if resp.clicked() {
                clicked = true;
            }
        });
    clicked
}

fn modal_window<'a>(title: impl Into<egui::WidgetText>, width: f32) -> Window<'a> {
    Window::new(title)
        .title_bar(false)
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .collapsible(false)
        .resizable(false)
        .default_width(width)
}

fn render_modal_header(ui: &mut Ui, title: &str, open: &mut bool, palette: &ThemePalette) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .font(semibold_font(15.5))
                .color(palette.text),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let close_resp = ui
                .add(
                    egui::Button::new(RichText::new("×").size(16.0).color(palette.text_muted))
                        .frame(false)
                        .min_size(egui::Vec2::splat(24.0)),
                )
                .on_hover_text("Close");
            close_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Close"));
            if close_resp.clicked() {
                *open = false;
            }
        });
    });
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(6.0);
}

struct MergeModalCtx<'a> {
    ctx: &'a Context,
    avatar_cache: &'a mut AvatarCache,
    palette: &'a ThemePalette,
}

fn render_merge_modal(
    ctx: &Context,
    state: &mut UiState,
    avatar_cache: &mut AvatarCache,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let mut open = true;
    let merge_title = catalog.tr("Merge & Fix");
    modal_window(merge_title, 820.0).show(ctx, |ui| {
        render_modal_header(ui, merge_title, &mut open, palette);
        ui.horizontal(|ui| {
            for (tab, label, count) in [
                (
                    MergeTab::Duplicates,
                    catalog.tr("Duplicates"),
                    state.duplicates.len(),
                ),
                (
                    MergeTab::Hygiene,
                    catalog.tr("Hygiene Fixes"),
                    state.hygiene.len(),
                ),
            ] {
                let active = state.merge_tab == tab;
                if craft_tab_button(ui, &format!("{label} ({count})"), active, palette).clicked() {
                    state.merge_tab = tab;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    out.close = true;
                }
                if state.merge_tab == MergeTab::Duplicates && !state.duplicates.is_empty() {
                    let exact_count = state
                        .duplicates
                        .iter()
                        .filter(|c| c.confidence >= 1.0)
                        .count();
                    if exact_count > 0
                        && primary_button(
                            ui,
                            &format!("{} ({exact_count})", catalog.tr("Merge All Exact Matches")),
                            palette,
                        )
                        .clicked()
                    {
                        out.commands.push(Command::MergeAllExact);
                    }
                } else if state.merge_tab == MergeTab::Hygiene {
                    let safe_issues: Vec<_> = state
                        .hygiene
                        .iter()
                        .filter(|h| h.issue_type != HygieneIssueType::EmptyStub)
                        .cloned()
                        .collect();
                    if !safe_issues.is_empty()
                        && primary_button(
                            ui,
                            &format!("Fix All Safe Issues ({})", safe_issues.len()),
                            palette,
                        )
                        .clicked()
                    {
                        for issue in safe_issues {
                            out.commands.push(Command::ApplyHygieneFix {
                                contact_id: issue.contact_id,
                                issue_type: issue.issue_type,
                            });
                        }
                    }
                }
            });
        });
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        let mut mctx = MergeModalCtx {
            ctx,
            avatar_cache,
            palette,
        };
        ScrollArea::vertical()
            .max_height(500.0)
            .show(ui, |ui| match state.merge_tab {
                MergeTab::Duplicates => render_duplicates_tab(ui, state, &mut mctx, out),
                MergeTab::Hygiene => render_hygiene_tab(ui, state, &mut mctx, out),
            });
    });
    if !open {
        out.close = true;
    }
}

fn format_contact_address_summary(contact: &CanonicalContact) -> Option<String> {
    let addr = contact.addresses.first()?;
    if let Some(formatted) = addr.formatted.as_deref().map(str::trim)
        && !formatted.is_empty()
    {
        return Some(formatted.to_owned());
    }
    let parts: Vec<&str> = [
        addr.street.as_deref(),
        addr.city.as_deref(),
        addr.state.as_deref(),
        addr.zip.as_deref(),
        addr.country.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn format_contact_groups_summary(
    contact: &CanonicalContact,
    groups: &[contactscraft_core::ContactGroup],
) -> Option<String> {
    if contact.groups.is_empty() {
        return None;
    }
    let names: Vec<&str> = contact
        .groups
        .iter()
        .filter_map(|gid| {
            groups
                .iter()
                .find(|g| g.id == *gid)
                .map(|g| g.name.as_str())
        })
        .collect();
    if names.is_empty() {
        Some(format!("{} assigned", contact.groups.len()))
    } else {
        Some(format!("{} ({})", contact.groups.len(), names.join(", ")))
    }
}

fn render_provider_badges_row(
    ui: &mut Ui,
    source_keys: impl IntoIterator<Item = String>,
    palette: &ThemePalette,
) {
    let mut seen = std::collections::BTreeSet::new();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for src in source_keys {
            let (badge, fg, bg) = crate::theme::provider_badge_style(&src, palette);
            if !seen.insert(badge) {
                continue;
            }
            let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
            paint_provider_icon_in_rect(ui, rect, provider_kind_from_key(&src), palette);
            pill_badge(ui, badge, fg, bg, palette.border);
        }
    });
}

fn render_duplicate_member_card(
    ui: &mut Ui,
    member: &CanonicalContact,
    groups: &[contactscraft_core::ContactGroup],
    sel: &mut MergeClusterSelection,
    mctx: &mut MergeModalCtx<'_>,
) {
    let palette = mctx.palette;
    let is_primary = sel.primary_id == member.id;
    let fill = if is_primary {
        palette.accent_soft
    } else {
        palette.panel
    };
    let stroke = if is_primary {
        egui::Stroke::new(1.5, palette.accent)
    } else {
        egui::Stroke::new(1.0, palette.border)
    };
    egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(egui::CornerRadius::same(9))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                paint_avatar(ui, mctx.ctx, mctx.avatar_cache, member, 34.0, palette);
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(contact_display_name(member))
                            .font(semibold_font(13.5))
                            .color(palette.text),
                    )
                    .truncate(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let btn_lbl = if is_primary {
                        "Primary"
                    } else {
                        "Set as Primary"
                    };
                    let btn_fill = if is_primary {
                        palette.accent
                    } else {
                        palette.control
                    };
                    let btn_fg = if is_primary {
                        palette.on_accent
                    } else {
                        palette.text_muted
                    };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(btn_lbl).small().color(btn_fg))
                                .fill(btn_fill)
                                .stroke(egui::Stroke::NONE)
                                .corner_radius(egui::CornerRadius::same(5)),
                        )
                        .clicked()
                    {
                        sel.primary_id = member.id;
                    }
                });
            });

            ui.add_space(4.0);
            let sources = contact_source_keys(member);
            if !sources.is_empty() {
                render_provider_badges_row(ui, sources, palette);
                ui.add_space(2.0);
            }

            let role_line = [
                member.title.as_deref().unwrap_or(""),
                member.company.as_deref().unwrap_or(""),
            ]
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
            ui.label(
                RichText::new(if role_line.is_empty() {
                    "No company / title"
                } else {
                    &role_line
                })
                .small()
                .color(palette.text_muted),
            );

            let emails = member
                .emails
                .iter()
                .map(|e| e.email.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let phones = member
                .phones
                .iter()
                .map(|p| p.number.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "Emails: {}",
                        if emails.is_empty() { "—" } else { &emails }
                    ))
                    .small()
                    .color(palette.text),
                )
                .truncate(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "Phones: {}",
                        if phones.is_empty() { "—" } else { &phones }
                    ))
                    .small()
                    .color(palette.text),
                )
                .truncate(),
            );
            if let Some(addr) = format_contact_address_summary(member) {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Address: {addr}"))
                            .small()
                            .color(palette.text_muted),
                    )
                    .truncate(),
                );
            }
            if let Some(grp) = format_contact_groups_summary(member, groups) {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Groups: {grp}"))
                            .small()
                            .color(palette.text_muted),
                    )
                    .truncate(),
                );
            }
            if let Some(note) = member.notes.as_deref().filter(|s| !s.trim().is_empty()) {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("“{}”", note.trim()))
                            .small()
                            .italics()
                            .color(palette.text_muted),
                    )
                    .truncate(),
                );
            }
        });
}

fn render_duplicates_tab(
    ui: &mut Ui,
    state: &mut UiState,
    mctx: &mut MergeModalCtx<'_>,
    out: &mut ModalOutput,
) {
    let palette = mctx.palette;
    if state.duplicates.is_empty() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("No duplicate clusters detected.")
                    .font(semibold_font(13.5))
                    .color(palette.good),
            );
            ui.label(
                RichText::new("Your contact list is clean.")
                    .small()
                    .color(palette.text_muted),
            );
        });
        ui.add_space(24.0);
        return;
    }

    let clusters = state.duplicates.clone();
    let groups = state.groups.clone();
    for cluster in &clusters {
        let members: Vec<CanonicalContact> = cluster
            .contacts
            .iter()
            .filter_map(|cid| state.contacts.iter().find(|c| c.id == *cid).cloned())
            .collect();
        if members.len() < 2 {
            continue;
        }

        let sel = state
            .merge_selections
            .entry(cluster.cluster_id)
            .or_insert_with(|| MergeClusterSelection {
                primary_id: members[0].id,
                ..MergeClusterSelection::default()
            });
        if !members.iter().any(|m| m.id == sel.primary_id) {
            sel.primary_id = members[0].id;
        }

        card_frame(palette).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            // Cluster header bar
            ui.horizontal(|ui| {
                let (badge_fg, badge_bg) = if cluster.confidence >= 1.0 {
                    (palette.good, palette.good_soft)
                } else {
                    (palette.warn, palette.warn_soft)
                };
                pill_badge(
                    ui,
                    &format!("{:.0}% Match", cluster.confidence * 100.0),
                    badge_fg,
                    badge_bg,
                    palette.border,
                );
                ui.label(
                    RichText::new(&cluster.reason)
                        .small()
                        .color(palette.text_muted),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary_button(ui, "Merge", palette).clicked() {
                        let overrides = build_merge_overrides(&members, sel);
                        out.commands.push(Command::MergeContacts {
                            contact_ids: cluster.contacts.clone(),
                            primary_id: Some(sel.primary_id),
                            overrides: Some(overrides),
                        });
                    }
                    if ui.button("Not a Duplicate").clicked() {
                        for i in 0..cluster.contacts.len() {
                            for j in (i + 1)..cluster.contacts.len() {
                                out.commands.push(Command::IgnoreDuplicatePair {
                                    a: cluster.contacts[i],
                                    b: cluster.contacts[j],
                                });
                            }
                        }
                    }
                });
            });
            ui.add_space(8.0);

            // Side-by-side comparison cards (wrapped in rows of up to 3 so 4th+ members are never hidden)
            for chunk in members.chunks(3) {
                let cols_count = chunk.len();
                ui.columns(cols_count, |cols| {
                    for (idx, m) in chunk.iter().enumerate() {
                        render_duplicate_member_card(&mut cols[idx], m, &groups, sel, mctx);
                    }
                });
                ui.add_space(6.0);
            }

            // Per-field "Choose what to keep" selector when members differ
            render_merge_field_choices(ui, &members, sel, mctx);

            // Merged Result Preview bar
            render_merged_preview_bar(ui, &members, sel, mctx);
        });
        ui.add_space(10.0);
    }
}

fn provider_kind_from_key(src: &str) -> ProviderKind {
    crate::icons::provider_kind_from_key(src)
}

fn render_merge_field_choices(
    ui: &mut Ui,
    members: &[CanonicalContact],
    sel: &mut MergeClusterSelection,
    mctx: &mut MergeModalCtx<'_>,
) {
    let palette = mctx.palette;
    let distinct_names: Vec<(Uuid, String)> = distinct_by_lower(members, |m| {
        let n = contact_display_name(m);
        (!n.is_empty() && n != "Unnamed").then_some(n)
    });
    let distinct_companies: Vec<(Uuid, String)> = distinct_by_lower(members, |m| {
        m.company
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });
    let distinct_titles: Vec<(Uuid, String)> = distinct_by_lower(members, |m| {
        m.title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });
    let photo_members: Vec<&CanonicalContact> = members
        .iter()
        .filter(|m| m.avatar_bytes.is_some())
        .collect();
    if distinct_names.len() <= 1
        && distinct_companies.len() <= 1
        && distinct_titles.len() <= 1
        && photo_members.len() <= 1
    {
        return;
    }

    ui.add_space(6.0);
    subtle_card_frame(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new("CHOOSE FIELDS TO KEEP")
                .font(semibold_font(10.0))
                .color(palette.text_muted),
        );
        if distinct_names.len() > 1 {
            render_choice_chips(
                ui,
                "Name",
                &distinct_names,
                &mut sel.name_source_id,
                sel.primary_id,
                palette,
            );
        }
        if distinct_companies.len() > 1 {
            render_choice_chips(
                ui,
                "Company",
                &distinct_companies,
                &mut sel.company_source_id,
                sel.primary_id,
                palette,
            );
        }
        if distinct_titles.len() > 1 {
            render_choice_chips(
                ui,
                "Title",
                &distinct_titles,
                &mut sel.title_source_id,
                sel.primary_id,
                palette,
            );
        }
        if photo_members.len() > 1 {
            let active_photo_id = sel.avatar_owner_id.unwrap_or_else(|| {
                if photo_members.iter().any(|m| m.id == sel.primary_id) {
                    sel.primary_id
                } else {
                    photo_members[0].id
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Photo:").small().color(palette.text_muted));
                for pm in &photo_members {
                    let is_active = active_photo_id == pm.id;
                    paint_avatar(ui, mctx.ctx, mctx.avatar_cache, pm, 20.0, palette);
                    let fill = if is_active {
                        palette.accent
                    } else {
                        palette.control
                    };
                    let fg = if is_active {
                        palette.on_accent
                    } else {
                        palette.text
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(contact_display_name(pm)).small().color(fg),
                            )
                            .fill(fill)
                            .stroke(egui::Stroke::NONE)
                            .corner_radius(egui::CornerRadius::same(6)),
                        )
                        .clicked()
                    {
                        sel.avatar_owner_id = Some(pm.id);
                    }
                }
            });
        }
    });
}

fn distinct_by_lower(
    members: &[CanonicalContact],
    extract: impl Fn(&CanonicalContact) -> Option<String>,
) -> Vec<(Uuid, String)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for m in members {
        if let Some(val) = extract(m) {
            let key = val.to_ascii_lowercase();
            if seen.insert(key) {
                out.push((m.id, val));
            }
        }
    }
    out
}

fn render_choice_chips(
    ui: &mut Ui,
    field_label: &str,
    options: &[(Uuid, String)],
    selected: &mut Option<Uuid>,
    primary_id: Uuid,
    palette: &ThemePalette,
) {
    let active_id = selected.unwrap_or(primary_id);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!("{field_label}:"))
                .small()
                .color(palette.text_muted),
        );
        for (id, label) in options {
            let is_active = active_id == *id;
            let fill = if is_active {
                palette.accent
            } else {
                palette.control
            };
            let fg = if is_active {
                palette.on_accent
            } else {
                palette.text
            };
            if ui
                .add(
                    egui::Button::new(RichText::new(label).small().color(fg))
                        .fill(fill)
                        .stroke(egui::Stroke::NONE)
                        .corner_radius(egui::CornerRadius::same(6)),
                )
                .clicked()
            {
                *selected = Some(*id);
            }
        }
    });
}

fn build_merge_overrides(
    members: &[CanonicalContact],
    sel: &MergeClusterSelection,
) -> MergeFieldOverrides {
    let by_id = |id: Option<Uuid>| id.and_then(|u| members.iter().find(|m| m.id == u));
    let name_src = by_id(sel.name_source_id);
    let company_src = by_id(sel.company_source_id);
    let title_src = by_id(sel.title_source_id);
    MergeFieldOverrides {
        first_name: name_src.map(|m| m.first_name.clone()),
        last_name: name_src.map(|m| m.last_name.clone()),
        company: company_src.and_then(|m| m.company.clone()),
        title: title_src.and_then(|m| m.title.clone()),
        avatar_owner_id: sel.avatar_owner_id,
        ..MergeFieldOverrides::default()
    }
}

fn render_merged_preview_bar(
    ui: &mut Ui,
    members: &[CanonicalContact],
    sel: &MergeClusterSelection,
    mctx: &mut MergeModalCtx<'_>,
) {
    let palette = mctx.palette;
    let primary = members
        .iter()
        .find(|m| m.id == sel.primary_id)
        .unwrap_or(&members[0]);
    let name_src = sel
        .name_source_id
        .and_then(|id| members.iter().find(|m| m.id == id))
        .unwrap_or(primary);
    let avatar_src = sel
        .avatar_owner_id
        .and_then(|id| members.iter().find(|m| m.id == id))
        .or_else(|| primary.avatar_bytes.is_some().then_some(primary))
        .or_else(|| members.iter().find(|m| m.avatar_bytes.is_some()))
        .unwrap_or(primary);
    let company = sel
        .company_source_id
        .and_then(|id| members.iter().find(|m| m.id == id))
        .and_then(|m| m.company.as_deref())
        .or_else(|| members.iter().find_map(|m| m.company.as_deref()));
    let title = sel
        .title_source_id
        .and_then(|id| members.iter().find(|m| m.id == id))
        .and_then(|m| m.title.as_deref())
        .or_else(|| members.iter().find_map(|m| m.title.as_deref()));
    let total_emails: std::collections::HashSet<String> = members
        .iter()
        .flat_map(|m| m.emails.iter().map(|e| e.email.trim().to_ascii_lowercase()))
        .filter(|s| !s.is_empty())
        .collect();
    let total_phones: std::collections::HashSet<String> = members
        .iter()
        .flat_map(|m| {
            m.phones.iter().map(|p| {
                p.number
                    .chars()
                    .filter(char::is_ascii_digit)
                    .collect::<String>()
            })
        })
        .filter(|s| !s.is_empty())
        .collect();
    let total_groups: std::collections::HashSet<Uuid> = members
        .iter()
        .flat_map(|m| m.groups.iter().copied())
        .collect();
    let distinct_notes: std::collections::HashSet<String> = members
        .iter()
        .filter_map(|m| m.notes.as_deref().map(str::trim))
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let combined_sources: Vec<String> = members.iter().flat_map(contact_source_keys).collect();

    ui.add_space(6.0);
    egui::Frame::NONE
        .fill(palette.good_soft)
        .stroke(egui::Stroke::new(1.0, palette.border))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                paint_avatar(ui, mctx.ctx, mctx.avatar_cache, avatar_src, 22.0, palette);
                ui.label(
                    RichText::new("MERGED PREVIEW:")
                        .font(semibold_font(10.5))
                        .color(palette.good),
                );
                ui.label(
                    RichText::new(contact_display_name(name_src))
                        .font(semibold_font(12.5))
                        .color(palette.text),
                );
                let role_summary = [title.unwrap_or(""), company.unwrap_or("")]
                    .into_iter()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                if !role_summary.is_empty() {
                    ui.label(
                        RichText::new(role_summary)
                            .small()
                            .color(palette.text_muted),
                    );
                }
                if !combined_sources.is_empty() {
                    render_provider_badges_row(ui, combined_sources, palette);
                }
                let mut counts = format!(
                    "{} email(s) · {} phone(s)",
                    total_emails.len(),
                    total_phones.len()
                );
                if !total_groups.is_empty() {
                    counts.push_str(&format!(" · {} group(s)", total_groups.len()));
                }
                ui.label(RichText::new(counts).small().color(palette.text_muted));
            });
            if distinct_notes.len() > 1 {
                ui.label(
                    RichText::new("Combined distinct notes")
                        .small()
                        .color(palette.accent_text),
                );
            }
        });
}

fn render_hygiene_issue_card(
    ui: &mut Ui,
    issue: &contactscraft_core::HygieneIssue,
    contact: Option<&CanonicalContact>,
    mctx: &mut MergeModalCtx<'_>,
    out: &mut ModalOutput,
) {
    let palette = mctx.palette;
    let (tag_label, tag_fg, tag_bg, cta_label, is_danger) = match issue.issue_type {
        HygieneIssueType::DuplicateFields => (
            "Duplicate Fields",
            palette.accent_text,
            palette.accent_soft,
            "Remove Duplicates",
            false,
        ),
        HygieneIssueType::UnformattedPhones => (
            "Phone Format",
            palette.warn,
            palette.warn_soft,
            "Format Phone",
            false,
        ),
        HygieneIssueType::EmptyStub => (
            "Empty Stub",
            palette.bad,
            palette.bad_soft,
            "Move to Trash",
            true,
        ),
    };
    let fallback;
    let avatar_contact = match contact {
        Some(c) => c,
        None => {
            fallback = CanonicalContact {
                id: issue.contact_id,
                first_name: issue.contact_name.clone(),
                ..CanonicalContact::default()
            };
            &fallback
        }
    };

    subtle_card_frame(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            paint_avatar(
                ui,
                mctx.ctx,
                mctx.avatar_cache,
                avatar_contact,
                36.0,
                palette,
            );
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(&issue.contact_name)
                            .font(semibold_font(13.5))
                            .color(palette.text),
                    );
                    pill_badge(ui, tag_label, tag_fg, tag_bg, palette.border);
                    if let Some(c) = contact {
                        let sources = contact_source_keys(c);
                        if !sources.is_empty() {
                            render_provider_badges_row(ui, sources, palette);
                        }
                    }
                });
                if let Some(c) = contact {
                    let role = [
                        c.title.as_deref().unwrap_or(""),
                        c.company.as_deref().unwrap_or(""),
                    ]
                    .into_iter()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                    if !role.is_empty() {
                        ui.label(RichText::new(role).small().color(palette.text_muted));
                    }
                    let emails = c
                        .emails
                        .iter()
                        .map(|e| e.email.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let phones = c
                        .phones
                        .iter()
                        .map(|p| p.number.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    if !emails.is_empty() || !phones.is_empty() {
                        let details_line = [
                            (!emails.is_empty()).then(|| format!("Emails: {emails}")),
                            (!phones.is_empty()).then(|| format!("Phones: {phones}")),
                        ]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · ");
                        ui.add(
                            egui::Label::new(
                                RichText::new(details_line)
                                    .small()
                                    .color(palette.text_muted),
                            )
                            .truncate(),
                        );
                    }
                }
                ui.label(RichText::new(&issue.summary).small().color(palette.text));
                if !issue.details.trim().is_empty() {
                    ui.label(
                        RichText::new(&issue.details)
                            .small()
                            .color(palette.text_muted),
                    );
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let clicked = if is_danger {
                    danger_button(ui, cta_label, palette).clicked()
                } else {
                    primary_button(ui, cta_label, palette).clicked()
                };
                if clicked {
                    out.commands.push(Command::ApplyHygieneFix {
                        contact_id: issue.contact_id,
                        issue_type: issue.issue_type,
                    });
                }
                if let Some(c) = contact
                    && ui.button("Inspect").clicked()
                {
                    out.open_inspector = Some(ContactDraft::from_contact(c));
                    out.close = true;
                }
            });
        });
    });
}

fn render_hygiene_tab(
    ui: &mut Ui,
    state: &UiState,
    mctx: &mut MergeModalCtx<'_>,
    out: &mut ModalOutput,
) {
    let palette = mctx.palette;
    if state.hygiene.is_empty() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("No hygiene issues found.")
                    .font(semibold_font(13.5))
                    .color(palette.good),
            );
            ui.label(
                RichText::new("All phone numbers, emails, and contact records look tidy.")
                    .small()
                    .color(palette.text_muted),
            );
        });
        ui.add_space(24.0);
        return;
    }
    for issue in &state.hygiene {
        let contact = state.contacts.iter().find(|c| c.id == issue.contact_id);
        render_hygiene_issue_card(ui, issue, contact, mctx, out);
        ui.add_space(8.0);
    }
}

fn render_dry_run_modal(
    ctx: &Context,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let mut open = true;
    let block = state.mass_delete_sync_block.clone();
    let title = if block.is_some() {
        catalog.tr("Mass-Deletion Guard Paused Sync")
    } else {
        catalog.tr("Sync Dry-Run Preview")
    };
    modal_window(title, 560.0).show(ctx, |ui| {
        render_modal_header(ui, title, &mut open, palette);
        if let Some(ref b) = block {
            let affected: Vec<String> = state
                .accounts
                .iter()
                .filter(|acc| {
                    acc.enabled
                        && b.provider.as_deref().is_none_or(|filter| {
                            acc.id.eq_ignore_ascii_case(filter)
                                || acc.provider.as_key().eq_ignore_ascii_case(filter)
                        })
                })
                .map(|acc| acc.name.clone())
                .collect();
            egui::Frame::NONE
                .fill(palette.bad_soft)
                .stroke(egui::Stroke::new(1.0, palette.bad))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Sync paused: {} planned deletion(s) exceed the safety threshold of {}.",
                            b.planned, b.threshold
                        ))
                        .strong()
                        .color(palette.bad),
                    );
                    if !affected.is_empty() {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "Affected connected accounts ({}): {}",
                                affected.len(),
                                affected.join(", ")
                            ))
                            .small()
                            .color(palette.text),
                        );
                    }
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "A pre-sync .vcf backup will be saved automatically. If you only want \
                             to unlink one account without deleting contacts elsewhere, close this \
                             dialog and use Sync Sources → Remove Account instead.",
                        )
                        .small()
                        .color(palette.text_muted),
                    );
                });
            ui.add_space(8.0);
        }

        ui.label(format!(
            "Pending changes: {} ({} contacts, {} deleted contacts, {} deleted groups)",
            state.dry_run.total,
            state.dry_run.unsynced_contacts,
            state.dry_run.pending_deleted_contacts,
            state.dry_run.pending_deleted_groups
        ));
        ui.separator();

        ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
            if state.dry_run.items.is_empty() {
                ui.label(RichText::new("Everything is up to date.").color(palette.good));
            }
            for item in &state.dry_run.items {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&item.name).strong());
                    ui.label(format!("→ {}", item.provider));
                    ui.label(RichText::new(item.reason.label()).color(palette.text_muted));
                });
            }
        });

        ui.separator();
        ui.checkbox(
            &mut state.force_sync_checked,
            catalog.tr("Force sync (override mass-deletion guard)"),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if let Some(ref b) = block {
                ui.add_enabled_ui(state.force_sync_checked, |ui| {
                    if danger_button(ui, catalog.tr("Force Sync Now"), palette).clicked() {
                        out.host_actions.push(HostAction::TriggerSync {
                            provider: b.provider.clone(),
                            force: true,
                        });
                        state.force_sync_checked = false;
                        state.mass_delete_sync_block = None;
                        out.close = true;
                    }
                });
            } else if primary_button(ui, catalog.tr("Run Sync Now"), palette).clicked() {
                out.host_actions.push(HostAction::TriggerSync {
                    provider: None,
                    force: state.force_sync_checked,
                });
                state.force_sync_checked = false;
                out.close = true;
            }
            if ui.button("Close").clicked() {
                state.force_sync_checked = false;
                state.mass_delete_sync_block = None;
                out.close = true;
            }
        });
    });
    if !open {
        state.force_sync_checked = false;
        state.mass_delete_sync_block = None;
        out.close = true;
    }
}

fn render_smart_fill_modal(
    ctx: &Context,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let mut open = true;
    let smart_fill_title = catalog.tr("Smart Fill");
    modal_window(smart_fill_title, 520.0)
        .show(ctx, |ui| {
            render_modal_header(ui, smart_fill_title, &mut open, palette);
            ui.label(
                RichText::new(
                    "Paste an email signature or block of contact text to extract fields automatically.",
                )
                .small()
                .color(palette.text_muted),
            );
            ui.add_space(6.0);
            ui.add(
                TextEdit::multiline(&mut state.smart_fill_input)
                    .hint_text(
                        "Elena Rostova\nVP of Product, Northstar Systems\nelena@northstar.io · +1 (415) 555-0192",
                    )
                    .desired_rows(6)
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(8.0);
            let has_input = !state.smart_fill_input.trim().is_empty();
            ui.horizontal(|ui| {
                ui.add_enabled_ui(has_input, |ui| {
                    if primary_button(ui, "Extract Fields", palette).clicked() {
                        out.commands.push(Command::ParseSignature {
                            text: state.smart_fill_input.clone(),
                        });
                    }
                });
                if has_input && ui.button("Clear").clicked() {
                    state.smart_fill_input.clear();
                    state.smart_fill_result = None;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        state.smart_fill_result = None;
                        out.close = true;
                    }
                });
            });

            if let Some(parsed) = state.smart_fill_result.clone() {
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(
                    RichText::new("EXTRACTED PREVIEW")
                        .font(semibold_font(10.0))
                        .color(palette.text_muted),
                );
                ui.add_space(4.0);
                subtle_card_frame(palette).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    let full_name = format!(
                        "{} {}",
                        parsed.first_name.as_deref().unwrap_or(""),
                        parsed.last_name.as_deref().unwrap_or("")
                    );
                    let name_display = if full_name.trim().is_empty() {
                        "—"
                    } else {
                        full_name.trim()
                    };
                    let role_parts: Vec<&str> = [parsed.title.as_deref(), parsed.company.as_deref()]
                        .into_iter()
                        .flatten()
                        .filter(|s| !s.trim().is_empty())
                        .collect();
                    let role_display = if role_parts.is_empty() {
                        "—".to_owned()
                    } else {
                        role_parts.join(" · ")
                    };
                    egui::Grid::new("cc_smart_fill_preview_grid")
                        .num_columns(2)
                        .spacing([14.0, 5.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("Name").small().color(palette.text_muted));
                            ui.label(
                                RichText::new(name_display)
                                    .font(semibold_font(13.0))
                                    .color(palette.text),
                            );
                            ui.end_row();

                            ui.label(RichText::new("Role").small().color(palette.text_muted));
                            ui.label(RichText::new(role_display).color(palette.text));
                            ui.end_row();

                            if !parsed.emails.is_empty() {
                                let list = parsed
                                    .emails
                                    .iter()
                                    .map(|(_, e)| e.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                ui.label(RichText::new("Emails").small().color(palette.text_muted));
                                ui.label(RichText::new(list).color(palette.text));
                                ui.end_row();
                            }
                            if !parsed.phones.is_empty() {
                                let list = parsed
                                    .phones
                                    .iter()
                                    .map(|(_, p)| p.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                ui.label(RichText::new("Phones").small().color(palette.text_muted));
                                ui.label(RichText::new(list).color(palette.text));
                                ui.end_row();
                            }
                        });
                });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if primary_button(ui, "Open in Contact Editor", palette).clicked() {
                        let mut draft = ContactDraft::new_empty();
                        draft.first_name = parsed.first_name.unwrap_or_default();
                        draft.last_name = parsed.last_name.unwrap_or_default();
                        draft.title = parsed.title.unwrap_or_default();
                        draft.company = parsed.company.unwrap_or_default();
                        draft.emails = parsed.emails;
                        draft.phones = parsed.phones;
                        out.open_inspector = Some(draft);
                        state.smart_fill_result = None;
                        out.close = true;
                    }
                });
            }
        });
    if !open {
        state.smart_fill_result = None;
        out.close = true;
    }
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

fn smart_filter_field_label(field: SmartFilterField) -> &'static str {
    match field {
        SmartFilterField::Provider => "Source / Provider",
        SmartFilterField::Group => "Group",
        SmartFilterField::Phone => "Phone",
        SmartFilterField::Email => "Email",
        SmartFilterField::Company => "Company",
        SmartFilterField::City => "City",
        SmartFilterField::Region => "State / Province",
        SmartFilterField::Country => "Country",
        SmartFilterField::Address => "Address",
        SmartFilterField::Notes => "Notes",
        SmartFilterField::Name => "Name",
        SmartFilterField::Title => "Job Title",
        SmartFilterField::Birthday => "Birthday",
        SmartFilterField::Anniversary => "Anniversary",
        SmartFilterField::Nickname => "Nickname",
        SmartFilterField::Pronouns => "Pronouns",
        SmartFilterField::Website => "Website / URL",
        SmartFilterField::Relation => "Relationship",
        SmartFilterField::CustomField => "Custom Field",
        SmartFilterField::Updated => "Last Updated",
        SmartFilterField::Pinned => "Pinned",
    }
}

fn smart_filter_op_label(op: SmartFilterOperator) -> &'static str {
    match op {
        SmartFilterOperator::Contains => "Contains",
        SmartFilterOperator::NotContains => "Does Not Contain",
        SmartFilterOperator::Is => "Is",
        SmartFilterOperator::IsNot => "Is Not",
        SmartFilterOperator::IsEmpty => "Is Empty",
        SmartFilterOperator::IsNotEmpty => "Is Present",
    }
}

const ALL_SMART_FIELDS: &[SmartFilterField] = &[
    SmartFilterField::Name,
    SmartFilterField::Company,
    SmartFilterField::Title,
    SmartFilterField::Email,
    SmartFilterField::Phone,
    SmartFilterField::Group,
    SmartFilterField::Provider,
    SmartFilterField::City,
    SmartFilterField::Region,
    SmartFilterField::Country,
    SmartFilterField::Address,
    SmartFilterField::Notes,
    SmartFilterField::Birthday,
    SmartFilterField::Anniversary,
    SmartFilterField::Nickname,
    SmartFilterField::Pronouns,
    SmartFilterField::Website,
    SmartFilterField::Relation,
    SmartFilterField::CustomField,
    SmartFilterField::Updated,
    SmartFilterField::Pinned,
];

const ALL_SMART_OPS: &[SmartFilterOperator] = &[
    SmartFilterOperator::Contains,
    SmartFilterOperator::NotContains,
    SmartFilterOperator::Is,
    SmartFilterOperator::IsNot,
    SmartFilterOperator::IsEmpty,
    SmartFilterOperator::IsNotEmpty,
];

fn segmented_mode_row<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    options: &[(T, &str)],
    palette: &ThemePalette,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for &(val, label) in options {
            let active = *current == val;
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
                    egui::Button::new(RichText::new(label).font(semibold_font(11.5)).color(fg))
                        .fill(fill)
                        .stroke(egui::Stroke::NONE)
                        .corner_radius(egui::CornerRadius::same(6)),
                )
                .clicked()
            {
                *current = val;
            }
        }
    });
}

fn render_bulk_edit_modal(
    ctx: &Context,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let count = state.selected_ids.len();
    let count_label = if count == 1 {
        "1 contact".to_owned()
    } else {
        format!("{count} contacts")
    };
    let mut open = true;
    let bulk_edit_title = format!("{} {count_label}", catalog.tr("Bulk Edit"));
    modal_window(bulk_edit_title.as_str(), 520.0).show(ctx, |ui| {
        render_modal_header(ui, &bulk_edit_title, &mut open, palette);
        ui.label(
            RichText::new("Only changed fields apply. A .vcf backup is saved automatically.")
                .small()
                .color(palette.text_muted),
        );
        ui.add_space(8.0);

        ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
            // Company
            subtle_card_frame(palette).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Company")
                            .font(semibold_font(12.0))
                            .color(palette.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        segmented_mode_row(
                            ui,
                            &mut state.bulk_draft.company_mode,
                            &[
                                (BulkFieldMode::Clear, "Clear"),
                                (BulkFieldMode::Set, "Set"),
                                (BulkFieldMode::Keep, "Keep"),
                            ],
                            palette,
                        );
                    });
                });
                if state.bulk_draft.company_mode == BulkFieldMode::Set {
                    ui.add_space(4.0);
                    ui.add(
                        TextEdit::singleline(&mut state.bulk_draft.company)
                            .hint_text("Enter company name...")
                            .desired_width(f32::INFINITY),
                    );
                }
            });
            ui.add_space(6.0);

            // Job Title
            subtle_card_frame(palette).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Job Title")
                            .font(semibold_font(12.0))
                            .color(palette.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        segmented_mode_row(
                            ui,
                            &mut state.bulk_draft.title_mode,
                            &[
                                (BulkFieldMode::Clear, "Clear"),
                                (BulkFieldMode::Set, "Set"),
                                (BulkFieldMode::Keep, "Keep"),
                            ],
                            palette,
                        );
                    });
                });
                if state.bulk_draft.title_mode == BulkFieldMode::Set {
                    ui.add_space(4.0);
                    ui.add(
                        TextEdit::singleline(&mut state.bulk_draft.title)
                            .hint_text("Enter job title...")
                            .desired_width(f32::INFINITY),
                    );
                }
            });
            ui.add_space(6.0);

            // Profile & Pin
            subtle_card_frame(palette).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Profile")
                            .font(semibold_font(12.0))
                            .color(palette.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        segmented_mode_row(
                            ui,
                            &mut state.bulk_draft.profile,
                            &[
                                (Some(ContactProfile::Personal), "Personal"),
                                (Some(ContactProfile::Work), "Work"),
                                (Some(ContactProfile::Shared), "Shared"),
                                (None, "Keep"),
                            ],
                            palette,
                        );
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Pinned")
                            .font(semibold_font(12.0))
                            .color(palette.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        segmented_mode_row(
                            ui,
                            &mut state.bulk_draft.pinned,
                            &[(Some(false), "Unpin"), (Some(true), "Pin"), (None, "Keep")],
                            palette,
                        );
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Notes")
                            .font(semibold_font(12.0))
                            .color(palette.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        segmented_mode_row(
                            ui,
                            &mut state.bulk_draft.clear_notes,
                            &[(true, "Clear Notes"), (false, "Keep")],
                            palette,
                        );
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Normalize Phones")
                            .font(semibold_font(12.0))
                            .color(palette.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let selected_label = state
                            .bulk_draft
                            .normalize_phones_country
                            .as_deref()
                            .unwrap_or("Keep");
                        ComboBox::from_id_salt("bulk_phone_country")
                            .selected_text(selected_label)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut state.bulk_draft.normalize_phones_country,
                                    None,
                                    "Keep",
                                );
                                for (code, label) in [
                                    ("US", "US / CA (+1)"),
                                    ("GB", "UK (+44)"),
                                    ("AU", "Australia (+61)"),
                                    ("DE", "Germany (+49)"),
                                    ("FR", "France (+33)"),
                                    ("IN", "India (+91)"),
                                    ("NL", "Netherlands (+31)"),
                                ] {
                                    ui.selectable_value(
                                        &mut state.bulk_draft.normalize_phones_country,
                                        Some(code.to_owned()),
                                        label,
                                    );
                                }
                            });
                    });
                });
            });

            // Groups (+ Add / - Remove pills)
            if !state.groups.is_empty() {
                ui.add_space(6.0);
                subtle_card_frame(palette).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(
                        RichText::new("Groups")
                            .font(semibold_font(12.0))
                            .color(palette.text),
                    );
                    ui.add_space(4.0);
                    for g in &state.groups {
                        let is_add = state.bulk_draft.add_group_ids.contains(&g.id);
                        let is_rem = state.bulk_draft.remove_group_ids.contains(&g.id);
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&g.name).small().color(palette.text),
                                )
                                .truncate(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let rem_fill = if is_rem {
                                        palette.bad_soft
                                    } else {
                                        palette.control
                                    };
                                    let rem_fg = if is_rem {
                                        palette.bad
                                    } else {
                                        palette.text_muted
                                    };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("- Remove").small().color(rem_fg),
                                            )
                                            .fill(rem_fill)
                                            .stroke(egui::Stroke::NONE)
                                            .corner_radius(egui::CornerRadius::same(5)),
                                        )
                                        .clicked()
                                    {
                                        if is_rem {
                                            state.bulk_draft.remove_group_ids.remove(&g.id);
                                        } else {
                                            state.bulk_draft.remove_group_ids.insert(g.id);
                                            state.bulk_draft.add_group_ids.remove(&g.id);
                                        }
                                    }
                                    let add_fill = if is_add {
                                        palette.good_soft
                                    } else {
                                        palette.control
                                    };
                                    let add_fg = if is_add {
                                        palette.good
                                    } else {
                                        palette.text_muted
                                    };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("+ Add").small().color(add_fg),
                                            )
                                            .fill(add_fill)
                                            .stroke(egui::Stroke::NONE)
                                            .corner_radius(egui::CornerRadius::same(5)),
                                        )
                                        .clicked()
                                    {
                                        if is_add {
                                            state.bulk_draft.add_group_ids.remove(&g.id);
                                        } else {
                                            state.bulk_draft.add_group_ids.insert(g.id);
                                            state.bulk_draft.remove_group_ids.remove(&g.id);
                                        }
                                    }
                                },
                            );
                        });
                    }
                });
            }
        });

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(6.0);
        let can_apply = state.bulk_draft.has_changes() && !state.selected_ids.is_empty();
        ui.horizontal(|ui| {
            ui.add_enabled_ui(can_apply, |ui| {
                if primary_button(ui, &format!("Apply to {count_label}"), palette).clicked() {
                    let ids: Vec<Uuid> = state.selected_ids.iter().copied().collect();
                    let company = match state.bulk_draft.company_mode {
                        BulkFieldMode::Keep => None,
                        BulkFieldMode::Set => Some(state.bulk_draft.company.trim().to_owned()),
                        BulkFieldMode::Clear => Some(String::new()),
                    };
                    let title = match state.bulk_draft.title_mode {
                        BulkFieldMode::Keep => None,
                        BulkFieldMode::Set => Some(state.bulk_draft.title.trim().to_owned()),
                        BulkFieldMode::Clear => Some(String::new()),
                    };
                    out.commands.push(Command::BulkUpdateContacts {
                        contact_ids: ids,
                        company,
                        title,
                        profile: state.bulk_draft.profile,
                        pinned: state.bulk_draft.pinned,
                        add_group_ids: state.bulk_draft.add_group_ids.iter().copied().collect(),
                        remove_group_ids: state
                            .bulk_draft
                            .remove_group_ids
                            .iter()
                            .copied()
                            .collect(),
                        clear_notes: state.bulk_draft.clear_notes,
                        normalize_phones_country: state.bulk_draft.normalize_phones_country.clone(),
                    });
                    state.bulk_draft = BulkEditDraft::default();
                    state.selected_ids.clear();
                    out.close = true;
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Cancel").clicked() {
                    state.bulk_draft = BulkEditDraft::default();
                    out.close = true;
                }
            });
        });
    });
    if !open {
        state.bulk_draft = BulkEditDraft::default();
        out.close = true;
    }
}

fn render_create_group_modal(
    ctx: &Context,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let mut open = true;
    let create_group_title = catalog.tr("+ New Group");
    modal_window(create_group_title, 340.0).show(ctx, |ui| {
        render_modal_header(ui, create_group_title, &mut open, palette);
        ui.label("Group Name");
        let te = ui.add(
            TextEdit::singleline(&mut state.new_group_name)
                .hint_text("e.g., VIP Clients or Family")
                .desired_width(f32::INFINITY),
        );
        let valid = !state.new_group_name.trim().is_empty();
        let submit_enter = te.lost_focus() && ctx.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let clicked = ui
                .add_enabled(valid, egui::Button::new("Create"))
                .on_disabled_hover_text("Enter a group name")
                .clicked();
            if valid && (clicked || submit_enter) {
                out.commands.push(Command::CreateGroup {
                    name: state.new_group_name.trim().to_owned(),
                    provider: GroupProviderKind::All,
                    member_ids: Vec::new(),
                });
                state.new_group_name.clear();
                out.close = true;
            }
            if ui.button("Cancel").clicked() {
                out.close = true;
            }
        });
    });
    if !open {
        out.close = true;
    }
}

fn render_smart_filter_modal(
    ctx: &Context,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let mut open = true;
    let smart_filter_title = catalog.tr("+ New Filter");
    modal_window(smart_filter_title, 540.0).show(ctx, |ui| {
        render_modal_header(ui, smart_filter_title, &mut open, palette);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Quick presets:")
                    .small()
                    .color(palette.text_muted),
            );
            if ui.small_button("Google, not iCloud").clicked() {
                state.smart_filter_draft.name = "Google Only (Missing in iCloud)".to_owned();
                state.smart_filter_draft.match_mode = MatchMode::All;
                state.smart_filter_draft.rules = vec![
                    SmartFilterRule {
                        field: SmartFilterField::Provider,
                        operator: SmartFilterOperator::Is,
                        value: "google".to_owned(),
                    },
                    SmartFilterRule {
                        field: SmartFilterField::Provider,
                        operator: SmartFilterOperator::IsNot,
                        value: "icloud".to_owned(),
                    },
                ];
            }
            if ui.small_button("Has Birthday").clicked() {
                state.smart_filter_draft.name = "Birthdays".to_owned();
                state.smart_filter_draft.match_mode = MatchMode::All;
                state.smart_filter_draft.rules = vec![SmartFilterRule {
                    field: SmartFilterField::Birthday,
                    operator: SmartFilterOperator::IsNotEmpty,
                    value: String::new(),
                }];
            }
            if ui.small_button("Missing Email").clicked() {
                state.smart_filter_draft.name = "Missing Email".to_owned();
                state.smart_filter_draft.match_mode = MatchMode::All;
                state.smart_filter_draft.rules = vec![SmartFilterRule {
                    field: SmartFilterField::Email,
                    operator: SmartFilterOperator::IsEmpty,
                    value: String::new(),
                }];
            }
        });
        ui.add_space(6.0);
        ui.label("Smart Group Name");
        ui.text_edit_singleline(&mut state.smart_filter_draft.name);
        ui.horizontal(|ui| {
            ui.label("Match");
            ui.selectable_value(
                &mut state.smart_filter_draft.match_mode,
                MatchMode::All,
                "All rules",
            );
            ui.selectable_value(
                &mut state.smart_filter_draft.match_mode,
                MatchMode::Any,
                "Any rule",
            );
        });
        ui.separator();

        let mut remove_idx: Option<usize> = None;
        let rule_count = state.smart_filter_draft.rules.len();
        for (idx, rule) in state.smart_filter_draft.rules.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ComboBox::from_id_salt(format!("sf_field_{idx}"))
                    .selected_text(smart_filter_field_label(rule.field))
                    .show_ui(ui, |ui| {
                        for &field in ALL_SMART_FIELDS {
                            ui.selectable_value(
                                &mut rule.field,
                                field,
                                smart_filter_field_label(field),
                            );
                        }
                    });
                ComboBox::from_id_salt(format!("sf_op_{idx}"))
                    .selected_text(smart_filter_op_label(rule.operator))
                    .show_ui(ui, |ui| {
                        for &op in ALL_SMART_OPS {
                            ui.selectable_value(&mut rule.operator, op, smart_filter_op_label(op));
                        }
                    });
                if !matches!(
                    rule.operator,
                    SmartFilterOperator::IsEmpty | SmartFilterOperator::IsNotEmpty
                ) {
                    ui.add(TextEdit::singleline(&mut rule.value).desired_width(130.0));
                }
                if rule_count > 1 && ui.small_button("×").clicked() {
                    remove_idx = Some(idx);
                }
            });
        }
        if let Some(idx) = remove_idx {
            state.smart_filter_draft.rules.remove(idx);
        }
        if ui.button("+ Add Rule").clicked() {
            state.smart_filter_draft.rules.push(SmartFilterRule {
                field: SmartFilterField::Company,
                operator: SmartFilterOperator::Contains,
                value: String::new(),
            });
        }

        ui.separator();
        let can_save = !state.smart_filter_draft.name.trim().is_empty();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(can_save, egui::Button::new(catalog.tr("Save")))
                .on_disabled_hover_text("Enter a filter name")
                .clicked()
            {
                out.commands.push(Command::SaveSmartFilter {
                    filter: SmartFilter {
                        id: Uuid::new_v4().to_string(),
                        name: state.smart_filter_draft.name.trim().to_owned(),
                        match_mode: state.smart_filter_draft.match_mode,
                        rules: state.smart_filter_draft.rules.clone(),
                    },
                });
                state.smart_filter_draft = crate::state::SmartFilterDraft::default();
                out.close = true;
            }
            if ui.button("Cancel").clicked() {
                out.close = true;
            }
        });
    });
    if !open {
        out.close = true;
    }
}

enum PaletteItem {
    Command(&'static str, &'static str),
    Contact(Uuid, String),
}

fn execute_palette_item(item: &PaletteItem, state: &mut UiState, out: &mut ModalOutput) {
    match item {
        PaletteItem::Command(id, _) => {
            match *id {
                "dashboard" => out.navigate = Some(NavSection::Dashboard),
                "new" => out.open_inspector = Some(ContactDraft::new_empty()),
                "sync" => {
                    if state.accounts.is_empty() {
                        out.open_modal = Some(ActiveModal::AddAccount);
                    } else {
                        out.host_actions.push(HostAction::TriggerSync {
                            provider: None,
                            force: false,
                        });
                    }
                }
                "dry_run" => out.open_modal = Some(ActiveModal::DryRunPreview),
                "merge" => out.open_modal = Some(ActiveModal::MergeAndFix),
                "smart_fill" => out.open_modal = Some(ActiveModal::SmartFill),
                "import_file" => out.host_actions.push(HostAction::PickImportFile),
                "import_linkedin" => out.open_modal = Some(ActiveModal::LinkedInImport),
                "activity" => out.navigate = Some(NavSection::Activity),
                "trash" => out.navigate = Some(NavSection::Trash),
                "backups" => out.navigate = Some(NavSection::Backups),
                "sources" => out.navigate = Some(NavSection::SyncSources),
                "toggle_theme" => {
                    state.theme_mode = match state.theme_mode {
                        crate::theme::ThemeMode::Dark => crate::theme::ThemeMode::Light,
                        crate::theme::ThemeMode::Light | crate::theme::ThemeMode::Auto => {
                            crate::theme::ThemeMode::Dark
                        }
                    };
                }
                "help" => out.open_modal = Some(ActiveModal::Help),
                _ => {}
            }
            if !matches!(
                *id,
                "dry_run" | "merge" | "smart_fill" | "import_linkedin" | "help"
            ) && !(*id == "sync" && state.accounts.is_empty())
            {
                out.close = true;
            }
        }
        PaletteItem::Contact(cid, _) => {
            if let Some(c) = state.contacts.iter().find(|x| x.id == *cid) {
                out.open_inspector = Some(ContactDraft::from_contact(c));
                out.close = true;
            }
        }
    }
}

fn render_command_palette(
    ctx: &Context,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let mut open = true;
    let palette_title = catalog.tr("Command Palette");
    modal_window(palette_title, 440.0).show(ctx, |ui| {
        render_modal_header(ui, palette_title, &mut open, palette);
        let input = ui.add(
            TextEdit::singleline(&mut state.palette_query)
                .id(egui::Id::unique("cc_palette_input"))
                .hint_text("Type a command or contact name...")
                .desired_width(f32::INFINITY),
        );
        if state.focus_palette {
            input.request_focus();
            state.focus_palette = false;
        }
        if input.changed() {
            state.palette_selected_idx = 0;
        }

        let q = state.palette_query.trim().to_ascii_lowercase();
        const COMMANDS: &[(&str, &str)] = &[
            ("dashboard", "Open Dashboard"),
            ("new", "New Contact"),
            ("sync", "Sync Now"),
            ("merge", "Open Merge & Fix"),
            ("smart_fill", "Open Smart Fill"),
            ("import_file", "Import CSV / vCard..."),
            ("import_linkedin", "Import LinkedIn Connections..."),
            ("activity", "Open Activity Log"),
            ("trash", "Open 90-Day Trash"),
            ("backups", "Open Backups"),
            ("sources", "Open Sync Sources"),
            ("toggle_theme", "Toggle Light / Dark Theme"),
            ("help", "Keyboard Shortcuts"),
        ];
        let mut entries: Vec<PaletteItem> = COMMANDS
            .iter()
            .filter(|(_, label)| q.is_empty() || label.to_ascii_lowercase().contains(&q))
            .map(|&(id, label)| PaletteItem::Command(id, label))
            .collect();

        if !q.is_empty() {
            for c in state
                .contacts
                .iter()
                .filter(|c| {
                    contact_display_name(c).to_ascii_lowercase().contains(&q)
                        || c.emails
                            .iter()
                            .any(|e| e.email.to_ascii_lowercase().contains(&q))
                })
                .take(5)
            {
                let name = contact_display_name(c);
                let email = c.emails.first().map(|e| e.email.as_str()).unwrap_or("");
                let label = if email.is_empty() {
                    format!("Contact: {name}")
                } else {
                    format!("Contact: {name} ({email})")
                };
                entries.push(PaletteItem::Contact(c.id, label));
            }
        }

        let (down, up, enter) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::Enter),
            )
        });
        if !entries.is_empty() {
            if down {
                state.palette_selected_idx = (state.palette_selected_idx + 1) % entries.len();
            } else if up {
                state.palette_selected_idx = state
                    .palette_selected_idx
                    .checked_sub(1)
                    .unwrap_or(entries.len() - 1);
            } else {
                state.palette_selected_idx = state.palette_selected_idx.min(entries.len() - 1);
            }
            if enter {
                execute_palette_item(&entries[state.palette_selected_idx], state, out);
                return;
            }
        }

        ui.add_space(6.0);
        if entries.is_empty() {
            ui.label(
                RichText::new("No matching commands or contacts.")
                    .small()
                    .color(palette.text_muted),
            );
        } else {
            for (idx, item) in entries.iter().enumerate() {
                let selected = idx == state.palette_selected_idx;
                let label = match item {
                    PaletteItem::Command(_, l) => *l,
                    PaletteItem::Contact(_, l) => l.as_str(),
                };
                let fill = if selected {
                    palette.accent_soft
                } else {
                    egui::Color32::TRANSPARENT
                };
                let fg = if selected {
                    palette.accent_text
                } else {
                    palette.text
                };
                if ui
                    .add_sized(
                        [ui.available_width(), 28.0],
                        egui::Button::new(RichText::new(label).color(fg))
                            .fill(fill)
                            .stroke(egui::Stroke::NONE),
                    )
                    .clicked()
                {
                    execute_palette_item(item, state, out);
                }
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("↑/↓ to navigate · Enter to run · Esc to close")
                    .small()
                    .color(palette.text_muted),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Close (Esc)").clicked() {
                    out.close = true;
                }
            });
        });
    });
    if !open {
        out.close = true;
    }
}

fn render_yahoo_auth_fields(
    ui: &mut Ui,
    draft: &mut crate::state::AccountDraft,
    palette: &ThemePalette,
) {
    ui.label(
        RichText::new(
            "Sign in with your Yahoo email and a one-time Yahoo App Password \
             (generated in Yahoo Account Security → Manage App Passwords).",
        )
        .small()
        .color(palette.text_muted),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new("Yahoo Email")
            .small()
            .color(palette.text_muted),
    );
    ui.add(
        TextEdit::singleline(&mut draft.apple_id)
            .hint_text("you@yahoo.com")
            .desired_width(f32::INFINITY),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new("Yahoo App Password")
            .small()
            .color(palette.text_muted),
    );
    ui.add(
        TextEdit::singleline(&mut draft.app_password)
            .hint_text("xxxx xxxx xxxx xxxx")
            .password(true)
            .desired_width(f32::INFINITY),
    );
}

fn render_nextcloud_auth_fields(
    ui: &mut Ui,
    draft: &mut crate::state::AccountDraft,
    palette: &ThemePalette,
) {
    ui.label(
        RichText::new("Nextcloud Server URL")
            .small()
            .color(palette.text_muted),
    );
    ui.add(
        TextEdit::singleline(&mut draft.carddav_server_url)
            .hint_text("https://cloud.example.com")
            .desired_width(f32::INFINITY),
    );
    if !draft.show_advanced {
        ui.add_space(4.0);
        ui.label(
            RichText::new(
                "Click Sign in with Nextcloud to authorize in your browser — no manual password needed.",
            )
            .small()
            .color(palette.text_muted),
        );
        return;
    }
    ui.add_space(4.0);
    ui.label(
        RichText::new("Username / Email")
            .small()
            .color(palette.text_muted),
    );
    ui.add(
        TextEdit::singleline(&mut draft.apple_id)
            .hint_text("you@example.com")
            .desired_width(f32::INFINITY),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new("App Password")
            .small()
            .color(palette.text_muted),
    );
    ui.add(
        TextEdit::singleline(&mut draft.app_password)
            .hint_text("Optional manual app password")
            .password(true)
            .desired_width(f32::INFINITY),
    );
}

fn render_carddav_auth_fields(
    ui: &mut Ui,
    draft: &mut crate::state::AccountDraft,
    palette: &ThemePalette,
) {
    let presets = contactscraft_engine::CardDavPreset::generic_presets();
    let current = contactscraft_engine::CardDavPreset::from_slug(Some(&draft.carddav_preset));
    ui.label(
        RichText::new("Choose your email provider or enter a custom CardDAV server URL.")
            .small()
            .color(palette.text_muted),
    );
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(5.0, 5.0);
        for preset in presets {
            let selected = current == preset;
            if ui
                .selectable_label(selected, preset.display_name())
                .clicked()
            {
                draft.carddav_preset = preset.slug().to_owned();
                if !preset.default_base_url().is_empty() {
                    draft.carddav_server_url = preset.default_base_url().to_owned();
                } else {
                    draft.carddav_server_url.clear();
                }
            }
        }
    });
    ui.add_space(6.0);
    ui.label(
        RichText::new("Server URL")
            .small()
            .color(palette.text_muted),
    );
    ui.add(
        TextEdit::singleline(&mut draft.carddav_server_url)
            .hint_text("https://contacts.example.com")
            .desired_width(f32::INFINITY),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new("Username / Email")
            .small()
            .color(palette.text_muted),
    );
    ui.add(
        TextEdit::singleline(&mut draft.apple_id)
            .hint_text("you@example.com")
            .desired_width(f32::INFINITY),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new("Password / App Password")
            .small()
            .color(palette.text_muted),
    );
    ui.add(
        TextEdit::singleline(&mut draft.app_password)
            .hint_text("App password or server password")
            .password(true)
            .desired_width(f32::INFINITY),
    );
}

fn render_icloud_auth_fields(
    ui: &mut Ui,
    draft: &mut crate::state::AccountDraft,
    palette: &ThemePalette,
) {
    ui.label(
        RichText::new("Connect with your Apple ID and a 16-character App-Specific Password.")
            .small()
            .color(palette.text_muted),
    );
    ui.add_space(4.0);
    ui.label(RichText::new("Apple ID").small().color(palette.text_muted));
    ui.add(
        TextEdit::singleline(&mut draft.apple_id)
            .hint_text("you@icloud.com")
            .desired_width(f32::INFINITY),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new("App-Specific Password")
            .small()
            .color(palette.text_muted),
    );
    ui.add(
        TextEdit::singleline(&mut draft.app_password)
            .hint_text("xxxx-xxxx-xxxx-xxxx")
            .password(true)
            .desired_width(f32::INFINITY),
    );
}

fn render_oauth_summary(
    ui: &mut Ui,
    state: &mut UiState,
    is_m365: bool,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(if is_m365 {
                "Sign in with your Microsoft account in your browser."
            } else {
                "Sign in with your Google account in your browser."
            })
            .small()
            .color(palette.text_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Setup Guide").clicked() {
                state.help_tab = HelpTab::ConnectingAccounts;
                out.open_modal = Some(ActiveModal::Help);
            }
        });
    });
}

fn render_oauth_cred_fields(
    ui: &mut Ui,
    draft: &mut crate::state::AccountDraft,
    is_m365: bool,
    palette: &ThemePalette,
) {
    if is_m365 {
        ui.label(
            RichText::new("Application (Client) ID")
                .small()
                .color(palette.text_muted),
        );
        ui.add(
            TextEdit::singleline(&mut draft.oauth_client_id)
                .hint_text("xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx")
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);
        ui.label(RichText::new("Tenant ID").small().color(palette.text_muted));
        ui.add(
            TextEdit::singleline(&mut draft.oauth_tenant_id)
                .hint_text("common")
                .desired_width(f32::INFINITY),
        );
    } else {
        ui.label(
            RichText::new("OAuth Client ID")
                .small()
                .color(palette.text_muted),
        );
        ui.add(
            TextEdit::singleline(&mut draft.oauth_client_id)
                .hint_text("xxxx.apps.googleusercontent.com")
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new("Client Secret (optional)")
                .small()
                .color(palette.text_muted),
        );
        ui.add(
            TextEdit::singleline(&mut draft.oauth_client_secret)
                .password(true)
                .desired_width(f32::INFINITY),
        );
    }
    ui.add_space(4.0);
    ui.label(
        RichText::new("Manual Access Token (optional)")
            .small()
            .color(palette.text_muted),
    );
    ui.add(
        TextEdit::singleline(&mut draft.manual_access_token)
            .hint_text("Paste an existing bearer token only if skipping browser sign-in")
            .password(true)
            .desired_width(f32::INFINITY),
    );
}

fn render_advanced_account_section(
    ui: &mut Ui,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
) {
    ui.add_space(6.0);
    let expanded = state.account_draft.show_advanced;
    let width = ui.available_width();
    let (rect, header_resp) = ui.allocate_exact_size(egui::vec2(width, 32.0), egui::Sense::click());
    let bg = if header_resp.hovered() {
        palette.hover
    } else {
        palette.panel
    };
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(8),
        bg,
        egui::Stroke::new(1.0, palette.border),
        egui::StrokeKind::Inside,
    );
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 17.0, rect.center().y),
        egui::Vec2::splat(13.0),
    );
    paint_ui_icon_in_rect(
        ui,
        icon_rect,
        if expanded {
            UiIcon::ChevronDown
        } else {
            UiIcon::ChevronRight
        },
        palette.text_muted,
    );
    ui.painter().text(
        egui::pos2(icon_rect.right() + 7.0, rect.center().y),
        Align2::LEFT_CENTER,
        "Advanced Settings",
        semibold_font(12.0),
        palette.text,
    );
    let summary = format!(
        "{} · {}",
        sync_direction_label(state.account_draft.sync_direction, catalog),
        account_profile_label(state.account_draft.account_profile)
    );
    ui.painter().text(
        egui::pos2(rect.right() - 10.0, rect.center().y),
        Align2::RIGHT_CENTER,
        summary,
        egui::FontId::proportional(11.0),
        palette.text_muted,
    );
    header_resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, expanded, "Advanced Settings")
    });
    if header_resp.clicked() {
        state.account_draft.show_advanced = !state.account_draft.show_advanced;
    }

    if !state.account_draft.show_advanced {
        return;
    }

    ui.add_space(6.0);
    subtle_card_frame(palette).show(ui, |ui| {
        if let Some(notice) = &state.account_draft.advanced_notice {
            ui.label(RichText::new(notice).small().color(palette.warn));
            ui.add_space(4.0);
        }

        ui.label(
            RichText::new("Account Name")
                .small()
                .color(palette.text_muted),
        );
        ui.add(
            TextEdit::singleline(&mut state.account_draft.name)
                .hint_text("e.g., Personal Google or Work iCloud")
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ComboBox::from_id_salt("add_acc_prof")
                .selected_text(format!(
                    "Profile: {}",
                    account_profile_label(state.account_draft.account_profile)
                ))
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut state.account_draft.account_profile,
                        AccountProfile::All,
                        "All",
                    );
                    ui.selectable_value(
                        &mut state.account_draft.account_profile,
                        AccountProfile::Work,
                        "Work",
                    );
                    ui.selectable_value(
                        &mut state.account_draft.account_profile,
                        AccountProfile::Personal,
                        "Personal",
                    );
                });
        });

        let draft = &mut state.account_draft;
        match draft.provider {
            ProviderKind::Google => {
                ui.add_space(6.0);
                render_oauth_cred_fields(ui, draft, false, palette);
            }
            ProviderKind::M365 => {
                ui.add_space(6.0);
                render_oauth_cred_fields(ui, draft, true, palette);
            }
            ProviderKind::ICloud
            | ProviderKind::Yahoo
            | ProviderKind::Nextcloud
            | ProviderKind::CardDav
            | ProviderKind::MacOs
            | ProviderKind::Local => {}
        }
    });
}

fn make_account_config(id: String, draft: &crate::state::AccountDraft) -> AccountConfig {
    AccountConfig {
        id,
        name: draft.name.trim().to_owned(),
        provider: draft.provider,
        enabled: true,
        sync_direction: draft.sync_direction,
        auto_sync_minutes: draft.auto_sync_minutes,
        account_profile: draft.account_profile,
        scoped_groups: Vec::new(),
        account_email: matches!(
            draft.provider,
            ProviderKind::ICloud
                | ProviderKind::Yahoo
                | ProviderKind::Nextcloud
                | ProviderKind::CardDav
        )
        .then(|| draft.apple_id.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned),
        server_url: matches!(
            draft.provider,
            ProviderKind::Nextcloud | ProviderKind::CardDav
        )
        .then(|| draft.carddav_server_url.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned),
        carddav_preset: if draft.provider == ProviderKind::Nextcloud {
            Some("nextcloud".to_owned())
        } else {
            matches!(draft.provider, ProviderKind::CardDav)
                .then(|| draft.carddav_preset.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        },
        last_error: None,
    }
}

fn push_manual_credentials(
    account_id: &str,
    draft: &crate::state::AccountDraft,
    out: &mut ModalOutput,
) {
    match draft.provider {
        ProviderKind::ICloud
        | ProviderKind::Yahoo
        | ProviderKind::Nextcloud
        | ProviderKind::CardDav => {
            if !draft.apple_id.trim().is_empty() && !draft.app_password.trim().is_empty() {
                out.commands.push(Command::SaveAccountCredentials {
                    account_id: account_id.to_owned(),
                    credentials: ProviderCredentials::AppPassword {
                        apple_id: draft.apple_id.trim().to_owned(),
                        app_password: draft.app_password.trim().to_owned(),
                    },
                });
            }
        }
        ProviderKind::Google | ProviderKind::M365 => {
            if !draft.manual_access_token.trim().is_empty() {
                let tenant_id = (draft.provider == ProviderKind::M365)
                    .then(|| draft.oauth_tenant_id.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let client_secret = draft.resolved_oauth_client_secret(draft.provider);
                out.commands.push(Command::SaveAccountCredentials {
                    account_id: account_id.to_owned(),
                    credentials: ProviderCredentials::OAuth2 {
                        client_id: draft.oauth_client_id.trim().to_owned(),
                        client_secret,
                        tenant_id,
                        access_token: draft.manual_access_token.trim().to_owned(),
                        refresh_token: None,
                        expires_at: None,
                        email: None,
                    },
                });
            }
        }
        ProviderKind::MacOs => {
            out.commands.push(Command::SaveAccountCredentials {
                account_id: account_id.to_owned(),
                credentials: ProviderCredentials::LocalOs,
            });
        }
        ProviderKind::Local => {}
    }
}

fn render_provider_cards(
    ui: &mut Ui,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
) {
    ui.label(
        RichText::new("CHOOSE PROVIDER")
            .font(semibold_font(10.0))
            .color(palette.text_muted),
    );
    ui.add_space(4.0);
    let macos_connected = state
        .accounts
        .iter()
        .any(|a| a.provider == ProviderKind::MacOs);
    let choices = [
        (
            0usize,
            ProviderKind::Google,
            catalog.tr("Google Contacts"),
            "Gmail & Google Contacts",
            "OAuth",
        ),
        (
            1usize,
            ProviderKind::M365,
            catalog.tr("Microsoft 365"),
            "Outlook.com & Microsoft 365",
            "OAuth",
        ),
        (
            0usize,
            ProviderKind::ICloud,
            catalog.tr("Apple iCloud"),
            "iCloud Contacts & Lists",
            "iCloud",
        ),
        (
            1usize,
            ProviderKind::Yahoo,
            catalog.tr("Yahoo"),
            "Yahoo Mail & Contacts",
            "App Password",
        ),
        (
            0usize,
            ProviderKind::Nextcloud,
            catalog.tr("Nextcloud"),
            "Self-hosted Nextcloud Contacts",
            "1-Click",
        ),
        (
            1usize,
            ProviderKind::MacOs,
            catalog.tr("Local macOS Contacts"),
            "This Mac's Contacts app",
            if macos_connected {
                "Connected"
            } else {
                "1-Click"
            },
        ),
    ];
    ui.columns(2, |cols| {
        for (col_idx, kind, title, hint, tag) in choices {
            let fill = palette.panel;
            let stroke = egui::Stroke::new(1.0, palette.border);
            let resp = egui::Frame::NONE
                .fill(fill)
                .stroke(stroke)
                .corner_radius(egui::CornerRadius::same(10))
                .inner_margin(egui::Margin::same(11))
                .show(&mut cols[col_idx], |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        paint_provider_icon(ui, kind, 26.0, palette);
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        pill_badge(
                                            ui,
                                            tag,
                                            palette.text_muted,
                                            palette.control,
                                            palette.border,
                                        );
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(title)
                                                            .font(semibold_font(12.5))
                                                            .color(palette.text),
                                                    )
                                                    .truncate(),
                                                );
                                            },
                                        );
                                    },
                                );
                            });
                            ui.add(
                                egui::Label::new(
                                    RichText::new(hint).small().color(palette.text_muted),
                                )
                                .truncate(),
                            );
                        });
                    });
                })
                .response;
            let card_resp = resp.interact(egui::Sense::click());
            if card_resp.hovered() {
                cols[col_idx].painter().rect_stroke(
                    resp.rect,
                    egui::CornerRadius::same(10),
                    egui::Stroke::new(1.2, palette.accent),
                    egui::StrokeKind::Inside,
                );
            }
            card_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
            if card_resp.clicked() {
                state.account_draft.set_provider(kind);
                state.account_draft.step = 1;
            }
            cols[col_idx].add_space(6.0);
        }
    });
    // Full-width secondary option for generic CardDAV servers.
    let other_resp = egui::Frame::NONE
        .fill(palette.panel)
        .stroke(egui::Stroke::new(1.0, palette.border))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(11, 9))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                paint_provider_icon(ui, ProviderKind::CardDav, 24.0, palette);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(catalog.tr("Other Email / Server"))
                            .font(semibold_font(12.5))
                            .color(palette.text),
                    );
                    ui.label(
                        RichText::new("Fastmail, Infomaniak, Mailbox.org, Posteo, Custom")
                            .small()
                            .color(palette.text_muted),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    pill_badge(
                        ui,
                        "CardDAV",
                        palette.text_muted,
                        palette.control,
                        palette.border,
                    );
                });
            });
        })
        .response;
    let other_click = other_resp.interact(egui::Sense::click());
    if other_click.hovered() {
        ui.painter().rect_stroke(
            other_resp.rect,
            egui::CornerRadius::same(10),
            egui::Stroke::new(1.2, palette.accent),
            egui::StrokeKind::Inside,
        );
    }
    other_click.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, "Other Email / Server")
    });
    if other_click.clicked() {
        state.account_draft.set_provider(ProviderKind::CardDav);
        state.account_draft.step = 1;
    }
}

fn render_add_account_modal(
    ctx: &Context,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let mut open = true;
    if state.account_draft.step == 0 {
        modal_window("Add Sync Source", 580.0).show(ctx, |ui| {
            render_modal_header(ui, "Add Sync Source", &mut open, palette);
            ui.label(
                RichText::new(
                    "Choose where your contacts live — credentials stay local on your device.",
                )
                .small()
                .color(palette.text_muted),
            );
            ui.add_space(10.0);
            render_provider_cards(ui, state, catalog, palette);
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        state.account_draft.clear_secrets();
                        out.close = true;
                    }
                });
            });
        });
    } else {
        let provider = state.account_draft.provider;
        let provider_label = if provider == ProviderKind::CardDav {
            "Other Email / Server"
        } else {
            crate::state::AccountDraft::default_name_for(provider)
        };
        let title = format!("Connect {provider_label}");
        let max_body_h = (ctx.content_rect().height() - 180.0).clamp(220.0, 480.0);
        modal_window("Add Sync Source", 520.0).show(ctx, |ui| {
            render_modal_header(ui, &title, &mut open, palette);
            ScrollArea::vertical()
                .max_height(max_body_h)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    // Compact provider header strip.
                    ui.horizontal(|ui| {
                        paint_provider_icon(ui, provider, 24.0, palette);
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(provider_label)
                                    .font(semibold_font(13.0))
                                    .color(palette.text),
                            );
                            let sub = match provider {
                                ProviderKind::Google => {
                                    "Gmail & Google Contacts via browser sign-in"
                                }
                                ProviderKind::M365 => {
                                    "Outlook.com & Microsoft 365 via browser sign-in"
                                }
                                ProviderKind::ICloud => {
                                    "iCloud Contacts & Lists via App-Specific Password"
                                }
                                ProviderKind::Yahoo => "Yahoo Mail & Contacts via App Password",
                                ProviderKind::Nextcloud => {
                                    "Self-hosted Nextcloud via 1-click browser login"
                                }
                                ProviderKind::MacOs => "Sync directly with this Mac's Contacts app",
                                ProviderKind::CardDav => {
                                    "Fastmail, Infomaniak, Mailbox.org, Posteo, Custom"
                                }
                                ProviderKind::Local => "Local ContactsCraft storage",
                            };
                            ui.label(RichText::new(sub).small().color(palette.text_muted));
                        });
                    });
                    ui.add_space(8.0);

                    subtle_card_frame(palette).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        match provider {
                            ProviderKind::ICloud => {
                                render_icloud_auth_fields(ui, &mut state.account_draft, palette);
                            }
                            ProviderKind::Yahoo => {
                                render_yahoo_auth_fields(ui, &mut state.account_draft, palette);
                            }
                            ProviderKind::Nextcloud => {
                                render_nextcloud_auth_fields(ui, &mut state.account_draft, palette);
                            }
                            ProviderKind::CardDav => {
                                render_carddav_auth_fields(ui, &mut state.account_draft, palette);
                            }
                            ProviderKind::Google => {
                                render_oauth_summary(ui, state, false, palette, out);
                            }
                            ProviderKind::M365 => {
                                render_oauth_summary(ui, state, true, palette, out);
                            }
                            ProviderKind::MacOs => {
                                ui.label(
                                    RichText::new(
                                        "Sync directly with this Mac's Contacts app. Accounts \
                                         already connected above are skipped automatically.",
                                    )
                                    .small()
                                    .color(palette.text_muted),
                                );
                            }
                            ProviderKind::Local => {}
                        }
                    });

                    render_add_direction_cards(
                        ui,
                        &mut state.account_draft.sync_direction,
                        palette,
                    );
                    render_advanced_account_section(ui, state, catalog, palette);
                    ui.add_space(4.0);
                });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            render_add_account_footer(ui, state, catalog, palette, out);
        });
    }
    if !open {
        state.account_draft.clear_secrets();
        out.close = true;
    }
}

fn render_add_direction_cards(ui: &mut Ui, direction: &mut SyncDirection, palette: &ThemePalette) {
    ui.add_space(6.0);
    ui.label(
        RichText::new("SYNC DIRECTION")
            .font(semibold_font(10.0))
            .color(palette.text_muted),
    );
    ui.add_space(4.0);
    let modes = [
        (SyncDirection::TwoWay, "Two-Way", "Keep both sides in sync"),
        (
            SyncDirection::PullOnly,
            "Download Only",
            "Pull into ContactsCraft",
        ),
        (
            SyncDirection::PushOnly,
            "Upload Only",
            "Push from ContactsCraft",
        ),
    ];
    ui.columns(3, |cols| {
        for (idx, (mode, title, hint)) in modes.into_iter().enumerate() {
            let selected = *direction == mode;
            let fill = if selected {
                palette.accent_soft
            } else {
                palette.panel
            };
            let stroke = if selected {
                egui::Stroke::new(1.5, palette.accent)
            } else {
                egui::Stroke::new(1.0, palette.border)
            };
            let resp = egui::Frame::NONE
                .fill(fill)
                .stroke(stroke)
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(&mut cols[idx], |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                        ui.label(RichText::new(title).font(semibold_font(12.0)).color(
                            if selected {
                                palette.accent_text
                            } else {
                                palette.text
                            },
                        ));
                        ui.add_space(2.0);
                        ui.label(RichText::new(hint).small().color(palette.text_muted));
                    });
                })
                .response
                .interact(egui::Sense::click());
            resp.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, true, selected, title)
            });
            if resp.clicked() {
                *direction = mode;
            }
        }
    });
}

fn unique_account_name(base: &str, provider: ProviderKind, existing: &[AccountConfig]) -> String {
    let exists = |candidate: &str| {
        let lower = candidate.trim().to_ascii_lowercase();
        existing
            .iter()
            .any(|a| a.provider == provider && a.name.trim().to_ascii_lowercase() == lower)
    };
    if !exists(base) {
        return base.to_owned();
    }
    for n in 2..=99 {
        let candidate = format!("{base} {n}");
        if !exists(&candidate) {
            return candidate;
        }
    }
    format!("{base} {}", &Uuid::new_v4().to_string()[..4])
}

fn render_add_account_footer(
    ui: &mut Ui,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let default_name = crate::state::AccountDraft::default_name_for(state.account_draft.provider);
    let raw_name = state.account_draft.name.trim();
    let is_custom_name = !raw_name.is_empty() && raw_name != default_name;
    let resolved_name = if is_custom_name {
        raw_name.to_owned()
    } else if matches!(
        state.account_draft.provider,
        ProviderKind::ICloud | ProviderKind::Yahoo
    ) && !state.account_draft.apple_id.trim().is_empty()
    {
        let label = if state.account_draft.provider == ProviderKind::Yahoo {
            "Yahoo"
        } else {
            "Apple iCloud"
        };
        unique_account_name(
            &format!("{label} ({})", state.account_draft.apple_id.trim()),
            state.account_draft.provider,
            &state.accounts,
        )
    } else if state.account_draft.provider == ProviderKind::CardDav {
        let preset = contactscraft_engine::CardDavPreset::from_slug(Some(
            &state.account_draft.carddav_preset,
        ));
        let base = if !state.account_draft.apple_id.trim().is_empty() {
            format!(
                "{} ({})",
                preset.display_name(),
                state.account_draft.apple_id.trim()
            )
        } else {
            preset.display_name().to_owned()
        };
        unique_account_name(&base, state.account_draft.provider, &state.accounts)
    } else {
        unique_account_name(default_name, state.account_draft.provider, &state.accounts)
    };
    let is_oauth = matches!(
        state.account_draft.provider,
        ProviderKind::Google | ProviderKind::M365
    );
    let is_nextcloud_login = state.account_draft.provider == ProviderKind::Nextcloud
        && !state.account_draft.show_advanced;
    let is_app_password = matches!(
        state.account_draft.provider,
        ProviderKind::ICloud
            | ProviderKind::Yahoo
            | ProviderKind::Nextcloud
            | ProviderKind::CardDav
    ) && !is_nextcloud_login;
    let has_nextcloud_url = !state.account_draft.carddav_server_url.trim().is_empty();
    let has_app_password_creds = !state.account_draft.apple_id.trim().is_empty()
        && !state.account_draft.app_password.trim().is_empty()
        && (!matches!(
            state.account_draft.provider,
            ProviderKind::Nextcloud | ProviderKind::CardDav
        ) || !state.account_draft.carddav_server_url.trim().is_empty());
    let duplicate_singleton = matches!(
        state.account_draft.provider,
        ProviderKind::MacOs | ProviderKind::Local
    ) && state
        .accounts
        .iter()
        .any(|a| a.provider == state.account_draft.provider);
    let normalized_name = resolved_name.to_ascii_lowercase();
    let duplicate_name = is_custom_name
        && state.accounts.iter().any(|a| {
            a.provider == state.account_draft.provider
                && a.name.trim().to_ascii_lowercase() == normalized_name
        });
    let provider_at_cap = matches!(
        state.account_draft.provider,
        ProviderKind::Google
            | ProviderKind::ICloud
            | ProviderKind::M365
            | ProviderKind::Yahoo
            | ProviderKind::Nextcloud
            | ProviderKind::CardDav
    ) && state
        .accounts
        .iter()
        .filter(|a| a.provider == state.account_draft.provider)
        .count()
        >= contactscraft_engine::MAX_ACCOUNTS_PER_PROVIDER;
    let blocked = duplicate_singleton || duplicate_name || provider_at_cap;

    let (hint, is_warn) = if duplicate_singleton {
        (
            Some(
                "Local macOS Contacts is already connected. Edit or remove the existing source instead."
                    .to_owned(),
            ),
            true,
        )
    } else if duplicate_name {
        (
            Some(format!(
                "A source named \"{resolved_name}\" already exists for this provider. Open Advanced Settings to set a unique name."
            )),
            true,
        )
    } else if provider_at_cap {
        (
            Some(format!(
                "Maximum of {} accounts reached for this provider.",
                contactscraft_engine::MAX_ACCOUNTS_PER_PROVIDER
            )),
            true,
        )
    } else if is_nextcloud_login && !has_nextcloud_url {
        (
            Some("Enter your Nextcloud server URL (e.g. https://cloud.example.com).".to_owned()),
            false,
        )
    } else if is_app_password && !has_app_password_creds {
        let msg = match state.account_draft.provider {
            ProviderKind::Yahoo => "Enter both your Yahoo email and Yahoo App Password.",
            ProviderKind::CardDav => "Enter the server URL, username/email, and password.",
            _ => "Enter both your Apple ID and 16-character App-Specific Password.",
        };
        (Some(msg.to_owned()), false)
    } else {
        (None, false)
    };
    if let Some(msg) = hint {
        ui.label(RichText::new(msg).small().color(if is_warn {
            palette.warn
        } else {
            palette.text_muted
        }));
        ui.add_space(4.0);
    }

    ui.horizontal(|ui| {
        if ui.button("← Back").clicked() {
            state.account_draft.clear_secrets();
            state.account_draft.step = 0;
        }
        if is_oauth && state.account_draft.show_advanced {
            ui.add_enabled_ui(!blocked, |ui| {
                if ui.button("Add Manually").clicked() {
                    let id = format!(
                        "{}-{}",
                        state.account_draft.provider.as_key(),
                        &Uuid::new_v4().to_string()[..8]
                    );
                    state.account_draft.name = resolved_name.clone();
                    let account = make_account_config(id.clone(), &state.account_draft);
                    out.commands.push(Command::AddAccount { account });
                    push_manual_credentials(&id, &state.account_draft, out);
                    state.account_draft = crate::state::AccountDraft::default();
                    out.close = true;
                }
            });
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if is_oauth {
                let oauth_label = match state.account_draft.provider {
                    ProviderKind::Google => "Sign in with Google",
                    ProviderKind::M365 => "Sign in with Microsoft",
                    _ => catalog.tr("Add & Sign in with Browser"),
                };
                ui.add_enabled_ui(!blocked, |ui| {
                    if primary_button(ui, oauth_label, palette).clicked() {
                        if state.account_draft.oauth_client_id.trim().is_empty() {
                            state.account_draft.show_advanced = true;
                            state.account_draft.advanced_notice = Some(
                                "Enter your OAuth Client ID below to launch browser sign-in (see Setup Guide)."
                                    .to_owned(),
                            );
                        } else {
                            let id = format!(
                                "{}-{}",
                                state.account_draft.provider.as_key(),
                                &Uuid::new_v4().to_string()[..8]
                            );
                            state.account_draft.name = resolved_name.clone();
                            let account = make_account_config(id.clone(), &state.account_draft);
                            let client_secret = state
                                .account_draft
                                .resolved_oauth_client_secret(state.account_draft.provider);
                            let tenant_id = (state.account_draft.provider == ProviderKind::M365)
                                .then(|| state.account_draft.oauth_tenant_id.trim())
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned);
                            out.commands.push(Command::AddAccount { account });
                            out.host_actions.push(HostAction::StartBrowserOAuth {
                                account_id: id,
                                provider: state.account_draft.provider,
                                client_id: state.account_draft.oauth_client_id.trim().to_owned(),
                                client_secret,
                                tenant_id,
                            });
                            state.account_draft = crate::state::AccountDraft::default();
                            out.close = true;
                        }
                    }
                });
            } else if is_nextcloud_login {
                ui.add_enabled_ui(!blocked && has_nextcloud_url, |ui| {
                    if primary_button(ui, "Sign in with Nextcloud", palette).clicked() {
                        let id = format!(
                            "{}-{}",
                            state.account_draft.provider.as_key(),
                            &Uuid::new_v4().to_string()[..8]
                        );
                        state.account_draft.name = resolved_name.clone();
                        let server_url = state.account_draft.carddav_server_url.trim().to_owned();
                        let account = make_account_config(id.clone(), &state.account_draft);
                        out.commands.push(Command::AddAccount { account });
                        out.host_actions.push(HostAction::StartNextcloudLogin {
                            account_id: id,
                            server_url,
                        });
                        state.account_draft = crate::state::AccountDraft::default();
                        out.close = true;
                    }
                });
            } else {
                let add_label = if state.account_draft.provider == ProviderKind::MacOs {
                    "Connect Local macOS Contacts"
                } else {
                    "Connect Source"
                };
                let can_add_direct = !blocked && (!is_app_password || has_app_password_creds);
                ui.add_enabled_ui(can_add_direct, |ui| {
                    if primary_button(ui, add_label, palette).clicked() {
                        let id = format!(
                            "{}-{}",
                            state.account_draft.provider.as_key(),
                            &Uuid::new_v4().to_string()[..8]
                        );
                        state.account_draft.name = resolved_name.clone();
                        let account = make_account_config(id.clone(), &state.account_draft);
                        out.commands.push(Command::AddAccount { account });
                        push_manual_credentials(&id, &state.account_draft, out);
                        state.account_draft = crate::state::AccountDraft::default();
                        out.close = true;
                    }
                });
            }

            if ui.button("Cancel").clicked() {
                state.account_draft.clear_secrets();
                out.close = true;
            }
        });
    });
}

fn render_edit_credentials_modal(
    ctx: &Context,
    state: &mut UiState,
    account_id: &str,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let Some(account) = state.accounts.iter().find(|a| a.id == account_id).cloned() else {
        out.close = true;
        return;
    };
    let is_oauth = matches!(account.provider, ProviderKind::Google | ProviderKind::M365);
    let mut open = true;
    let edit_creds_title = format!("Sign in — {}", account.name);
    modal_window(edit_creds_title.as_str(), 460.0).show(ctx, |ui| {
        render_modal_header(ui, &edit_creds_title, &mut open, palette);
        subtle_card_frame(palette).show(ui, |ui| match account.provider {
            ProviderKind::ICloud => {
                render_icloud_auth_fields(ui, &mut state.account_draft, palette);
            }
            ProviderKind::Yahoo => {
                render_yahoo_auth_fields(ui, &mut state.account_draft, palette);
            }
            ProviderKind::Nextcloud => {
                render_nextcloud_auth_fields(ui, &mut state.account_draft, palette);
            }
            ProviderKind::CardDav => {
                render_carddav_auth_fields(ui, &mut state.account_draft, palette);
            }
            ProviderKind::Google => {
                render_oauth_summary(ui, state, false, palette, out);
                ui.add_space(4.0);
                render_oauth_cred_fields(ui, &mut state.account_draft, false, palette);
            }
            ProviderKind::M365 => {
                render_oauth_summary(ui, state, true, palette, out);
                ui.add_space(4.0);
                render_oauth_cred_fields(ui, &mut state.account_draft, true, palette);
            }
            _ => {
                ui.label("No manual credentials required for this source.");
            }
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if is_oauth {
                let can_browser = !state.account_draft.oauth_client_id.trim().is_empty()
                    && state.oauth_in_progress.is_none();
                ui.add_enabled_ui(can_browser, |ui| {
                    if primary_button(ui, catalog.tr("Sign in with Browser"), palette).clicked() {
                        let client_secret = state
                            .account_draft
                            .resolved_oauth_client_secret(account.provider);
                        let tenant_id = (account.provider == ProviderKind::M365)
                            .then(|| state.account_draft.oauth_tenant_id.trim())
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        out.host_actions.push(HostAction::StartBrowserOAuth {
                            account_id: account.id.clone(),
                            provider: account.provider,
                            client_id: state.account_draft.oauth_client_id.trim().to_owned(),
                            client_secret,
                            tenant_id,
                        });
                        state.account_draft.clear_secrets();
                        out.close = true;
                    }
                });
                let has_manual = !state.account_draft.manual_access_token.trim().is_empty();
                ui.add_enabled_ui(has_manual, |ui| {
                    if ui.button("Save Manual Token").clicked() {
                        push_manual_credentials(&account.id, &state.account_draft, out);
                        state.account_draft.clear_secrets();
                        out.close = true;
                    }
                });
            } else if account.provider == ProviderKind::Nextcloud
                || (account.provider == ProviderKind::CardDav
                    && account.carddav_preset.as_deref() == Some("nextcloud"))
            {
                let effective_url = if !state.account_draft.carddav_server_url.trim().is_empty() {
                    state.account_draft.carddav_server_url.trim().to_owned()
                } else {
                    account.server_url.clone().unwrap_or_default()
                };
                let can_login =
                    !effective_url.trim().is_empty() && state.oauth_in_progress.is_none();
                ui.add_enabled_ui(can_login, |ui| {
                    if primary_button(ui, "Sign in with Nextcloud", palette).clicked() {
                        if account.server_url.as_deref() != Some(effective_url.trim()) {
                            let mut updated = account.clone();
                            updated.server_url = Some(effective_url.trim().to_owned());
                            out.commands
                                .push(Command::UpdateAccount { account: updated });
                        }
                        out.host_actions.push(HostAction::StartNextcloudLogin {
                            account_id: account.id.clone(),
                            server_url: effective_url.trim().to_owned(),
                        });
                        state.account_draft.clear_secrets();
                        out.close = true;
                    }
                });
            } else if matches!(
                account.provider,
                ProviderKind::ICloud | ProviderKind::Yahoo | ProviderKind::CardDav
            ) {
                let can_save = !state.account_draft.apple_id.trim().is_empty()
                    && !state.account_draft.app_password.trim().is_empty()
                    && (account.provider != ProviderKind::CardDav
                        || !state.account_draft.carddav_server_url.trim().is_empty());
                ui.add_enabled_ui(can_save, |ui| {
                    if primary_button(ui, "Save Credentials", palette).clicked() {
                        let new_email = state.account_draft.apple_id.trim();
                        let new_url = state.account_draft.carddav_server_url.trim();
                        let new_preset = (account.provider == ProviderKind::CardDav)
                            .then(|| state.account_draft.carddav_preset.trim())
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        let url_changed =
                            !new_url.is_empty() && account.server_url.as_deref() != Some(new_url);
                        let email_changed = account.account_email.as_deref() != Some(new_email);
                        let preset_changed =
                            new_preset.is_some() && account.carddav_preset != new_preset;
                        if url_changed || email_changed || preset_changed {
                            let mut updated = account.clone();
                            updated.account_email = Some(new_email.to_owned());
                            if !new_url.is_empty() {
                                updated.server_url = Some(new_url.to_owned());
                            }
                            if let Some(p) = new_preset {
                                updated.carddav_preset = Some(p);
                            }
                            out.commands
                                .push(Command::UpdateAccount { account: updated });
                        }
                        push_manual_credentials(&account.id, &state.account_draft, out);
                        state.account_draft.clear_secrets();
                        out.close = true;
                    }
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Cancel").clicked() {
                    state.account_draft.clear_secrets();
                    out.close = true;
                }
            });
        });
    });
    if !open {
        state.account_draft.clear_secrets();
        out.close = true;
    }
}

fn affected_push_accounts_for_contacts(state: &UiState, ids: &[Uuid]) -> Vec<String> {
    let selected: std::collections::HashSet<Uuid> = ids.iter().copied().collect();
    let mut accounts = Vec::new();
    for acc in &state.accounts {
        if !acc.enabled || !acc.sync_direction.pushes() {
            continue;
        }
        let id_lower = acc.id.to_ascii_lowercase();
        let pkey = acc.provider.as_key();
        let linked = state.contacts.iter().any(|c| {
            selected.contains(&c.id)
                && c.links
                    .keys()
                    .any(|k| k.eq_ignore_ascii_case(&id_lower) || k.eq_ignore_ascii_case(pkey))
        });
        if linked {
            accounts.push(acc.name.clone());
        }
    }
    if accounts.len() > 1
        || (!accounts.is_empty()
            && (ids.len() > MASS_DELETE_THRESHOLD || matches!(state.nav, NavSection::Source(_))))
    {
        accounts
    } else {
        Vec::new()
    }
}

fn render_confirm_modal(
    ctx: &Context,
    state: &mut UiState,
    action: &ConfirmAction,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let (title, summary, cta_label, is_danger, needs_mass_guard) = match action {
        ConfirmAction::EmptyTrash { count } => (
            "Empty 90-Day Trash?",
            format!("Permanently delete all {count} trashed contact(s)? This cannot be undone."),
            "Empty Trash Permanently".to_owned(),
            true,
            false,
        ),
        ConfirmAction::PurgeContact { name, .. } => (
            "Delete Contact Permanently?",
            format!("Permanently remove \"{name}\" from Trash? This cannot be undone."),
            "Delete Permanently".to_owned(),
            true,
            false,
        ),
        ConfirmAction::RemoveAccount { name, .. } => (
            "Remove Sync Source?",
            format!(
                "Disconnect \"{name}\"? Your local contacts in ContactsCraft will remain intact, \
                 but future syncs with this source will stop."
            ),
            "Remove Source".to_owned(),
            true,
            false,
        ),
        ConfirmAction::DeleteGroup { name, .. } => (
            "Delete Group?",
            format!("Delete group \"{name}\"? Contacts in this group will not be deleted."),
            "Delete Group".to_owned(),
            true,
            false,
        ),
        ConfirmAction::DeleteSmartFilter { name, .. } => (
            "Delete Smart Filter?",
            format!("Remove saved Smart Filter \"{name}\"?"),
            "Delete Filter".to_owned(),
            true,
            false,
        ),
        ConfirmAction::RestoreBackup {
            filename,
            push_to_cloud,
            ..
        } => (
            if *push_to_cloud {
                "Restore Backup & Push to Cloud?"
            } else {
                "Restore Backup Locally?"
            },
            if *push_to_cloud {
                format!(
                    "Restore snapshot \"{filename}\" and mark restored contacts to push outward \
                     on the next cloud sync?"
                )
            } else {
                format!("Restore snapshot \"{filename}\" into your local hub only?")
            },
            if *push_to_cloud {
                "Restore & Push to Cloud".to_owned()
            } else {
                "Restore Locally".to_owned()
            },
            *push_to_cloud,
            false,
        ),
        ConfirmAction::BulkDelete { ids } => {
            let over_guard = ids.len() > MASS_DELETE_THRESHOLD;
            (
                if over_guard {
                    "Mass-Deletion Guard Triggered"
                } else {
                    "Move Selected Contacts to Trash?"
                },
                if over_guard {
                    format!(
                        "You selected {} contacts, which exceeds the safety threshold of {}. \
                         A pre-delete .vcf backup will be created and contacts remain recoverable \
                         in 90-Day Trash.",
                        ids.len(),
                        MASS_DELETE_THRESHOLD
                    )
                } else {
                    format!(
                        "Move {} selected contact(s) to 90-Day Trash? A pre-delete .vcf backup \
                         will be created automatically.",
                        ids.len()
                    )
                },
                format!("Move {} to Trash", ids.len()),
                true,
                over_guard,
            )
        }
        ConfirmAction::MergeSelected { ids } => (
            "Merge Selected Contacts?",
            format!(
                "Merge {} selected contacts into one record? A pre-merge .vcf snapshot will be \
                 created automatically.",
                ids.len()
            ),
            format!("Merge {} Contacts", ids.len()),
            false,
            false,
        ),
    };

    let affected_push_accounts: Vec<String> = match action {
        ConfirmAction::BulkDelete { ids } => affected_push_accounts_for_contacts(state, ids),
        _ => Vec::new(),
    };

    let mut open = true;
    let modal_width = if !affected_push_accounts.is_empty() {
        480.0
    } else {
        420.0
    };
    modal_window(title, modal_width).show(ctx, |ui| {
        render_modal_header(ui, title, &mut open, palette);
        ui.label(RichText::new(summary).color(palette.text));
        if !affected_push_accounts.is_empty() {
            ui.add_space(8.0);
            egui::Frame::NONE
                .fill(palette.warn_soft)
                .stroke(egui::Stroke::new(1.0, palette.warn))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Connected accounts affected ({}): {}",
                            affected_push_accounts.len(),
                            affected_push_accounts.join(", ")
                        ))
                        .small()
                        .strong()
                        .color(palette.text),
                    );
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(
                            "Deleting these contacts will remove them from all listed Two-Way \
                             accounts on your next sync. To unlink a single account without \
                             deleting contacts elsewhere, use Sync Sources → Remove Account.",
                        )
                        .small()
                        .color(palette.text_muted),
                    );
                });
        }
        if needs_mass_guard {
            ui.add_space(8.0);
            ui.checkbox(
                &mut state.confirm_override_checked,
                "I understand — override mass-deletion guard (> 25 contacts)",
            );
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_confirm = !needs_mass_guard || state.confirm_override_checked;
                ui.add_enabled_ui(can_confirm, |ui| {
                    let clicked = if is_danger {
                        danger_button(ui, &cta_label, palette).clicked()
                    } else {
                        primary_button(ui, &cta_label, palette).clicked()
                    };
                    if clicked {
                        execute_confirm_action(state, action, out);
                        state.confirm_override_checked = false;
                        out.close = true;
                    }
                });
                if ui.button("Cancel").clicked() {
                    state.confirm_override_checked = false;
                    out.close = true;
                }
            });
        });
    });
    if !open {
        state.confirm_override_checked = false;
        out.close = true;
    }
}

fn execute_confirm_action(state: &mut UiState, action: &ConfirmAction, out: &mut ModalOutput) {
    match action {
        ConfirmAction::EmptyTrash { .. } => {
            out.commands.push(Command::PurgeTrash { contact_id: None });
        }
        ConfirmAction::PurgeContact { id, .. } => {
            out.commands.push(Command::PurgeTrash {
                contact_id: Some(*id),
            });
        }
        ConfirmAction::RemoveAccount { id, .. } => {
            if let Some(acc) = state.accounts.iter().find(|a| a.id == *id)
                && (acc.provider == ProviderKind::Nextcloud
                    || acc.carddav_preset.as_deref() == Some("nextcloud"))
                && let Some(server_url) = acc
                    .server_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                out.host_actions.push(HostAction::RevokeNextcloudAndRemove {
                    account_id: id.clone(),
                    server_url: server_url.to_owned(),
                });
            } else {
                out.commands.push(Command::RemoveAccount { id: id.clone() });
            }
        }
        ConfirmAction::DeleteGroup { id, .. } => {
            if state.nav == NavSection::Group(*id) {
                state.nav = NavSection::AllContacts;
            }
            out.commands.push(Command::DeleteGroup { id: *id });
        }
        ConfirmAction::DeleteSmartFilter { id, .. } => {
            if state.nav == NavSection::SmartFilter(id.clone()) {
                state.nav = NavSection::AllContacts;
                state.filter_match_ids = None;
            }
            out.commands
                .push(Command::DeleteSmartFilter { id: id.clone() });
        }
        ConfirmAction::RestoreBackup {
            provider,
            filename,
            push_to_cloud,
        } => {
            out.commands.push(Command::RestoreBackup {
                provider: *provider,
                filename: filename.clone(),
                push_to_cloud: *push_to_cloud,
            });
        }
        ConfirmAction::BulkDelete { ids } => {
            let force = ids.len() > MASS_DELETE_THRESHOLD;
            out.commands.push(Command::BulkDeleteContacts {
                contact_ids: ids.clone(),
                force,
            });
            state.selected_ids.clear();
        }
        ConfirmAction::MergeSelected { ids } => {
            out.commands.push(Command::MergeContacts {
                contact_ids: ids.clone(),
                primary_id: None,
                overrides: None,
            });
            state.selected_ids.clear();
        }
    }
}

fn render_linkedin_import_modal(
    ctx: &Context,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let mut open = true;
    let linkedin_title = catalog.tr("Import LinkedIn Connections");
    modal_window(linkedin_title, 540.0)
        .show(ctx, |ui| {
            render_modal_header(ui, linkedin_title, &mut open, palette);
            ui.horizontal(|ui| {
                pill_badge(
                    ui,
                    "in",
                    egui::Color32::WHITE,
                    egui::Color32::from_rgb(10, 102, 194),
                    palette.border,
                );
                ui.label(
                    RichText::new("Bring your LinkedIn connections in safely via official CSV export")
                        .small()
                        .color(palette.text_muted),
                );
            });
            ui.add_space(8.0);

            egui::Frame::NONE
                .fill(palette.good_soft)
                .stroke(egui::Stroke::new(1.0, palette.border))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(
                        RichText::new("Why official CSV export?")
                            .font(semibold_font(12.0))
                            .color(palette.good),
                    );
                    ui.label(
                        RichText::new(
                            "ContactsCraft never scrapes LinkedIn or asks for your LinkedIn password. \
                             LinkedIn's official archive exports Connections.csv with names, companies, \
                             positions, and shared emails—automatically deduplicated on import with a \
                             pre-import backup.",
                        )
                        .small()
                        .color(palette.text),
                    );
                });
            ui.add_space(8.0);

            subtle_card_frame(palette).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("HOW TO EXPORT CONNECTIONS.CSV (~10 MINUTES)")
                        .font(semibold_font(10.5))
                        .color(palette.text_muted),
                );
                ui.add_space(4.0);
                for (num, text) in [
                    ("1.", "Go to linkedin.com and click your profile photo → Me."),
                    ("2.", "Select Settings & Privacy from the menu."),
                    ("3.", "In the left sidebar, click Data Privacy."),
                    ("4.", "Click Get a copy of your data."),
                    (
                        "5.",
                        "Check Connections, then click Request archive. LinkedIn emails a download link with Connections.csv.",
                    ),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(num)
                                .font(semibold_font(11.5))
                                .color(palette.accent_text),
                        );
                        ui.label(RichText::new(text).small().color(palette.text));
                    });
                }
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if primary_button(ui, "Select Connections.csv...", palette).clicked() {
                    out.host_actions.push(HostAction::PickImportFile);
                    out.close = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        out.close = true;
                    }
                });
            });
        });
    if !open {
        out.close = true;
    }
}

fn render_help_modal(
    ctx: &Context,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let mut open = true;
    let help_title = catalog.tr("Help & Documentation");
    modal_window(help_title, 700.0)
        .default_height(520.0)
        .show(ctx, |ui| {
            render_modal_header(ui, help_title, &mut open, palette);
            ui.label(
                RichText::new("Sync modes, local hub architecture, cloud setup checklists, safety & shortcuts")
                    .small()
                    .color(palette.text_muted),
            );
            ui.add_space(6.0);

            ui.horizontal_wrapped(|ui| {
                let tabs = [
                    (HelpTab::HowSyncWorks, catalog.tr("How Sync Works")),
                    (HelpTab::ConnectingAccounts, catalog.tr("Accounts")),
                    (HelpTab::SafetyAndShortcuts, catalog.tr("Safety & Shortcuts")),
                    (HelpTab::About, catalog.tr("About")),
                    (HelpTab::Sponsor, catalog.tr("♥ Sponsor")),
                ];
                for (tab, label) in tabs {
                    let selected = state.help_tab == tab;
                    if craft_tab_button(ui, label, selected, palette).clicked() {
                        state.help_tab = tab;
                    }
                }
            });
            ui.separator();

            ScrollArea::vertical()
                .max_height(390.0)
                .show(ui, |ui| match state.help_tab {
                    HelpTab::HowSyncWorks => render_help_sync_tab(ui, palette),
                    HelpTab::ConnectingAccounts => render_help_cloud_tab(ui, catalog, palette, out),
                    HelpTab::SafetyAndShortcuts => render_help_safety_tab(ui, ctx, catalog, palette),
                    HelpTab::About => render_help_about_tab(ui, ctx, state, catalog, palette, out),
                    HelpTab::Sponsor => render_help_sponsor_tab(ui, ctx, catalog, palette),
                });

            ui.separator();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("ContactsCraft v{}", env!("CARGO_PKG_VERSION")))
                        .small()
                        .color(palette.text_muted),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        out.close = true;
                    }
                });
            });
        });
    if !open {
        out.close = true;
    }
}

fn help_section_card(ui: &mut Ui, title: &str, body: &str, palette: &ThemePalette) {
    subtle_card_frame(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new(title)
                .font(semibold_font(12.5))
                .color(palette.text),
        );
        ui.add_space(2.0);
        ui.label(RichText::new(body).small().color(palette.text_muted));
    });
    ui.add_space(6.0);
}

fn render_help_sync_tab(ui: &mut Ui, palette: &ThemePalette) {
    help_section_card(
        ui,
        "Local-First SQLite Hub Architecture",
        "Your contacts live locally in a WAL-mode SQLite database on this device. Cloud accounts \
         connect through this hub using 3-way baseline content hashes so offline edits stay safe \
         and no provider can silently overwrite unrelated local fields.",
        palette,
    );

    ui.columns(3, |cols| {
        subtle_card_frame(palette).show(&mut cols[0], |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new("Two-Way Sync")
                    .font(semibold_font(12.0))
                    .color(palette.text),
            );
            ui.label(
                RichText::new(
                    "Mirrors edits between this hub and the provider with conflict checks.",
                )
                .small()
                .color(palette.text_muted),
            );
        });
        subtle_card_frame(palette).show(&mut cols[1], |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new("Download Only")
                    .font(semibold_font(12.0))
                    .color(palette.text),
            );
            ui.label(
                RichText::new(
                    "Imports from the provider without changing or deleting remote cards.",
                )
                .small()
                .color(palette.text_muted),
            );
        });
        subtle_card_frame(palette).show(&mut cols[2], |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new("Upload Only")
                    .font(semibold_font(12.0))
                    .color(palette.text),
            );
            ui.label(
                RichText::new("Pushes clean hub edits outward without pulling changes back.")
                    .small()
                    .color(palette.text_muted),
            );
        });
    });
    ui.add_space(6.0);

    help_section_card(
        ui,
        "Import, Export & Smart Fill",
        "Use Import / Export in the top bar to import CSV, vCard (.vcf), or LinkedIn \
         Connections.csv files (preserving LinkedIn profile URLs and Connected On notes, with \
         automatic duplicate skipping on re-import), export unified CSV or .vcf archives, or run \
         Smart Fill to parse pasted email signatures into new contacts.",
        palette,
    );

    help_section_card(
        ui,
        "Smart Duplicate & Loop Protection",
        "ContactsCraft tracks each remote record's ETag and normalized content hash after every \
         sync. Unchanged records are never overwritten, and photo hashes prevent re-upload loops.",
        palette,
    );

    card_frame(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Direct Cloud Connectors vs. Local macOS Contacts")
                    .font(semibold_font(12.5))
                    .color(palette.text),
            );
            pill_badge(
                ui,
                "macOS",
                palette.accent_text,
                palette.accent_soft,
                palette.border,
            );
        });
        ui.add_space(6.0);
        egui::Grid::new("cc_help_compare_grid")
            .num_columns(3)
            .spacing([14.0, 6.0])
            .striped(true)
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Capability")
                        .font(semibold_font(11.0))
                        .color(palette.text_muted),
                );
                ui.label(
                    RichText::new("Direct Cloud (Recommended)")
                        .font(semibold_font(11.0))
                        .color(palette.text_muted),
                );
                ui.label(
                    RichText::new("Local macOS Contacts")
                        .font(semibold_font(11.0))
                        .color(palette.text_muted),
                );
                ui.end_row();
                let rows = [
                    (
                        "Best Used For",
                        "Full two-way sync across Google, M365, and iCloud CardDAV.",
                        "Zero-setup iCloud / On My Mac cards or IT-restricted accounts.",
                    ),
                    (
                        "Google & Exchange",
                        "Full two-way sync, ETags, and delta tokens.",
                        "Read-only fallback; skipped when direct cloud sync is enabled.",
                    ),
                    (
                        "Groups & Labels",
                        "Native Google Labels, M365 Categories, iCloud groups.",
                        "Native iCloud & On My Mac groups only.",
                    ),
                    (
                        "Photos & Limits",
                        "High-res sync (iCloud <= 135 KB, M365 <= 512×512 JPEG).",
                        "Native Contacts.framework thumbnail & image limits.",
                    ),
                ];
                for (cap, cloud, mac) in rows {
                    ui.label(RichText::new(cap).font(semibold_font(11.5)));
                    ui.label(RichText::new(cloud).small().color(palette.text_muted));
                    ui.label(RichText::new(mac).small().color(palette.text_muted));
                    ui.end_row();
                }
            });
    });
}

fn render_help_cloud_tab(
    ui: &mut Ui,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    help_section_card(
        ui,
        "1. Apple iCloud CardDAV",
        "Sign in at account.apple.com with Two-Factor Authentication enabled, create an \
         App-Specific Password under Sign-In and Security, then enter your Apple ID and that \
         16-character password in Sync Sources → Add Source.",
        palette,
    );
    help_section_card(
        ui,
        "2. Google Contacts",
        "Select Google Contacts, choose your sync direction, and click Sign in with Google to \
         authenticate in your browser. Open Advanced Settings to customize the account name, \
         profile scope, OAuth Client ID, or manual access token. Up to 5 Google accounts are supported.",
        palette,
    );
    help_section_card(
        ui,
        "3. Microsoft 365 / Outlook.com",
        "Select Microsoft 365, choose your sync direction, and click Sign in with Microsoft to \
         authenticate in your browser. Open Advanced Settings to customize the account name, \
         profile scope, Entra Client ID, or Tenant ID (default: common).",
        palette,
    );
    help_section_card(
        ui,
        "4. Local macOS Contacts",
        "Select Local macOS Contacts and allow Contacts access in System Settings → Privacy & \
         Security → Contacts. Mirrored Google, Exchange, and iCloud containers are automatically \
         skipped whenever direct cloud connectors are enabled.",
        palette,
    );
    if primary_button(ui, catalog.tr("Open Sync Sources"), palette).clicked() {
        out.navigate = Some(NavSection::SyncSources);
        out.close = true;
    }
}

fn render_help_safety_tab(ui: &mut Ui, ctx: &Context, catalog: &Catalog, palette: &ThemePalette) {
    ui.columns(2, |cols| {
        subtle_card_frame(palette).show(&mut cols[0], |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("90-Day Trash Retention").font(semibold_font(12.0)).color(palette.text));
            ui.label(
                RichText::new("Deleted contacts remain recoverable for 90 days before purge.")
                    .small()
                    .color(palette.text_muted),
            );
        });
        subtle_card_frame(palette).show(&mut cols[1], |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("Mass-Deletion Guard (> 25)").font(semibold_font(12.0)).color(palette.text));
            ui.label(
                RichText::new("Bulk deletes and sync deletions exceeding 25 contacts are blocked unless forced.")
                    .small()
                    .color(palette.text_muted),
            );
        });
    });
    ui.add_space(6.0);
    ui.columns(2, |cols| {
        subtle_card_frame(palette).show(&mut cols[0], |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new("Pre-Action .vcf Snapshots")
                    .font(semibold_font(12.0))
                    .color(palette.text),
            );
            ui.label(
                RichText::new(
                    "Automatic snapshots are created before sync, merge, bulk delete, and import.",
                )
                .small()
                .color(palette.text_muted),
            );
        });
        subtle_card_frame(palette).show(&mut cols[1], |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new("Profile Isolation")
                    .font(semibold_font(12.0))
                    .color(palette.text),
            );
            ui.label(
                RichText::new(
                    "Tag contacts as Shared, Work, or Personal to isolate accounts cleanly.",
                )
                .small()
                .color(palette.text_muted),
            );
        });
    });
    ui.add_space(10.0);

    help_section_card(
        ui,
        "Merge, Bulk Edit & Inline Editing",
        "Open Duplicates to compare records side-by-side and choose which field values to keep \
         before merging. Select multiple rows in the contact table to run Bulk Edit (company, \
         title, profile, pin, or groups), or double-click any cell to edit inline.",
        palette,
    );
    ui.add_space(4.0);

    const SHORTCUTS: &[(&str, &str)] = &[
        ("Cmd/Ctrl + K", "Open Command Palette"),
        ("/", "Focus search box"),
        ("N", "Create new contact"),
        ("S", "Trigger sync"),
        ("J / ↓", "Move focus to next contact"),
        ("K / ↑", "Move focus to previous contact"),
        ("Enter", "Open focused contact in Inspector"),
        (
            "Double-Click",
            "Inline edit Name, Company, Title, Email, Phone, or City",
        ),
        ("?", "Toggle Help & Documentation"),
        ("Esc", "Cancel inline edit, close modal, or close Inspector"),
    ];
    card_frame(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new("Keyboard Shortcuts")
                .font(semibold_font(13.0))
                .color(palette.text),
        );
        ui.add_space(6.0);
        egui::Grid::new("cc_shortcuts_grid")
            .num_columns(2)
            .spacing([20.0, 6.0])
            .show(ui, |ui| {
                for &(key, desc) in SHORTCUTS {
                    pill_badge(
                        ui,
                        key,
                        palette.accent_text,
                        palette.accent_soft,
                        palette.border,
                    );
                    ui.label(RichText::new(desc).small().color(palette.text));
                    ui.end_row();
                }
            });
    });

    ui.add_space(10.0);
    render_help_mcp_card(ui, ctx, catalog, palette);
}

fn build_mcp_config_snippet() -> String {
    let (cmd, read_root, write_root) = match std::env::consts::OS {
        "macos" => (
            "/Applications/ContactsCraft.app/Contents/MacOS/contactscraft-cli",
            "/Users/YOUR_USERNAME/ContactsCraft-Import",
            "/Users/YOUR_USERNAME/ContactsCraft-Export",
        ),
        "windows" => (
            "C:\\\\Program Files\\\\ContactsCraft\\\\contactscraft-cli.exe",
            "C:\\\\Users\\\\YOUR_USERNAME\\\\ContactsCraft-Import",
            "C:\\\\Users\\\\YOUR_USERNAME\\\\ContactsCraft-Export",
        ),
        _ => (
            "/path/to/contactscraft-cli",
            "/home/YOUR_USERNAME/ContactsCraft-Import",
            "/home/YOUR_USERNAME/ContactsCraft-Export",
        ),
    };
    format!(
        "{{\n  \"mcpServers\": {{\n    \"contactscraft\": {{\n      \"command\": \"{cmd}\",\n      \"args\": [\n        \"mcp\",\n        \"--automation-read-root\", \"{read_root}\",\n        \"--automation-write-root\", \"{write_root}\"\n      ]\n    }}\n  }}\n}}"
    )
}

fn render_help_mcp_card(ui: &mut Ui, ctx: &Context, catalog: &Catalog, palette: &ThemePalette) {
    let snippet = build_mcp_config_snippet();
    card_frame(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(catalog.tr("AI & Automation (MCP Server)"))
                    .font(semibold_font(13.0))
                    .color(palette.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(catalog.tr("Setup Guide")).clicked() {
                    ctx.open_url(egui::OpenUrl::new_tab(
                        "https://github.com/TheronSmash/ContactsCraft/blob/main/docs/MCP.md",
                    ));
                }
                if ui.button(catalog.tr("Copy MCP Config")).clicked() {
                    ctx.copy_text(snippet.clone());
                }
            });
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(
                "Connect Claude Desktop, Cursor, VS Code, or Antigravity to your local hub over stdio with 40 sandboxed tools. Both --automation-read-root and --automation-write-root are required.",
            )
            .small()
            .color(palette.text_muted),
        );
        ui.add_space(6.0);
        egui::Frame::NONE
            .fill(palette.bg)
            .stroke(egui::Stroke::new(1.0, palette.border))
            .corner_radius(egui::CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new(&snippet)
                        .font(egui::FontId::monospace(11.0))
                        .color(palette.text),
                );
            });
    });
}

const GITHUB_SPONSORS_URL: &str = "https://github.com/sponsors/TheronSmash";
const GITHUB_REPO_URL: &str = "https://github.com/TheronSmash/ContactsCraft";
const WEBSITE_URL: &str = "https://contactscraft.app";

fn display_platform_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
}

fn render_help_sponsor_tab(ui: &mut Ui, ctx: &Context, catalog: &Catalog, palette: &ThemePalette) {
    card_frame(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(catalog.tr("Support ContactsCraft"))
                    .font(semibold_font(15.0))
                    .color(palette.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if crate::theme::sponsor_pill_button(ui, catalog.tr("Sponsor on GitHub"))
                    .on_hover_text(GITHUB_SPONSORS_URL)
                    .clicked()
                {
                    ctx.open_url(egui::OpenUrl::new_tab(GITHUB_SPONSORS_URL));
                }
            });
        });
        ui.add_space(6.0);
        ui.label(
            RichText::new(
                "ContactsCraft is 100% free, open-source, and local-first — with no subscriptions, \
                 no cloud relays, and no paywalled features.",
            )
            .color(palette.text),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(
                "One-time tips and monthly sponsorships on GitHub Sponsors directly support \
                 Apple Developer ID notarization, code signing, cross-platform builds, and ongoing maintenance.",
            )
            .small()
            .color(palette.text_muted),
        );
    });
    ui.add_space(8.0);
    subtle_card_frame(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new("OTHER WAYS TO HELP")
                .font(semibold_font(10.0))
                .color(palette.text_muted),
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(catalog.tr("Star on GitHub"))
                .on_hover_text(GITHUB_REPO_URL)
                .clicked()
            {
                ctx.open_url(egui::OpenUrl::new_tab(GITHUB_REPO_URL));
            }
            if ui
                .button(catalog.tr("Visit contactscraft.app"))
                .on_hover_text(WEBSITE_URL)
                .clicked()
            {
                ctx.open_url(egui::OpenUrl::new_tab(WEBSITE_URL));
            }
        });
    });
}

fn render_help_about_tab(
    ui: &mut Ui,
    ctx: &Context,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    card_frame(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(format!("ContactsCraft v{}", env!("CARGO_PKG_VERSION")))
                        .font(semibold_font(15.0))
                        .color(palette.text),
                );
                ui.add_space(2.0);
                match &state.update_check {
                    crate::state::UpdateCheckState::Idle => {
                        ui.label(
                            RichText::new("Check GitHub Releases for newer versions.")
                                .small()
                                .color(palette.text_muted),
                        );
                    }
                    crate::state::UpdateCheckState::Checking => {
                        ui.label(
                            RichText::new("Checking for updates...")
                                .small()
                                .color(palette.accent_text),
                        );
                    }
                    crate::state::UpdateCheckState::UpToDate { latest } => {
                        ui.label(
                            RichText::new(format!("You're up to date ({latest})."))
                                .small()
                                .color(palette.good),
                        );
                    }
                    crate::state::UpdateCheckState::UpdateAvailable {
                        latest,
                        release_notes,
                        ..
                    } => {
                        ui.label(
                            RichText::new(format!("New version available: {latest}"))
                                .font(semibold_font(12.0))
                                .color(palette.accent_text),
                        );
                        if !release_notes.trim().is_empty() {
                            let preview: String =
                                release_notes.lines().take(2).collect::<Vec<_>>().join(" ");
                            ui.label(RichText::new(preview).small().color(palette.text_muted));
                        }
                    }
                    crate::state::UpdateCheckState::Downloading { latest, asset_name } => {
                        ui.label(
                            RichText::new(format!("Downloading {latest} ({asset_name})..."))
                                .small()
                                .color(palette.accent_text),
                        );
                    }
                    crate::state::UpdateCheckState::ReadyToInstall {
                        latest,
                        sha256_hex,
                        verified_checksum,
                        ..
                    } => {
                        let short_hash: String = sha256_hex.chars().take(12).collect();
                        let badge = if *verified_checksum {
                            "SHA-256 verified"
                        } else {
                            "downloaded"
                        };
                        ui.label(
                            RichText::new(format!(
                                "Update {latest} ready ({badge} · {short_hash}…)"
                            ))
                            .font(semibold_font(12.0))
                            .color(palette.good),
                        );
                    }
                    crate::state::UpdateCheckState::Failed(err) => {
                        ui.label(
                            RichText::new(format!("Update check failed: {err}"))
                                .small()
                                .color(palette.bad),
                        );
                    }
                }
            });
            ui.with_layout(
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| match &state.update_check {
                    crate::state::UpdateCheckState::UpdateAvailable {
                        latest,
                        url,
                        asset_name,
                        asset_url,
                        checksums_url,
                        ..
                    } => {
                        let release_url = url.clone();
                        if ui
                            .button(catalog.tr("Release Page"))
                            .on_hover_text(&release_url)
                            .clicked()
                        {
                            ctx.open_url(egui::OpenUrl::new_tab(release_url));
                        }
                        if let (Some(name), Some(dl_url)) = (asset_name, asset_url)
                            && primary_button(ui, catalog.tr("Download Update"), palette)
                                .on_hover_text(dl_url)
                                .clicked()
                        {
                            out.host_actions.push(HostAction::DownloadUpdate {
                                latest: latest.clone(),
                                asset_name: name.clone(),
                                asset_url: dl_url.clone(),
                                checksums_url: checksums_url.clone(),
                            });
                        }
                    }
                    crate::state::UpdateCheckState::Downloading { .. } => {
                        ui.add_enabled(false, egui::Button::new("Downloading..."));
                    }
                    crate::state::UpdateCheckState::ReadyToInstall { file_path, .. } => {
                        if primary_button(ui, catalog.tr("Open Installer"), palette)
                            .on_hover_text(file_path)
                            .clicked()
                        {
                            out.host_actions
                                .push(HostAction::OpenDownloadedUpdate(file_path.clone()));
                        }
                    }
                    crate::state::UpdateCheckState::Checking => {
                        ui.add_enabled(false, egui::Button::new("Checking..."));
                    }
                    _ => {
                        if ui.button(catalog.tr("Check for Updates")).clicked() {
                            out.host_actions.push(HostAction::CheckForUpdates);
                        }
                    }
                },
            );
        });
        ui.add_space(6.0);
        crate::icons::toggle_switch(
            ui,
            &mut state.auto_check_updates,
            catalog.tr("Automatically check for updates on startup"),
            palette,
        );
    });
    ui.add_space(8.0);

    ui.columns(2, |cols| {
        subtle_card_frame(palette).show(&mut cols[0], |ui| {
            ui.set_min_width(ui.available_width());
            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                ui.label(
                    RichText::new("PLATFORM")
                        .font(semibold_font(10.0))
                        .color(palette.text_muted),
                );
                ui.label(RichText::new(display_platform_name()).font(semibold_font(13.5)));
            });
        });
        subtle_card_frame(palette).show(&mut cols[1], |ui| {
            ui.set_min_width(ui.available_width());
            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                ui.label(
                    RichText::new("LICENSE")
                        .font(semibold_font(10.0))
                        .color(palette.text_muted),
                );
                ui.label(RichText::new("MIT / Apache-2.0").font(semibold_font(13.5)));
            });
        });
    });
    ui.add_space(8.0);
    help_section_card(
        ui,
        "Diagnostics Summary",
        &format!(
            "Storage: Local SQLite Hub · Connected Sources: {} · Contacts in Hub: {} · Backups: {}",
            state.accounts.len(),
            state.contacts.len(),
            state.backups.len()
        ),
        palette,
    );
    card_frame(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new("Runtime & folders")
                .font(semibold_font(12.5))
                .color(palette.text),
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Tray status")
                    .small()
                    .color(palette.text_muted),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(if state.runtime_info.tray_active {
                        "Active"
                    } else {
                        "Off"
                    })
                    .small()
                    .color(if state.runtime_info.tray_active {
                        palette.good
                    } else {
                        palette.text_muted
                    }),
                );
            });
        });
        if !state.runtime_info.data_dir.is_empty() {
            ui.add_space(4.0);
            ui.label(
                RichText::new("Data folder")
                    .small()
                    .color(palette.text_muted),
            );
            ui.label(
                RichText::new(&state.runtime_info.data_dir)
                    .small()
                    .color(palette.text),
            );
        }
        if !state.runtime_info.logs_dir.is_empty() {
            ui.add_space(4.0);
            ui.label(
                RichText::new("Logs folder")
                    .small()
                    .color(palette.text_muted),
            );
            ui.label(
                RichText::new(&state.runtime_info.logs_dir)
                    .small()
                    .color(palette.text),
            );
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Open data folder").clicked() {
                out.host_actions.push(HostAction::OpenDataFolder);
            }
            if ui.button("Open logs").clicked() {
                out.host_actions.push(HostAction::OpenLogsFolder);
            }
        });
    });
    ui.add_space(8.0);
    let label = if state.diagnostics_copied {
        "Copied Diagnostics!"
    } else {
        catalog.tr("Copy Diagnostics")
    };
    if ui.button(label).clicked() {
        let diag = format!(
            "ContactsCraft v{}\nPlatform: {}\nStorage Mode: Local SQLite Hub\nConnected Sources: {}\nContacts in Hub: {}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            state.accounts.len(),
            state.contacts.len()
        );
        ctx.copy_text(diag);
        state.diagnostics_copied = true;
    }
}

fn conflict_field_rows(
    local: &CanonicalContact,
    remote: &CanonicalContact,
) -> Vec<(&'static str, &'static str, String, String)> {
    let fmt_emails = |c: &CanonicalContact| {
        c.emails
            .iter()
            .map(|e| e.email.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let fmt_phones = |c: &CanonicalContact| {
        c.phones
            .iter()
            .map(|p| p.number.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let fmt_addrs = |c: &CanonicalContact| {
        c.addresses
            .iter()
            .map(|a| {
                [
                    a.street.as_deref().unwrap_or(""),
                    a.city.as_deref().unwrap_or(""),
                    a.country.as_deref().unwrap_or(""),
                ]
                .into_iter()
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>()
                .join(", ")
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let candidates = [
        (
            "first_name",
            "First Name",
            local.first_name.clone(),
            remote.first_name.clone(),
        ),
        (
            "last_name",
            "Last Name",
            local.last_name.clone(),
            remote.last_name.clone(),
        ),
        (
            "company",
            "Company",
            local.company.clone().unwrap_or_default(),
            remote.company.clone().unwrap_or_default(),
        ),
        (
            "title",
            "Job Title",
            local.title.clone().unwrap_or_default(),
            remote.title.clone().unwrap_or_default(),
        ),
        ("emails", "Emails", fmt_emails(local), fmt_emails(remote)),
        ("phones", "Phones", fmt_phones(local), fmt_phones(remote)),
        (
            "addresses",
            "Addresses",
            fmt_addrs(local),
            fmt_addrs(remote),
        ),
        (
            "birthday",
            "Birthday",
            local.birthday.clone().unwrap_or_default(),
            remote.birthday.clone().unwrap_or_default(),
        ),
        (
            "notes",
            "Notes",
            local.notes.clone().unwrap_or_default(),
            remote.notes.clone().unwrap_or_default(),
        ),
    ];
    candidates
        .into_iter()
        .filter(|(_, _, l, r)| l.trim() != r.trim())
        .collect()
}

fn build_field_by_field_contact(
    conflict: &SyncConflict,
    picks: &std::collections::BTreeMap<String, bool>,
) -> CanonicalContact {
    let mut merged = (*conflict.local_snapshot).clone();
    let r = &conflict.remote_snapshot;
    let pick_remote = |k: &str| picks.get(k).copied().unwrap_or(false);
    if pick_remote("first_name") {
        merged.first_name = r.first_name.clone();
    }
    if pick_remote("last_name") {
        merged.last_name = r.last_name.clone();
    }
    if pick_remote("company") {
        merged.company = r.company.clone();
    }
    if pick_remote("title") {
        merged.title = r.title.clone();
    }
    if pick_remote("emails") {
        merged.emails = r.emails.clone();
    }
    if pick_remote("phones") {
        merged.phones = r.phones.clone();
    }
    if pick_remote("addresses") {
        merged.addresses = r.addresses.clone();
    }
    if pick_remote("birthday") {
        merged.birthday = r.birthday.clone();
    }
    if pick_remote("notes") {
        merged.notes = r.notes.clone();
    }
    merged
}

fn render_conflict_resolution_modal(
    ctx: &Context,
    state: &mut UiState,
    selected_id: Option<&str>,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    Window::new("Resolve Sync Conflicts")
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .collapsible(false)
        .resizable(false)
        .fixed_size([720.0, 520.0])
        .frame(card_frame(palette))
        .show(ctx, |ui| {
            if state.conflicts.is_empty() {
                ui.label(
                    RichText::new("All sync conflicts are resolved.")
                        .font(semibold_font(14.0))
                        .color(palette.good),
                );
                ui.add_space(10.0);
                if primary_button(ui, "Close", palette).clicked() {
                    out.close = true;
                }
                return;
            }
            let active_idx = selected_id
                .and_then(|id| state.conflicts.iter().position(|c| c.id == id))
                .unwrap_or(0);
            let conflict = state.conflicts[active_idx].clone();
            let display_name = contact_display_name(&conflict.local_snapshot);

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{display_name} — {}",
                        conflict.account_name
                    ))
                    .font(semibold_font(14.5))
                    .color(palette.text),
                );
                pill_badge(
                    ui,
                    &format!("{} pending", state.conflicts.len()),
                    palette.bad,
                    palette.bad_soft,
                    palette.border,
                );
            });
            ui.label(
                RichText::new(format!(
                    "Detected {} · Choose Local, Remote, or pick field-by-field below.",
                    conflict.detected_at.format("%Y-%m-%d %H:%M UTC")
                ))
                .small()
                .color(palette.text_muted),
            );
            if state.conflicts.len() > 1 {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for (idx, c) in state.conflicts.iter().enumerate() {
                        let label = contact_display_name(&c.local_snapshot);
                        if craft_tab_button(ui, &label, idx == active_idx, palette).clicked() {
                            state.conflict_field_picks.clear();
                            out.open_modal = Some(ActiveModal::ConflictResolution(Some(c.id.clone())));
                        }
                    }
                });
            }
            ui.add_space(8.0);
            let rows = conflict_field_rows(&conflict.local_snapshot, &conflict.remote_snapshot);
            ScrollArea::vertical()
                .max_height(330.0)
                .show(ui, |ui| {
                    if rows.is_empty() {
                        ui.label(
                            RichText::new(
                                "Field values match; only the remote ETag/version changed. Choose Keep Local to push or Keep Remote to accept the remote baseline.",
                            )
                            .color(palette.text_muted),
                        );
                    }
                    for (key, label, local_val, remote_val) in &rows {
                        let use_remote = state
                            .conflict_field_picks
                            .get(*key)
                            .copied()
                            .unwrap_or(false);
                        subtle_card_frame(palette).show(ui, |ui| {
                            ui.label(
                                RichText::new(*label)
                                    .font(semibold_font(11.5))
                                    .color(palette.text_muted),
                            );
                            ui.add_space(4.0);
                            ui.columns(2, |cols| {
                                let l_text = if local_val.trim().is_empty() {
                                    "(empty)"
                                } else {
                                    local_val.as_str()
                                };
                                if cols[0]
                                    .selectable_label(!use_remote, format!("Local: {l_text}"))
                                    .clicked()
                                {
                                    state.conflict_field_picks.insert((*key).to_owned(), false);
                                }
                                let r_text = if remote_val.trim().is_empty() {
                                    "(empty)"
                                } else {
                                    remote_val.as_str()
                                };
                                if cols[1]
                                    .selectable_label(use_remote, format!("Remote: {r_text}"))
                                    .clicked()
                                {
                                    state.conflict_field_picks.insert((*key).to_owned(), true);
                                }
                            });
                        });
                        ui.add_space(6.0);
                    }
                });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Keep All Local").clicked() {
                    out.commands.push(Command::ResolveConflict {
                        conflict_id: conflict.id.clone(),
                        resolution: ConflictResolution::KeepLocal,
                    });
                    state.conflict_field_picks.clear();
                    if state.conflicts.len() <= 1 {
                        out.close = true;
                    }
                }
                if ui.button("Keep All Remote").clicked() {
                    out.commands.push(Command::ResolveConflict {
                        conflict_id: conflict.id.clone(),
                        resolution: ConflictResolution::KeepRemote,
                    });
                    state.conflict_field_picks.clear();
                    if state.conflicts.len() <= 1 {
                        out.close = true;
                    }
                }
                if !rows.is_empty()
                    && primary_button(ui, "Apply Selected Fields", palette).clicked()
                {
                    let custom =
                        build_field_by_field_contact(&conflict, &state.conflict_field_picks);
                    out.commands.push(Command::ResolveConflict {
                        conflict_id: conflict.id.clone(),
                        resolution: ConflictResolution::Custom {
                            contact: Box::new(custom),
                        },
                    });
                    state.conflict_field_picks.clear();
                    if state.conflicts.len() <= 1 {
                        out.close = true;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        out.close = true;
                    }
                });
            });
        });
}

fn render_first_run_wizard_modal(
    ctx: &Context,
    state: &mut UiState,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    Window::new("Welcome to ContactsCraft — First-Run Safety Setup")
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .collapsible(false)
        .resizable(false)
        .fixed_size([640.0, 440.0])
        .frame(card_frame(palette))
        .show(ctx, |ui| {
            let step = state.wizard_step.min(2);
            ui.horizontal(|ui| {
                for (idx, title) in [
                    (0u8, "1. Connect Account"),
                    (1u8, "2. Backup & Safe Pull"),
                    (2u8, "3. Choose Sync Mode"),
                ] {
                    if craft_tab_button(ui, title, step == idx, palette).clicked() {
                        state.wizard_step = idx;
                    }
                }
            });
            ui.add_space(10.0);

            match step {
                0 => render_wizard_step_connect(ui, state, palette, out),
                1 => render_wizard_step_backup_pull(ui, state, palette, out),
                _ => render_wizard_step_sync_mode(ui, state, palette, out),
            }
        });
}

fn render_wizard_step_connect(
    ui: &mut Ui,
    state: &mut UiState,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    ui.label(
        RichText::new("Start safely in Download-Only mode")
            .font(semibold_font(15.0))
            .color(palette.text),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new(
            "ContactsCraft runs 100% locally with zero cloud relays. Credentials stay in your OS Keychain, and new accounts default to Download Only so nothing in your cloud address books changes until you review them.",
        )
        .color(palette.text_muted),
    );
    ui.add_space(12.0);
    ui.horizontal_wrapped(|ui| {
        for (provider, label) in [
            (ProviderKind::Google, "Connect Google"),
            (ProviderKind::ICloud, "Connect Apple iCloud"),
            (ProviderKind::M365, "Connect Microsoft 365"),
            (ProviderKind::MacOs, "Connect Local macOS"),
        ] {
            if ui.button(label).clicked() {
                out.open_add_account = Some((provider, SyncDirection::PullOnly));
            }
        }
    });
    ui.add_space(12.0);
    if !state.accounts.is_empty() {
        subtle_card_frame(palette).show(ui, |ui| {
            ui.label(
                RichText::new(format!("Connected ({})", state.accounts.len()))
                    .font(semibold_font(12.0))
                    .color(palette.good),
            );
            for acc in &state.accounts {
                ui.label(
                    RichText::new(format!("• {} ({:?})", acc.name, acc.sync_direction))
                        .small()
                        .color(palette.text),
                );
            }
        });
    }
    ui.add_space(16.0);
    ui.separator();
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button("Skip Setup").clicked() {
            state.onboarding_completed = true;
            if state.last_seen_version.is_empty() {
                out.open_modal = Some(ActiveModal::SupportPrompt(
                    crate::state::SupportPromptReason::FirstInstall,
                ));
            } else {
                out.close = true;
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if primary_button(ui, "Next: Backup & Pull →", palette).clicked() {
                state.wizard_step = 1;
            }
        });
    });
}

fn render_wizard_step_backup_pull(
    ui: &mut Ui,
    state: &mut UiState,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    ui.label(
        RichText::new("Take an initial .vcf snapshot & preview your contacts")
            .font(semibold_font(15.0))
            .color(palette.text),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new(
            "Pulling in Download-Only mode saves a local .vcf backup and lets you inspect discovered contacts and duplicates before pushing any changes.",
        )
        .color(palette.text_muted),
    );
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        let can_pull = !state.accounts.is_empty() && !state.sync_running;
        ui.add_enabled_ui(can_pull, |ui| {
            if primary_button(ui, "Backup & Pull Now", palette).clicked() {
                out.commands.push(Command::CreateBackup {
                    provider: BackupProvider::Unified,
                    reason: BackupReason::Manual,
                });
                out.host_actions.push(HostAction::TriggerSync {
                    provider: None,
                    force: false,
                });
                state.wizard_initial_pull_done = true;
            }
        });
        if state.sync_running {
            ui.label(RichText::new("Syncing contacts...").color(palette.accent_text));
        }
    });
    ui.add_space(12.0);
    subtle_card_frame(palette).show(ui, |ui| {
        ui.columns(3, |cols| {
            cols[0].label(
                RichText::new(format!("{} Contacts", state.contacts.len()))
                    .font(semibold_font(14.0))
                    .color(palette.text),
            );
            cols[1].label(
                RichText::new(format!("{} Groups", state.groups.len()))
                    .font(semibold_font(14.0))
                    .color(palette.text),
            );
            cols[2].label(
                RichText::new(format!("{} Duplicates", state.duplicates.len()))
                    .font(semibold_font(14.0))
                    .color(palette.text),
            );
        });
    });
    ui.add_space(16.0);
    ui.separator();
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button("← Back").clicked() {
            state.wizard_step = 0;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if primary_button(ui, "Next: Choose Sync Mode →", palette).clicked() {
                state.wizard_step = 2;
            }
        });
    });
}

fn render_wizard_step_sync_mode(
    ui: &mut Ui,
    state: &mut UiState,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    ui.label(
        RichText::new("Choose when to enable Two-Way Sync")
            .font(semibold_font(15.0))
            .color(palette.text),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new(
            "You can keep any account in Download Only as long as you like, or opt into Two-Way Sync below once you're happy with your local contacts.",
        )
        .color(palette.text_muted),
    );
    ui.add_space(10.0);
    ScrollArea::vertical().max_height(210.0).show(ui, |ui| {
        if state.accounts.is_empty() {
            ui.label(
                RichText::new(
                    "No accounts connected yet. You can add one anytime from Sync Sources.",
                )
                .color(palette.text_muted),
            );
        }
        for acc in &state.accounts {
            subtle_card_frame(palette).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(&acc.name)
                            .font(semibold_font(12.5))
                            .color(palette.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let is_two_way = acc.sync_direction == SyncDirection::TwoWay;
                        if ui.selectable_label(is_two_way, "Two-Way Sync").clicked() && !is_two_way
                        {
                            let mut updated = acc.clone();
                            updated.sync_direction = SyncDirection::TwoWay;
                            out.commands
                                .push(Command::UpdateAccount { account: updated });
                        }
                        if ui.selectable_label(!is_two_way, "Download Only").clicked() && is_two_way
                        {
                            let mut updated = acc.clone();
                            updated.sync_direction = SyncDirection::PullOnly;
                            out.commands
                                .push(Command::UpdateAccount { account: updated });
                        }
                    });
                });
            });
            ui.add_space(4.0);
        }
    });
    ui.add_space(12.0);
    ui.separator();
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button("← Back").clicked() {
            state.wizard_step = 1;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if primary_button(ui, "Finish Setup", palette).clicked() {
                state.onboarding_completed = true;
                if state.last_seen_version.is_empty() {
                    out.open_modal = Some(ActiveModal::SupportPrompt(
                        crate::state::SupportPromptReason::FirstInstall,
                    ));
                } else {
                    out.close = true;
                }
            }
        });
    });
}

fn render_qr_code_modal(
    ctx: &Context,
    state: &UiState,
    contact_id: Uuid,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let Some(contact) = state.contacts.iter().find(|c| c.id == contact_id) else {
        out.close = true;
        return;
    };
    let name = contact_display_name(contact);
    let vcard = contactscraft_engine::contact_qr_vcard(contact);

    Window::new(format!("vCard QR Code — {name}"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .collapsible(false)
        .resizable(false)
        .fixed_size([360.0, 420.0])
        .frame(card_frame(palette))
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("Scan with your phone camera to add this contact directly.")
                        .small()
                        .color(palette.text_muted),
                );
                ui.add_space(10.0);
                match qrcode::QrCode::new(vcard.as_bytes()) {
                    Ok(code) => {
                        let modules = code.width();
                        let quiet = 4usize;
                        let total = modules + quiet * 2;
                        let side_px = 260.0f32;
                        let cell = side_px / (total as f32);
                        let (rect, _resp) = ui.allocate_exact_size(
                            egui::vec2(side_px, side_px),
                            egui::Sense::hover(),
                        );
                        ui.painter().rect_filled(
                            rect,
                            egui::CornerRadius::same(8),
                            egui::Color32::WHITE,
                        );
                        let colors = code.to_colors();
                        for y in 0..modules {
                            for x in 0..modules {
                                if colors[y * modules + x] == qrcode::Color::Dark {
                                    let min = egui::pos2(
                                        rect.min.x + ((x + quiet) as f32) * cell,
                                        rect.min.y + ((y + quiet) as f32) * cell,
                                    );
                                    let max = egui::pos2(min.x + cell + 0.35, min.y + cell + 0.35);
                                    ui.painter().rect_filled(
                                        egui::Rect::from_min_max(min, max),
                                        0.0,
                                        egui::Color32::BLACK,
                                    );
                                }
                            }
                        }
                    }
                    Err(err) => {
                        ui.label(
                            RichText::new(format!(
                                "Contact vCard is too large for a single QR code ({err}). Use Copy vCard instead."
                            ))
                            .color(palette.bad),
                        );
                    }
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button("Copy vCard Text").clicked() {
                        ctx.copy_text(vcard.clone());
                    }
                    if primary_button(ui, "Done", palette).clicked() {
                        out.close = true;
                    }
                });
            });
        });
}

fn render_support_prompt_modal(
    ctx: &Context,
    reason: crate::state::SupportPromptReason,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut ModalOutput,
) {
    let (title, body, show_version_pill) = match reason {
        crate::state::SupportPromptReason::FirstInstall => (
            "Help ContactsCraft keep growing",
            "ContactsCraft stays free, open-source, and local-first, with no ads or usage tracking. \
             If it helps you, GitHub Sponsors helps fund Apple Developer ID notarization, \
             code signing, and ongoing development.",
            false,
        ),
        crate::state::SupportPromptReason::AppUpdated => (
            "Thanks for updating ContactsCraft",
            "ContactsCraft stays free, open-source, and local-first, with no ads or usage tracking. \
             If the latest update helps you, GitHub Sponsors helps fund Apple Developer ID \
             notarization, code signing, and ongoing development.",
            true,
        ),
        crate::state::SupportPromptReason::Manual => (
            "Help ContactsCraft keep growing",
            "ContactsCraft stays free, open-source, and local-first, with no ads or usage tracking. \
             One-time tips and monthly sponsorships on GitHub Sponsors directly support \
             Apple Developer ID notarization, cross-platform builds, and ongoing maintenance.",
            false,
        ),
    };

    let frame = egui::Frame::NONE
        .fill(palette.raised)
        .stroke(egui::Stroke::new(1.0, palette.border))
        .corner_radius(egui::CornerRadius::same(14))
        .inner_margin(egui::Margin::same(24))
        .shadow(egui::epaint::Shadow {
            offset: [0, 12],
            blur: 32,
            spread: 0,
            color: egui::Color32::from_black_alpha(if palette.is_dark { 140 } else { 45 }),
        });

    Window::new(catalog.tr(title))
        .id(egui::Id::unique("cc_support_prompt_modal"))
        .title_bar(false)
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .collapsible(false)
        .resizable(false)
        .default_width(472.0)
        .max_width(472.0)
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(472.0);
            // Header row: circular heart badge + bold title (+ optional version pill).
            ui.horizontal(|ui| {
                let (badge_rect, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(40.0), egui::Sense::hover());
                let (badge_bg, heart_color) = if palette.is_dark {
                    (egui::Color32::from_rgb(12, 12, 14), egui::Color32::WHITE)
                } else {
                    (palette.accent_soft, palette.accent)
                };
                ui.painter()
                    .circle_filled(badge_rect.center(), 20.0, badge_bg);
                paint_ui_icon_in_rect(ui, badge_rect.shrink(10.0), UiIcon::Heart, heart_color);

                ui.add_space(12.0);
                ui.label(
                    RichText::new(catalog.tr(title))
                        .font(semibold_font(19.0))
                        .color(palette.text),
                );
                if show_version_pill {
                    ui.add_space(4.0);
                    pill_badge(
                        ui,
                        &format!("v{}", env!("CARGO_PKG_VERSION")),
                        palette.accent_text,
                        palette.accent_soft,
                        palette.border,
                    );
                }
            });

            // Body copy.
            ui.add_space(14.0);
            ui.label(
                RichText::new(body)
                    .size(13.5)
                    .color(palette.text_muted),
            );

            // Primary CTA pill.
            ui.add_space(16.0);
            let rose = egui::Color32::from_rgb(190, 24, 93);
            let cta = ui
                .add(
                    egui::Button::new(
                        RichText::new(format!("♥  {}", catalog.tr("Sponsor on GitHub")))
                            .font(semibold_font(13.0))
                            .color(egui::Color32::WHITE),
                    )
                    .fill(rose)
                    .stroke(egui::Stroke::new(1.0, rose))
                    .corner_radius(egui::CornerRadius::same(18))
                    .min_size(egui::Vec2::new(220.0, 36.0)),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(GITHUB_SPONSORS_URL);
            if cta.clicked() {
                ctx.open_url(egui::OpenUrl::new_tab(GITHUB_SPONSORS_URL));
                out.close = true;
            }

            // Secondary GitHub star row.
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                paint_ui_icon(ui, UiIcon::Star, 14.0, palette.text_muted);
                let star_btn = ui
                    .add(
                        egui::Button::new(
                            RichText::new(catalog.tr(
                                "A star on GitHub also helps more people find ContactsCraft, and it means a lot.",
                            ))
                            .size(12.5)
                            .color(palette.text_muted),
                        )
                        .frame(false),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(GITHUB_REPO_URL);
                if star_btn.clicked() {
                    ctx.open_url(egui::OpenUrl::new_tab(GITHUB_REPO_URL));
                }
            });

            // Footer row: gratitude sign-off + neutral Done button.
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(
                    RichText::new(catalog.tr("Thank you for being here."))
                        .size(12.5)
                        .color(palette.text_muted),
                );
                ui.add_space(2.0);
                paint_ui_icon(ui, UiIcon::Heart, 13.0, palette.text_muted);

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let done = ui.add(
                        egui::Button::new(
                            RichText::new(catalog.tr("Done"))
                                .font(medium_font(13.0))
                                .color(palette.text),
                        )
                        .fill(palette.control)
                        .stroke(egui::Stroke::new(1.0, palette.border))
                        .corner_radius(egui::CornerRadius::same(7))
                        .min_size(egui::Vec2::new(72.0, 30.0)),
                    );
                    if done.clicked() {
                        out.close = true;
                    }
                });
            });
        });
}
