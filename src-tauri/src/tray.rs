//! System tray icon, close-to-tray behaviour and the background update check timer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::menu::{MenuBuilder, MenuItem, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Emitter, Manager, Wry};

pub const EVENT_TRAY_CHECK: &str = "tray-check";
pub const EVENT_BACKGROUND_CHECK: &str = "background-check";
const BACKGROUND_INTERVAL: Duration = Duration::from_secs(3 * 60 * 60);

/// Tray menu items whose labels are localized by the frontend.
pub struct TrayHandles {
    pub open: MenuItem<Wry>,
    pub check: MenuItem<Wry>,
    pub quit: MenuItem<Wry>,
}

/// Whether periodic background checks are enabled (set from the frontend setting).
pub struct BackgroundChecks(pub AtomicBool);

pub fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

pub fn setup(app: &App) -> tauri::Result<()> {
    let open = MenuItemBuilder::with_id("tray-open", "Open Drivyn").build(app)?;
    let check = MenuItemBuilder::with_id("tray-check", "Check for updates").build(app)?;
    let quit = MenuItemBuilder::with_id("tray-quit", "Quit Drivyn").build(app)?;
    let menu = MenuBuilder::new(app)
        .items(&[&open, &check, &quit])
        .build()?;
    let mut builder = TrayIconBuilder::with_id("main-tray")
        .menu(&menu)
        .tooltip("Drivyn")
        .on_menu_event(|app, event| match event.id().as_ref() {
            "tray-open" => show_main_window(app),
            "tray-check" => {
                show_main_window(app);
                let _ = app.emit(EVENT_TRAY_CHECK, ());
            }
            "tray-quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    app.manage(TrayHandles { open, check, quit });
    Ok(())
}

pub fn spawn_background_timer(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(BACKGROUND_INTERVAL).await;
            if app.state::<BackgroundChecks>().0.load(Ordering::SeqCst) {
                let _ = app.emit(EVENT_BACKGROUND_CHECK, ());
            }
        }
    });
}
