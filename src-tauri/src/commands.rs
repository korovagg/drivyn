//! Tauri commands: thin adapters over `drivyn-core` plus the scan orchestrator.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use tauri::{AppHandle, Emitter, State};

use crate::backups;
use crate::catalog;
use crate::clipboard;
use crate::elevated;
use crate::errors::{AppError, ErrorCode};
use crate::hardware::{self, Hardware};
use crate::history;
use crate::http::Http;
use crate::job::{self, JobEvents};
use crate::model::*;
use crate::paths;
use crate::state::{AppState, CachedItem, ItemAction};
use crate::tray::{BackgroundChecks, TrayHandles};
use crate::vendors;
use crate::winget;
use crate::wua;

pub const EVENT_SCAN_PROGRESS: &str = "scan-progress";
pub const EVENT_JOB_PROGRESS: &str = "job-progress";
pub const EVENT_ITEM_FINISHED: &str = "item-finished";
pub const EVENT_SAFETY_REPORT: &str = "safety-report";
pub const EVENT_LOG_LINE: &str = "log-line";

fn emit_scan(app: &AppHandle, source: Source, state: ScanState, error: Option<AppError>) {
    let _ = app.emit(
        EVENT_SCAN_PROGRESS,
        ScanProgress {
            source,
            state,
            error,
        },
    );
}

/// Scans the requested source(s) for updates and caches the result for installation.
#[tauri::command]
pub async fn check_updates(
    app: AppHandle,
    state: State<'_, AppState>,
    kind: Option<ItemKind>,
) -> Result<ScanResult, AppError> {
    let _scan_guard = state.begin_scan()?;
    let want_drivers = kind != Some(ItemKind::Software);
    let want_software = kind != Some(ItemKind::Driver);
    tracing::info!("scan started (kind: {kind:?})");

    let mut cached: Vec<CachedItem> = Vec::new();
    let mut up_to_date: Vec<UpToDateItem> = Vec::new();
    let mut source_errors: Vec<SourceError> = Vec::new();
    let mut hardware_error: Option<AppError> = None;
    // Hardware ids of devices that have a pending Windows Update driver, and whether the
    // Windows Update search succeeded (needed for the "up to date" device list).
    let mut pending_hardware_ids: Vec<String> = Vec::new();
    let mut wua_checked = false;
    // Hardware ids of devices checked by the dedicated vendor adapters (currently Intel DSA).
    let mut covered_hardware_ids: Vec<String> = Vec::new();

    // Hardware inventory (drivers only).
    let hardware: Option<Hardware> = if want_drivers {
        let detected = tokio::task::spawn_blocking(hardware::detect)
            .await
            .unwrap_or_else(|err| {
                Err(AppError::with_detail(
                    ErrorCode::HardwareQueryFailed,
                    err.to_string(),
                ))
            });
        match detected {
            Ok(hw) => Some(hw),
            Err(err) => {
                tracing::warn!("hardware detection failed: {err}");
                hardware_error = Some(err);
                None
            }
        }
    } else {
        None
    };

    // Windows Update drivers.
    if want_drivers {
        emit_scan(&app, Source::WindowsUpdate, ScanState::Started, None);
        let searched = tokio::task::spawn_blocking(wua::search)
            .await
            .unwrap_or_else(|err| {
                Err(AppError::with_detail(
                    ErrorCode::WuaSearchFailed,
                    err.to_string(),
                ))
            });
        match searched {
            Ok(found) => {
                let count = found.len();
                wua_checked = true;
                for (item, descriptor) in found {
                    if let Some(hardware_id) = &descriptor.hardware_id {
                        pending_hardware_ids.push(hardware_id.clone());
                    }
                    cached.push(CachedItem {
                        item,
                        action: ItemAction::Wua {
                            update_id: descriptor.update_id,
                            revision: descriptor.revision,
                        },
                    });
                }
                emit_scan(&app, Source::WindowsUpdate, ScanState::Finished, None);
                tracing::info!("Windows Update scan returned {count} item(s)");
            }
            Err(err) => {
                emit_scan(
                    &app,
                    Source::WindowsUpdate,
                    ScanState::Failed,
                    Some(err.clone()),
                );
                source_errors.push(SourceError {
                    source: Source::WindowsUpdate,
                    error: err,
                });
            }
        }
    }

    // Vendor adapters.
    if let Some(hw) = &hardware {
        for source in vendors::relevant_sources(hw) {
            emit_scan(&app, source, ScanState::Started, None);
        }
        for (source, result) in vendors::check_all(hw, &state.http).await {
            match result {
                Ok(vendor_check) => {
                    let count = vendor_check.offers.len();
                    let current_count = vendor_check.up_to_date.len();
                    covered_hardware_ids.extend(vendor_check.covered_hardware_ids.iter().cloned());
                    for offer in vendor_check.offers {
                        cached.push(CachedItem {
                            item: offer.to_item(),
                            action: ItemAction::Vendor {
                                download_url: offer.download_url.clone(),
                                sha1: offer.sha1.clone(),
                                silent_args: offer.silent_args.clone(),
                                interactive: offer.interactive,
                                vendor: offer.vendor,
                            },
                        });
                    }
                    up_to_date.extend(vendor_check.up_to_date);
                    emit_scan(&app, source, ScanState::Finished, None);
                    tracing::info!(
                        "{source:?} scan returned {count} update(s), {current_count} up-to-date entr(ies)"
                    );
                }
                Err(err) => {
                    emit_scan(&app, source, ScanState::Failed, Some(err.clone()));
                    source_errors.push(SourceError { source, error: err });
                }
            }
        }
    }

    // Remaining devices: Microsoft Update Catalog lookup by hardware id (everything not owned
    // by a dedicated vendor adapter and without a pending Windows Update driver).
    let mut catalog_checked_hardware_ids: Vec<String> = Vec::new();
    if want_drivers {
        if let Some(hw) = &hardware {
            emit_scan(&app, Source::Catalog, ScanState::Started, None);
            match catalog::check(
                hw,
                &covered_hardware_ids,
                &pending_hardware_ids,
                &state.http,
            )
            .await
            {
                Ok(result) => {
                    let count = result.offers.len();
                    let current_count = result.up_to_date.len();
                    for offer in result.offers {
                        cached.push(CachedItem {
                            item: offer.item,
                            action: ItemAction::Catalog {
                                update_id: offer.update_id,
                                hardware_ids: offer.hardware_ids,
                            },
                        });
                    }
                    catalog_checked_hardware_ids.extend(result.checked_hardware_ids);
                    up_to_date.extend(result.up_to_date);
                    emit_scan(&app, Source::Catalog, ScanState::Finished, None);
                    tracing::info!(
                        "Microsoft Update Catalog scan returned {count} update(s), {current_count} up-to-date entr(ies)"
                    );
                }
                Err(err) => {
                    emit_scan(&app, Source::Catalog, ScanState::Failed, Some(err.clone()));
                    source_errors.push(SourceError {
                        source: Source::Catalog,
                        error: err,
                    });
                }
            }
        }
    }

    // Devices checked through Windows Update: third-party hardware without a dedicated adapter
    // is listed as up to date when the Windows Update search succeeded and no driver update is
    // pending for it. Devices already checked in the catalog are reported by that adapter.
    if want_drivers && wua_checked {
        if let Some(hw) = &hardware {
            let devices_current = crate::devices::windows_update_up_to_date(
                hw,
                &pending_hardware_ids,
                &catalog_checked_hardware_ids,
            );
            tracing::info!(
                "Windows Update device check: {} device(s) up to date",
                devices_current.len()
            );
            up_to_date.extend(devices_current);
        }
    }

    // Software via winget.
    if want_software {
        emit_scan(&app, Source::Winget, ScanState::Started, None);
        match winget::check().await {
            Ok(winget_scan) => {
                let count = winget_scan.items.len();
                let current_count = winget_scan.up_to_date.len();
                let scopes = winget::InstalledScopes::load();
                for item in winget_scan.items {
                    let Some(package_id) =
                        winget::package_id_from_item_id(&item.id).map(str::to_string)
                    else {
                        continue;
                    };
                    let user_scope = scopes.is_user_scope(&package_id, &item.name);
                    cached.push(CachedItem {
                        item,
                        action: ItemAction::Winget {
                            package_id,
                            user_scope,
                        },
                    });
                }
                up_to_date.extend(winget_scan.up_to_date);
                emit_scan(&app, Source::Winget, ScanState::Finished, None);
                tracing::info!(
                    "winget scan returned {count} update(s), {current_count} up-to-date entr(ies)"
                );
            }
            Err(err) => {
                emit_scan(&app, Source::Winget, ScanState::Failed, Some(err.clone()));
                source_errors.push(SourceError {
                    source: Source::Winget,
                    error: err,
                });
            }
        }
    }

    // Fill the update date of up-to-date items from the local history when Drivyn installed the
    // current version itself (takes precedence over vendor/driver release dates).
    if !up_to_date.is_empty() {
        let entries = history::load(&paths::data_dir());
        for item in up_to_date.iter_mut() {
            if let Some(timestamp) = history::last_updated_for(&entries, item) {
                item.updated_at = Some(timestamp);
            }
        }
    }

    let items: Vec<UpdateItem> = cached.iter().map(|entry| entry.item.clone()).collect();
    state.replace_cache(cached);
    tracing::info!(
        "scan finished: {} update(s), {} up-to-date, {} source error(s)",
        items.len(),
        up_to_date.len(),
        source_errors.len()
    );
    Ok(ScanResult {
        items,
        up_to_date,
        source_errors,
        hardware_error,
    })
}

struct TauriJobEvents {
    app: AppHandle,
}

impl JobEvents for TauriJobEvents {
    fn job(&self, progress: JobProgress) {
        let _ = self.app.emit(EVENT_JOB_PROGRESS, progress);
    }

    fn item_finished(&self, result: &ItemResult) {
        let _ = self.app.emit(EVENT_ITEM_FINISHED, result);
    }

    fn safety(&self, report: &SafetyReport) {
        let _ = self.app.emit(EVENT_SAFETY_REPORT, report);
    }

    fn log(&self, line: &str) {
        let _ = self.app.emit(EVENT_LOG_LINE, line.to_string());
    }
}

fn is_user_scope_winget(item: &CachedItem) -> bool {
    matches!(
        &item.action,
        ItemAction::Winget {
            user_scope: true,
            ..
        }
    )
}

/// Runs per-user winget upgrades in this (non-elevated) process. Winget refuses to upgrade
/// user-scope packages from an elevated context.
async fn run_user_scope_job(
    items: Vec<CachedItem>,
    ids: Vec<String>,
    events: Arc<dyn JobEvents>,
) -> Result<InstallSummary, AppError> {
    let state = AppState::new(Http::new()?);
    state.replace_cache(items);
    job::install_items(&state, ids, &job::RealRuntime, events).await
}

/// Installs the selected items sequentially. Only items from the last scan can be installed; the
/// job slot is held in this process for the whole run. User-scope winget packages are updated in
/// this non-elevated process; everything else runs in the elevated helper.
#[tauri::command]
pub async fn install_items(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> Result<InstallSummary, AppError> {
    if ids.is_empty() {
        return Err(AppError::new(ErrorCode::InvalidRequest));
    }
    let _job_guard = state.begin_job()?;
    let resolved = state.resolve(&ids);
    let cached_by_id: HashMap<String, CachedItem> = ids
        .iter()
        .zip(resolved.iter())
        .filter_map(|(id, cached)| cached.as_ref().map(|item| (id.clone(), item.clone())))
        .collect();
    let mut elevated_items = Vec::new();
    let mut elevated_ids = Vec::new();
    let mut local_items = Vec::new();
    let mut local_ids = Vec::new();
    for (id, cached) in ids.iter().zip(resolved) {
        match cached {
            Some(item) if is_user_scope_winget(&item) => {
                local_ids.push(id.clone());
                local_items.push(item);
            }
            Some(item) => {
                elevated_ids.push(id.clone());
                elevated_items.push(item);
            }
            None => elevated_ids.push(id.clone()),
        }
    }

    let events: Arc<dyn JobEvents> = Arc::new(TauriJobEvents { app });
    let mut results: HashMap<String, ItemResult> = HashMap::new();
    let mut reboot_required = false;
    let mut safety = None;

    if !elevated_ids.is_empty() {
        let summary = elevated::install_items(elevated_items, elevated_ids, events.clone()).await?;
        reboot_required = summary.reboot_required;
        safety = summary.safety;
        for result in summary.results {
            // Fallback for a per-user package that was not recognized during the scan: retry it
            // in the non-elevated process instead of reporting a failure.
            let needs_local_retry = result.status == ItemStatus::Failed
                && result
                    .error
                    .as_ref()
                    .is_some_and(|error| error.code == ErrorCode::WingetUserScope);
            if needs_local_retry {
                if let Some(cached) = cached_by_id.get(&result.id) {
                    if matches!(cached.action, ItemAction::Winget { .. })
                        && !local_ids.contains(&result.id)
                    {
                        local_ids.push(result.id.clone());
                        local_items.push(cached.clone());
                        continue;
                    }
                }
            }
            results.insert(result.id.clone(), result);
        }
    }

    if !local_items.is_empty() {
        let summary = run_user_scope_job(local_items, local_ids, events).await?;
        reboot_required = reboot_required || summary.reboot_required;
        if safety.is_none() {
            safety = summary.safety;
        }
        for result in summary.results {
            results.insert(result.id.clone(), result);
        }
    }

    let ordered = ids.iter().filter_map(|id| results.remove(id)).collect();
    Ok(InstallSummary {
        results: ordered,
        reboot_required,
        safety,
    })
}

/// Lists driver backup snapshots, newest first.
#[tauri::command]
pub async fn list_driver_backups() -> Result<Vec<backups::BackupInfo>, AppError> {
    let root = paths::backups_dir();
    tokio::task::spawn_blocking(move || backups::list_backups(&root))
        .await
        .map_err(|err| {
            AppError::with_detail(
                ErrorCode::Internal,
                format!("backup list task failed: {err}"),
            )
        })
}

/// Re-installs all driver packages from the named backup snapshot with `pnputil` (in the elevated
/// helper).
#[tauri::command]
pub async fn restore_driver_backup(
    state: State<'_, AppState>,
    name: String,
) -> Result<(), AppError> {
    let _job_guard = state.begin_job()?;
    elevated::restore_driver_backup(name).await
}

/// Opens one of Drivyn's data folders (`logs`, `downloads` or `driver-backups`) in Explorer.
#[tauri::command]
pub fn open_data_folder(folder: String) -> Result<(), AppError> {
    let dir = match folder.as_str() {
        "logs" => paths::logs_dir(),
        "downloads" => paths::downloads_dir(),
        "driver-backups" => paths::backups_dir(),
        _ => {
            return Err(AppError::with_detail(
                ErrorCode::InvalidRequest,
                format!("unknown data folder: {folder}"),
            ));
        }
    };
    // The UI is not elevated: folders like downloads/driver-backups are created by the helper and
    // may not exist yet. Fall back to the data root when the subfolder is missing.
    let target = if dir.is_dir() { dir } else { paths::data_dir() };
    std::process::Command::new("explorer.exe")
        .arg(&target)
        .spawn()
        .map_err(|err| {
            AppError::with_detail(
                ErrorCode::IoFailed,
                format!("cannot open {}: {err}", target.display()),
            )
        })?;
    Ok(())
}

/// Recent install history, newest first.
#[tauri::command]
pub async fn get_history() -> Result<Vec<history::HistoryEntry>, AppError> {
    let root = paths::data_dir();
    tokio::task::spawn_blocking(move || history::load(&root))
        .await
        .map_err(|err| {
            AppError::with_detail(ErrorCode::Internal, format!("history task failed: {err}"))
        })
}

/// Copies text (e.g. diagnostics) to the Windows clipboard.
#[tauri::command]
pub async fn copy_to_clipboard(text: String) -> Result<(), AppError> {
    tokio::task::spawn_blocking(move || clipboard::copy_text(&text))
        .await
        .map_err(|err| {
            AppError::with_detail(ErrorCode::Internal, format!("clipboard task failed: {err}"))
        })?
}

/// Restarts Windows immediately (through the elevated helper, holding the job slot so it cannot
/// race with an install or backup restore).
#[tauri::command]
pub async fn reboot_now(state: State<'_, AppState>) -> Result<(), AppError> {
    let _job_guard = state.begin_job()?;
    tracing::info!("user requested a restart");
    elevated::reboot_now().await
}

/// Updates the localized tray menu labels from the frontend.
#[tauri::command]
pub fn update_tray_menu(
    handles: State<'_, TrayHandles>,
    open: String,
    check: String,
    quit: String,
) -> Result<(), AppError> {
    handles.open.set_text(open).map_err(|err| {
        AppError::with_detail(
            ErrorCode::Internal,
            format!("cannot update tray menu: {err}"),
        )
    })?;
    handles.check.set_text(check).map_err(|err| {
        AppError::with_detail(
            ErrorCode::Internal,
            format!("cannot update tray menu: {err}"),
        )
    })?;
    handles.quit.set_text(quit).map_err(|err| {
        AppError::with_detail(
            ErrorCode::Internal,
            format!("cannot update tray menu: {err}"),
        )
    })?;
    Ok(())
}

/// Sets the tray tooltip (for example "Drivyn — updates: 3").
#[tauri::command]
pub fn set_tray_tooltip(app: AppHandle, text: String) -> Result<(), AppError> {
    if let Some(tray) = app.tray_by_id("main-tray") {
        tray.set_tooltip(Some(text)).map_err(|err| {
            AppError::with_detail(
                ErrorCode::Internal,
                format!("cannot set tray tooltip: {err}"),
            )
        })?;
    }
    Ok(())
}

/// Applies the background check setting and timer interval (hours) from the frontend.
#[tauri::command]
pub fn set_background_checks(
    state: State<'_, BackgroundChecks>,
    enabled: bool,
    interval_hours: u32,
) {
    state.enabled.store(enabled, Ordering::SeqCst);
    state.interval_secs.store(
        u64::from(interval_hours.clamp(1, 168)) * 3600,
        Ordering::SeqCst,
    );
    state.notify.notify_one();
}

/// Whether Drivyn is registered to start at Windows sign-in for this user.
#[tauri::command]
pub fn get_autostart() -> bool {
    crate::autostart::is_enabled()
}

/// Adds/updates or removes the current user's Run entry (`--minimized` when minimized is true).
#[tauri::command]
pub fn set_autostart(enabled: bool, minimized: bool) -> Result<(), AppError> {
    crate::autostart::set_enabled(enabled, minimized)
}

/// Opens an https link from the allowlist in the default browser.
#[tauri::command]
pub fn open_url(url: String) -> Result<(), AppError> {
    let parsed = url::Url::parse(&url)
        .map_err(|err| AppError::with_detail(ErrorCode::OpenUrlBlocked, err.to_string()))?;
    if parsed.scheme() != "https" {
        return Err(AppError::with_detail(
            ErrorCode::OpenUrlBlocked,
            format!("only https links are allowed: {url}"),
        ));
    }
    let host = parsed.host_str().unwrap_or("");
    if !crate::http::host_allowed(host, crate::http::ALLOWED_OPEN_HOSTS) {
        return Err(AppError::with_detail(
            ErrorCode::OpenUrlBlocked,
            format!("host {host} is not allowed"),
        ));
    }
    std::process::Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", &url])
        .spawn()
        .map_err(|err| AppError::with_detail(ErrorCode::OpenUrlBlocked, err.to_string()))?;
    Ok(())
}
