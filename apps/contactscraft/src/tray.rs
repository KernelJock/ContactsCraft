//! Optional OS menu bar / system tray integration with quick sync actions.

use std::sync::{Arc, Mutex};

use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

/// Menu action selected from the system tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    QuickAddSmartFill,
    SyncNow,
    Quit,
}

/// Active desktop tray handle (gracefully absent in headless environments).
pub struct DesktopTray {
    _tray: TrayIcon,
    pending_events: Arc<Mutex<Vec<MenuEvent>>>,
    open_id: MenuId,
    quick_add_id: MenuId,
    sync_id: MenuId,
    quit_id: MenuId,
}

impl DesktopTray {
    /// Attempt to initialize the system tray icon on the main thread, wiring an event handler
    /// that wakes `egui_ctx` even when the desktop window is hidden or idle.
    #[must_use]
    pub fn try_new(egui_ctx: eframe::egui::Context) -> Option<Self> {
        let menu = Menu::new();
        let open_item = MenuItem::new("Open ContactsCraft", true, None);
        let quick_add_item = MenuItem::new("Quick Add Contact (Smart Fill)…", true, None);
        let sync_item = MenuItem::new("Sync Now", true, None);
        let quit_item = MenuItem::new("Quit", true, None);

        let open_id = open_item.id().clone();
        let quick_add_id = quick_add_item.id().clone();
        let sync_id = sync_item.id().clone();
        let quit_id = quit_item.id().clone();

        menu.append(&open_item).ok()?;
        menu.append(&quick_add_item).ok()?;
        menu.append(&sync_item).ok()?;
        menu.append(&quit_item).ok()?;

        let pending_events: Arc<Mutex<Vec<MenuEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let queue_for_handler = Arc::clone(&pending_events);
        MenuEvent::set_event_handler(Some(Arc::new(move |evt| {
            let mut guard = queue_for_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.push(evt);
            drop(guard);
            egui_ctx.request_repaint();
        })));

        let icon = build_icon()?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("ContactsCraft")
            .with_icon(icon)
            .build()
            .ok()?;

        Some(Self {
            _tray: tray,
            pending_events,
            open_id,
            quick_add_id,
            sync_id,
            quit_id,
        })
    }

    /// Poll menu events without blocking.
    #[must_use]
    pub fn poll_actions(&self) -> Vec<TrayAction> {
        let mut drained = Vec::new();
        {
            let mut guard = self
                .pending_events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::swap(&mut drained, &mut *guard);
        }
        while let Ok(evt) = MenuEvent::receiver().try_recv() {
            drained.push(evt);
        }
        let mut actions = Vec::new();
        for evt in drained {
            if evt.id == self.open_id {
                actions.push(TrayAction::ShowWindow);
            } else if evt.id == self.quick_add_id {
                actions.push(TrayAction::QuickAddSmartFill);
            } else if evt.id == self.sync_id {
                actions.push(TrayAction::SyncNow);
            } else if evt.id == self.quit_id {
                actions.push(TrayAction::Quit);
            }
        }
        actions
    }
}

fn build_icon() -> Option<Icon> {
    const ICON_PNG: &[u8] =
        include_bytes!("../../../assets/app-icon/hicolor/64x64/apps/contactscraft.png");
    let img = image::load_from_memory(ICON_PNG).ok()?;
    let resized = img
        .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let (w, h) = resized.dimensions();
    Icon::from_rgba(resized.into_raw(), w, h).ok()
}
