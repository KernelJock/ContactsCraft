//! Sleek top header bar matching V1: unified search + ⌘K, Exports, Imports, Sync pill, Settings popover, and primary + New Contact CTA.

use contactscraft_engine::{Command, ExportFormat};
use egui::{CornerRadius, Margin, Panel, RichText, Stroke, TextEdit, Ui, Vec2};

use crate::i18n::Catalog;
use crate::icons::{UiIcon, paint_search_icon, paint_spinner, paint_ui_icon_in_rect};
use crate::state::{ActiveModal, ContactDraft, HostAction, SortColumn, SortDir, UiState};
use crate::table::filtered_contacts;
use crate::theme::{
    NameFormat, RowDensity, ThemeMode, ThemePalette, UiFont, primary_button, semibold_font,
};

/// Output emitted by the top header bar each frame.
#[derive(Default)]
pub struct HeaderOutput {
    pub commands: Vec<Command>,
    pub host_actions: Vec<HostAction>,
    pub open_modal: Option<ActiveModal>,
    pub open_inspector: Option<ContactDraft>,
}

/// Render the sleek top application header bar.
pub fn render_header_bar(
    ui: &mut Ui,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
) -> HeaderOutput {
    let mut out = HeaderOutput::default();
    let frame = egui::Frame::NONE
        .fill(palette.raised)
        .stroke(Stroke::new(1.0, palette.divider))
        .inner_margin(Margin::symmetric(20, 12));

    Panel::top("cc_header")
        .frame(frame)
        .resizable(false)
        .show(ui, |ui| {
            let avail_w = ui.available_width();
            let has_dups = !state.duplicates.is_empty();
            let has_pending = state.dry_run.total > 0 && !state.sync_running;
            let compact_threshold = match (has_dups, has_pending) {
                (true, true) => 1000.0,
                (true, false) | (false, true) => 900.0,
                (false, false) => 820.0,
            };
            let compact_header = avail_w < compact_threshold;
            let right_est =
                456.0 + if has_dups { 108.0 } else { 0.0 } + if has_pending { 116.0 } else { 0.0 };
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.spacing_mut().button_padding.x = 10.0;
            ui.horizontal(|ui| {
                render_search_cluster(ui, state, avail_w, right_est, catalog, palette, &mut out);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_right_actions(ui, state, compact_header, catalog, palette, &mut out);
                });
            });
        });

    out
}

fn render_search_cluster(
    ui: &mut Ui,
    state: &mut UiState,
    avail_w: f32,
    right_est: f32,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut HeaderOutput,
) {
    let search_w = (avail_w - right_est - 96.0).clamp(140.0, 290.0);
    let search_frame = egui::Frame::NONE
        .fill(palette.panel)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 4));
    search_frame.show(ui, |ui| {
        ui.set_height(24.0);
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            paint_search_icon(ui, 14.0, palette.text_muted);
            let hint_text = if search_w >= 210.0 {
                "Search contacts, companies, phones..."
            } else {
                catalog.tr("Search contacts...")
            };
            let resp = ui.add(
                TextEdit::singleline(&mut state.search_query)
                    .id(egui::Id::unique("cc_search_input"))
                    .hint_text(hint_text)
                    .align(egui::Align2::LEFT_CENTER)
                    .frame(egui::Frame::NONE)
                    .desired_width(search_w),
            );
            if state.focus_search {
                resp.request_focus();
                state.focus_search = false;
            }
            if !state.search_query.is_empty()
                && ui.small_button("×").on_hover_text("Clear search").clicked()
            {
                state.search_query.clear();
            }
            let (shortcut_hint, shortcut_tip) = if cfg!(target_os = "macos") {
                ("⌘K", "Command Palette (⌘K)")
            } else {
                ("Ctrl+K", "Command Palette (Ctrl+K)")
            };
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(shortcut_hint)
                            .font(semibold_font(10.5))
                            .color(palette.text_muted),
                    )
                    .fill(palette.raised)
                    .stroke(Stroke::new(1.0, palette.border))
                    .corner_radius(CornerRadius::same(5))
                    .min_size(Vec2::new(36.0, 20.0)),
                )
                .on_hover_text(shortcut_tip)
                .clicked()
            {
                out.open_modal = Some(ActiveModal::CommandPalette);
            }
        });
    });
}

fn render_right_actions(
    ui: &mut Ui,
    state: &mut UiState,
    compact_header: bool,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut HeaderOutput,
) {
    let (help_rect, help_resp) = ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::click());
    let help_fill = if help_resp.hovered() {
        palette.hover
    } else {
        palette.control
    };
    ui.painter().rect(
        help_rect,
        CornerRadius::same(7),
        help_fill,
        Stroke::new(1.0, palette.border),
        egui::StrokeKind::Inside,
    );
    paint_ui_icon_in_rect(
        ui,
        help_rect.shrink(6.0),
        UiIcon::HelpCircle,
        if help_resp.hovered() {
            palette.text
        } else {
            palette.text_muted
        },
    );
    help_resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, "Help & Documentation (?)")
    });
    if help_resp
        .on_hover_text("Help & Documentation (?)")
        .clicked()
    {
        out.open_modal = Some(ActiveModal::Help);
    }

    if let Some(latest) = match &state.update_check {
        crate::state::UpdateCheckState::UpdateAvailable { latest, .. }
        | crate::state::UpdateCheckState::ReadyToInstall { latest, .. } => Some(latest.clone()),
        _ => None,
    } && ui
        .add(
            egui::Button::new(
                RichText::new(format!("Update {latest}"))
                    .font(semibold_font(11.0))
                    .color(palette.accent_text),
            )
            .fill(palette.accent_soft)
            .stroke(Stroke::new(1.0, palette.accent.gamma_multiply(0.45)))
            .corner_radius(CornerRadius::same(12)),
        )
        .on_hover_text("Open Help → About to download or install update")
        .clicked()
    {
        state.help_tab = crate::state::HelpTab::About;
        out.open_modal = Some(ActiveModal::Help);
    }

    render_display_menu(ui, state, catalog, palette, &mut out.host_actions);

    if primary_button(ui, catalog.tr("+ New Contact"), palette)
        .on_hover_text("New Contact (N)")
        .clicked()
    {
        out.open_inspector = Some(ContactDraft::new_empty());
    }

    render_sync_buttons(ui, state, compact_header, catalog, palette, out);
    render_data_menus(ui, state, compact_header, catalog, palette, out);

    if ui
        .add_enabled(state.can_redo, egui::Button::new("↪"))
        .on_hover_text(state.redo_label.as_deref().map_or_else(
            || {
                if cfg!(target_os = "macos") {
                    "Redo (⌘⇧Z)".to_owned()
                } else {
                    "Redo (Ctrl+Shift+Z)".to_owned()
                }
            },
            |l| {
                if cfg!(target_os = "macos") {
                    format!("Redo: {l} (⌘⇧Z)")
                } else {
                    format!("Redo: {l} (Ctrl+Shift+Z)")
                }
            },
        ))
        .clicked()
    {
        out.commands.push(Command::Redo);
    }
    if ui
        .add_enabled(state.can_undo, egui::Button::new("↩"))
        .on_hover_text(state.undo_label.as_deref().map_or_else(
            || {
                if cfg!(target_os = "macos") {
                    "Undo (⌘Z)".to_owned()
                } else {
                    "Undo (Ctrl+Z)".to_owned()
                }
            },
            |l| {
                if cfg!(target_os = "macos") {
                    format!("Undo: {l} (⌘Z)")
                } else {
                    format!("Undo: {l} (Ctrl+Z)")
                }
            },
        ))
        .clicked()
    {
        out.commands.push(Command::Undo);
    }

    if !state.duplicates.is_empty() {
        let label = if state.duplicates.len() == 1 {
            "1 Duplicate".to_owned()
        } else {
            format!("{} Duplicates", state.duplicates.len())
        };
        if ui
            .add(
                egui::Button::new(
                    RichText::new(label)
                        .font(semibold_font(12.0))
                        .color(palette.bad),
                )
                .fill(palette.bad_soft)
                .stroke(Stroke::new(1.0, palette.bad))
                .corner_radius(CornerRadius::same(7))
                .min_size(Vec2::new(0.0, 30.0)),
            )
            .on_hover_text("Review duplicate clusters")
            .clicked()
        {
            out.open_modal = Some(ActiveModal::MergeAndFix);
        }
    }
}

fn icon_pill_button(
    ui: &mut Ui,
    icon: UiIcon,
    label: &str,
    fg: egui::Color32,
    fill: egui::Color32,
    border: egui::Color32,
) -> egui::Response {
    let font = semibold_font(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), fg);
    let pad_x = 10.0;
    let icon_sz = 13.0;
    let gap = 6.0;
    let w = pad_x + icon_sz + gap + galley.size().x + pad_x;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), egui::Sense::click());
    let bg = if resp.hovered() && fill != egui::Color32::TRANSPARENT {
        egui::Color32::from_rgb(
            fill.r().saturating_add(10),
            fill.g().saturating_add(10),
            fill.b().saturating_add(10),
        )
    } else {
        fill
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(7),
        bg,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + pad_x + icon_sz * 0.5, rect.center().y),
        Vec2::splat(icon_sz),
    );
    paint_ui_icon_in_rect(ui, icon_rect, icon, fg);
    ui.painter().text(
        egui::pos2(icon_rect.right() + gap, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    resp
}

fn render_sync_buttons(
    ui: &mut Ui,
    state: &UiState,
    _compact_header: bool,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut HeaderOutput,
) {
    let pending = state.dry_run.total;
    if state.sync_running {
        egui::Frame::NONE
            .fill(palette.accent_soft)
            .stroke(Stroke::new(1.0, palette.accent))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    paint_spinner(ui, 13.0, palette.accent_text);
                    ui.label(
                        RichText::new("Syncing...")
                            .font(semibold_font(12.0))
                            .color(palette.accent_text),
                    );
                });
            });
    } else if pending > 0 {
        let label = format!("{} ({pending})", catalog.tr("Sync Now"));
        if ui
            .add_enabled_ui(!state.sync_running, |ui| {
                icon_pill_button(
                    ui,
                    UiIcon::RefreshCw,
                    &label,
                    palette.warn,
                    palette.warn_soft,
                    palette.warn,
                )
                .on_hover_text("Run sync now (S)")
            })
            .inner
            .clicked()
        {
            out.host_actions.push(HostAction::TriggerSync {
                provider: None,
                force: false,
            });
        }
        render_pending_changes_popover(ui, state, catalog, palette, &mut out.host_actions);
    } else {
        let sync_hint = if state.accounts.is_empty() {
            "Connect a sync source first"
        } else {
            "Sync connected sources (S)"
        };
        if ui
            .add_enabled_ui(!state.sync_running, |ui| {
                icon_pill_button(
                    ui,
                    UiIcon::RefreshCw,
                    catalog.tr("Sync Now"),
                    palette.text,
                    palette.control,
                    palette.border,
                )
                .on_hover_text(sync_hint)
            })
            .inner
            .clicked()
        {
            if state.accounts.is_empty() {
                out.open_modal = Some(ActiveModal::AddAccount);
            } else {
                out.host_actions.push(HostAction::TriggerSync {
                    provider: None,
                    force: false,
                });
            }
        }
    }
}

/// Interactive V1-style `• N pending ▾` popover showing pending creates/updates/deletes before sync.
pub fn render_pending_changes_popover(
    ui: &mut Ui,
    state: &UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
    host_actions: &mut Vec<HostAction>,
) {
    let pending = state.dry_run.total;
    if pending == 0 {
        return;
    }
    let btn_text = RichText::new(format!("• {pending} pending"))
        .font(semibold_font(11.5))
        .color(palette.warn);
    ui.menu_button(btn_text, |ui| {
        ui.set_min_width(340.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Pending Changes")
                    .font(semibold_font(13.0))
                    .color(palette.text),
            );
            crate::theme::pill_badge(
                ui,
                &pending.to_string(),
                palette.warn,
                palette.warn_soft,
                palette.border,
            );
        });
        ui.add_space(4.0);

        // Summary breakdown (+Create / ~Update / -Delete)
        let creates = state
            .dry_run
            .items
            .iter()
            .filter(|i| i.reason.label().to_ascii_lowercase().contains("new"))
            .count();
        let deletes = state
            .dry_run
            .items
            .iter()
            .filter(|i| i.reason.label().to_ascii_lowercase().contains("delet"))
            .count();
        let updates = state.dry_run.items.len().saturating_sub(creates + deletes);
        ui.horizontal_wrapped(|ui| {
            if creates > 0 {
                crate::theme::pill_badge(
                    ui,
                    &format!("+{creates} Create"),
                    palette.good,
                    palette.good_soft,
                    palette.border,
                );
            }
            if updates > 0 {
                crate::theme::pill_badge(
                    ui,
                    &format!("~{updates} Update"),
                    palette.accent_text,
                    palette.accent_soft,
                    palette.border,
                );
            }
            if deletes > 0 {
                crate::theme::pill_badge(
                    ui,
                    &format!("-{deletes} Delete"),
                    palette.bad,
                    palette.bad_soft,
                    palette.border,
                );
            }
        });
        ui.add_space(4.0);
        ui.separator();

        egui::ScrollArea::vertical()
            .max_height(240.0)
            .show(ui, |ui| {
                if state.dry_run.items.is_empty() {
                    ui.label(
                        RichText::new("No pending changes waiting to push.")
                            .small()
                            .color(palette.text_muted),
                    );
                } else {
                    for item in state.dry_run.items.iter().take(40) {
                        ui.horizontal(|ui| {
                            let (badge, fg, bg) =
                                crate::theme::provider_badge_style(&item.provider, palette);
                            crate::theme::pill_badge(ui, badge, fg, bg, palette.border);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&item.name)
                                        .font(semibold_font(12.0))
                                        .color(palette.text),
                                )
                                .truncate(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(item.reason.label())
                                            .small()
                                            .color(palette.text_muted),
                                    );
                                },
                            );
                        });
                    }
                    if state.dry_run.items.len() > 40 {
                        ui.label(
                            RichText::new(format!(
                                "...and {} more pending changes",
                                state.dry_run.items.len() - 40
                            ))
                            .small()
                            .color(palette.text_muted),
                        );
                    }
                }
            });

        ui.separator();
        ui.horizontal(|ui| {
            if primary_button(ui, catalog.tr("Sync Now"), palette).clicked() {
                host_actions.push(HostAction::TriggerSync {
                    provider: None,
                    force: false,
                });
                ui.close();
            }
        });
    });
}

fn render_data_menus(
    ui: &mut Ui,
    state: &UiState,
    _compact_header: bool,
    catalog: &Catalog,
    palette: &ThemePalette,
    out: &mut HeaderOutput,
) {
    let resp = icon_pill_button(
        ui,
        UiIcon::Download,
        "Import / Export",
        palette.text,
        palette.control,
        palette.border,
    );
    egui::Popup::menu(&resp).show(|ui| {
        ui.set_min_width(230.0);
        ui.label(
            RichText::new("IMPORT CONTACTS")
                .font(semibold_font(10.0))
                .color(palette.text_muted),
        );
        if ui.button("CSV or vCard (.csv, .vcf)...").clicked() {
            out.host_actions.push(HostAction::PickImportFile);
            ui.close();
        }
        if ui
            .button("LinkedIn Connections (Connections.csv)...")
            .clicked()
        {
            out.open_modal = Some(ActiveModal::LinkedInImport);
            ui.close();
        }
        if ui
            .button(format!("{} (Parse Signature)...", catalog.tr("Smart Fill")))
            .clicked()
        {
            out.open_modal = Some(ActiveModal::SmartFill);
            ui.close();
        }

        ui.separator();
        let visible_ids: Vec<uuid::Uuid> = filtered_contacts(state).iter().map(|c| c.id).collect();
        let is_filtered = visible_ids.len() < state.contacts.len() && !visible_ids.is_empty();
        if is_filtered {
            ui.label(
                RichText::new(format!("EXPORT CURRENT VIEW ({})", visible_ids.len()))
                    .font(semibold_font(10.0))
                    .color(palette.accent_text),
            );
            if ui.button("Filtered CSV (.csv)").clicked() {
                out.host_actions.push(HostAction::PickExportFile {
                    format: ExportFormat::Csv,
                    contact_ids: Some(visible_ids.clone()),
                });
                ui.close();
            }
            if ui.button("Filtered vCard (.vcf)").clicked() {
                out.host_actions.push(HostAction::PickExportFile {
                    format: ExportFormat::Vcf,
                    contact_ids: Some(visible_ids.clone()),
                });
                ui.close();
            }
            if ui.button("Filtered Printable List (.html)").clicked() {
                out.host_actions.push(HostAction::PickExportFile {
                    format: ExportFormat::PrintableListHtml,
                    contact_ids: Some(visible_ids.clone()),
                });
                ui.close();
            }
            if ui.button("Filtered Mailing Labels (.html)").clicked() {
                out.host_actions.push(HostAction::PickExportFile {
                    format: ExportFormat::MailingLabelsHtml,
                    contact_ids: Some(visible_ids),
                });
                ui.close();
            }
            ui.separator();
        }
        ui.label(
            RichText::new(format!("EXPORT ALL {} CONTACTS", state.contacts.len()))
                .font(semibold_font(10.0))
                .color(palette.text_muted),
        );
        if ui.button("CSV spreadsheet (.csv)").clicked() {
            out.host_actions.push(HostAction::PickExportFile {
                format: ExportFormat::Csv,
                contact_ids: None,
            });
            ui.close();
        }
        if ui.button("vCard archive (.vcf)").clicked() {
            out.host_actions.push(HostAction::PickExportFile {
                format: ExportFormat::Vcf,
                contact_ids: None,
            });
            ui.close();
        }
        if ui.button("Birthdays & Anniversaries (.ics)").clicked() {
            out.host_actions.push(HostAction::PickExportFile {
                format: ExportFormat::IcsCalendar,
                contact_ids: None,
            });
            ui.close();
        }
        if ui.button("Printable Contact List (.html)").clicked() {
            out.host_actions.push(HostAction::PickExportFile {
                format: ExportFormat::PrintableListHtml,
                contact_ids: None,
            });
            ui.close();
        }
        if ui.button("Mailing Labels Sheet (.html)").clicked() {
            out.host_actions.push(HostAction::PickExportFile {
                format: ExportFormat::MailingLabelsHtml,
                contact_ids: None,
            });
            ui.close();
        }
    });
}

fn render_display_menu(
    ui: &mut Ui,
    state: &mut UiState,
    catalog: &Catalog,
    palette: &ThemePalette,
    host_actions: &mut Vec<HostAction>,
) {
    let (btn_rect, btn_resp) = ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::click());
    let menu_open = egui::Popup::is_id_open(ui.ctx(), btn_resp.id);
    let fill = if menu_open {
        palette.accent_soft
    } else if btn_resp.hovered() {
        palette.hover
    } else {
        palette.control
    };
    let stroke = if menu_open {
        Stroke::new(1.0, palette.accent)
    } else {
        Stroke::new(1.0, palette.border)
    };
    ui.painter().rect(
        btn_rect,
        CornerRadius::same(7),
        fill,
        stroke,
        egui::StrokeKind::Inside,
    );
    paint_ui_icon_in_rect(
        ui,
        btn_rect.shrink(6.0),
        UiIcon::Settings,
        if menu_open {
            palette.accent_text
        } else if btn_resp.hovered() {
            palette.text
        } else {
            palette.text_muted
        },
    );
    btn_resp
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Display & Settings"));
    let btn_resp = btn_resp.on_hover_text("Display & Settings");
    egui::Popup::menu(&btn_resp).show(|ui| {
        ui.set_min_width(220.0);
        ui.label(
            RichText::new("APPEARANCE")
                .font(semibold_font(10.0))
                .color(palette.text_muted),
        );
        ui.horizontal(|ui| {
            ui.selectable_value(&mut state.theme_mode, ThemeMode::Light, catalog.tr("Light"));
            ui.selectable_value(&mut state.theme_mode, ThemeMode::Dark, catalog.tr("Dark"));
            ui.selectable_value(&mut state.theme_mode, ThemeMode::Auto, catalog.tr("Auto"));
        });

        ui.add_space(6.0);
        ui.label(
            RichText::new("FONT")
                .font(semibold_font(10.0))
                .color(palette.text_muted),
        );
        ui.horizontal(|ui| {
            ui.selectable_value(&mut state.ui_font, UiFont::System, catalog.tr("System"))
                .on_hover_text("Native OS UI font (SF Pro on macOS, Segoe UI on Windows)");
            ui.selectable_value(&mut state.ui_font, UiFont::Inter, catalog.tr("Inter"))
                .on_hover_text("ArtCraft bundled Inter typography");
        });

        ui.add_space(6.0);
        ui.label(
            RichText::new("ROW DENSITY")
                .font(semibold_font(10.0))
                .color(palette.text_muted),
        );
        ui.horizontal(|ui| {
            ui.selectable_value(&mut state.density, RowDensity::Comfy, catalog.tr("Comfy"));
            ui.selectable_value(
                &mut state.density,
                RowDensity::Compact,
                catalog.tr("Compact"),
            );
        });

        ui.add_space(6.0);
        ui.label(
            RichText::new("NAME FORMAT & SORT")
                .font(semibold_font(10.0))
                .color(palette.text_muted),
        );
        ui.horizontal(|ui| {
            ui.selectable_value(
                &mut state.name_format,
                NameFormat::FirstLast,
                catalog.tr("First Last"),
            );
            ui.selectable_value(
                &mut state.name_format,
                NameFormat::LastFirst,
                catalog.tr("Last, First"),
            );
        });
        ui.horizontal(|ui| {
            ui.selectable_value(&mut state.sort_column, SortColumn::Name, "Name");
            ui.selectable_value(&mut state.sort_column, SortColumn::Company, "Company");
            ui.selectable_value(&mut state.sort_column, SortColumn::Updated, "Updated");
            if ui
                .small_button(if state.sort_dir == SortDir::Asc {
                    "↑"
                } else {
                    "↓"
                })
                .clicked()
            {
                state.sort_dir = match state.sort_dir {
                    SortDir::Asc => SortDir::Desc,
                    SortDir::Desc => SortDir::Asc,
                };
            }
        });

        ui.add_space(6.0);
        ui.separator();
        ui.label(
            RichText::new("RUNTIME & FOLDERS")
                .font(semibold_font(10.0))
                .color(palette.text_muted),
        );
        ui.horizontal(|ui| {
            ui.label(RichText::new("Tray").small().color(palette.text_muted));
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
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            if ui.button("Open data folder").clicked() {
                host_actions.push(HostAction::OpenDataFolder);
                ui.close();
            }
            if ui.button("Open logs").clicked() {
                host_actions.push(HostAction::OpenLogsFolder);
                ui.close();
            }
        });
    });
}
