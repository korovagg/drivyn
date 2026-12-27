//! Drivyn — Tauri shell around `drivyn-core`.
//!
//! The app binary embeds a `requireAdministrator` manifest and a per-machine NSIS installer,
//! so all testable logic lives in the `drivyn-core` crate (run its tests with
//! `cargo test --manifest-path crates/drivyn-core/Cargo.toml --lib`).

pub mod commands;

pub use drivyn_core::{
    backups, clipboard, decode, devices, errors, hardware, history, http, install, job, log, model,
    paths, reboot, safety, state, vendors, version, winget, wua,
};

use crate::http::Http;
use crate::state::AppState;

pub fn run() {
    let _log_guard = log::init();
    tracing::info!("Drivyn {} starting", env!("CARGO_PKG_VERSION"));

    let http = match Http::new() {
        Ok(http) => http,
        Err(err) => {
            tracing::error!("failed to initialise the HTTP client: {err}");
            std::process::exit(1);
        }
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(AppState::new(http))
        .invoke_handler(tauri::generate_handler![
            commands::check_updates,
            commands::install_items,
            commands::reboot_now,
            commands::open_url,
            commands::list_driver_backups,
            commands::restore_driver_backup,
            commands::open_data_folder,
            commands::get_history,
            commands::copy_to_clipboard
        ])
        .run(tauri::generate_context!())
        .expect("error while running Drivyn");
}
