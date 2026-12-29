//! Drivyn — Tauri shell around `drivyn-core`.
//!
//! The UI process runs non-elevated (`asInvoker`); privileged operations are executed by the same
//! executable started in helper mode (`--helper --pipe …`) through UAC. The app lives in the
//! system tray: closing the window hides it, and periodic background checks run every few hours.
//! All testable logic lives in the `drivyn-core` crate.

mod background;
mod cli;
pub mod commands;
mod elevated;
mod tray;
mod window;

pub use drivyn_core::{
    auto_update, autostart, backups, catalog, clipboard, decode, devices, errors, hardware, helper,
    history, http, install, job, log, model, notifications, paths, reboot, safety, settings, state,
    vendors, version, winget, wua,
};

use std::sync::atomic::Ordering;

use tauri::Manager;
use tauri_plugin_notification::NotificationExt;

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

    if let Some(code) = cli::try_run(&args) {
        std::process::exit(code);
    }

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
        .manage(elevated::HelperControlState::default())
        .setup(move |app| {
            let settings_now = settings::load(&paths::data_dir());
            let language = settings_now.effective_language();
            {
                let checks = app.state::<tray::BackgroundChecks>();
                checks
                    .enabled
                    .store(settings_now.background_checks, Ordering::SeqCst);
                checks.interval_secs.store(
                    u64::from(settings_now.background_interval_hours) * 3600,
                    Ordering::SeqCst,
                );
            }
            tray::setup(app, &language)?;
            app.manage(background::BackgroundState::new(settings_now.clone()));

            // Clicking a toast brings up the window; `kind` tells the UI whether to open the
            // "What's new" dialog for an app update.
            let handle = app.handle().clone();
            let _ = app.notification().on_action(move |action| {
                if action.action_id() != "tap" {
                    return;
                }
                let kind = action
                    .notification()
                    .and_then(|notification| notification.extra().get("kind"))
                    .and_then(|value| value.as_str())
                    .unwrap_or("updates")
                    .to_string();
                background::handle_notification_action(&handle, &kind);
            });

            tray::spawn_background_timer(app.handle().clone());
            autostart::refresh_if_enabled();
            // Best-effort cleanup of downloads left over from a crashed job (the elevated helper
            // repeats this before every install, where it has write access for sure).
            let _ = install::cleanup_downloads_dir(&paths::downloads_dir());
            if start_minimized {
                background::spawn_startup_checks(app.handle().clone(), &settings_now);
            } else {
                window::show_main_window(app.handle());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let app = window.app_handle();
                if app.state::<AppState>().is_busy() {
                    // Never tear down the UI while a scan or an install job is still using it;
                    // hide now and let the watcher destroy the window once the work finishes.
                    let _ = window.hide();
                    if background::request_deferred_close(
                        &app.state::<background::BackgroundState>(),
                    ) {
                        tauri::async_runtime::spawn(background::destroy_after_busy(app.clone()));
                    }
                } else {
                    background::cancel_deferred_close(&app.state::<background::BackgroundState>());
                    let _ = window.destroy();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::check_updates,
            commands::install_items,
            commands::cancel_scan,
            commands::cancel_job,
            commands::set_job_paused,
            commands::reboot_now,
            commands::open_url,
            commands::open_external_url,
            commands::open_system_protection,
            commands::list_driver_backups,
            commands::list_driver_backup_drivers,
            commands::restore_driver_backup,
            commands::open_data_folder,
            commands::get_history,
            commands::copy_to_clipboard,
            commands::get_last_scan,
            commands::take_pending_check,
            commands::take_pending_notification_action,
            commands::notify_updates,
            commands::get_settings,
            commands::save_settings,
            commands::set_update_count,
            commands::get_autostart,
            commands::set_autostart
        ])
        .build(tauri::generate_context!())
        .expect("error while building Drivyn")
        .run(|_app, event| {
            if let tauri::RunEvent::ExitRequested { code, api, .. } = event {
                if code.is_none() {
                    // Closing the last window only sends Drivyn to the tray; it stays alive for
                    // background checks until the tray "Quit" item asks for an explicit exit.
                    api.prevent_exit();
                }
            }
        });
}
