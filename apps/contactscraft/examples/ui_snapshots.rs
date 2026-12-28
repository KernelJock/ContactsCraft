//! Automated multi-screen Light & Dark UI snapshot runner for ContactsCraft.
//!
//! Renders key screens using the real `eframe` GPU/OpenGL renderer and saves crisp PNGs
//! into `--out` (default `/tmp/cc-snapshots`).
//!
//! Usage:
//! ```sh
//! ./dev/take-snapshots.sh
//! ```

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use contactscraft_engine::{Engine, InMemoryCredentialStore};
use contactscraft_ui::{ActiveModal, ContactsCraftApp, HelpTab, MergeTab, NavSection, ThemeMode};
use eframe::egui::{self, ColorImage, ScreenshotCallback, ViewportCommand};

#[derive(Clone, Copy)]
struct Shot {
    name: &'static str,
    theme: ThemeMode,
    nav: fn() -> NavSection,
    modal: fn() -> ActiveModal,
    help_tab: HelpTab,
    merge_tab: MergeTab,
}

fn shots() -> Vec<Shot> {
    let mut list = Vec::new();
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        list.push(Shot {
            name: "all-contacts",
            theme,
            nav: || NavSection::AllContacts,
            modal: || ActiveModal::None,
            help_tab: HelpTab::About,
            merge_tab: MergeTab::Duplicates,
        });
        list.push(Shot {
            name: "dashboard",
            theme,
            nav: || NavSection::Dashboard,
            modal: || ActiveModal::None,
            help_tab: HelpTab::About,
            merge_tab: MergeTab::Duplicates,
        });
        list.push(Shot {
            name: "duplicates",
            theme,
            nav: || NavSection::Duplicates,
            modal: || ActiveModal::MergeAndFix,
            help_tab: HelpTab::About,
            merge_tab: MergeTab::Duplicates,
        });
        list.push(Shot {
            name: "hygiene",
            theme,
            nav: || NavSection::Hygiene,
            modal: || ActiveModal::MergeAndFix,
            help_tab: HelpTab::About,
            merge_tab: MergeTab::Hygiene,
        });
        list.push(Shot {
            name: "activity",
            theme,
            nav: || NavSection::Activity,
            modal: || ActiveModal::None,
            help_tab: HelpTab::About,
            merge_tab: MergeTab::Duplicates,
        });
        list.push(Shot {
            name: "sync-sources",
            theme,
            nav: || NavSection::SyncSources,
            modal: || ActiveModal::None,
            help_tab: HelpTab::About,
            merge_tab: MergeTab::Duplicates,
        });
        list.push(Shot {
            name: "help-about",
            theme,
            nav: || NavSection::AllContacts,
            modal: || ActiveModal::Help,
            help_tab: HelpTab::About,
            merge_tab: MergeTab::Duplicates,
        });
        list.push(Shot {
            name: "help-sponsor",
            theme,
            nav: || NavSection::AllContacts,
            modal: || ActiveModal::Help,
            help_tab: HelpTab::Sponsor,
            merge_tab: MergeTab::Duplicates,
        });
    }
    list
}

struct SnapshotRunner {
    app: ContactsCraftApp,
    out_dir: PathBuf,
    shots: Vec<Shot>,
    index: usize,
    settle_frames: u8,
    awaiting_capture: bool,
    applied_index: Option<usize>,
    captured: Arc<Mutex<Option<Arc<ColorImage>>>>,
}

impl SnapshotRunner {
    fn apply_current_shot(&mut self) {
        let Some(shot) = self.shots.get(self.index).copied() else {
            return;
        };
        let state = self.app.ui_state_mut();
        state.theme_mode = shot.theme;
        state.nav = (shot.nav)();
        state.active_modal = (shot.modal)();
        state.help_tab = shot.help_tab;
        state.merge_tab = shot.merge_tab;
        self.applied_index = Some(self.index);
        self.settle_frames = 3;
        self.awaiting_capture = false;
    }

    fn save_screenshot(&self, shot: Shot, img: &ColorImage) {
        let theme_prefix = match shot.theme {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
            ThemeMode::Auto => "auto",
        };
        let path = self
            .out_dir
            .join(format!("{theme_prefix}-{}.png", shot.name));
        let width = u32::try_from(img.size[0]).unwrap_or(0);
        let height = u32::try_from(img.size[1]).unwrap_or(0);
        let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
        if let Err(err) = image::save_buffer(&path, &rgba, width, height, image::ColorType::Rgba8) {
            eprintln!("failed saving {}: {err}", path.display());
        } else {
            println!("saved {} ({width}x{height})", path.display());
        }
    }
}

impl eframe::App for SnapshotRunner {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.index >= self.shots.len() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }

        if self.applied_index != Some(self.index) {
            self.apply_current_shot();
        }

        let ready_img = self.captured.lock().ok().and_then(|mut guard| guard.take());
        if self.awaiting_capture
            && let Some(img) = ready_img
            && let Some(shot) = self.shots.get(self.index).copied()
        {
            self.save_screenshot(shot, &img);
            self.index += 1;
            self.awaiting_capture = false;
            if self.index >= self.shots.len() {
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return;
            }
            self.apply_current_shot();
        }

        self.app.render(ui);

        if self.settle_frames > 0 {
            self.settle_frames -= 1;
            ctx.request_repaint();
        } else if !self.awaiting_capture {
            self.awaiting_capture = true;
            let slot = Arc::clone(&self.captured);
            let repaint_ctx = ctx.clone();
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(ScreenshotCallback::new(
                move |img| {
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(img);
                    }
                    repaint_ctx.request_repaint();
                },
            )));
            ctx.request_repaint();
        }
    }
}

fn parse_args() -> (PathBuf, PathBuf, PathBuf) {
    let mut db = PathBuf::from("/tmp/cc-demo/hub.sqlite");
    let mut backup_dir = PathBuf::from("/tmp/cc-demo/backups");
    let mut out_dir = PathBuf::from("/tmp/cc-snapshots");
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--db" => {
                if let Some(v) = iter.next() {
                    db = PathBuf::from(v);
                }
            }
            "--backup-dir" => {
                if let Some(v) = iter.next() {
                    backup_dir = PathBuf::from(v);
                }
            }
            "--out" => {
                if let Some(v) = iter.next() {
                    out_dir = PathBuf::from(v);
                }
            }
            _ => {}
        }
    }
    (db, backup_dir, out_dir)
}

fn main() -> ExitCode {
    let (db, backup_dir, out_dir) = parse_args();
    if let Err(err) = std::fs::create_dir_all(&out_dir) {
        eprintln!("failed creating {}: {err}", out_dir.display());
        return ExitCode::FAILURE;
    }

    let engine = match Engine::open(
        &db,
        backup_dir,
        None,
        Box::new(InMemoryCredentialStore::default()),
    ) {
        Ok(engine) => engine,
        Err(err) => {
            eprintln!("failed opening demo DB {}: {err}", db.display());
            return ExitCode::FAILURE;
        }
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ContactsCraft Snapshot Runner")
            .with_inner_size([1280.0, 840.0])
            .with_min_inner_size([1280.0, 840.0]),
        ..Default::default()
    };

    let run = eframe::run_native(
        "ContactsCraft Snapshots",
        options,
        Box::new(move |_cc| {
            Ok(Box::new(SnapshotRunner {
                app: ContactsCraftApp::new(engine),
                out_dir,
                shots: shots(),
                index: 0,
                settle_frames: 4,
                awaiting_capture: false,
                applied_index: None,
                captured: Arc::new(Mutex::new(None)),
            }))
        }),
    );

    match run {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("snapshot runner failed: {err}");
            ExitCode::FAILURE
        }
    }
}
