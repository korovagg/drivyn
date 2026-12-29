//! Tauri commands: thin adapters over `drivyn-core` plus the scan orchestrator.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use tauri::{AppHandle, Emitter, State};

use crate::background::{BackgroundState, UpdateNotificationItem};
use crate::backups;
use crate::catalog;
use crate::clipboard;
use crate::elevated::{self, HelperControlState};
use crate::errors::{AppError, ErrorCode};
use crate::hardware::{self, Hardware, Vendor};
use crate::helper::HelperControl;
use crate::history;
use crate::install;
use crate::job::{self, JobEvents};
use crate::model::*;
use crate::paths;
use crate::settings::{self, Settings, SourceSettings};
use crate::state::{AppState, CachedItem, ItemAction};
use crate::vendors;
use crate::winget;
use crate::wua;

pub const EVENT_SCAN_PROGRESS: &str = "scan-progress";
pub const EVENT_JOB_PROGRESS: &str = "job-progress";
pub const EVENT_ITEM_FINISHED: &str = "item-finished";
pub const EVENT_SAFETY_REPORT: &str = "safety-report";
pub const EVENT_LOG_LINE: &str = "log-line";

fn emit_scan(app: Option<&AppHandle>, source: Source, state: ScanState, error: Option<AppError>) {
    if let Some(app) = app {
        let _ = app.emit(
            EVENT_SCAN_PROGRESS,
            ScanProgress {
                source,
                state,
                error,
            },
        );
    }
}

/// Scans the requested source(s) for updates and caches the result for installation. Shared by
/// the UI command, the window-less background checks and the CLI.
#[tauri::command]
pub async fn check_updates(
    app: AppHandle,
    state: State<'_, AppState>,
    background: State<'_, BackgroundState>,
    kind: Option<ItemKind>,
) -> Result<ScanResult, AppError> {
    background.wait_for_background_scan().await;
    let sources = settings::load(&paths::data_dir()).sources;
    let result = scan_all(Some(&app), &state, kind, &sources).await?;
    background.set_last_scan(result.clone());
    Ok(result)
}

/// Runs all enabled sources. Independent sources (Windows Update, vendor adapters, winget) run
/// concurrently; the Microsoft Update Catalog runs afterwards because it skips devices already
/// covered by them. Cancellation skips remaining stages and returns the partial result with
/// `cancelled: true`.
pub async fn scan_all(
    app: Option<&AppHandle>,
    state: &AppState,
    kind: Option<ItemKind>,
    sources: &SourceSettings,
) -> Result<ScanResult, AppError> {
    let _scan_guard = state.begin_scan()?;
    let want_drivers = kind != Some(ItemKind::Software) && sources.any_driver();
    let want_software = kind != Some(ItemKind::Driver) && sources.winget;
    tracing::info!(target: "scan", "scan started (kind: {kind:?})");

    let mut cached: Vec<CachedItem> = Vec::new();
    let mut up_to_date: Vec<UpToDateItem> = Vec::new();
    let mut source_errors: Vec<SourceError> = Vec::new();
    let mut hardware_error: Option<AppError> = None;

    if !want_drivers && !want_software {
        tracing::info!(target: "scan", "all requested sources are disabled");
        return Ok(ScanResult {
            items: Vec::new(),
            up_to_date: Vec::new(),
            source_errors: Vec::new(),
            hardware_error: None,
            cancelled: false,
        });
    }

    // Hardware inventory (needed for driver sources).
    let hardware: Option<Hardware> = if want_drivers {
        let detected = tokio::task::spawn_blocking(hardware::detect)
            .await
            .unwrap_or_else(|err| {
                Err(AppError::with_detail(
                    ErrorCode::HardwareQueryFailed,
                    format!("hardware task failed: {err}"),
                ))
            });
        match detected {
            Ok(hw) => Some(hw),
            Err(err) => {
                tracing::warn!(target: "scan", "hardware detection failed: {err}");
                hardware_error = Some(err);
                None
            }
        }
    } else {
        None
    };

    if state.scan_cancelled() {
        tracing::info!(target: "scan", "scan cancelled before starting the sources");
        return Ok(ScanResult {
            items: Vec::new(),
            up_to_date: Vec::new(),
            source_errors: Vec::new(),
            hardware_error,
            cancelled: true,
        });
    }

    let wua_future = async {
        if !want_drivers || !sources.windows_update {
            return None;
        }
        emit_scan(app, Source::WindowsUpdate, ScanState::Started, None);
        let searched = tokio::task::spawn_blocking(wua::search)
            .await
            .unwrap_or_else(|err| {
                Err(AppError::with_detail(
                    ErrorCode::WuaSearchFailed,
                    format!("Windows Update task failed: {err}"),
                ))
            });
        match &searched {
            Ok(_) => emit_scan(app, Source::WindowsUpdate, ScanState::Finished, None),
            Err(err) => emit_scan(
                app,
                Source::WindowsUpdate,
                ScanState::Failed,
                Some(err.clone()),
            ),
        }
        Some(searched)
    };

    let winget_future = async {
        if !want_software {
            return None;
        }
        emit_scan(app, Source::Winget, ScanState::Started, None);
        let result = winget::check().await;
        match &result {
            Ok(scan) => {
                emit_scan(app, Source::Winget, ScanState::Finished, None);
                tracing::info!(
                    target: "scan",
                    "winget scan returned {} update(s), {} up-to-date entr(ies)",
                    scan.items.len(),
                    scan.up_to_date.len()
                );
            }
            Err(err) => emit_scan(app, Source::Winget, ScanState::Failed, Some(err.clone())),
        }
        Some(result)
    };

    let nvidia_future = async {
        if !want_drivers || !sources.nvidia {
            return None;
        }
        let hw = hardware.as_ref()?;
        if !hw.has_gpu_of(Vendor::Nvidia) {
            return None;
        }
        emit_scan(app, Source::Nvidia, ScanState::Started, None);
        let result = vendors::check_source(Source::Nvidia, hw, &state.http).await;
        match &result {
            Ok(_) => emit_scan(app, Source::Nvidia, ScanState::Finished, None),
            Err(err) => emit_scan(app, Source::Nvidia, ScanState::Failed, Some(err.clone())),
        }
        Some((Source::Nvidia, result))
    };
    let amd_future = async {
        if !want_drivers || !sources.amd {
            return None;
        }
        let hw = hardware.as_ref()?;
        if !hw.has_amd_platform() {
            return None;
        }
        emit_scan(app, Source::Amd, ScanState::Started, None);
        let result = vendors::check_source(Source::Amd, hw, &state.http).await;
        match &result {
            Ok(_) => emit_scan(app, Source::Amd, ScanState::Finished, None),
            Err(err) => emit_scan(app, Source::Amd, ScanState::Failed, Some(err.clone())),
        }
        Some((Source::Amd, result))
    };
    let intel_future = async {
        if !want_drivers || !sources.intel {
            return None;
        }
        let hw = hardware.as_ref()?;
        if !hw.has_intel_platform() {
            return None;
        }
        emit_scan(app, Source::Intel, ScanState::Started, None);
        let result = vendors::check_source(Source::Intel, hw, &state.http).await;
        match &result {
            Ok(_) => emit_scan(app, Source::Intel, ScanState::Finished, None),
            Err(err) => emit_scan(app, Source::Intel, ScanState::Failed, Some(err.clone())),
        }
        Some((Source::Intel, result))
    };

    let (wua_result, winget_result, nvidia_result, amd_result, intel_result) = tokio::join!(
        wua_future,
        winget_future,
        nvidia_future,
        amd_future,
        intel_future
    );

    // Windows Update results.
    let mut pending_hardware_ids: Vec<String> = Vec::new();
    let mut wua_checked = false;
    if let Some(result) = wua_result {
        match result {
            Ok(found) => {
                wua_checked = true;
                let count = found.len();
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
                tracing::info!(
                    target: "scan",
                    "Windows Update scan returned {count} item(s)"
                );
            }
            Err(err) => {
                tracing::warn!(target: "scan", "Windows Update scan failed: {err}");
                source_errors.push(SourceError {
                    source: Source::WindowsUpdate,
                    error: err,
                });
            }
        }
    }

    // Vendor adapters.
    let mut covered_hardware_ids: Vec<String> = Vec::new();
    for entry in [nvidia_result, amd_result, intel_result]
        .into_iter()
        .flatten()
    {
        match entry {
            (source, Ok(vendor_check)) => {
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
                tracing::info!(
                    target: "scan",
                    "{source:?} scan returned {count} update(s), {current_count} up-to-date entr(ies)"
                );
            }
            (source, Err(err)) => {
                tracing::warn!(target: "scan", "{source:?} scan failed: {err}");
                source_errors.push(SourceError { source, error: err });
            }
        }
    }

    // Software via winget.
    if let Some(result) = winget_result {
        match result {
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
                tracing::info!(
                    target: "scan",
                    "winget scan returned {count} update(s), {current_count} up-to-date entr(ies)"
                );
            }
            Err(err) => {
                tracing::warn!(target: "scan", "winget scan failed: {err}");
                source_errors.push(SourceError {
                    source: Source::Winget,
                    error: err,
                });
            }
        }
    }

    let mut cancelled = state.scan_cancelled();

    // Remaining devices: Microsoft Update Catalog lookup by hardware id (everything not owned
    // by a dedicated vendor adapter and without a pending Windows Update driver).
    let mut catalog_checked_hardware_ids: Vec<String> = Vec::new();
    if !cancelled && want_drivers && sources.catalog {
        if let Some(hw) = &hardware {
            emit_scan(app, Source::Catalog, ScanState::Started, None);
            let control = state.control();
            match catalog::check(
                hw,
                &covered_hardware_ids,
                &pending_hardware_ids,
                &state.http,
                Some(&control),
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
                    tracing::info!(
                        target: "scan",
                        "Microsoft Update Catalog scan returned {count} update(s), {current_count} up-to-date entr(ies)"
                    );
                    if state.scan_cancelled() {
                        emit_scan(
                            app,
                            Source::Catalog,
                            ScanState::Failed,
                            Some(AppError::new(ErrorCode::Cancelled)),
                        );
                    } else {
                        emit_scan(app, Source::Catalog, ScanState::Finished, None);
                    }
                }
                Err(err) => {
                    emit_scan(app, Source::Catalog, ScanState::Failed, Some(err.clone()));
                    tracing::warn!(target: "scan", "Microsoft Update Catalog scan failed: {err}");
                    source_errors.push(SourceError {
                        source: Source::Catalog,
                        error: err,
                    });
                }
            }
        }
    }
    if state.scan_cancelled() {
        cancelled = true;
    }

    // Devices checked through Windows Update: third-party hardware without a dedicated adapter
    // is listed as up to date when the Windows Update search succeeded and no driver update is
    // pending for it. Skipped for cancelled scans (the result would be incomplete).
    if !cancelled && want_drivers && wua_checked {
        if let Some(hw) = &hardware {
            let devices_current = crate::devices::windows_update_up_to_date(
                hw,
                &pending_hardware_ids,
                &catalog_checked_hardware_ids,
            );
            tracing::info!(
                target: "scan",
                "Windows Update device check: {} device(s) up to date",
                devices_current.len()
            );
            up_to_date.extend(devices_current);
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
        target: "scan",
        "scan finished: {} update(s), {} up-to-date, {} source error(s), cancelled: {}",
        items.len(),
        up_to_date.len(),
        source_errors.len(),
        cancelled
    );
    Ok(ScanResult {
        items,
        up_to_date,
        source_errors,
        hardware_error,
        cancelled,
    })
}

pub(crate) struct TauriJobEvents {
    pub app: AppHandle,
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

pub(crate) fn is_user_scope_winget(item: &CachedItem) -> bool {
    matches!(
        &item.action,
        ItemAction::Winget {
            user_scope: true,
            ..
        }
    )
}

/// Installs the selected items sequentially. Only items from the last scan can be installed; the
/// job slot is held in this process for the whole run. User-scope winget packages are updated in
/// this non-elevated process; everything else runs in the elevated helper. Cancel/pause controls
/// are forwarded to the helper while it runs.
#[tauri::command]
pub async fn install_items(
    app: AppHandle,
    state: State<'_, AppState>,
    background: State<'_, BackgroundState>,
    helper_control: State<'_, HelperControlState>,
    ids: Vec<String>,
) -> Result<InstallSummary, AppError> {
    if ids.is_empty() {
        return Err(AppError::new(ErrorCode::InvalidRequest));
    }
    // Leftovers from a previous crashed job must never be picked up as a fresh download.
    let _ = tokio::task::spawn_blocking(|| install::cleanup_downloads_dir(&paths::downloads_dir()))
        .await;
    let _job_guard = state.begin_job()?;
    let resolved = state.resolve(&ids);
    let cached_by_id: HashMap<String, CachedItem> = ids
        .iter()
        .zip(resolved.iter())
        .filter_map(|(id, cached)| cached.as_ref().map(|item| (id.clone(), item.clone())))
        .collect();
    let mut elevated_items = Vec::new();
    let mut elevated_ids = Vec::new();
    let mut local_ids = Vec::new();
    for (id, cached) in ids.iter().zip(resolved) {
        match cached {
            Some(item) if is_user_scope_winget(&item) => local_ids.push(id.clone()),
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
        let summary = elevated::install_items(
            elevated_items,
            elevated_ids,
            events.clone(),
            &helper_control,
        )
        .await?;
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
                        continue;
                    }
                }
            }
            results.insert(result.id.clone(), result);
        }
    }

    if !local_ids.is_empty() {
        let summary =
            job::install_items_locked(&state, local_ids, &job::RealRuntime, events).await?;
        reboot_required = reboot_required || summary.reboot_required;
        if safety.is_none() {
            safety = summary.safety;
        }
        for result in summary.results {
            results.insert(result.id.clone(), result);
        }
    }

    let ordered: Vec<ItemResult> = ids.iter().filter_map(|id| results.remove(id)).collect();
    // Keep the cached scan in sync so a window recreated from the tray does not show items
    // that were just installed as still available.
    let done_ids: HashSet<&str> = ordered
        .iter()
        .filter(|result| result.status == ItemStatus::Done)
        .map(|result| result.id.as_str())
        .collect();
    if !done_ids.is_empty() {
        if let Some(mut cached_scan) = background.last_scan() {
            let updated_at = chrono::Utc::now().to_rfc3339();
            let mut moved = Vec::new();
            cached_scan.items.retain(|item| {
                if done_ids.contains(item.id.as_str()) {
                    moved.push(UpToDateItem {
                        kind: item.kind,
                        source: item.source,
                        category: item.category.clone(),
                        name: item.name.clone(),
                        installed_version: Some(item.available_version.clone()),
                        latest_version: Some(item.available_version.clone()),
                        item_id: Some(item.id.clone()),
                        updated_at: Some(updated_at.clone()),
                    });
                    false
                } else {
                    true
                }
            });
            cached_scan.up_to_date.splice(0..0, moved);
            let ignored = background.settings().ignored;
            let count = crate::background::count_visible(&cached_scan.items, &ignored);
            background.set_last_count(count);
            background.set_last_scan(cached_scan);
        }
    }
    Ok(InstallSummary {
        results: ordered,
        reboot_required,
        safety,
    })
}

/// Requests cancellation of the running scan (takes effect between sources / catalog lookups).
#[tauri::command]
pub fn cancel_scan(state: State<'_, AppState>) {
    tracing::info!(target: "scan", "user requested scan cancellation");
    state.cancel_scan();
}

/// Requests cancellation of the running install job (current installer finishes, remaining items
/// are skipped; a download is aborted immediately).
#[tauri::command]
pub fn cancel_job(state: State<'_, AppState>, helper_control: State<'_, HelperControlState>) {
    tracing::info!(target: "job", "user requested job cancellation");
    state.cancel_job();
    helper_control.send(HelperControl::Cancel);
}

/// Pauses or resumes the running install job (downloads pause immediately, queued items wait).
#[tauri::command]
pub fn set_job_paused(
    state: State<'_, AppState>,
    helper_control: State<'_, HelperControlState>,
    paused: bool,
) {
    state.set_job_paused(paused);
    helper_control.send(if paused {
        HelperControl::Pause
    } else {
        HelperControl::Resume
    });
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

/// Lists the individual driver packages inside one backup snapshot.
#[tauri::command]
pub async fn list_driver_backup_drivers(
    name: String,
) -> Result<Vec<backups::BackupDriver>, AppError> {
    let root = paths::backups_dir();
    tokio::task::spawn_blocking(move || backups::list_backup_drivers(&root, &name))
        .await
        .map_err(|err| {
            AppError::with_detail(
                ErrorCode::Internal,
                format!("backup driver list task failed: {err}"),
            )
        })?
}

/// Re-installs all driver packages from the named backup snapshot, or one `.inf` when `inf` is
/// given, with `pnputil` (in the elevated helper).
#[tauri::command]
pub async fn restore_driver_backup(
    state: State<'_, AppState>,
    name: String,
    inf: Option<String>,
) -> Result<(), AppError> {
    let _job_guard = state.begin_job()?;
    elevated::restore_driver_backup(name, inf).await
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

/// Returns the persisted settings (Rust owns `settings.json`; the UI keeps no copy of its own).
#[tauri::command]
pub fn get_settings() -> Settings {
    settings::load(&paths::data_dir())
}

/// Normalizes, persists and applies settings to the running background worker and tray.
#[tauri::command]
pub fn save_settings(app: AppHandle, settings: Settings) -> Result<Settings, AppError> {
    crate::background::apply_settings(&app, settings)
}

/// Called by the UI after a background scan while the window exists. The same dedup state as the
/// window-less background worker is used (new updates or at most one reminder per 24 hours).
#[tauri::command]
pub fn notify_updates(app: AppHandle, items: Vec<UpdateNotificationItem>) -> bool {
    crate::background::notify_updates_available(&app, &items)
}

/// Returns (and clears) a pending notification click action (`updates` or `updater`).
#[tauri::command]
pub fn take_pending_notification_action(background: State<'_, BackgroundState>) -> Option<String> {
    background.take_pending_notification_action()
}

/// Updates the tray tooltip and remembers the visible update count for language changes.
#[tauri::command]
pub fn set_update_count(app: AppHandle, count: usize) {
    crate::background::set_update_count(&app, count);
}

/// Returns and clears a pending tray "Check for updates" request made while no window existed.
#[tauri::command]
pub fn take_pending_check(background: State<'_, BackgroundState>) -> bool {
    background.take_pending_check()
}

/// Returns the last scan result so a recreated window can show results immediately.
#[tauri::command]
pub fn get_last_scan(background: State<'_, BackgroundState>) -> Option<ScanResult> {
    background.last_scan()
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

/// Opens an https link from the fixed allowlist in the default browser (About, licenses, vendor
/// database pages).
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
    open_in_browser(&url)
}

/// Opens an item "Details" link (winget release notes / vendor homepage): any https URL without
/// embedded credentials is accepted, http and other schemes are rejected.
#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), AppError> {
    if !winget::details::is_openable_details_url(&url) {
        return Err(AppError::with_detail(
            ErrorCode::OpenUrlBlocked,
            format!("only https links are allowed: {url}"),
        ));
    }
    open_in_browser(&url)
}

fn open_in_browser(url: &str) -> Result<(), AppError> {
    std::process::Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn()
        .map_err(|err| AppError::with_detail(ErrorCode::OpenUrlBlocked, err.to_string()))?;
    Ok(())
}

/// Opens Windows' System Protection settings so the user can turn System Restore on when a
/// restore point could not be created.
#[tauri::command]
pub fn open_system_protection() -> Result<(), AppError> {
    let system_root =
        std::env::var_os("SystemRoot").unwrap_or_else(|| std::ffi::OsString::from(r"C:\Windows"));
    let tool = std::path::PathBuf::from(system_root)
        .join("System32")
        .join("SystemPropertiesProtection.exe");
    std::process::Command::new(tool).spawn().map_err(|err| {
        AppError::with_detail(
            ErrorCode::IoFailed,
            format!("cannot open System Protection settings: {err}"),
        )
    })?;
    Ok(())
}
