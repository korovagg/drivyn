//! Tauri commands: thin adapters over `drivyn-core` plus the scan orchestrator.

use std::sync::Arc;

use tauri::{AppHandle, Emitter, State};

use crate::backups;
use crate::clipboard;
use crate::errors::{AppError, ErrorCode};
use crate::hardware::{self, Hardware};
use crate::history;
use crate::job::{self, JobEvents};
use crate::model::*;
use crate::paths;
use crate::state::{AppState, CachedItem, ItemAction};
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

    // Devices checked through Windows Update: third-party hardware without a dedicated adapter
    // is listed as up to date when the Windows Update search succeeded and no driver update is
    // pending for it.
    if want_drivers && wua_checked {
        if let Some(hw) = &hardware {
            let devices_current =
                crate::devices::windows_update_up_to_date(hw, &pending_hardware_ids);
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
                for item in winget_scan.items {
                    let Some(package_id) =
                        winget::package_id_from_item_id(&item.id).map(str::to_string)
                    else {
                        continue;
                    };
                    cached.push(CachedItem {
                        item,
                        action: ItemAction::Winget { package_id },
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

/// Installs the selected items sequentially. Only items from the last scan can be installed.
#[tauri::command]
pub async fn install_items(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> Result<InstallSummary, AppError> {
    let events: Arc<dyn JobEvents> = Arc::new(TauriJobEvents { app });
    job::install_items(&state, ids, &job::RealRuntime, events).await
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

/// Re-installs all driver packages from the named backup snapshot with `pnputil`.
#[tauri::command]
pub async fn restore_driver_backup(
    state: State<'_, AppState>,
    name: String,
) -> Result<(), AppError> {
    let _job_guard = state.begin_job()?;
    let root = paths::backups_dir();
    tokio::task::spawn_blocking(move || backups::restore_backup(&root, &name))
        .await
        .map_err(|err| {
            AppError::with_detail(
                ErrorCode::Internal,
                format!("driver restore task failed: {err}"),
            )
        })?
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
    paths::ensure_dir(&dir).map_err(|err| {
        AppError::with_detail(
            ErrorCode::IoFailed,
            format!("cannot create {}: {err}", dir.display()),
        )
    })?;
    std::process::Command::new("explorer.exe")
        .arg(&dir)
        .spawn()
        .map_err(|err| {
            AppError::with_detail(
                ErrorCode::IoFailed,
                format!("cannot open {}: {err}", dir.display()),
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

/// Restarts Windows immediately.
#[tauri::command]
pub async fn reboot_now() -> Result<(), AppError> {
    tracing::info!("user requested a restart");
    let output = std::process::Command::new("shutdown.exe")
        .args(["/r", "/t", "0"])
        .output()
        .map_err(|err| AppError::with_detail(ErrorCode::RebootFailed, err.to_string()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(AppError::with_detail(
            ErrorCode::RebootFailed,
            format!("shutdown.exe exited with code {:?}", output.status.code()),
        ))
    }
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
