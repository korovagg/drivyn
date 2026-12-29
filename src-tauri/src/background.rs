//! Background update checks without a WebView2 window.
//!
//! When the window is closed to the tray it is destroyed, so the periodic checks run in Rust:
//! they call the same scan orchestrator as the UI, update the tray tooltip, send Windows
//! notifications and cache the last scan result so the recreated window can show it immediately.
//! Settings live in `settings.json` (owned by `drivyn-core::settings`), shared with the UI.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_updater::UpdaterExt;
use tokio::sync::Notify;

use crate::auto_update;
use crate::commands::{self, TauriJobEvents};
use crate::errors::{AppError, ErrorCode};
use crate::job::{self, JobEvents};
use crate::model::{ItemStatus, ScanResult, UpToDateItem, UpdateItem};
use crate::notifications::{self, NotificationState};
use crate::paths;
use crate::settings::{self, IgnoredUpdate, Settings};
use crate::state::AppState;
use crate::tray::EVENT_BACKGROUND_CHECK;

pub const EVENT_NOTIFICATION_ACTION: &str = "notification-action";
const STARTUP_UPDATE_DELAY_SECS: u64 = 5;
const NOTIFICATION_NAME_LIMIT: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateNotificationItem {
    pub id: String,
    pub name: String,
    pub version: String,
}

pub struct BackgroundState {
    settings: Mutex<Settings>,
    last_scan: Mutex<Option<ScanResult>>,
    last_count: Mutex<Option<usize>>,
    notification_state: Mutex<NotificationState>,
    pending_check: AtomicBool,
    pending_notification_action: Mutex<Option<String>>,
    scan_running: AtomicBool,
    scan_done: Notify,
    notified_update_version: Mutex<Option<String>>,
    deferred_close: AtomicBool,
}

impl BackgroundState {
    pub fn new(settings: Settings) -> Self {
        let notification_state = notifications::load_state(&paths::data_dir());
        Self {
            settings: Mutex::new(settings),
            last_scan: Mutex::new(None),
            last_count: Mutex::new(None),
            notification_state: Mutex::new(notification_state),
            pending_check: AtomicBool::new(false),
            pending_notification_action: Mutex::new(None),
            scan_running: AtomicBool::new(false),
            scan_done: Notify::new(),
            notified_update_version: Mutex::new(None),
            deferred_close: AtomicBool::new(false),
        }
    }

    pub fn settings(&self) -> Settings {
        lock(&self.settings).clone()
    }

    pub fn replace_settings(&self, settings: Settings) {
        *lock(&self.settings) = settings;
    }

    pub fn last_count(&self) -> Option<usize> {
        *lock(&self.last_count)
    }

    pub fn set_last_count(&self, count: usize) {
        *lock(&self.last_count) = Some(count);
    }

    pub fn set_last_scan(&self, scan: ScanResult) {
        *lock(&self.last_scan) = Some(scan);
    }

    pub fn last_scan(&self) -> Option<ScanResult> {
        lock(&self.last_scan).clone()
    }

    pub fn request_pending_check(&self) {
        self.pending_check.store(true, Ordering::SeqCst);
    }

    pub fn take_pending_check(&self) -> bool {
        self.pending_check.swap(false, Ordering::SeqCst)
    }

    pub fn take_pending_notification_action(&self) -> Option<String> {
        lock(&self.pending_notification_action).take()
    }

    /// Waits for an in-flight background scan to finish so a user-triggered scan never fails with
    /// "already running" just because a scheduled check happened to be in progress.
    pub async fn wait_for_background_scan(&self) {
        while self.scan_running.load(Ordering::SeqCst) {
            self.scan_done.notified().await;
        }
    }

    fn mark_updater_notified(&self, version: &str) -> bool {
        let mut notified = lock(&self.notified_update_version);
        if notified.as_deref() == Some(version) {
            return false;
        }
        *notified = Some(version.to_string());
        true
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct ScanDoneGuard<'a>(&'a BackgroundState);

impl Drop for ScanDoneGuard<'_> {
    fn drop(&mut self) {
        self.0.scan_running.store(false, Ordering::SeqCst);
        self.0.scan_done.notify_one();
    }
}

pub fn tray_labels(language: &str) -> (&'static str, &'static str, &'static str) {
    match settings::language_from_locale(language) {
        "ru" => ("Открыть Drivyn", "Проверить обновления", "Выход"),
        "de" => ("Drivyn öffnen", "Nach Updates suchen", "Drivyn beenden"),
        "fr" => (
            "Ouvrir Drivyn",
            "Rechercher des mises à jour",
            "Quitter Drivyn",
        ),
        "es" => ("Abrir Drivyn", "Buscar actualizaciones", "Salir de Drivyn"),
        "pl" => ("Otwórz Drivyn", "Sprawdź aktualizacje", "Zakończ Drivyn"),
        _ => ("Open Drivyn", "Check for updates", "Quit Drivyn"),
    }
}

fn language_code(language: &str) -> &'static str {
    match settings::language_from_locale(language) {
        "ru" => "ru",
        "de" => "de",
        "fr" => "fr",
        "es" => "es",
        "pl" => "pl",
        _ => "en",
    }
}

pub fn tooltip_text(language: &str, count: usize) -> String {
    match (language_code(language), count) {
        ("ru", 0) => "Drivyn — всё актуально".to_string(),
        ("ru", count) => format!("Drivyn — обновлений: {count}"),
        ("de", 0) => "Drivyn — aktuell".to_string(),
        ("de", count) => format!("Drivyn — Updates: {count}"),
        ("fr", 0) => "Drivyn — à jour".to_string(),
        ("fr", count) => format!("Drivyn — mises à jour : {count}"),
        ("es", 0) => "Drivyn — al día".to_string(),
        ("es", count) => format!("Drivyn — actualizaciones: {count}"),
        ("pl", 0) => "Drivyn — aktualne".to_string(),
        ("pl", count) => format!("Drivyn — aktualizacje: {count}"),
        (_, 0) => "Drivyn — up to date".to_string(),
        (_, count) => format!("Drivyn — updates: {count}"),
    }
}

fn format_name_list(language: &str, names: &[String], total: usize) -> String {
    let shown: Vec<&str> = names
        .iter()
        .take(NOTIFICATION_NAME_LIMIT)
        .map(String::as_str)
        .collect();
    let mut list = shown.join(", ");
    let remaining = total.saturating_sub(shown.len());
    if remaining > 0 {
        let more = match language_code(language) {
            "ru" => format!("и ещё {remaining}"),
            "de" => format!("und {remaining} weitere"),
            "fr" => format!("et {remaining} de plus"),
            "es" => format!("y {remaining} más"),
            "pl" => format!("i jeszcze {remaining}"),
            _ => format!("and {remaining} more"),
        };
        if !list.is_empty() {
            list.push(' ');
        }
        list.push_str(&more);
    }
    list
}

/// Body for the "updates available" notification: the count plus up to three update names.
pub fn updates_found_text(language: &str, count: usize, names: &[String]) -> String {
    let base = match language_code(language) {
        "ru" => format!("Доступно обновлений: {count}"),
        "de" => format!("Verfügbare Updates: {count}"),
        "fr" => format!("Mises à jour disponibles : {count}"),
        "es" => format!("Actualizaciones disponibles: {count}"),
        "pl" => format!("Dostępne aktualizacje: {count}"),
        _ => format!("Updates available: {count}"),
    };
    if names.is_empty() {
        base
    } else {
        format!("{base} — {}", format_name_list(language, names, count))
    }
}

pub fn auto_updated_text(language: &str, count: usize) -> String {
    match (language_code(language), count) {
        ("ru", 1) => "Drivyn автоматически обновил 1 программу".to_string(),
        ("ru", count) => format!("Drivyn автоматически обновил программ: {count}"),
        ("de", 1) => "Drivyn hat 1 Programm automatisch aktualisiert".to_string(),
        ("de", count) => format!("Drivyn hat {count} Programme automatisch aktualisiert"),
        ("fr", 1) => "Drivyn a mis à jour 1 programme automatiquement".to_string(),
        ("fr", count) => format!("Drivyn a mis à jour {count} programmes automatiquement"),
        ("es", 1) => "Drivyn actualizó 1 programa automáticamente".to_string(),
        ("es", count) => format!("Drivyn actualizó {count} programas automáticamente"),
        ("pl", 1) => "Drivyn automatycznie zaktualizował 1 program".to_string(),
        ("pl", count) => format!("Drivyn automatycznie zaktualizował programy: {count}"),
        (_, 1) => "Drivyn updated 1 program automatically".to_string(),
        (_, count) => format!("Drivyn updated {count} programs automatically"),
    }
}

pub fn updater_available_text(language: &str, version: &str) -> String {
    match language_code(language) {
        "ru" => format!("Доступна версия Drivyn {version}"),
        "de" => format!("Drivyn {version} ist verfügbar"),
        "fr" => format!("Drivyn {version} est disponible"),
        "es" => format!("Drivyn {version} está disponible"),
        "pl" => format!("Dostępna jest wersja Drivyn {version}"),
        _ => format!("Drivyn {version} is available"),
    }
}

pub fn count_visible(items: &[UpdateItem], ignored: &[IgnoredUpdate]) -> usize {
    visible_items(items, ignored).len()
}

pub fn visible_items<'a>(
    items: &'a [UpdateItem],
    ignored: &[IgnoredUpdate],
) -> Vec<&'a UpdateItem> {
    items
        .iter()
        .filter(|item| {
            !ignored
                .iter()
                .any(|entry| entry.id == item.id && entry.version == item.available_version)
        })
        .collect()
}

fn apply_tooltip(app: &AppHandle, language: &str, count: Option<usize>) {
    if let Some(tray) = app.tray_by_id("main-tray") {
        let text = match count {
            Some(count) => tooltip_text(language, count),
            None => "Drivyn".to_string(),
        };
        let _ = tray.set_tooltip(Some(text));
    }
}

fn notify(app: &AppHandle, body: &str, kind: &str) {
    if let Err(error) = app
        .notification()
        .builder()
        .title("Drivyn")
        .body(body)
        .extra("kind", kind)
        .show()
    {
        tracing::debug!("cannot show background notification: {error}");
    }
}

/// Applies settings from the UI: persists `settings.json`, updates the background timer, tray
/// labels and tooltip. Returns the normalized settings that were saved.
pub fn apply_settings(app: &AppHandle, settings: Settings) -> Result<Settings, AppError> {
    let normalized = settings.normalized();
    let saved = settings::save(&paths::data_dir(), normalized.clone())
        .map_err(|err| AppError::with_detail(ErrorCode::IoFailed, err.to_string()))?;

    let checks = app.state::<crate::tray::BackgroundChecks>();
    checks
        .enabled
        .store(saved.background_checks, Ordering::SeqCst);
    checks.interval_secs.store(
        u64::from(saved.background_interval_hours) * 3600,
        Ordering::SeqCst,
    );
    checks.notify.notify_one();

    let language = saved.effective_language();
    let handles = app.state::<crate::tray::TrayHandles>();
    crate::tray::apply_labels(&handles, &language)?;

    let state = app.state::<BackgroundState>();
    state.replace_settings(saved.clone());
    apply_tooltip(app, &language, state.last_count());
    Ok(saved)
}

pub fn set_update_count(app: &AppHandle, count: usize) {
    let state = app.state::<BackgroundState>();
    state.set_last_count(count);
    let language = state.settings().effective_language();
    apply_tooltip(app, &language, Some(count));
}

/// Marks a close-to-tray request that arrived while a scan or install job was still using the
/// window. Returns true when a deferred-destroy watcher needs to be spawned.
pub fn request_deferred_close(state: &BackgroundState) -> bool {
    !state.deferred_close.swap(true, Ordering::SeqCst)
}

/// Cancels a deferred close when the user brings the hidden window back from the tray.
pub fn cancel_deferred_close(state: &BackgroundState) {
    state.deferred_close.store(false, Ordering::SeqCst);
}

/// Waits for the running scan/job to finish and then destroys the hidden window so its WebView2
/// processes are released as soon as the work completes.
pub async fn destroy_after_busy(app: AppHandle) {
    let state = app.state::<BackgroundState>();
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if !state.deferred_close.load(Ordering::SeqCst) {
            return;
        }
        if app.state::<AppState>().is_busy() {
            continue;
        }
        // Give the completed command a moment to deliver its result and update the scan cache.
        tokio::time::sleep(Duration::from_millis(300)).await;
        if !state.deferred_close.load(Ordering::SeqCst) {
            return;
        }
        if app.state::<AppState>().is_busy() {
            continue;
        }
        if state.deferred_close.swap(false, Ordering::SeqCst) {
            if let Some(window) = app.get_webview_window("main") {
                if !window.is_visible().unwrap_or(false) {
                    let _ = window.destroy();
                }
            }
        }
        return;
    }
}

fn notify_items(app: &AppHandle, items: &[UpdateNotificationItem]) -> bool {
    let state = app.state::<BackgroundState>();
    let settings_now = state.settings();
    let keys = notifications::update_keys(
        items
            .iter()
            .map(|item| (item.id.clone(), item.version.clone())),
    );

    // Do not show a toast when the user is already looking at the main window (minimized counts
    // as not looking: a background check should still notify then).
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false)
            && !window.is_minimized().unwrap_or(false)
            && !keys.is_empty()
        {
            return false;
        }
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let should_show = {
        let mut notification_state = lock(&state.notification_state);
        if keys.is_empty() {
            if !notification_state.notified.is_empty()
                || notification_state.last_notified_at.is_some()
            {
                notifications::clear_notified(&mut notification_state);
                notifications::save_state(&paths::data_dir(), &notification_state);
            }
            false
        } else if notifications::should_notify(&notification_state, &keys, now) {
            notifications::record_notification(&mut notification_state, &keys, now);
            notifications::save_state(&paths::data_dir(), &notification_state);
            true
        } else {
            false
        }
    };
    if !should_show {
        return false;
    }
    let language = settings_now.effective_language();
    let names: Vec<String> = items.iter().map(|item| item.name.clone()).collect();
    let body = updates_found_text(&language, items.len(), &names);
    notify(app, &body, "updates");
    true
}

/// Called by the UI after a background scan (when the window exists) and by the window-less
/// background worker. Deduplicates notifications and includes update names in the body.
pub fn notify_updates_available(app: &AppHandle, items: &[UpdateNotificationItem]) -> bool {
    notify_items(app, items)
}

/// Records a notification click and brings up the main window. The frontend picks the action up
/// via `take_pending_notification_action` / the `notification-action` event.
pub fn handle_notification_action(app: &AppHandle, kind: &str) {
    let state = app.state::<BackgroundState>();
    *lock(&state.pending_notification_action) = Some(kind.to_string());
    crate::tray::show_main_window(app);
    let _ = app.emit(EVENT_NOTIFICATION_ACTION, kind.to_string());
}

fn update_notification_items(
    scan: &ScanResult,
    ignored: &[IgnoredUpdate],
) -> Vec<UpdateNotificationItem> {
    scan.items
        .iter()
        .filter(|item| {
            !ignored
                .iter()
                .any(|entry| entry.id == item.id && entry.version == item.available_version)
        })
        .map(|item| UpdateNotificationItem {
            id: item.id.clone(),
            name: item.name.clone(),
            version: item.available_version.clone(),
        })
        .collect()
}

/// Runs user-scope winget auto-updates without elevation (safe in tray-only mode). Machine-scope
/// programs and all drivers keep waiting for the user. Returns the number of updated programs and
/// the ids that succeeded.
async fn auto_update_user_scope(
    app: &AppHandle,
    scan: &mut ScanResult,
    settings: &Settings,
) -> usize {
    if !settings.auto_update_software {
        return 0;
    }
    let eligible_ids = auto_update::eligible_auto_update_ids(&scan.items, settings);
    if eligible_ids.is_empty() {
        return 0;
    }
    let app_state = app.state::<AppState>();
    let resolved = app_state.resolve(&eligible_ids);
    let local_ids: Vec<String> = eligible_ids
        .iter()
        .zip(resolved)
        .filter_map(|(id, cached)| {
            cached
                .filter(commands::is_user_scope_winget)
                .map(|_| id.clone())
        })
        .collect();
    if local_ids.is_empty() {
        return 0;
    }
    let Ok(_job_guard) = app_state.begin_job() else {
        tracing::info!(target: "auto-update", "job slot is busy; skipping background auto-update");
        return 0;
    };
    tracing::info!(
        target: "auto-update",
        "auto-updating {} user-scope winget package(s) in the background",
        local_ids.len()
    );
    let events: Arc<dyn JobEvents> = Arc::new(TauriJobEvents { app: app.clone() });
    let summary =
        match job::install_items_locked(&app_state, local_ids.clone(), &job::RealRuntime, events)
            .await
        {
            Ok(summary) => summary,
            Err(err) => {
                tracing::warn!(target: "auto-update", "background auto-update failed: {err}");
                return 0;
            }
        };
    let done: HashSet<String> = summary
        .results
        .iter()
        .filter(|result| result.status == ItemStatus::Done)
        .map(|result| result.id.clone())
        .collect();
    if done.is_empty() {
        return 0;
    }
    let updated_at = Utc::now().to_rfc3339();
    let mut moved: Vec<UpToDateItem> = Vec::new();
    scan.items.retain(|item| {
        if done.contains(&item.id) {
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
    scan.up_to_date.splice(0..0, moved);
    done.len()
}

/// Runs a full check in the Rust background worker (when no window exists).
pub async fn run_background_scan(app: AppHandle) {
    let state = app.state::<BackgroundState>();
    if state.scan_running.swap(true, Ordering::SeqCst) {
        return;
    }
    let _guard = ScanDoneGuard(&state);

    let settings_now = state.settings();
    let app_state = app.state::<AppState>();
    let result = commands::scan_all(None, &app_state, None, &settings_now.sources).await;
    match result {
        Ok(mut scan) => {
            let updated = auto_update_user_scope(&app, &mut scan, &settings_now).await;
            state.set_last_scan(scan.clone());
            let language = settings_now.effective_language();
            let count = count_visible(&scan.items, &settings_now.ignored);
            state.set_last_count(count);
            apply_tooltip(&app, &language, Some(count));
            let items = update_notification_items(&scan, &settings_now.ignored);
            let notified = notify_items(&app, &items);
            if updated > 0 && !notified {
                notify(&app, &auto_updated_text(&language, updated), "updates");
            }
        }
        Err(error) => tracing::warn!("background scan skipped or failed: {error}"),
    }
}

/// Checks for a new Drivyn release from Rust and notifies once per version.
pub async fn run_background_updater_check(app: AppHandle) {
    let updater = match app.updater() {
        Ok(updater) => updater,
        Err(error) => {
            tracing::debug!("background updater is not configured: {error}");
            return;
        }
    };
    let update = match updater.check().await {
        Ok(Some(update)) => update,
        Ok(None) => return,
        Err(error) => {
            tracing::debug!("background app update check failed: {error}");
            return;
        }
    };
    let state = app.state::<BackgroundState>();
    if !state.mark_updater_notified(&update.version) {
        return;
    }
    let language = state.settings().effective_language();
    notify(
        &app,
        &updater_available_text(&language, &update.version),
        "updater",
    );
}

/// Emits the existing event when a window is alive (the UI handles the check, keeping its list
/// fresh), otherwise runs the check entirely in Rust.
pub async fn trigger_scheduled_check(app: AppHandle) {
    if app.get_webview_window("main").is_some() {
        let _ = app.emit(EVENT_BACKGROUND_CHECK, ());
        return;
    }
    let auto_app_updates = app.state::<BackgroundState>().settings().auto_app_updates;
    run_background_scan(app.clone()).await;
    if auto_app_updates {
        run_background_updater_check(app).await;
    }
}

/// Startup checks for `--minimized` launches where no window is created at login.
pub fn spawn_startup_checks(app: AppHandle, settings_now: &Settings) {
    if settings_now.auto_scan {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            run_background_scan(app).await;
        });
    }
    if settings_now.auto_app_updates {
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(STARTUP_UPDATE_DELAY_SECS)).await;
            run_background_updater_check(app).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{InstallKind, ItemKind, Source};

    fn item(id: &str, version: &str) -> UpdateItem {
        UpdateItem {
            id: id.to_string(),
            kind: ItemKind::Software,
            source: Source::Winget,
            category: "software".into(),
            name: id.to_string(),
            publisher: None,
            installed_version: Some("1.0".into()),
            available_version: version.to_string(),
            release_date: None,
            size_bytes: None,
            details_url: None,
            install_kind: InstallKind::Winget,
        }
    }

    #[test]
    fn ignored_updates_are_not_counted() {
        let items = vec![item("winget:A", "2.0"), item("winget:B", "3.0")];
        let ignored = vec![IgnoredUpdate {
            id: "winget:A".into(),
            name: "A".into(),
            version: "2.0".into(),
        }];
        assert_eq!(count_visible(&items, &ignored), 1);
        assert_eq!(count_visible(&items, &[]), 2);
        // An ignored version stops matching after the package updates to a newer version.
        let ignored_old = vec![IgnoredUpdate {
            id: "winget:A".into(),
            name: "A".into(),
            version: "1.5".into(),
        }];
        assert_eq!(count_visible(&items, &ignored_old), 2);
    }

    #[test]
    fn deferred_close_requests_can_be_cancelled() {
        let state = BackgroundState::new(Settings::default());
        assert!(request_deferred_close(&state));
        assert!(!request_deferred_close(&state));
        cancel_deferred_close(&state);
        assert!(request_deferred_close(&state));
    }

    #[test]
    fn labels_and_messages_follow_language() {
        assert_eq!(
            tray_labels("ru"),
            ("Открыть Drivyn", "Проверить обновления", "Выход")
        );
        assert_eq!(
            tray_labels("en"),
            ("Open Drivyn", "Check for updates", "Quit Drivyn")
        );
        assert_eq!(tray_labels("de").0, "Drivyn öffnen");
        assert_eq!(tray_labels("fr").0, "Ouvrir Drivyn");
        assert_eq!(tray_labels("es").0, "Abrir Drivyn");
        assert_eq!(tray_labels("pl").0, "Otwórz Drivyn");
        assert_eq!(tooltip_text("ru", 3), "Drivyn — обновлений: 3");
        assert_eq!(tooltip_text("en", 0), "Drivyn — up to date");
        assert_eq!(updates_found_text("ru", 2, &[]), "Доступно обновлений: 2");
        assert_eq!(
            updates_found_text("ru", 3, &["Firefox".into(), "7-Zip".into(), "Git".into()]),
            "Доступно обновлений: 3 — Firefox, 7-Zip, Git"
        );
        assert_eq!(
            updates_found_text("en", 5, &["A".into(), "B".into(), "C".into()]),
            "Updates available: 5 — A, B, C and 2 more"
        );
        assert_eq!(
            updater_available_text("ru", "0.6.0"),
            "Доступна версия Drivyn 0.6.0"
        );
        assert_eq!(
            updater_available_text("en", "0.6.0"),
            "Drivyn 0.6.0 is available"
        );
        assert_eq!(
            auto_updated_text("en", 1),
            "Drivyn updated 1 program automatically"
        );
        assert_eq!(
            auto_updated_text("ru", 2),
            "Drivyn автоматически обновил программ: 2"
        );
    }
}
