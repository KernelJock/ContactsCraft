//! Sleek card-grouped right-hand contact Inspector drawer dispatching edits through `Command`.

use contactscraft_core::{
    AccountConfig, CanonicalContact, ContactProfile, EnrichmentStatus, EnrichmentSuggestion,
};
use contactscraft_engine::{Command, SyncConflict};
use egui::{ComboBox, Margin, Panel, RichText, ScrollArea, Stroke, TextEdit, Ui};
use uuid::Uuid;

use crate::avatar::{AvatarCache, paint_avatar};
use crate::i18n::Catalog;
use crate::icons::toggle_switch;
use crate::state::{
    ContactDraft, UiState, facetime_url, format_contact_name, linkedin_search_url, mailto_url,
    maps_url, sms_url, tel_url,
};
use crate::theme::{
    NameFormat, ThemePalette, danger_button, pill_badge, primary_button, provider_badge_style,
    semibold_font, subtle_card_frame,
};

/// Actions emitted by the Inspector panel.
pub enum InspectorAction {
    Save(Command),
    Delete(Command),
    PickPhoto(Uuid),
    RemovePhoto(Uuid),
    CopyText {
        label: String,
        value: String,
    },
    OpenUrl(String),
    OpenQrCode(Uuid),
    ResyncContact {
        contact_id: Uuid,
        account_id: Option<String>,
    },
    OpenConflict(String),
    OpenSmartFill,
    EnrichContact(Uuid),
    AcceptEnrichmentSuggestion(Uuid),
    DismissEnrichmentSuggestion(Uuid),
    Close,
}

fn contact_profile_label(profile: ContactProfile, catalog: &Catalog) -> &str {
    match profile {
        ContactProfile::Shared => catalog.tr("Shared"),
        ContactProfile::Work => catalog.tr("Work"),
        ContactProfile::Personal => catalog.tr("Personal"),
    }
}

/// Render the Inspector drawer when a contact draft is open.
pub fn render_inspector(
    ui: &mut Ui,
    state: &mut UiState,
    avatar_cache: &mut AvatarCache,
    catalog: &Catalog,
    palette: &ThemePalette,
) -> Option<InspectorAction> {
    let mut action = None;
    let ctx = ui.ctx().clone();
    let existing_contacts = &state.contacts;
    let groups = &state.groups;
    let accounts = &state.accounts;
    let conflicts = &state.conflicts;
    let enrichment_suggestions = &state.enrichment_suggestions;
    let enrichment_running_for = state.enrichment_running_for;
    let name_format = state.name_format;
    let discard_confirm = &mut state.inspector_discard_confirm;
    let inspector_width = state.inspector_width.clamp(320.0, 680.0);
    let mut new_width = inspector_width;
    let draft = state.inspector.as_mut()?;

    let outer_frame = egui::Frame::NONE.fill(palette.panel).inner_margin(Margin {
        left: 12,
        right: 12,
        top: 10,
        bottom: 10,
    });

    Panel::right("cc_inspector")
        .frame(outer_frame)
        .resizable(false)
        .exact_size(inspector_width)
        .show(ui, |ui| {
            let gutter_rect = ui.max_rect();
            let panel_left_x = gutter_rect.left() - 12.0;
            ui.painter().vline(
                panel_left_x,
                (gutter_rect.top() - 10.0)..=(gutter_rect.bottom() + 10.0),
                Stroke::new(1.0, palette.border),
            );
            let handle_rect = egui::Rect::from_min_max(
                egui::pos2(panel_left_x, gutter_rect.top() - 10.0),
                egui::pos2(panel_left_x + 10.0, gutter_rect.bottom() + 10.0),
            );
            let handle_resp = ui.interact(
                handle_rect,
                ui.make_persistent_id("cc_inspector_resize_handle"),
                egui::Sense::drag(),
            );
            if handle_resp.hovered() || handle_resp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                ui.painter().vline(
                    panel_left_x + 1.0,
                    handle_rect.y_range(),
                    Stroke::new(2.0, palette.accent),
                );
            }
            if handle_resp.dragged() {
                new_width = (new_width - handle_resp.drag_delta().x).clamp(320.0, 680.0);
            }
            handle_resp.on_hover_text("Drag to resize contact panel");

            let card_shell = egui::Frame::NONE
                .fill(palette.raised)
                .stroke(Stroke::new(1.0, palette.border))
                .corner_radius(egui::CornerRadius::same(10))
                .inner_margin(Margin::symmetric(16, 14));

            card_shell.show(ui, |ui| {
                let content_w = (inspector_width - 24.0 - 34.0).max(220.0);
                let scroll_w = (content_w - 8.0).max(196.0);
                let card_inner_w = (scroll_w - 26.0).max(160.0);
                ui.set_min_width(content_w);
                ui.set_max_width(content_w);
                let base_contact = existing_contacts.iter().find(|c| c.id == draft.id);
                let is_dirty = draft.is_dirty(base_contact);
                render_drawer_header(
                    ui,
                    &mut DrawerHeaderCtx {
                        draft,
                        base_contact,
                        name_format,
                        content_w,
                        palette,
                        discard_confirm,
                    },
                    &mut action,
                );
                if *discard_confirm && is_dirty {
                    ui.add_space(8.0);
                    egui::Frame::NONE
                        .fill(palette.warn_soft)
                        .stroke(Stroke::new(1.0, palette.warn))
                        .corner_radius(egui::CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.set_width((content_w - 22.0).max(160.0));
                            ui.label(
                                RichText::new("Discard unsaved changes?")
                                    .font(semibold_font(12.0))
                                    .color(palette.warn),
                            );
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if danger_button(ui, "Discard", palette).clicked() {
                                    *discard_confirm = false;
                                    action = Some(InspectorAction::Close);
                                }
                                if ui.button("Keep Editing").clicked() {
                                    *discard_confirm = false;
                                    state.inspector_pending_draft = None;
                                }
                            });
                        });
                }
                if draft.remote_updated_warning {
                    ui.add_space(6.0);
                    egui::Frame::NONE
                        .fill(palette.warn_soft)
                        .stroke(Stroke::new(1.0, palette.warn))
                        .corner_radius(egui::CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.set_width((content_w - 22.0).max(160.0));
                            ui.label(
                                RichText::new(
                                    "Updated in the background — your unsaved edits are preserved.",
                                )
                                .font(semibold_font(11.5))
                                .color(palette.warn),
                            );
                        });
                }
                ui.add_space(10.0);

                let footer_reserve = 54.0;
                let scroll_h = (ui.available_height() - footer_reserve).max(120.0);
                ScrollArea::vertical()
                    .max_width(content_w)
                    .max_height(scroll_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_max_width(scroll_w);
                        if draft.is_new {
                            egui::Frame::NONE
                                .fill(palette.accent_soft)
                                .stroke(Stroke::new(1.0, palette.accent.gamma_multiply(0.35)))
                                .corner_radius(egui::CornerRadius::same(7))
                                .inner_margin(Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.set_width(card_inner_w);
                                    ui.set_max_width(card_inner_w);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new("Paste a signature or bio to auto-fill")
                                                .size(11.5)
                                                .color(palette.text),
                                        );
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(catalog.tr("Smart Fill"))
                                                        .font(semibold_font(11.5))
                                                        .color(palette.accent),
                                                )
                                                .fill(palette.raised)
                                                .stroke(Stroke::new(1.0, palette.accent))
                                                .corner_radius(egui::CornerRadius::same(12)),
                                            )
                                            .on_hover_text(
                                                "Parse name, email, phone, company, and address from pasted text",
                                            )
                                            .clicked()
                                        {
                                            action = Some(InspectorAction::OpenSmartFill);
                                        }
                                    });
                                });
                            ui.add_space(10.0);
                        } else {
                            let mut avatar_ctx = AvatarSectionCtx {
                                ctx: &ctx,
                                cache: avatar_cache,
                                base_contact,
                                contact_id: draft.id,
                                catalog,
                                palette,
                            };
                            subtle_card_frame(palette).show(ui, |ui| {
                                ui.set_width(card_inner_w);
                                ui.set_max_width(card_inner_w);
                                render_avatar_section(ui, &mut avatar_ctx, &mut action);
                                ui.add_space(8.0);
                                render_quick_actions_strip(
                                    ui,
                                    draft,
                                    catalog,
                                    enrichment_running_for == Some(draft.id),
                                    palette,
                                    &mut action,
                                );
                            });
                            ui.add_space(10.0);

                            let pending_suggestions: Vec<&EnrichmentSuggestion> =
                                enrichment_suggestions
                                    .iter()
                                    .filter(|s| {
                                        s.contact_id == draft.id
                                            && s.status == EnrichmentStatus::Pending
                                    })
                                    .collect();
                            if !pending_suggestions.is_empty() {
                                subtle_card_frame(palette).show(ui, |ui| {
                                    ui.set_width(card_inner_w);
                                    ui.set_max_width(card_inner_w);
                                    render_enrichment_suggestions_card(
                                        ui,
                                        &pending_suggestions,
                                        catalog,
                                        palette,
                                        &mut action,
                                    );
                                });
                                ui.add_space(10.0);
                            }
                        }

                        subtle_card_frame(palette).show(ui, |ui| {
                            ui.set_width(card_inner_w);
                            ui.set_max_width(card_inner_w);
                            render_identity_fields(ui, draft, catalog, palette);
                        });
                        ui.add_space(10.0);

                        subtle_card_frame(palette).show(ui, |ui| {
                            ui.set_width(card_inner_w);
                            ui.set_max_width(card_inner_w);
                            render_list_fields(
                                ui,
                                &mut draft.emails,
                                ListFieldSpec {
                                    heading: catalog.tr("Emails"),
                                    default_label: "Work",
                                    placeholder: "name@example.com",
                                    kind: ListFieldKind::Email,
                                    row_width: card_inner_w,
                                    palette,
                                },
                                &mut action,
                            );
                            ui.add_space(8.0);
                            render_list_fields(
                                ui,
                                &mut draft.phones,
                                ListFieldSpec {
                                    heading: catalog.tr("Phones"),
                                    default_label: "Mobile",
                                    placeholder: "+1 555-0100",
                                    kind: ListFieldKind::Phone,
                                    row_width: card_inner_w,
                                    palette,
                                },
                                &mut action,
                            );
                        });
                        ui.add_space(10.0);

                        subtle_card_frame(palette).show(ui, |ui| {
                            ui.set_width(card_inner_w);
                            ui.set_max_width(card_inner_w);
                            render_address_fields(ui, draft, catalog, palette, &mut action);
                        });
                        ui.add_space(10.0);

                        subtle_card_frame(palette).show(ui, |ui| {
                            ui.set_width(card_inner_w);
                            ui.set_max_width(card_inner_w);
                            render_list_fields(
                                ui,
                                &mut draft.urls,
                                ListFieldSpec {
                                    heading: "Websites & Social",
                                    default_label: "Website",
                                    placeholder: "https://example.com",
                                    kind: ListFieldKind::Url,
                                    row_width: card_inner_w,
                                    palette,
                                },
                                &mut action,
                            );
                            ui.add_space(8.0);
                            render_list_fields(
                                ui,
                                &mut draft.relations,
                                ListFieldSpec {
                                    heading: "Relationships",
                                    default_label: "Spouse",
                                    placeholder: "Person name",
                                    kind: ListFieldKind::Plain,
                                    row_width: card_inner_w,
                                    palette,
                                },
                                &mut action,
                            );
                            ui.add_space(8.0);
                            render_list_fields(
                                ui,
                                &mut draft.custom_fields,
                                ListFieldSpec {
                                    heading: "Custom Fields",
                                    default_label: "Field",
                                    placeholder: "Value",
                                    kind: ListFieldKind::Plain,
                                    row_width: card_inner_w,
                                    palette,
                                },
                                &mut action,
                            );
                        });

                        if !groups.is_empty() {
                            ui.add_space(10.0);
                            subtle_card_frame(palette).show(ui, |ui| {
                                ui.set_width(card_inner_w);
                                ui.set_max_width(card_inner_w);
                                ui.label(
                                    RichText::new("GROUPS & LISTS")
                                        .font(semibold_font(10.0))
                                        .color(palette.text_muted),
                                );
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    for g in groups {
                                        let mut member = draft.groups.contains(&g.id);
                                        if ui.checkbox(&mut member, &g.name).changed() {
                                            if member {
                                                draft.groups.insert(g.id);
                                            } else {
                                                draft.groups.remove(&g.id);
                                            }
                                        }
                                    }
                                });
                            });
                        }

                        ui.add_space(10.0);
                        subtle_card_frame(palette).show(ui, |ui| {
                            ui.set_width(card_inner_w);
                            ui.set_max_width(card_inner_w);
                            ui.label(
                                RichText::new(catalog.tr("Notes").to_ascii_uppercase())
                                    .font(semibold_font(10.0))
                                    .color(palette.text_muted),
                            );
                            ui.add_space(4.0);
                            ui.add(
                                TextEdit::multiline(&mut draft.notes)
                                    .desired_rows(4)
                                    .desired_width(card_inner_w),
                            );
                        });

                        if let Some(contact) = base_contact
                            && !contact.links.is_empty()
                        {
                            ui.add_space(10.0);
                            render_sync_health_card(
                                ui,
                                contact,
                                &SyncHealthCtx {
                                    accounts,
                                    conflicts,
                                    card_inner_w,
                                    palette,
                                },
                                &mut action,
                            );
                        } else if !draft.source_badges.is_empty() {
                            ui.add_space(10.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new("Sources:").small().color(palette.text_muted),
                                );
                                for src in &draft.source_badges {
                                    let (label, fg, bg) = provider_badge_style(src, palette);
                                    pill_badge(ui, label, fg, bg, palette.border);
                                }
                            });
                        }
                    });

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(8.0);
                render_drawer_footer(
                    ui,
                    &DrawerFooterCtx {
                        draft,
                        base_contact,
                        content_w,
                        catalog,
                        palette,
                    },
                    &mut action,
                );
            });
        });

    state.inspector_width = new_width;
    action
}

struct DrawerFooterCtx<'a> {
    draft: &'a ContactDraft,
    base_contact: Option<&'a CanonicalContact>,
    content_w: f32,
    catalog: &'a Catalog,
    palette: &'a ThemePalette,
}

fn render_drawer_footer(
    ui: &mut Ui,
    ctx: &DrawerFooterCtx<'_>,
    action: &mut Option<InspectorAction>,
) {
    let draft = ctx.draft;
    let base_contact = ctx.base_contact;
    let catalog = ctx.catalog;
    let palette = ctx.palette;
    let can_save = !draft.is_new || draft.has_minimum_identity();
    if ctx.content_w < 290.0 {
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(can_save, |ui| {
                if primary_button(ui, catalog.tr("Save"), palette)
                    .on_disabled_hover_text("Enter a name, company, email, or phone to save")
                    .clicked()
                {
                    *action = Some(save_action_for(draft, base_contact));
                }
            });
            if ui.button(catalog.tr("Smart Fill")).clicked() {
                *action = Some(InspectorAction::OpenSmartFill);
            }
            if !draft.is_new && danger_button(ui, catalog.tr("Move to Trash"), palette).clicked() {
                *action = Some(InspectorAction::Delete(Command::DeleteContact {
                    id: draft.id,
                }));
            }
        });
    } else {
        ui.horizontal(|ui| {
            ui.add_enabled_ui(can_save, |ui| {
                if primary_button(ui, catalog.tr("Save"), palette)
                    .on_disabled_hover_text("Enter a name, company, email, or phone to save")
                    .clicked()
                {
                    *action = Some(save_action_for(draft, base_contact));
                }
            });
            if ui.button(catalog.tr("Smart Fill")).clicked() {
                *action = Some(InspectorAction::OpenSmartFill);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !draft.is_new
                    && danger_button(ui, catalog.tr("Move to Trash"), palette).clicked()
                {
                    *action = Some(InspectorAction::Delete(Command::DeleteContact {
                        id: draft.id,
                    }));
                }
            });
        });
    }
}

fn save_action_for(
    draft: &ContactDraft,
    base_contact: Option<&CanonicalContact>,
) -> InspectorAction {
    let contact = draft.to_contact(base_contact);
    let cmd = if draft.is_new {
        Command::CreateContact {
            contact: Box::new(contact),
        }
    } else {
        Command::UpdateContact {
            contact: Box::new(contact),
        }
    };
    InspectorAction::Save(cmd)
}

struct DrawerHeaderCtx<'a> {
    draft: &'a mut ContactDraft,
    base_contact: Option<&'a CanonicalContact>,
    name_format: NameFormat,
    content_w: f32,
    palette: &'a ThemePalette,
    discard_confirm: &'a mut bool,
}

fn render_drawer_header(
    ui: &mut Ui,
    ctx: &mut DrawerHeaderCtx<'_>,
    action: &mut Option<InspectorAction>,
) {
    let palette = ctx.palette;
    ui.horizontal(|ui| {
        let title = if ctx.draft.is_new {
            "New Contact".to_owned()
        } else if let Some(c) = ctx.base_contact {
            format_contact_name(c, ctx.name_format)
        } else {
            "Contact Details".to_owned()
        };
        let is_dirty = ctx.draft.is_dirty(ctx.base_contact);
        let title_col_w = (ctx.content_w - 34.0).max(120.0);
        ui.allocate_ui_with_layout(
            egui::vec2(title_col_w, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_max_width(title_col_w);
                ui.horizontal(|ui| {
                    let name_max_w = if is_dirty {
                        (title_col_w - 72.0).max(80.0)
                    } else {
                        title_col_w
                    };
                    ui.add_sized(
                        [name_max_w, 22.0],
                        egui::Label::new(
                            RichText::new(title)
                                .font(semibold_font(16.0))
                                .color(palette.text),
                        )
                        .truncate(),
                    );
                    if is_dirty {
                        pill_badge(
                            ui,
                            "Unsaved",
                            palette.warn,
                            palette.warn_soft,
                            palette.border,
                        );
                    }
                });
                let sub = [ctx.draft.title.trim(), ctx.draft.company.trim()]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                if !sub.is_empty() {
                    ui.add(
                        egui::Label::new(RichText::new(sub).small().color(palette.text_muted))
                            .truncate(),
                    );
                }
            },
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("×").on_hover_text("Close (Esc)").clicked() {
                if is_dirty {
                    *ctx.discard_confirm = true;
                } else {
                    *action = Some(InspectorAction::Close);
                }
            }
        });
    });
}

struct AvatarSectionCtx<'a> {
    ctx: &'a egui::Context,
    cache: &'a mut AvatarCache,
    base_contact: Option<&'a CanonicalContact>,
    contact_id: Uuid,
    catalog: &'a Catalog,
    palette: &'a ThemePalette,
}

fn render_avatar_section(
    ui: &mut Ui,
    section: &mut AvatarSectionCtx<'_>,
    action: &mut Option<InspectorAction>,
) {
    let fallback;
    let contact = match section.base_contact {
        Some(c) => c,
        None => {
            fallback = CanonicalContact {
                id: section.contact_id,
                ..CanonicalContact::default()
            };
            &fallback
        }
    };
    ui.horizontal(|ui| {
        paint_avatar(
            ui,
            section.ctx,
            section.cache,
            contact,
            48.0,
            section.palette,
        );
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                if ui
                    .button(section.catalog.tr("Upload Photo"))
                    .on_hover_text("Choose a PNG or JPEG image for this contact")
                    .clicked()
                {
                    *action = Some(InspectorAction::PickPhoto(section.contact_id));
                }
                if contact.avatar_bytes.is_some()
                    && ui
                        .small_button(section.catalog.tr("Remove Photo"))
                        .on_hover_text("Remove contact photo")
                        .clicked()
                {
                    *action = Some(InspectorAction::RemovePhoto(section.contact_id));
                }
            });
            ui.label(
                RichText::new("PNG or JPEG photo (synced cleanly)")
                    .small()
                    .color(section.palette.text_muted),
            );
        });
    });
}

fn render_identity_fields(
    ui: &mut Ui,
    draft: &mut ContactDraft,
    catalog: &Catalog,
    palette: &ThemePalette,
) {
    ui.label(
        RichText::new("IDENTITY")
            .font(semibold_font(10.0))
            .color(palette.text_muted),
    );
    ui.add_space(4.0);
    ui.columns(2, |cols| {
        cols[0].label(
            RichText::new("First Name")
                .small()
                .color(palette.text_muted),
        );
        cols[0].add(TextEdit::singleline(&mut draft.first_name).desired_width(f32::INFINITY));
        cols[1].label(RichText::new("Last Name").small().color(palette.text_muted));
        cols[1].add(TextEdit::singleline(&mut draft.last_name).desired_width(f32::INFINITY));
    });
    ui.add_space(4.0);
    ui.label(RichText::new("Company").small().color(palette.text_muted));
    ui.add(TextEdit::singleline(&mut draft.company).desired_width(f32::INFINITY));
    ui.label(RichText::new("Job Title").small().color(palette.text_muted));
    ui.add(TextEdit::singleline(&mut draft.title).desired_width(f32::INFINITY));
    ui.columns(2, |cols| {
        cols[0].label(RichText::new("Nickname").small().color(palette.text_muted));
        cols[0].add(TextEdit::singleline(&mut draft.nick_name).desired_width(f32::INFINITY));
        cols[1].label(RichText::new("Pronouns").small().color(palette.text_muted));
        cols[1].add(
            TextEdit::singleline(&mut draft.pronouns)
                .hint_text("e.g. she/her")
                .desired_width(f32::INFINITY),
        );
    });
    ui.add_space(4.0);
    ui.columns(2, |cols| {
        cols[0].label(RichText::new("Birthday").small().color(palette.text_muted));
        cols[0].add(
            TextEdit::singleline(&mut draft.birthday)
                .hint_text("YYYY-MM-DD")
                .desired_width(f32::INFINITY),
        );
        cols[1].label(
            RichText::new("Anniversary")
                .small()
                .color(palette.text_muted),
        );
        cols[1].add(
            TextEdit::singleline(&mut draft.anniversary)
                .hint_text("YYYY-MM-DD")
                .desired_width(f32::INFINITY),
        );
    });
    ui.add_space(4.0);
    ui.columns(2, |cols| {
        cols[0].label(
            RichText::new("Phonetic First")
                .small()
                .color(palette.text_muted),
        );
        cols[0]
            .add(TextEdit::singleline(&mut draft.phonetic_first_name).desired_width(f32::INFINITY));
        cols[1].label(
            RichText::new("Phonetic Last")
                .small()
                .color(palette.text_muted),
        );
        cols[1]
            .add(TextEdit::singleline(&mut draft.phonetic_last_name).desired_width(f32::INFINITY));
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(catalog.tr("Profile"))
                .small()
                .color(palette.text_muted),
        );
        ComboBox::from_id_salt("inspector_profile")
            .selected_text(contact_profile_label(draft.profile, catalog))
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut draft.profile,
                    ContactProfile::Shared,
                    catalog.tr("Shared"),
                );
                ui.selectable_value(&mut draft.profile, ContactProfile::Work, catalog.tr("Work"));
                ui.selectable_value(
                    &mut draft.profile,
                    ContactProfile::Personal,
                    catalog.tr("Personal"),
                );
            });
        toggle_switch(ui, &mut draft.pinned, catalog.tr("Pinned"), palette);
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListFieldKind {
    Email,
    Phone,
    Url,
    Plain,
}

struct ListFieldSpec<'a> {
    heading: &'a str,
    default_label: &'a str,
    placeholder: &'a str,
    kind: ListFieldKind,
    row_width: f32,
    palette: &'a ThemePalette,
}

fn render_quick_actions_strip(
    ui: &mut Ui,
    draft: &ContactDraft,
    catalog: &Catalog,
    is_enriching: bool,
    palette: &ThemePalette,
    action: &mut Option<InspectorAction>,
) {
    let primary_email = draft
        .emails
        .iter()
        .map(|(_, v)| v.trim())
        .find(|s| !s.is_empty());
    let primary_phone = draft
        .phones
        .iter()
        .map(|(_, v)| v.trim())
        .find(|s| !s.is_empty());
    let addr_text = [
        draft.street.trim(),
        draft.city.trim(),
        draft.state.trim(),
        draft.zip.trim(),
        draft.country.trim(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(", ");

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        if let Some(email) = primary_email
            && ui
                .small_button("Email")
                .on_hover_text(format!("Compose email to {email}"))
                .clicked()
        {
            *action = Some(InspectorAction::OpenUrl(mailto_url(email)));
        }
        if let Some(phone) = primary_phone {
            if ui
                .small_button("Call")
                .on_hover_text(format!("Call {phone}"))
                .clicked()
            {
                *action = Some(InspectorAction::OpenUrl(tel_url(phone)));
            }
            if ui
                .small_button("SMS")
                .on_hover_text(format!("Send SMS to {phone}"))
                .clicked()
            {
                *action = Some(InspectorAction::OpenUrl(sms_url(phone)));
            }
        }
        if let Some(ft_target) = primary_phone.or(primary_email)
            && ui
                .small_button("FaceTime")
                .on_hover_text(format!("Start FaceTime with {ft_target}"))
                .clicked()
        {
            *action = Some(InspectorAction::OpenUrl(facetime_url(ft_target)));
        }
        if !addr_text.is_empty()
            && ui
                .small_button("Maps")
                .on_hover_text("Open address in Maps")
                .clicked()
        {
            *action = Some(InspectorAction::OpenUrl(maps_url(&addr_text)));
        }
        let has_name = !draft.first_name.trim().is_empty() || !draft.last_name.trim().is_empty();
        if has_name
            && ui
                .small_button("LinkedIn")
                .on_hover_text("Find on LinkedIn (opens people search in browser)")
                .clicked()
        {
            let company = (!draft.company.trim().is_empty()).then_some(draft.company.as_str());
            *action = Some(InspectorAction::OpenUrl(linkedin_search_url(
                &draft.first_name,
                &draft.last_name,
                company,
            )));
        }
        if !draft.is_new
            && ui
                .add(
                    egui::Button::new(RichText::new("vCard QR").small().color(palette.accent_text))
                        .fill(palette.accent_soft)
                        .stroke(Stroke::new(1.0, palette.accent.gamma_multiply(0.4))),
                )
                .on_hover_text("Show scannable vCard QR code for phone handoff")
                .clicked()
        {
            *action = Some(InspectorAction::OpenQrCode(draft.id));
        }
        if !draft.is_new {
            let label = if is_enriching {
                catalog.tr("Enriching...")
            } else {
                catalog.tr("Enrich")
            };
            let btn = ui.add_enabled(
                !is_enriching,
                egui::Button::new(RichText::new(label).small().color(palette.accent_text))
                    .fill(palette.accent_soft)
                    .stroke(Stroke::new(1.0, palette.accent.gamma_multiply(0.4))),
            );
            if btn
                .on_hover_text("Run local domain inference, Gravatar, and optional search lookup")
                .clicked()
            {
                *action = Some(InspectorAction::EnrichContact(draft.id));
            }
        }
    });
}

fn render_enrichment_suggestions_card(
    ui: &mut Ui,
    suggestions: &[&EnrichmentSuggestion],
    catalog: &Catalog,
    palette: &ThemePalette,
    action: &mut Option<InspectorAction>,
) {
    ui.label(
        RichText::new(catalog.tr("Suggested Enrichments"))
            .font(semibold_font(11.5))
            .color(palette.text_muted),
    );
    ui.add_space(6.0);
    for s in suggestions {
        egui::Frame::NONE
            .fill(palette.bg)
            .stroke(Stroke::new(1.0, palette.border))
            .corner_radius(egui::CornerRadius::same(7))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(
                        RichText::new(format!("{}: {}", s.field.label(), s.suggested_value))
                            .small()
                            .color(palette.text),
                    );
                    pill_badge(
                        ui,
                        s.source.label(),
                        palette.accent_text,
                        palette.accent_soft,
                        palette.border,
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("×")
                            .on_hover_text("Dismiss suggestion")
                            .clicked()
                        {
                            *action = Some(InspectorAction::DismissEnrichmentSuggestion(s.id));
                        }
                        if ui
                            .small_button("✓")
                            .on_hover_text("Accept suggestion and apply to contact")
                            .clicked()
                        {
                            *action = Some(InspectorAction::AcceptEnrichmentSuggestion(s.id));
                        }
                    });
                });
            });
        ui.add_space(4.0);
    }
}

fn render_list_fields(
    ui: &mut Ui,
    items: &mut Vec<(String, String)>,
    spec: ListFieldSpec<'_>,
    action: &mut Option<InspectorAction>,
) {
    let heading = spec.heading;
    let default_label = spec.default_label;
    let placeholder = spec.placeholder;
    let kind = spec.kind;
    let palette = spec.palette;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(heading.to_ascii_uppercase())
                .font(semibold_font(10.0))
                .color(palette.text_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button("+ Add")
                .on_hover_text(format!("Add {default_label} entry"))
                .clicked()
            {
                items.push((default_label.to_owned(), String::new()));
            }
        });
    });
    let mut remove_idx = None;
    for (idx, (label, val)) in items.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let label_w = 58.0;
            let remove_w = 24.0;
            let val_w = (spec.row_width - label_w - remove_w - 16.0).max(80.0);
            ui.add(TextEdit::singleline(label).desired_width(label_w));
            ui.add(
                TextEdit::singleline(val)
                    .hint_text(placeholder)
                    .desired_width(val_w),
            );
            if ui
                .small_button("×")
                .on_hover_text(format!("Remove {heading} row"))
                .clicked()
            {
                remove_idx = Some(idx);
            }
        });
        let has_val = !val.trim().is_empty();
        if has_val {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                match kind {
                    ListFieldKind::Email => {
                        if ui
                            .small_button("Mail")
                            .on_hover_text("Open in default email client")
                            .clicked()
                        {
                            *action = Some(InspectorAction::OpenUrl(mailto_url(val)));
                        }
                    }
                    ListFieldKind::Phone => {
                        if ui
                            .small_button("Call")
                            .on_hover_text("Call phone number")
                            .clicked()
                        {
                            *action = Some(InspectorAction::OpenUrl(tel_url(val)));
                        }
                        if ui
                            .small_button("SMS")
                            .on_hover_text("Send text message")
                            .clicked()
                        {
                            *action = Some(InspectorAction::OpenUrl(sms_url(val)));
                        }
                    }
                    ListFieldKind::Url => {
                        if ui
                            .small_button("Open")
                            .on_hover_text("Open URL in browser")
                            .clicked()
                        {
                            let raw = val.trim();
                            let url = if raw.starts_with("http://") || raw.starts_with("https://") {
                                raw.to_owned()
                            } else {
                                format!("https://{raw}")
                            };
                            *action = Some(InspectorAction::OpenUrl(url));
                        }
                    }
                    ListFieldKind::Plain => {}
                }
                if ui
                    .small_button("Copy")
                    .on_hover_text(format!("Copy {heading}"))
                    .clicked()
                {
                    *action = Some(InspectorAction::CopyText {
                        label: heading.to_owned(),
                        value: val.trim().to_owned(),
                    });
                }
            });
            ui.add_space(2.0);
        }
    }
    if let Some(idx) = remove_idx {
        items.remove(idx);
    }
}

fn render_address_fields(
    ui: &mut Ui,
    draft: &mut ContactDraft,
    catalog: &Catalog,
    palette: &ThemePalette,
    action: &mut Option<InspectorAction>,
) {
    let addr_text = [
        draft.street.trim(),
        draft.city.trim(),
        draft.state.trim(),
        draft.zip.trim(),
        draft.country.trim(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(", ");
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(catalog.tr("Address").to_ascii_uppercase())
                .font(semibold_font(10.0))
                .color(palette.text_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !addr_text.is_empty()
                && ui
                    .small_button("Open in Maps")
                    .on_hover_text("Open address in Maps")
                    .clicked()
            {
                *action = Some(InspectorAction::OpenUrl(maps_url(&addr_text)));
            }
        });
    });
    ui.add_space(4.0);
    ui.add(
        TextEdit::singleline(&mut draft.street)
            .hint_text("Street")
            .desired_width(f32::INFINITY),
    );
    ui.columns(3, |cols| {
        cols[0].add(
            TextEdit::singleline(&mut draft.city)
                .hint_text("City")
                .desired_width(f32::INFINITY),
        );
        cols[1].add(
            TextEdit::singleline(&mut draft.state)
                .hint_text("State")
                .desired_width(f32::INFINITY),
        );
        cols[2].add(
            TextEdit::singleline(&mut draft.zip)
                .hint_text("Postal")
                .desired_width(f32::INFINITY),
        );
    });
    ui.add(
        TextEdit::singleline(&mut draft.country)
            .hint_text("Country")
            .desired_width(f32::INFINITY),
    );
}

struct SyncHealthCtx<'a> {
    accounts: &'a [AccountConfig],
    conflicts: &'a [SyncConflict],
    card_inner_w: f32,
    palette: &'a ThemePalette,
}

fn render_sync_health_card(
    ui: &mut Ui,
    contact: &CanonicalContact,
    ctx: &SyncHealthCtx<'_>,
    action: &mut Option<InspectorAction>,
) {
    subtle_card_frame(ctx.palette).show(ui, |ui| {
        ui.set_width(ctx.card_inner_w);
        ui.set_max_width(ctx.card_inner_w);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("SYNC HEALTH & SOURCES")
                    .font(semibold_font(10.0))
                    .color(ctx.palette.text_muted),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if contact.links.len() > 1
                    && ui
                        .small_button("Re-sync All")
                        .on_hover_text("Queue this contact for push to all linked accounts")
                        .clicked()
                {
                    *action = Some(InspectorAction::ResyncContact {
                        contact_id: contact.id,
                        account_id: None,
                    });
                }
            });
        });
        ui.add_space(6.0);
        for (link_key, link) in &contact.links {
            let acc_name = ctx
                .accounts
                .iter()
                .find(|a| a.id.eq_ignore_ascii_case(link_key))
                .map(|a| a.name.as_str())
                .unwrap_or(link_key.as_str());
            let conflict_for_link = ctx.conflicts.iter().find(|c| {
                c.contact_id == contact.id && c.account_id.eq_ignore_ascii_case(link_key)
            });
            let is_dirty = contact
                .dirty_providers
                .iter()
                .chain(contact.create_in_providers.iter())
                .any(|p| {
                    p.eq_ignore_ascii_case(link_key)
                        || p.eq_ignore_ascii_case(link.provider.as_key())
                });
            let (badge_label, badge_fg, badge_bg) =
                provider_badge_style(link.provider.as_key(), ctx.palette);

            ui.horizontal(|ui| {
                pill_badge(ui, badge_label, badge_fg, badge_bg, ctx.palette.border);
                ui.add(
                    egui::Label::new(
                        RichText::new(acc_name)
                            .font(semibold_font(11.5))
                            .color(ctx.palette.text),
                    )
                    .truncate(),
                );
            });
            ui.horizontal_wrapped(|ui| {
                if conflict_for_link.is_some() {
                    pill_badge(
                        ui,
                        "Conflict",
                        ctx.palette.bad,
                        ctx.palette.bad_soft,
                        ctx.palette.border,
                    );
                } else if link.read_only {
                    let reason = link
                        .read_only_reason
                        .as_deref()
                        .unwrap_or("Read-only remote container");
                    pill_badge(
                        ui,
                        "Read-Only",
                        ctx.palette.text_muted,
                        ctx.palette.panel,
                        ctx.palette.border,
                    );
                    ui.label(RichText::new("ⓘ").small().color(ctx.palette.text_muted))
                        .on_hover_text(reason);
                } else if is_dirty {
                    pill_badge(
                        ui,
                        "Pending Push",
                        ctx.palette.warn,
                        ctx.palette.warn_soft,
                        ctx.palette.border,
                    );
                } else {
                    pill_badge(
                        ui,
                        "Synced",
                        ctx.palette.good,
                        ctx.palette.good_soft,
                        ctx.palette.border,
                    );
                }
                if let Some(conflict) = conflict_for_link {
                    if danger_button(ui, "Resolve", ctx.palette).clicked() {
                        *action = Some(InspectorAction::OpenConflict(conflict.id.clone()));
                    }
                } else if ui
                    .small_button("Re-sync")
                    .on_hover_text("Queue this contact for re-sync on this account")
                    .clicked()
                {
                    *action = Some(InspectorAction::ResyncContact {
                        contact_id: contact.id,
                        account_id: Some(link_key.clone()),
                    });
                }
            });
            let mut meta_parts = Vec::new();
            if let Some(ts) = link.last_pushed_at {
                meta_parts.push(format!("Last pushed {}", ts.format("%Y-%m-%d %H:%M UTC")));
            }
            if let Some(etag) = &link.etag {
                let short_etag: String = etag.chars().take(18).collect();
                meta_parts.push(format!("ETag {short_etag}"));
            }
            if !meta_parts.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(meta_parts.join(" · "))
                            .small()
                            .color(ctx.palette.text_muted),
                    )
                    .truncate(),
                );
            }
            ui.add_space(4.0);
        }
    });
}
