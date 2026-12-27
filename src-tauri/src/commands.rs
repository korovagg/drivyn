//! Tauri commands and the install orchestrator.

use std::collections::HashMap;

use tauri::{AppHandle, Emitter, Manager, State};

use crate::errors::{AppError, ErrorCode};
use crate::hardware::{self, Hardware, Vendor};
use crate::install;
use crate::model::*;
use crate::reboot;
use crate::safety;
use crate::state::{AppState, CachedItem, ItemAction};
use crate::vendors;
use crate::winget;
use crate::winget::runner::WingetExit;
use crate::wua::{self, WuaDescriptor, WuaPhase};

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

fn emit_job(app: &AppHandle, progress: JobProgress) {
    let _ = app.emit(EVENT_JOB_PROGRESS, progress);
}

fn emit_item_finished(app: &AppHandle, result: &ItemResult) {
    let _ = app.emit(EVENT_ITEM_FINISHED, result);
}

fn emit_log(app: &AppHandle, line: &str) {
    tracing::info!("{line}");
    let _ = app.emit(EVENT_LOG_LINE, line.to_string());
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

struct ItemOutcome {
    reboot_required: bool,
}

struct ItemFailure {
    status: ItemStatus,
    error: Option<AppError>,
}

impl ItemFailure {
    fn failed(error: AppError) -> Self {
        Self {
            status: ItemStatus::Failed,
            error: Some(error),
        }
    }

    fn skipped() -> Self {
        Self {
            status: ItemStatus::Skipped,
            error: None,
        }
    }
}

fn vendor_name(vendor: Vendor) -> &'static str {
    match vendor {
        Vendor::Nvidia => "NVIDIA",
        Vendor::Amd => "AMD",
        Vendor::Intel => "Intel",
        Vendor::Other => "vendor",
    }
}

fn remove_quietly(path: &std::path::Path) {
    let _ = std::fs::remove_file(path);
}

async fn run_item(app: &AppHandle, cached: &CachedItem) -> Result<ItemOutcome, ItemFailure> {
    let id = cached.item.id.clone();
    match &cached.action {
        ItemAction::Winget { package_id } => {
            let app_lines = app.clone();
            let on_line = move |line: String| {
                let _ = app_lines.emit(EVENT_LOG_LINE, format!("[winget] {line}"));
            };
            emit_log(app, &format!("winget: upgrading {package_id}"));
            emit_job(
                app,
                JobProgress::message(&id, JobPhase::Downloading, "wingetUpdating", package_id),
            );
            let result = winget::runner::upgrade_package(package_id, &on_line).await;
            match result {
                Ok(WingetExit::Success) => Ok(ItemOutcome {
                    reboot_required: false,
                }),
                Ok(WingetExit::Skipped) => Err(ItemFailure::skipped()),
                Ok(WingetExit::RebootRequired) => Ok(ItemOutcome {
                    reboot_required: true,
                }),
                Ok(WingetExit::Failed) => Err(ItemFailure::failed(
                    AppError::new(ErrorCode::WingetInstallFailed).param("code", "unknown"),
                )),
                Err(err) => Err(ItemFailure::failed(err)),
            }
        }
        ItemAction::Wua {
            update_id,
            revision,
        } => {
            let app_phase = app.clone();
            let id_phase = id.clone();
            let update_label = update_id.clone();
            let on_phase = move |phase: WuaPhase| {
                let job_phase = match phase {
                    WuaPhase::Downloading => JobPhase::Downloading,
                    WuaPhase::Installing => JobPhase::Installing,
                };
                emit_log(
                    &app_phase,
                    &format!("windows update: {phase:?} update {update_label}"),
                );
                let _ =
                    app_phase.emit(EVENT_JOB_PROGRESS, JobProgress::phase(&id_phase, job_phase));
            };
            emit_log(
                app,
                &format!("windows update: installing update {update_id}"),
            );
            let descriptor = WuaDescriptor {
                update_id: update_id.clone(),
                revision: *revision,
                hardware_id: None,
            };
            let joined =
                tokio::task::spawn_blocking(move || wua::install(&descriptor, &on_phase)).await;
            match joined {
                Ok(Ok(outcome)) => Ok(ItemOutcome {
                    reboot_required: outcome.reboot_required,
                }),
                Ok(Err(err)) => Err(ItemFailure::failed(err)),
                Err(err) => Err(ItemFailure::failed(AppError::with_detail(
                    ErrorCode::Internal,
                    format!("Windows Update task failed: {err}"),
                ))),
            }
        }
        ItemAction::Vendor {
            download_url,
            sha1,
            silent_args,
            interactive,
            vendor,
        } => {
            let hosts = vendors::allowed_hosts(*vendor);
            let dest = install::download_path(&id);
            // AMD's download CDN redirects to a "Download-Incomplete" FAQ page unless a same-site
            // Referer is sent; the vendor-specific headers are applied to that download only.
            let headers = match vendor {
                Vendor::Amd => crate::http::DownloadHeaders {
                    user_agent: Some(vendors::amd::PAGE_USER_AGENT),
                    referer: Some(vendors::amd::DOWNLOAD_REFERER),
                },
                _ => crate::http::DownloadHeaders::default(),
            };

            emit_log(app, &format!("downloading: {download_url}"));
            emit_job(
                app,
                JobProgress::percent(&id, JobPhase::Downloading, Some(0)),
            );
            let app_dl = app.clone();
            let id_dl = id.clone();
            let mut last_percent: i32 = -1;
            let on_progress = move |downloaded: u64, total: Option<u64>| {
                if let Some(total) = total.filter(|total| *total > 0) {
                    let percent = ((downloaded as f64 / total as f64) * 100.0)
                        .floor()
                        .clamp(0.0, 99.0) as i32;
                    if percent - last_percent >= 2 || percent == 0 {
                        last_percent = percent;
                        let _ = app_dl.emit(
                            EVENT_JOB_PROGRESS,
                            JobProgress::percent(
                                &id_dl,
                                JobPhase::Downloading,
                                Some(percent as u8),
                            ),
                        );
                    }
                } else {
                    let _ = app_dl.emit(
                        EVENT_JOB_PROGRESS,
                        JobProgress::phase(&id_dl, JobPhase::Downloading),
                    );
                }
            };
            let download_result = app
                .state::<AppState>()
                .http
                .download_to_file(download_url, hosts, &dest, headers, on_progress)
                .await;
            let downloaded_bytes = match download_result {
                Ok(bytes) => bytes,
                Err(err) => {
                    remove_quietly(&dest);
                    return Err(ItemFailure::failed(err));
                }
            };
            emit_log(
                app,
                &format!("downloaded {downloaded_bytes} bytes to {}", dest.display()),
            );

            emit_job(app, JobProgress::phase(&id, JobPhase::Verifying));
            if let Some(expected) = sha1 {
                let dest_clone = dest.clone();
                let expected = expected.clone();
                let verified = tokio::task::spawn_blocking(move || {
                    install::verify_sha1(&dest_clone, &expected)
                })
                .await;
                match verified {
                    Ok(Ok(())) => emit_log(app, "sha1 verified"),
                    Ok(Err(err)) => {
                        remove_quietly(&dest);
                        return Err(ItemFailure::failed(err));
                    }
                    Err(err) => {
                        remove_quietly(&dest);
                        return Err(ItemFailure::failed(AppError::with_detail(
                            ErrorCode::Internal,
                            format!("checksum task failed: {err}"),
                        )));
                    }
                }
            }
            match install::verify_authenticode(&dest, *vendor).await {
                Ok(info) => emit_log(app, &format!("signature verified: {}", info.subject)),
                Err(err) => {
                    remove_quietly(&dest);
                    return Err(ItemFailure::failed(err));
                }
            }

            emit_log(
                app,
                &format!(
                    "launching installer: {} (arguments: {:?})",
                    dest.display(),
                    silent_args
                ),
            );
            if *interactive {
                emit_job(
                    app,
                    JobProgress::message(
                        &id,
                        JobPhase::Installing,
                        "vendorInstallerLaunched",
                        vendor_name(*vendor),
                    ),
                );
            } else {
                emit_job(app, JobProgress::phase(&id, JobPhase::Installing));
            }
            let app_lines = app.clone();
            let on_line = move |line: String| {
                let _ = app_lines.emit(EVENT_LOG_LINE, format!("[installer] {line}"));
            };
            let run = match install::run_installer(&dest, silent_args.as_deref(), &on_line).await {
                Ok(run) => run,
                Err(err) => {
                    remove_quietly(&dest);
                    return Err(ItemFailure::failed(err));
                }
            };
            remove_quietly(&dest);
            if run.waited_for_children {
                emit_log(
                    app,
                    &format!(
                        "installer: launcher exited (code {}); waited for the installer process it started",
                        run.exit_code
                    ),
                );
            }
            let installed_after = vendors::installed_version_for_item(&id);
            if let Some(installed) = &installed_after {
                emit_log(
                    app,
                    &format!("installed version after installer: {installed}"),
                );
            }
            match install::resolve_installer_run(
                &run,
                &cached.item.available_version,
                installed_after.as_deref(),
            ) {
                Ok(verdict) => {
                    if verdict.verified_after_failure {
                        emit_log(
                            app,
                            &format!(
                                "verified: {} {} is now installed",
                                cached.item.name, cached.item.available_version
                            ),
                        );
                    }
                    emit_log(
                        app,
                        &format!(
                            "installer finished (restart required: {})",
                            verdict.reboot_required
                        ),
                    );
                    Ok(ItemOutcome {
                        reboot_required: verdict.reboot_required,
                    })
                }
                Err(err) => Err(ItemFailure::failed(err)),
            }
        }
    }
}

/// Installs the selected items sequentially. Only items from the last scan can be installed.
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

    // The restart banner must reflect this job only: remember whether Windows was already waiting
    // for a restart before anything was installed, because stale pending flags are common.
    let pending_before = tokio::task::spawn_blocking(reboot::pending_reboot)
        .await
        .unwrap_or(false);

    let resolved = state.resolve(&ids);
    let mut status_by_id: HashMap<String, ItemResult> = HashMap::new();
    let mut queue: Vec<CachedItem> = Vec::new();
    for (id, entry) in ids.iter().zip(resolved) {
        match entry {
            Some(cached) => queue.push(cached),
            None => {
                status_by_id.insert(
                    id.clone(),
                    ItemResult {
                        id: id.clone(),
                        status: ItemStatus::Failed,
                        error: Some(AppError::new(ErrorCode::UnknownItem)),
                    },
                );
            }
        }
    }

    let has_drivers = queue
        .iter()
        .any(|entry| entry.item.kind == ItemKind::Driver);
    let mut safety_report: Option<SafetyReport> = None;
    let mut drivers_blocked = false;
    if has_drivers {
        emit_log(
            &app,
            "safety: exporting drivers and creating a System Restore point...",
        );
        let outcome = tokio::task::spawn_blocking(safety::run)
            .await
            .map_err(|err| {
                AppError::with_detail(ErrorCode::Internal, format!("safety task failed: {err}"))
            })?;
        drivers_blocked = outcome.report.backup_error.is_some();
        if let Some(dir) = &outcome.report.backup_dir {
            emit_log(&app, &format!("safety: drivers exported to {dir}"));
        }
        if let Some(err) = &outcome.report.backup_error {
            emit_log(&app, &format!("safety: driver export failed: {err}"));
        }
        match &outcome.report.restore_point_error {
            Some(err) => emit_log(
                &app,
                &format!("safety: restore point was not created: {err}"),
            ),
            None if outcome.report.backup_error.is_none() => {
                emit_log(&app, "safety: restore point created");
            }
            None => {}
        }
        let _ = app.emit(EVENT_SAFETY_REPORT, &outcome.report);
        safety_report = Some(outcome.report);
    }

    let mut reboot_required = false;
    let mut driver_part_stopped = false;
    tracing::info!("install job started with {} item(s)", queue.len());

    for cached in queue {
        let id = cached.item.id.clone();
        let is_driver = cached.item.kind == ItemKind::Driver;
        if is_driver && (drivers_blocked || driver_part_stopped) {
            let reason = if driver_part_stopped {
                "a previous driver update requested a restart"
            } else {
                "the driver backup failed"
            };
            emit_log(
                &app,
                &format!("skipping driver {}: {reason}", cached.item.name),
            );
            let result = ItemResult {
                id: id.clone(),
                status: ItemStatus::Skipped,
                error: None,
            };
            emit_job(&app, JobProgress::phase(&id, JobPhase::Skipped));
            emit_item_finished(&app, &result);
            status_by_id.insert(id, result);
            continue;
        }

        tracing::info!("installing {id}");
        emit_log(&app, &format!("installing: {}", cached.item.name));
        emit_job(&app, JobProgress::phase(&id, JobPhase::Preparing));
        match run_item(&app, &cached).await {
            Ok(outcome) => {
                emit_log(&app, &format!("done: {}", cached.item.name));
                emit_job(&app, JobProgress::phase(&id, JobPhase::Done));
                let result = ItemResult {
                    id: id.clone(),
                    status: ItemStatus::Done,
                    error: None,
                };
                emit_item_finished(&app, &result);
                status_by_id.insert(id, result);
                if outcome.reboot_required {
                    reboot_required = true;
                    emit_log(
                        &app,
                        &format!("restart required to finish: {}", cached.item.name),
                    );
                    if is_driver {
                        driver_part_stopped = true;
                        tracing::info!(
                            "a driver requested a restart; remaining driver items are skipped"
                        );
                    }
                }
            }
            Err(failure) => {
                let phase = if failure.status == ItemStatus::Skipped {
                    JobPhase::Skipped
                } else {
                    JobPhase::Failed
                };
                match &failure.error {
                    Some(err) => emit_log(&app, &format!("failed: {}: {err}", cached.item.name)),
                    None => emit_log(
                        &app,
                        &format!(
                            "skipped: {} (already up to date or pinned)",
                            cached.item.name
                        ),
                    ),
                }
                let mut progress = JobProgress::phase(&id, phase);
                progress.error = failure.error.clone();
                emit_job(&app, progress);
                let result = ItemResult {
                    id: id.clone(),
                    status: failure.status,
                    error: failure.error,
                };
                emit_item_finished(&app, &result);
                status_by_id.insert(id, result);
            }
        }
    }

    let results: Vec<ItemResult> = ids
        .iter()
        .filter_map(|id| status_by_id.remove(id))
        .collect();
    let pending_after = tokio::task::spawn_blocking(reboot::pending_reboot)
        .await
        .unwrap_or(false);
    // Show the banner only when this job asked for a restart (installer exit codes 3010/1641,
    // winget reboot codes, Windows Update RebootRequired) or when Windows newly entered a
    // pending-restart state during the job. A pre-existing pending restart is not attributed to us.
    let reboot_required = reboot_required || (!pending_before && pending_after);
    if pending_before && !reboot_required {
        tracing::info!(
            "Windows already had a pending restart before this job; not showing the restart banner for it"
        );
    }
    let summary = InstallSummary {
        results,
        reboot_required,
        safety: safety_report,
    };
    tracing::info!(
        "install job finished: {} result(s), reboot required: {}",
        summary.results.len(),
        summary.reboot_required
    );
    emit_log(
        &app,
        &format!(
            "job finished: {} result(s), restart required: {}",
            summary.results.len(),
            summary.reboot_required
        ),
    );
    Ok(summary)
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
