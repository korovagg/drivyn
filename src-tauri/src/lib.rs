//! Drivyn — Tauri shell around `drivyn-core`.
//!
//! The UI process runs non-elevated (`asInvoker`); privileged operations are executed by the same
//! executable started in helper mode (`--helper --pipe …`) through UAC. The app lives in the
//! system tray: closing the window hides it, and periodic background checks run every few hours.
//! All testable logic lives in the `drivyn-core` crate.

pub mod commands;
mod elevated;
mod tray;

pub use drivyn_core::{
    autostart, backups, catalog, clipboard, decode, devices, errors, hardware, helper, history,
    http, install, job, log, model, paths, reboot, safety, state, vendors, version, winget, wua,
};

use tauri::Manager;

use crate::http::Http;
use crate::state::AppState;

pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--helper") {
        let pipe = args
            .iter()
            .position(|arg| arg == "--pipe")
            .and_then(|index| args.get(index + 1))
            .cloned()
            .unwrap_or_default();
        if pipe.is_empty() {
            eprintln!("drivyn helper: missing --pipe");
            std::process::exit(2);
        }
        elevated::run_helper(&pipe);
    }

    let _log_guard = log::init();
    tracing::info!("Drivyn {} starting", env!("CARGO_PKG_VERSION"));

    let http = match Http::new() {
        Ok(http) => http,
        Err(err) => {
            tracing::error!("failed to initialise the HTTP client: {err}");
            std::process::exit(1);
        }
    };

    let start_minimized = args.iter().any(|arg| arg == autostart::MINIMIZED_ARG);

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main_window(app);
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_notification::init())
        .manage(AppState::new(http))
        .manage(tray::BackgroundChecks::default())
        .setup(move |app| {
            tray::setup(app)?;
            tray::spawn_background_timer(app.handle().clone());
            autostart::refresh_if_enabled();
            if !start_minimized {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::check_updates,
            commands::install_items,
            commands::reboot_now,
            commands::open_url,
            commands::list_driver_backups,
            commands::restore_driver_backup,
            commands::open_data_folder,
            commands::get_history,
            commands::copy_to_clipboard,
            commands::update_tray_menu,
            commands::set_tray_tooltip,
            commands::set_background_checks,
            commands::get_autostart,
            commands::set_autostart
        ])
        .run(tauri::generate_context!())
        .expect("error while running Drivyn");
}
