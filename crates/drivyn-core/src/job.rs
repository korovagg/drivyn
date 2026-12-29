//! Install job orchestration: safety step, sequential installation, reboot bookkeeping and local
//! update history. The flow lives in the core crate so it can be unit-tested with stub runtimes;
//! the Tauri shell only adapts events to the UI.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;

use crate::catalog::{self, CatalogPhase};
use crate::errors::{AppError, AppResult, ErrorCode};
use crate::hardware::Vendor;
use crate::history::{self, HistoryEntry};
use crate::install;
use crate::model::*;
use crate::paths;
use crate::reboot;
use crate::safety::{self, SafetyOutcome};
use crate::state::{AppState, CachedItem, ItemAction};
use crate::vendors;
use crate::winget;
use crate::winget::progress::{WingetProgress, WingetStage};
use crate::winget::runner::WingetExit;
use crate::wua::{self, WuaDescriptor, WuaPhase};

const PAUSE_POLL: Duration = Duration::from_millis(100);

/// UI/event sink for a job. The Tauri shell forwards events to the webview; tests record them.
pub trait JobEvents: Send + Sync {
    fn job(&self, progress: JobProgress);
    fn item_finished(&self, result: &ItemResult);
    fn safety(&self, report: &SafetyReport);
    fn log(&self, line: &str);
}

/// Outcome of installing one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemOutcome {
    pub reboot_required: bool,
}

/// Why an item was not installed (failed or skipped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemFailure {
    pub status: ItemStatus,
    pub error: Option<AppError>,
}

impl ItemFailure {
    pub fn failed(error: AppError) -> Self {
        Self {
            status: ItemStatus::Failed,
            error: Some(error),
        }
    }

    pub fn skipped() -> Self {
        Self {
            status: ItemStatus::Skipped,
            error: None,
        }
    }
}

/// Side-effect boundary of a job. Production uses [`RealRuntime`]; tests substitute stubs.
pub trait JobRuntime: Send + Sync {
    fn pending_reboot(&self) -> bool;
    fn run_safety<'a>(&'a self) -> BoxFuture<'a, AppResult<SafetyOutcome>>;
    fn run_item<'a>(
        &'a self,
        state: &'a AppState,
        cached: &'a CachedItem,
        events: Arc<dyn JobEvents>,
    ) -> BoxFuture<'a, Result<ItemOutcome, ItemFailure>>;
    /// Persists the finished job in the local history (a no-op for test runtimes).
    fn record_history(&self, _entries: Vec<HistoryEntry>) {}
}

/// Production runtime: real safety step, reboot checks, winget/WUA/vendor installers, history.
pub struct RealRuntime;

impl JobRuntime for RealRuntime {
    fn pending_reboot(&self) -> bool {
        reboot::pending_reboot()
    }

    fn run_safety<'a>(&'a self) -> BoxFuture<'a, AppResult<SafetyOutcome>> {
        Box::pin(async {
            tokio::task::spawn_blocking(safety::run)
                .await
                .map_err(|err| {
                    AppError::with_detail(ErrorCode::Internal, format!("safety task failed: {err}"))
                })
        })
    }

    fn run_item<'a>(
        &'a self,
        state: &'a AppState,
        cached: &'a CachedItem,
        events: Arc<dyn JobEvents>,
    ) -> BoxFuture<'a, Result<ItemOutcome, ItemFailure>> {
        Box::pin(run_item(state, cached, events))
    }

    fn record_history(&self, entries: Vec<HistoryEntry>) {
        if let Err(err) = history::append(&paths::data_dir(), &entries) {
            tracing::warn!("could not write update history: {err}");
        }
    }
}

fn log(events: &dyn JobEvents, line: &str) {
    tracing::info!("{line}");
    events.log(line);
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

fn error_code_str(code: ErrorCode) -> String {
    serde_json::to_value(code)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "internal".to_string())
}

fn history_entries(queue: &[CachedItem], results: &[ItemResult]) -> Vec<HistoryEntry> {
    let by_id: HashMap<&str, &CachedItem> = queue
        .iter()
        .map(|cached| (cached.item.id.as_str(), cached))
        .collect();
    let timestamp = history::now_timestamp();
    results
        .iter()
        .filter_map(|result| {
            let cached = by_id.get(result.id.as_str())?;
            Some(HistoryEntry {
                timestamp: timestamp.clone(),
                item_id: cached.item.id.clone(),
                name: cached.item.name.clone(),
                kind: cached.item.kind,
                source: cached.item.source,
                from_version: cached.item.installed_version.clone(),
                to_version: cached.item.available_version.clone(),
                status: result.status,
                error_code: result.error.as_ref().map(|err| error_code_str(err.code)),
            })
        })
        .collect()
}

fn cancelled_failure() -> ItemFailure {
    ItemFailure {
        status: ItemStatus::Cancelled,
        error: Some(AppError::new(ErrorCode::Cancelled)),
    }
}

fn failure_for(err: AppError) -> ItemFailure {
    if err.code == ErrorCode::Cancelled {
        cancelled_failure()
    } else {
        ItemFailure::failed(err)
    }
}

/// Waits while the job is paused. Returns `Err(Cancelled)` when cancellation was requested.
async fn wait_if_paused(
    state: &AppState,
    id: &str,
    events: &dyn JobEvents,
) -> Result<(), ItemFailure> {
    if state.job_cancelled() {
        return Err(cancelled_failure());
    }
    if !state.job_paused() {
        return Ok(());
    }
    events.job(JobProgress::phase(id, JobPhase::Paused));
    loop {
        tokio::time::sleep(PAUSE_POLL).await;
        if state.job_cancelled() {
            return Err(cancelled_failure());
        }
        if !state.job_paused() {
            return Ok(());
        }
    }
}

async fn run_item(
    state: &AppState,
    cached: &CachedItem,
    events: Arc<dyn JobEvents>,
) -> Result<ItemOutcome, ItemFailure> {
    let id = cached.item.id.clone();
    match &cached.action {
        ItemAction::Winget { package_id, .. } => {
            wait_if_paused(state, &id, events.as_ref()).await?;
            let events_lines = events.clone();
            let on_line = move |line: String| {
                log(events_lines.as_ref(), &format!("[winget] {line}"));
            };
            let events_progress = events.clone();
            let id_progress = id.clone();
            let on_progress = move |progress: WingetProgress| {
                let phase = match progress.stage {
                    WingetStage::Downloading => JobPhase::Downloading,
                    WingetStage::Verifying => JobPhase::Verifying,
                    WingetStage::Installing => JobPhase::Installing,
                };
                events_progress.job(JobProgress::percent(&id_progress, phase, progress.percent));
            };
            log(events.as_ref(), &format!("winget: upgrading {package_id}"));
            events.job(JobProgress::message(
                &id,
                JobPhase::Downloading,
                "wingetUpdating",
                package_id,
            ));
            let result = winget::runner::upgrade_package(package_id, &on_line, &on_progress).await;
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
                Err(err) => Err(failure_for(err)),
            }
        }
        ItemAction::Wua {
            update_id,
            revision,
        } => {
            wait_if_paused(state, &id, events.as_ref()).await?;
            let events_phase = events.clone();
            let id_phase = id.clone();
            let update_label = update_id.clone();
            let on_phase = move |phase: WuaPhase| {
                let job_phase = match phase {
                    WuaPhase::Downloading => JobPhase::Downloading,
                    WuaPhase::Installing => JobPhase::Installing,
                };
                log(
                    events_phase.as_ref(),
                    &format!("windows update: {phase:?} update {update_label}"),
                );
                events_phase.job(JobProgress::phase(&id_phase, job_phase));
            };
            log(
                events.as_ref(),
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
        ItemAction::Catalog {
            update_id,
            hardware_ids,
        } => {
            let events_phase = events.clone();
            let id_phase = id.clone();
            let update_label = update_id.clone();
            let on_phase = move |phase: CatalogPhase| {
                let job_phase = match phase {
                    CatalogPhase::Downloading => JobPhase::Downloading,
                    CatalogPhase::Paused => JobPhase::Paused,
                    CatalogPhase::Verifying => JobPhase::Verifying,
                    CatalogPhase::Installing => JobPhase::Installing,
                };
                log(
                    events_phase.as_ref(),
                    &format!("microsoft update catalog: {phase:?} update {update_label}"),
                );
                events_phase.job(JobProgress::phase(&id_phase, job_phase));
            };
            log(
                events.as_ref(),
                &format!("microsoft update catalog: installing update {update_id}"),
            );
            if let Err(err) =
                install::ensure_disk_space(&paths::downloads_dir(), cached.item.size_bytes)
            {
                return Err(ItemFailure::failed(err));
            }
            let control = state.control();
            match catalog::install(
                &id,
                update_id,
                hardware_ids,
                &cached.item.available_version,
                &state.http,
                Some(&control),
                &on_phase,
            )
            .await
            {
                Ok(outcome) => Ok(ItemOutcome {
                    reboot_required: outcome.reboot_required,
                }),
                Err(err) => Err(failure_for(err)),
            }
        }
        ItemAction::Vendor {
            download_url,
            sha1,
            silent_args,
            interactive,
            vendor,
        } => {
            wait_if_paused(state, &id, events.as_ref()).await?;
            let hosts = vendors::allowed_hosts(*vendor);
            let dest = install::download_path(&id);
            if let Err(err) =
                install::ensure_disk_space(&paths::downloads_dir(), cached.item.size_bytes)
            {
                return Err(ItemFailure::failed(err));
            }
            // AMD's download CDN redirects to a "Download-Incomplete" FAQ page unless a same-site
            // Referer is sent; the vendor-specific headers are applied to that download only.
            let headers = match vendor {
                Vendor::Amd => crate::http::DownloadHeaders {
                    user_agent: Some(vendors::amd::PAGE_USER_AGENT),
                    referer: Some(vendors::amd::DOWNLOAD_REFERER),
                },
                _ => crate::http::DownloadHeaders::default(),
            };

            log(events.as_ref(), &format!("downloading: {download_url}"));
            events.job(JobProgress::percent(&id, JobPhase::Downloading, Some(0)));
            let events_dl = events.clone();
            let id_dl = id.clone();
            let mut last_percent: i32 = -1;
            let on_progress = move |downloaded: u64, total: Option<u64>| {
                if let Some(total) = total.filter(|total| *total > 0) {
                    let percent = ((downloaded as f64 / total as f64) * 100.0)
                        .floor()
                        .clamp(0.0, 99.0) as i32;
                    if percent - last_percent >= 2 || percent == 0 {
                        last_percent = percent;
                        events_dl.job(JobProgress::percent(
                            &id_dl,
                            JobPhase::Downloading,
                            Some(percent as u8),
                        ));
                    }
                } else {
                    events_dl.job(JobProgress::phase(&id_dl, JobPhase::Downloading));
                }
            };
            let events_pause = events.clone();
            let id_pause = id.clone();
            let on_paused = move |paused: bool| {
                events_pause.job(JobProgress::phase(
                    &id_pause,
                    if paused {
                        JobPhase::Paused
                    } else {
                        JobPhase::Downloading
                    },
                ));
            };
            let control = state.control();
            let download_result = state
                .http
                .download_to_file(
                    download_url,
                    hosts,
                    &dest,
                    headers,
                    Some(&control),
                    on_progress,
                    on_paused,
                )
                .await;
            let downloaded_bytes = match download_result {
                Ok(bytes) => bytes,
                Err(err) => {
                    remove_quietly(&dest);
                    return Err(failure_for(err));
                }
            };
            if let Err(failure) = wait_if_paused(state, &id, events.as_ref()).await {
                remove_quietly(&dest);
                return Err(failure);
            }
            log(
                events.as_ref(),
                &format!("downloaded {downloaded_bytes} bytes to {}", dest.display()),
            );

            events.job(JobProgress::phase(&id, JobPhase::Verifying));
            if let Some(expected) = sha1 {
                let dest_clone = dest.clone();
                let expected = expected.clone();
                let verified = tokio::task::spawn_blocking(move || {
                    install::verify_sha1(&dest_clone, &expected)
                })
                .await;
                match verified {
                    Ok(Ok(())) => log(events.as_ref(), "sha1 verified"),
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
                Ok(info) => log(
                    events.as_ref(),
                    &format!("signature verified: {}", info.subject),
                ),
                Err(err) => {
                    remove_quietly(&dest);
                    return Err(ItemFailure::failed(err));
                }
            }

            if let Err(failure) = wait_if_paused(state, &id, events.as_ref()).await {
                remove_quietly(&dest);
                return Err(failure);
            }
            log(
                events.as_ref(),
                &format!(
                    "launching installer: {} (arguments: {:?})",
                    dest.display(),
                    silent_args
                ),
            );
            if *interactive {
                events.job(JobProgress::message(
                    &id,
                    JobPhase::Installing,
                    "vendorInstallerLaunched",
                    vendor_name(*vendor),
                ));
            } else {
                events.job(JobProgress::phase(&id, JobPhase::Installing));
            }
            let events_lines = events.clone();
            let on_line = move |line: String| {
                log(events_lines.as_ref(), &format!("[installer] {line}"));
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
                log(
                    events.as_ref(),
                    &format!(
                        "installer: launcher exited (code {}); waited for the installer process it started",
                        run.exit_code
                    ),
                );
            }
            let installed_after = vendors::installed_version_for_item(&id);
            if let Some(installed) = &installed_after {
                log(
                    events.as_ref(),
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
                        log(
                            events.as_ref(),
                            &format!(
                                "verified: {} {} is now installed",
                                cached.item.name, cached.item.available_version
                            ),
                        );
                    }
                    log(
                        events.as_ref(),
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
pub async fn install_items(
    state: &AppState,
    ids: Vec<String>,
    runtime: &dyn JobRuntime,
    events: Arc<dyn JobEvents>,
) -> AppResult<InstallSummary> {
    let _job_guard = state.begin_job()?;
    install_items_locked(state, ids, runtime, events).await
}

/// Like [`install_items`], but assumes the caller already holds the job slot (used when one
/// command runs local and elevated work under a single job guard, or when the background worker
/// already acquired it).
pub async fn install_items_locked(
    state: &AppState,
    ids: Vec<String>,
    runtime: &dyn JobRuntime,
    events: Arc<dyn JobEvents>,
) -> AppResult<InstallSummary> {
    if ids.is_empty() {
        return Err(AppError::new(ErrorCode::InvalidRequest));
    }

    // The restart banner must reflect this job only: remember whether Windows was already waiting
    // for a restart before anything was installed, because stale pending flags are common.
    let pending_before = runtime.pending_reboot();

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
    let queue_for_history = queue.clone();

    for cached in &queue {
        events.job(JobProgress::phase(&cached.item.id, JobPhase::Queued));
    }

    let has_drivers = queue
        .iter()
        .any(|entry| entry.item.kind == ItemKind::Driver);
    let mut safety_report: Option<SafetyReport> = None;
    let mut drivers_blocked = false;
    if has_drivers {
        log(
            events.as_ref(),
            "safety: exporting drivers and creating a System Restore point...",
        );
        let outcome = runtime.run_safety().await?;
        drivers_blocked = outcome.report.backup_error.is_some();
        if let Some(dir) = &outcome.report.backup_dir {
            log(
                events.as_ref(),
                &format!("safety: drivers exported to {dir}"),
            );
        }
        if let Some(err) = &outcome.report.backup_error {
            log(
                events.as_ref(),
                &format!("safety: driver export failed: {err}"),
            );
        }
        match &outcome.report.restore_point_error {
            Some(err) => log(
                events.as_ref(),
                &format!("safety: restore point was not created: {err}"),
            ),
            None if outcome.report.backup_error.is_none() => {
                log(events.as_ref(), "safety: restore point created");
            }
            None => {}
        }
        events.safety(&outcome.report);
        safety_report = Some(outcome.report);
    }

    let mut reboot_required = false;
    let mut driver_part_stopped = false;
    tracing::info!("install job started with {} item(s)", queue.len());

    let mut index = 0;
    while index < queue.len() {
        if state.job_cancelled() {
            break;
        }
        let cached = &queue[index];
        let id = cached.item.id.clone();
        let is_driver = cached.item.kind == ItemKind::Driver;

        if state.job_paused() {
            events.job(JobProgress::phase(&id, JobPhase::Paused));
            while state.job_paused() && !state.job_cancelled() {
                tokio::time::sleep(PAUSE_POLL).await;
            }
            if state.job_cancelled() {
                break;
            }
        }

        if is_driver && (drivers_blocked || driver_part_stopped) {
            let reason = if driver_part_stopped {
                "a previous driver update requested a restart"
            } else {
                "the driver backup failed"
            };
            log(
                events.as_ref(),
                &format!("skipping driver {}: {reason}", cached.item.name),
            );
            let result = ItemResult {
                id: id.clone(),
                status: ItemStatus::Skipped,
                error: None,
            };
            events.job(JobProgress::phase(&id, JobPhase::Skipped));
            events.item_finished(&result);
            status_by_id.insert(id, result);
            index += 1;
            continue;
        }

        tracing::info!("installing {id}");
        log(
            events.as_ref(),
            &format!("installing: {}", cached.item.name),
        );
        events.job(JobProgress::phase(&id, JobPhase::Preparing));
        match runtime.run_item(state, cached, events.clone()).await {
            Ok(outcome) => {
                log(events.as_ref(), &format!("done: {}", cached.item.name));
                events.job(JobProgress::phase(&id, JobPhase::Done));
                let result = ItemResult {
                    id: id.clone(),
                    status: ItemStatus::Done,
                    error: None,
                };
                events.item_finished(&result);
                status_by_id.insert(id, result);
                if outcome.reboot_required {
                    reboot_required = true;
                    log(
                        events.as_ref(),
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
                let phase = match failure.status {
                    ItemStatus::Skipped => JobPhase::Skipped,
                    ItemStatus::Cancelled => JobPhase::Cancelled,
                    _ => JobPhase::Failed,
                };
                match (&failure.error, failure.status) {
                    (Some(err), ItemStatus::Cancelled) => log(
                        events.as_ref(),
                        &format!("cancelled: {}: {err}", cached.item.name),
                    ),
                    (Some(err), _) => log(
                        events.as_ref(),
                        &format!("failed: {}: {err}", cached.item.name),
                    ),
                    (None, _) => log(
                        events.as_ref(),
                        &format!(
                            "skipped: {} (already up to date or pinned)",
                            cached.item.name
                        ),
                    ),
                }
                let mut progress = JobProgress::phase(&id, phase);
                progress.error = failure.error.clone();
                events.job(progress);
                let result = ItemResult {
                    id: id.clone(),
                    status: failure.status,
                    error: failure.error,
                };
                events.item_finished(&result);
                status_by_id.insert(id, result);
                if failure.status == ItemStatus::Cancelled {
                    index += 1;
                    break;
                }
            }
        }
        index += 1;
    }

    // Items that never started because the user cancelled are reported as cancelled too.
    if index < queue.len() {
        log(
            events.as_ref(),
            "job cancelled; remaining items were not installed",
        );
        for cached in queue.iter().skip(index) {
            let id = cached.item.id.clone();
            if status_by_id.contains_key(&id) {
                continue;
            }
            let error = AppError::new(ErrorCode::Cancelled);
            let mut progress = JobProgress::phase(&id, JobPhase::Cancelled);
            progress.error = Some(error.clone());
            events.job(progress);
            let result = ItemResult {
                id: id.clone(),
                status: ItemStatus::Cancelled,
                error: Some(error),
            };
            events.item_finished(&result);
            status_by_id.insert(id, result);
        }
    }

    let results: Vec<ItemResult> = ids
        .iter()
        .filter_map(|id| status_by_id.remove(id))
        .collect();
    let pending_after = runtime.pending_reboot();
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
    log(
        events.as_ref(),
        &format!(
            "job finished: {} result(s), restart required: {}",
            summary.results.len(),
            summary.reboot_required
        ),
    );
    let entries = history_entries(&queue_for_history, &summary.results);
    runtime.record_history(entries);
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::*;
    use crate::http::Http;
    use crate::model::{InstallKind, ItemKind, Source, UpdateItem};

    #[derive(Default)]
    struct RecordingEvents {
        jobs: Mutex<Vec<JobProgress>>,
        finished: Mutex<Vec<ItemResult>>,
        safety: Mutex<Option<SafetyReport>>,
        logs: Mutex<Vec<String>>,
    }

    impl JobEvents for RecordingEvents {
        fn job(&self, progress: JobProgress) {
            self.jobs.lock().unwrap().push(progress);
        }
        fn item_finished(&self, result: &ItemResult) {
            self.finished.lock().unwrap().push(result.clone());
        }
        fn safety(&self, report: &SafetyReport) {
            *self.safety.lock().unwrap() = Some(report.clone());
        }
        fn log(&self, line: &str) {
            self.logs.lock().unwrap().push(line.to_string());
        }
    }

    #[derive(Default)]
    struct StubRuntime {
        reboots: Mutex<VecDeque<bool>>,
        safety: Mutex<Option<AppResult<SafetyOutcome>>>,
        outcomes: Mutex<HashMap<String, Result<ItemOutcome, ItemFailure>>>,
        calls: Mutex<Vec<String>>,
        history: Mutex<Vec<HistoryEntry>>,
        cancel_on_call: Mutex<Option<usize>>,
    }

    impl StubRuntime {
        fn with_reboots(values: impl IntoIterator<Item = bool>) -> Self {
            Self {
                reboots: Mutex::new(values.into_iter().collect()),
                ..Self::default()
            }
        }

        fn cancelling_on_call(self, call: usize) -> Self {
            *self.cancel_on_call.lock().unwrap() = Some(call);
            self
        }

        fn with_safety(self, result: AppResult<SafetyOutcome>) -> Self {
            *self.safety.lock().unwrap() = Some(result);
            self
        }

        fn with_outcome(self, id: &str, outcome: Result<ItemOutcome, ItemFailure>) -> Self {
            self.outcomes
                .lock()
                .unwrap()
                .insert(id.to_string(), outcome);
            self
        }
    }

    impl JobRuntime for StubRuntime {
        fn pending_reboot(&self) -> bool {
            self.reboots.lock().unwrap().pop_front().unwrap_or(false)
        }

        fn run_safety<'a>(&'a self) -> BoxFuture<'a, AppResult<SafetyOutcome>> {
            let result = self.safety.lock().unwrap().take();
            Box::pin(async move {
                result.unwrap_or_else(|| {
                    Ok(SafetyOutcome {
                        report: SafetyReport {
                            backup_dir: Some("C:\\backup".into()),
                            backup_error: None,
                            restore_point_error: None,
                        },
                        backup_dir: None,
                    })
                })
            })
        }

        fn run_item<'a>(
            &'a self,
            state: &'a AppState,
            cached: &'a CachedItem,
            events: Arc<dyn JobEvents>,
        ) -> BoxFuture<'a, Result<ItemOutcome, ItemFailure>> {
            let call_index = {
                let mut calls = self.calls.lock().unwrap();
                calls.push(cached.item.id.clone());
                calls.len()
            };
            if *self.cancel_on_call.lock().unwrap() == Some(call_index) {
                state.cancel_job();
            }
            events.log(&format!("stub: installing {}", cached.item.id));
            let outcome = self
                .outcomes
                .lock()
                .unwrap()
                .get(&cached.item.id)
                .cloned()
                .unwrap_or(Ok(ItemOutcome {
                    reboot_required: false,
                }));
            Box::pin(async move { outcome })
        }

        fn record_history(&self, entries: Vec<HistoryEntry>) {
            self.history.lock().unwrap().extend(entries);
        }
    }

    fn cached(id: &str, kind: ItemKind, source: Source) -> CachedItem {
        CachedItem {
            item: UpdateItem {
                id: id.to_string(),
                kind,
                source,
                category: if kind == ItemKind::Driver {
                    "gpu".into()
                } else {
                    "software".into()
                },
                name: format!("Item {id}"),
                publisher: None,
                installed_version: Some("1.0".into()),
                available_version: "2.0".into(),
                release_date: None,
                size_bytes: None,
                details_url: None,
                install_kind: if kind == ItemKind::Driver {
                    InstallKind::VendorInstaller { interactive: false }
                } else {
                    InstallKind::Winget
                },
            },
            action: ItemAction::Winget {
                package_id: id.to_string(),
                user_scope: false,
            },
        }
    }

    fn state_with(items: Vec<CachedItem>) -> AppState {
        let state = AppState::new(Http::new().expect("http"));
        state.replace_cache(items);
        state
    }

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[tokio::test]
    async fn empty_item_list_is_rejected() {
        let state = state_with(Vec::new());
        let runtime = StubRuntime::default();
        let events = Arc::new(RecordingEvents::default());
        let err = install_items(&state, Vec::new(), &runtime, events)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidRequest);
    }

    #[tokio::test]
    async fn unknown_ids_fail_and_are_recorded_without_running_anything() {
        let state = state_with(Vec::new());
        let runtime = StubRuntime::default();
        let events = Arc::new(RecordingEvents::default());
        let summary = install_items(&state, ids(&["missing"]), &runtime, events.clone())
            .await
            .unwrap();
        assert_eq!(summary.results.len(), 1);
        assert_eq!(summary.results[0].status, ItemStatus::Failed);
        assert_eq!(
            summary.results[0].error.as_ref().map(|err| err.code),
            Some(ErrorCode::UnknownItem)
        );
        assert!(runtime.calls.lock().unwrap().is_empty());
        // Unknown ids have no metadata, so nothing is written to the history for them.
        assert!(runtime.history.lock().unwrap().is_empty());
        assert!(!summary.reboot_required);
    }

    #[tokio::test]
    async fn every_queued_item_is_announced_before_the_first_one_starts() {
        let state = state_with(vec![
            cached("app1", ItemKind::Software, Source::Winget),
            cached("app2", ItemKind::Software, Source::Winget),
        ]);
        let runtime = StubRuntime::default();
        let events = Arc::new(RecordingEvents::default());
        install_items(&state, ids(&["app1", "app2"]), &runtime, events.clone())
            .await
            .unwrap();
        let jobs = events.jobs.lock().unwrap();
        let first_phases: Vec<(String, JobPhase)> = jobs
            .iter()
            .filter(|progress| progress.phase == JobPhase::Queued)
            .map(|progress| (progress.id.clone(), progress.phase))
            .collect();
        assert_eq!(
            first_phases,
            vec![
                ("app1".to_string(), JobPhase::Queued),
                ("app2".to_string(), JobPhase::Queued),
            ]
        );
        assert_eq!(jobs[0].phase, JobPhase::Queued);
        assert_eq!(jobs[1].phase, JobPhase::Queued);
        assert_eq!(jobs[2].phase, JobPhase::Preparing);
    }

    #[tokio::test]
    async fn backup_failure_skips_drivers_but_runs_software() {
        let state = state_with(vec![
            cached("drv", ItemKind::Driver, Source::Nvidia),
            cached("app", ItemKind::Software, Source::Winget),
        ]);
        let runtime = StubRuntime::default().with_safety(Ok(SafetyOutcome {
            report: SafetyReport {
                backup_dir: None,
                backup_error: Some(AppError::new(ErrorCode::PnputilFailed)),
                restore_point_error: None,
            },
            backup_dir: None,
        }));
        let events = Arc::new(RecordingEvents::default());
        let summary = install_items(&state, ids(&["drv", "app"]), &runtime, events.clone())
            .await
            .unwrap();

        assert_eq!(summary.results[0].id, "drv");
        assert_eq!(summary.results[0].status, ItemStatus::Skipped);
        assert_eq!(summary.results[1].id, "app");
        assert_eq!(summary.results[1].status, ItemStatus::Done);
        assert_eq!(*runtime.calls.lock().unwrap(), vec!["app".to_string()]);
        assert!(summary.safety.as_ref().unwrap().backup_error.is_some());
        assert!(events
            .logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("skipping driver Item drv: the driver backup failed")));
        assert!(events.safety.lock().unwrap().is_some());
    }

    #[tokio::test]
    async fn restart_requested_by_a_driver_skips_remaining_drivers_but_not_software() {
        let state = state_with(vec![
            cached("drv1", ItemKind::Driver, Source::Amd),
            cached("drv2", ItemKind::Driver, Source::Intel),
            cached("app", ItemKind::Software, Source::Winget),
        ]);
        let runtime = StubRuntime::default().with_outcome(
            "drv1",
            Ok(ItemOutcome {
                reboot_required: true,
            }),
        );
        let events = Arc::new(RecordingEvents::default());
        let summary = install_items(
            &state,
            ids(&["drv1", "drv2", "app"]),
            &runtime,
            events.clone(),
        )
        .await
        .unwrap();

        let statuses: Vec<(String, ItemStatus)> = summary
            .results
            .iter()
            .map(|result| (result.id.clone(), result.status))
            .collect();
        assert_eq!(
            statuses,
            vec![
                ("drv1".to_string(), ItemStatus::Done),
                ("drv2".to_string(), ItemStatus::Skipped),
                ("app".to_string(), ItemStatus::Done),
            ]
        );
        assert_eq!(
            *runtime.calls.lock().unwrap(),
            vec!["drv1".to_string(), "app".to_string()]
        );
        assert!(summary.reboot_required);
        assert!(events
            .logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("restart required to finish: Item drv1")));
    }

    #[tokio::test]
    async fn pending_restart_is_only_attributed_when_new() {
        let state = state_with(vec![cached("app", ItemKind::Software, Source::Winget)]);
        // Already pending before and after: not attributed to this job.
        let runtime = StubRuntime::with_reboots([true, true]);
        let events = Arc::new(RecordingEvents::default());
        let summary = install_items(&state, ids(&["app"]), &runtime, events)
            .await
            .unwrap();
        assert!(!summary.reboot_required);

        // Newly pending after the job: show the restart banner.
        let runtime = StubRuntime::with_reboots([false, true]);
        let events = Arc::new(RecordingEvents::default());
        let summary = install_items(&state, ids(&["app"]), &runtime, events)
            .await
            .unwrap();
        assert!(summary.reboot_required);
    }

    #[tokio::test]
    async fn failed_items_keep_their_error_and_history_code() {
        let state = state_with(vec![cached("app", ItemKind::Software, Source::Winget)]);
        let runtime = StubRuntime::default().with_outcome(
            "app",
            Err(ItemFailure::failed(
                AppError::with_detail(ErrorCode::WingetInstallerFailed, "installer failed")
                    .param("code", "0x8A150006"),
            )),
        );
        let events = Arc::new(RecordingEvents::default());
        let summary = install_items(&state, ids(&["app"]), &runtime, events.clone())
            .await
            .unwrap();
        assert_eq!(summary.results[0].status, ItemStatus::Failed);
        assert_eq!(
            summary.results[0].error.as_ref().map(|err| err.code),
            Some(ErrorCode::WingetInstallerFailed)
        );
        assert!(events
            .logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("failed: Item app")));
        let history = runtime.history.lock().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(
            history[0].error_code.as_deref(),
            Some("winget_installer_failed")
        );
        assert_eq!(history[0].from_version.as_deref(), Some("1.0"));
        assert_eq!(history[0].to_version, "2.0");
    }

    #[tokio::test]
    async fn cancelling_after_first_item_marks_remaining_items_cancelled() {
        let state = state_with(vec![
            cached("app1", ItemKind::Software, Source::Winget),
            cached("app2", ItemKind::Software, Source::Winget),
            cached("drv", ItemKind::Driver, Source::Nvidia),
        ]);
        let runtime = StubRuntime::default().cancelling_on_call(1);
        let events = Arc::new(RecordingEvents::default());
        let summary = install_items(
            &state,
            ids(&["app1", "app2", "drv"]),
            &runtime,
            events.clone(),
        )
        .await
        .unwrap();
        let statuses: Vec<(String, ItemStatus)> = summary
            .results
            .iter()
            .map(|result| (result.id.clone(), result.status))
            .collect();
        assert_eq!(
            statuses,
            vec![
                ("app1".to_string(), ItemStatus::Done),
                ("app2".to_string(), ItemStatus::Cancelled),
                ("drv".to_string(), ItemStatus::Cancelled),
            ]
        );
        // Only the first item was started; the rest never reached the runtime.
        assert_eq!(*runtime.calls.lock().unwrap(), vec!["app1".to_string()]);
        let finished = events.finished.lock().unwrap();
        assert_eq!(
            finished
                .iter()
                .filter(|result| result.status == ItemStatus::Cancelled)
                .count(),
            2
        );
        let jobs = events.jobs.lock().unwrap();
        assert_eq!(
            jobs.iter()
                .filter(|progress| progress.phase == JobPhase::Cancelled)
                .count(),
            2
        );
        // History records the cancelled items too.
        let history = runtime.history.lock().unwrap();
        assert!(history
            .iter()
            .any(|entry| entry.item_id == "app2" && entry.status == ItemStatus::Cancelled));
        assert!(events
            .logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("job cancelled; remaining items were not installed")));
    }

    #[tokio::test]
    async fn a_cancelled_item_failure_stops_the_queue() {
        let state = state_with(vec![
            cached("app1", ItemKind::Software, Source::Winget),
            cached("app2", ItemKind::Software, Source::Winget),
        ]);
        let runtime = StubRuntime::default().with_outcome("app1", Err(cancelled_failure()));
        let events = Arc::new(RecordingEvents::default());
        let summary = install_items(&state, ids(&["app1", "app2"]), &runtime, events)
            .await
            .unwrap();
        assert_eq!(summary.results[0].status, ItemStatus::Cancelled);
        assert_eq!(
            summary.results[0].error.as_ref().map(|err| err.code),
            Some(ErrorCode::Cancelled)
        );
        assert_eq!(summary.results[1].status, ItemStatus::Cancelled);
        assert_eq!(*runtime.calls.lock().unwrap(), vec!["app1".to_string()]);
    }

    #[tokio::test]
    async fn wait_if_paused_blocks_until_resumed_and_honours_cancellation() {
        let state = AppState::new(Http::new().expect("http"));
        let _guard = state.begin_job().expect("job");
        let events = RecordingEvents::default();

        state.set_job_paused(true);
        let timeout = std::time::Duration::from_millis(150);
        let (result, _) = tokio::join!(wait_if_paused(&state, "app", &events), async {
            tokio::time::sleep(timeout).await;
            state.set_job_paused(false);
        });
        assert!(result.is_ok());
        assert!(events
            .jobs
            .lock()
            .unwrap()
            .iter()
            .any(|progress| progress.phase == JobPhase::Paused));

        // Cancelling while paused returns a Cancelled failure immediately.
        state.set_job_paused(true);
        let (cancelled, _) = tokio::join!(wait_if_paused(&state, "app", &events), async {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            state.cancel_job();
        });
        let failure = cancelled.unwrap_err();
        assert_eq!(failure.status, ItemStatus::Cancelled);
        assert_eq!(
            failure.error.as_ref().map(|err| err.code),
            Some(ErrorCode::Cancelled)
        );
    }
}
