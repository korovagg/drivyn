//! Background update checks without a WebView2 window.
//!
//! When the window is closed to the tray it is destroyed, so the periodic checks run in Rust:
//! they call the same scan orchestrator as the UI, update the tray tooltip, send Windows
//! notifications and cache the last scan result so the recreated window can show it immediately.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_updater::UpdaterExt;
use tokio::sync::Notify;

use crate::commands;
use crate::errors::AppError;
use crate::model::{ScanResult, UpdateItem};
use crate::paths;
use crate::state::AppState;
use crate::tray::{self, BackgroundChecks, EVENT_BACKGROUND_CHECK};

const PREFS_FILE: &str = "background.json";
const BACKGROUND_INTERVAL_OPTIONS: [u32; 5] = [1, 3, 6, 12, 24];
const STARTUP_UPDATE_DELAY_SECS: u64 = 5;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IgnoredUpdate {
    pub id: String,
    pub version: String,
}

/// Background-related UI preferences persisted next to the logs so the tray-only mode knows them
/// before the first window is created (after an update, on start minimized and between checks).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BackgroundPrefs {
    pub language: String,
    pub auto_scan: bool,
    pub auto_app_updates: bool,
    pub background_checks: bool,
    pub background_interval_hours: u32,
    pub ignored: Vec<IgnoredUpdate>,
}

impl Default for BackgroundPrefs {
    fn default() -> Self {
        Self {
            language: system_language(),
            auto_scan: true,
            auto_app_updates: true,
            background_checks: true,
            background_interval_hours: 3,
            ignored: Vec::new(),
        }
    }
}

impl BackgroundPrefs {
    fn normalized(mut self) -> Self {
        self.language = if self.language.eq_ignore_ascii_case("ru") {
            "ru".to_string()
        } else {
            "en".to_string()
        };
        if !BACKGROUND_INTERVAL_OPTIONS.contains(&self.background_interval_hours) {
            self.background_interval_hours = 3;
        }
        let mut seen = HashSet::new();
        self.ignored.retain(|entry| {
            !entry.id.is_empty()
                && !entry.version.is_empty()
                && seen.insert(format!("{}@{}", entry.id, entry.version))
        });
        self
    }
}

pub struct BackgroundState {
    prefs: Mutex<BackgroundPrefs>,
    last_scan: Mutex<Option<ScanResult>>,
    last_count: Mutex<Option<usize>>,
    pending_check: AtomicBool,
    scan_running: AtomicBool,
    scan_done: Notify,
    notified_update_version: Mutex<Option<String>>,
    deferred_close: AtomicBool,
}

impl BackgroundState {
    pub fn new(prefs: BackgroundPrefs) -> Self {
        Self {
            prefs: Mutex::new(prefs),
            last_scan: Mutex::new(None),
            last_count: Mutex::new(None),
            pending_check: AtomicBool::new(false),
            scan_running: AtomicBool::new(false),
            scan_done: Notify::new(),
            notified_update_version: Mutex::new(None),
            deferred_close: AtomicBool::new(false),
        }
    }

    pub fn prefs(&self) -> BackgroundPrefs {
        lock(&self.prefs).clone()
    }

    pub fn replace_prefs(&self, prefs: BackgroundPrefs) {
        *lock(&self.prefs) = prefs;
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

fn system_language() -> String {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Globalization::GetUserDefaultLocaleName;
        let mut buffer = [0u16; 85];
        let length = unsafe { GetUserDefaultLocaleName(&mut buffer) };
        if length > 1 {
            let tag = String::from_utf16_lossy(&buffer[..(length as usize - 1)]).to_lowercase();
            if tag == "ru" || tag.starts_with("ru-") {
                return "ru".to_string();
            }
        }
    }
    "en".to_string()
}

pub fn prefs_path() -> PathBuf {
    paths::data_dir().join(PREFS_FILE)
}

pub fn load_prefs() -> BackgroundPrefs {
    let path = prefs_path();
    let prefs = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<BackgroundPrefs>(&raw).ok())
        .unwrap_or_default();
    prefs.normalized()
}

fn save_prefs(prefs: &BackgroundPrefs) {
    let path = prefs_path();
    if let Some(parent) = path.parent() {
        if let Err(error) = fs::create_dir_all(parent) {
            tracing::warn!("cannot create data directory {}: {error}", parent.display());
            return;
        }
    }
    match serde_json::to_string_pretty(prefs) {
        Ok(json) => {
            if let Err(error) = fs::write(&path, json) {
                tracing::warn!(
                    "cannot save background preferences to {}: {error}",
                    path.display()
                );
            }
        }
        Err(error) => tracing::warn!("cannot serialize background preferences: {error}"),
    }
}

pub fn tray_labels(language: &str) -> (&'static str, &'static str, &'static str) {
    if is_russian(language) {
        ("Открыть Drivyn", "Проверить обновления", "Выход")
    } else {
        ("Open Drivyn", "Check for updates", "Quit Drivyn")
    }
}

fn is_russian(language: &str) -> bool {
    language.eq_ignore_ascii_case("ru")
}

pub fn tooltip_text(language: &str, count: usize) -> String {
    match (is_russian(language), count) {
        (true, 0) => "Drivyn — всё актуально".to_string(),
        (true, count) => format!("Drivyn — обновлений: {count}"),
        (false, 0) => "Drivyn — up to date".to_string(),
        (false, count) => format!("Drivyn — updates: {count}"),
    }
}

pub fn updates_found_text(language: &str, count: usize) -> String {
    if is_russian(language) {
        format!("Доступно обновлений: {count}")
    } else {
        format!("Updates available: {count}")
    }
}

pub fn updater_available_text(language: &str, version: &str) -> String {
    if is_russian(language) {
        format!("Доступна версия Drivyn {version}")
    } else {
        format!("Drivyn {version} is available")
    }
}

pub fn count_visible(items: &[UpdateItem], ignored: &[IgnoredUpdate]) -> usize {
    if ignored.is_empty() {
        return items.len();
    }
    items
        .iter()
        .filter(|item| {
            !ignored
                .iter()
                .any(|entry| entry.id == item.id && entry.version == item.available_version)
        })
        .count()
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

fn notify(app: &AppHandle, body: &str) {
    if let Err(error) = app
        .notification()
        .builder()
        .title("Drivyn")
        .body(body)
        .show()
    {
        tracing::debug!("cannot show background notification: {error}");
    }
}

/// Applies preferences synced from the frontend, updates the tray and persists them for the next
/// window-less session.
pub fn apply_synced_prefs(app: &AppHandle, prefs: BackgroundPrefs) -> Result<(), AppError> {
    let prefs = prefs.normalized();

    let checks = app.state::<BackgroundChecks>();
    checks
        .enabled
        .store(prefs.background_checks, Ordering::SeqCst);
    checks.interval_secs.store(
        u64::from(prefs.background_interval_hours) * 3600,
        Ordering::SeqCst,
    );
    checks.notify.notify_one();

    let handles = app.state::<tray::TrayHandles>();
    tray::apply_labels(&handles, &prefs.language)?;

    let state = app.state::<BackgroundState>();
    state.replace_prefs(prefs.clone());
    save_prefs(&prefs);
    apply_tooltip(app, &prefs.language, state.last_count());
    Ok(())
}

pub fn set_update_count(app: &AppHandle, count: usize) {
    let state = app.state::<BackgroundState>();
    state.set_last_count(count);
    let language = state.prefs().language;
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

/// Runs a full check in the Rust background worker (when no window exists).
pub async fn run_background_scan(app: AppHandle) {
    let state = app.state::<BackgroundState>();
    if state.scan_running.swap(true, Ordering::SeqCst) {
        return;
    }
    let _guard = ScanDoneGuard(&state);

    let app_state = app.state::<AppState>();
    let result = commands::scan_all(None, &app_state, None).await;
    match result {
        Ok(scan) => {
            state.set_last_scan(scan.clone());
            let prefs = state.prefs();
            let count = count_visible(&scan.items, &prefs.ignored);
            state.set_last_count(count);
            apply_tooltip(&app, &prefs.language, Some(count));
            if count > 0 {
                notify(&app, &updates_found_text(&prefs.language, count));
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
    let prefs = state.prefs();
    notify(
        &app,
        &updater_available_text(&prefs.language, &update.version),
    );
}

/// Emits the existing event when a window is alive (the UI handles the check, keeping its list
/// fresh), otherwise runs the check entirely in Rust.
pub async fn trigger_scheduled_check(app: AppHandle) {
    if app.get_webview_window("main").is_some() {
        let _ = app.emit(EVENT_BACKGROUND_CHECK, ());
        return;
    }
    let auto_app_updates = app.state::<BackgroundState>().prefs().auto_app_updates;
    run_background_scan(app.clone()).await;
    if auto_app_updates {
        run_background_updater_check(app).await;
    }
}

/// Startup checks for `--minimized` launches where no window is created at login.
pub fn spawn_startup_checks(app: AppHandle, prefs: &BackgroundPrefs) {
    if prefs.auto_scan {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            run_background_scan(app).await;
        });
    }
    if prefs.auto_app_updates {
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
            version: "2.0".into(),
        }];
        assert_eq!(count_visible(&items, &ignored), 1);
        assert_eq!(count_visible(&items, &[]), 2);
        // An ignored version stops matching after the package updates to a newer version.
        let ignored_old = vec![IgnoredUpdate {
            id: "winget:A".into(),
            version: "1.5".into(),
        }];
        assert_eq!(count_visible(&items, &ignored_old), 2);
    }

    #[test]
    fn prefs_are_normalized_and_serialized_in_camel_case() {
        let raw = r#"{
            "language": "de",
            "backgroundIntervalHours": 7,
            "ignored": [
                {"id": "winget:A", "version": "2.0"},
                {"id": "winget:A", "version": "2.0"},
                {"id": "", "version": "1.0"}
            ]
        }"#;
        let prefs: BackgroundPrefs = serde_json::from_str::<BackgroundPrefs>(raw)
            .expect("prefs")
            .normalized();
        assert_eq!(prefs.language, "en");
        assert_eq!(prefs.background_interval_hours, 3);
        assert_eq!(prefs.ignored.len(), 1);
        assert!(prefs.auto_scan);
        assert!(prefs.auto_app_updates);
        assert!(prefs.background_checks);
        let json = serde_json::to_string(&prefs).expect("json");
        assert!(json.contains("\"autoScan\":true"));
        assert!(json.contains("\"backgroundIntervalHours\":3"));
    }

    #[test]
    fn deferred_close_requests_can_be_cancelled() {
        let state = BackgroundState::new(BackgroundPrefs::default());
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
        assert_eq!(tooltip_text("ru", 3), "Drivyn — обновлений: 3");
        assert_eq!(tooltip_text("en", 0), "Drivyn — up to date");
        assert_eq!(updates_found_text("ru", 2), "Доступно обновлений: 2");
        assert_eq!(
            updater_available_text("ru", "0.6.0"),
            "Доступна версия Drivyn 0.6.0"
        );
        assert_eq!(
            updater_available_text("en", "0.6.0"),
            "Drivyn 0.6.0 is available"
        );
    }
}
