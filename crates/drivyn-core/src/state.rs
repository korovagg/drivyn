//! Shared application state: the last scan cache (items plus how to install them) and locks
//! that guarantee only one scan or one install job runs at a time.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::errors::{AppError, ErrorCode};
use crate::hardware::Vendor;
use crate::http::Http;
use crate::model::UpdateItem;

/// How a cached item is installed. Kept server-side so the frontend only sends item ids.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemAction {
    Wua {
        update_id: String,
        revision: i32,
    },
    Winget {
        package_id: String,
        /// True when the package is installed for the current user (HKCU); winget refuses to
        /// upgrade such packages from an elevated process, so they run in the UI process.
        #[serde(default)]
        user_scope: bool,
    },
    Vendor {
        download_url: String,
        sha1: Option<String>,
        silent_args: Option<Vec<String>>,
        interactive: bool,
        vendor: Vendor,
    },
    Catalog {
        update_id: String,
        hardware_ids: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedItem {
    pub item: UpdateItem,
    pub action: ItemAction,
}

#[derive(Default)]
struct ScanCache {
    items: HashMap<String, CachedItem>,
}

/// Cancellation and pause flags shared between the job/scan runner and the control commands
/// (also across the elevated helper pipe).
#[derive(Clone, Default)]
pub struct ControlFlags {
    scan_cancel: Arc<AtomicBool>,
    job_cancel: Arc<AtomicBool>,
    job_pause: Arc<AtomicBool>,
}

impl ControlFlags {
    pub fn cancel_scan(&self) {
        self.scan_cancel.store(true, Ordering::SeqCst);
    }

    pub fn cancel_job(&self) {
        self.job_cancel.store(true, Ordering::SeqCst);
    }

    pub fn set_job_paused(&self, paused: bool) {
        self.job_pause.store(paused, Ordering::SeqCst);
    }

    pub fn scan_cancelled(&self) -> bool {
        self.scan_cancel.load(Ordering::SeqCst)
    }

    pub fn job_cancelled(&self) -> bool {
        self.job_cancel.load(Ordering::SeqCst)
    }

    pub fn job_paused(&self) -> bool {
        self.job_pause.load(Ordering::SeqCst)
    }

    fn reset_scan(&self) {
        self.scan_cancel.store(false, Ordering::SeqCst);
    }

    fn reset_job(&self) {
        self.job_cancel.store(false, Ordering::SeqCst);
        self.job_pause.store(false, Ordering::SeqCst);
    }
}

pub struct AppState {
    cache: Mutex<ScanCache>,
    scanning: AtomicBool,
    job_running: AtomicBool,
    control: ControlFlags,
    pub http: Http,
}

/// Resets a busy flag on drop, so early returns and panics never leave the lock stuck.
pub struct BusyGuard<'a> {
    flag: &'a AtomicBool,
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl AppState {
    pub fn new(http: Http) -> Self {
        Self::new_with_control(http, ControlFlags::default())
    }

    /// Creates state with externally owned cancellation/pause flags (used by the elevated helper
    /// so control messages arriving over the pipe can reach the running job).
    pub fn new_with_control(http: Http, control: ControlFlags) -> Self {
        Self {
            cache: Mutex::new(ScanCache::default()),
            scanning: AtomicBool::new(false),
            job_running: AtomicBool::new(false),
            control,
            http,
        }
    }

    /// Cloneable handles to the cancellation / pause flags.
    pub fn control(&self) -> ControlFlags {
        self.control.clone()
    }

    pub fn cancel_scan(&self) {
        self.control.cancel_scan();
    }

    pub fn cancel_job(&self) {
        self.control.cancel_job();
    }

    pub fn set_job_paused(&self, paused: bool) {
        self.control.set_job_paused(paused);
    }

    pub fn scan_cancelled(&self) -> bool {
        self.control.scan_cancelled()
    }

    pub fn job_cancelled(&self) -> bool {
        self.control.job_cancelled()
    }

    pub fn job_paused(&self) -> bool {
        self.control.job_paused()
    }

    /// Acquires the scan slot. Fails while another scan or an install job is running.
    pub fn begin_scan(&self) -> Result<BusyGuard<'_>, AppError> {
        if self.job_running.load(Ordering::SeqCst) {
            return Err(AppError::new(ErrorCode::JobAlreadyRunning));
        }
        if self.scanning.swap(true, Ordering::SeqCst) {
            return Err(AppError::new(ErrorCode::JobAlreadyRunning));
        }
        self.control.reset_scan();
        Ok(BusyGuard {
            flag: &self.scanning,
        })
    }

    /// Acquires the install-job slot. Fails while another scan or job is running.
    pub fn begin_job(&self) -> Result<BusyGuard<'_>, AppError> {
        if self.scanning.load(Ordering::SeqCst) {
            return Err(AppError::new(ErrorCode::JobAlreadyRunning));
        }
        if self.job_running.swap(true, Ordering::SeqCst) {
            return Err(AppError::new(ErrorCode::JobAlreadyRunning));
        }
        self.control.reset_job();
        Ok(BusyGuard {
            flag: &self.job_running,
        })
    }

    /// Replaces the scan cache with a fresh scan result.
    pub fn replace_cache(&self, items: Vec<CachedItem>) {
        let mut cache = lock(&self.cache);
        cache.items.clear();
        for cached in items {
            cache.items.insert(cached.item.id.clone(), cached);
        }
    }

    /// Resolves item ids against the last scan, preserving the requested order.
    pub fn resolve(&self, ids: &[String]) -> Vec<Option<CachedItem>> {
        let cache = lock(&self.cache);
        ids.iter().map(|id| cache.items.get(id).cloned()).collect()
    }

    /// True while a scan or an install job is running.
    pub fn is_busy(&self) -> bool {
        self.scanning.load(Ordering::SeqCst) || self.job_running.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{InstallKind, ItemKind, Source};

    fn test_state() -> AppState {
        AppState::new(Http::new().expect("http client"))
    }

    fn sample_item(id: &str) -> CachedItem {
        CachedItem {
            item: UpdateItem {
                id: id.to_string(),
                kind: ItemKind::Software,
                source: Source::Winget,
                category: "software".into(),
                name: "Sample".into(),
                publisher: None,
                installed_version: Some("1.0".into()),
                available_version: "2.0".into(),
                release_date: None,
                size_bytes: None,
                details_url: None,
                install_kind: InstallKind::Winget,
            },
            action: ItemAction::Winget {
                package_id: "Vendor.Sample".into(),
                user_scope: false,
            },
        }
    }

    #[test]
    fn cache_resolves_ids_in_request_order() {
        let state = test_state();
        state.replace_cache(vec![sample_item("a"), sample_item("b")]);
        let resolved = state.resolve(&["b".into(), "missing".into(), "a".into()]);
        assert_eq!(resolved.len(), 3);
        assert_eq!(resolved[0].as_ref().unwrap().item.id, "b");
        assert!(resolved[1].is_none());
        assert_eq!(resolved[2].as_ref().unwrap().item.id, "a");
    }

    #[test]
    fn only_one_scan_or_job_at_a_time() {
        let state = test_state();
        let scan = state.begin_scan().expect("first scan");
        assert_eq!(
            state.begin_scan().err().unwrap().code,
            ErrorCode::JobAlreadyRunning
        );
        assert_eq!(
            state.begin_job().err().unwrap().code,
            ErrorCode::JobAlreadyRunning
        );
        drop(scan);

        let job = state.begin_job().expect("job after scan released");
        assert_eq!(
            state.begin_scan().err().unwrap().code,
            ErrorCode::JobAlreadyRunning
        );
        assert_eq!(
            state.begin_job().err().unwrap().code,
            ErrorCode::JobAlreadyRunning
        );
        drop(job);

        assert!(state.begin_scan().is_ok());
    }

    #[test]
    fn is_busy_covers_scans_and_jobs() {
        let state = test_state();
        assert!(!state.is_busy());
        let scan = state.begin_scan().expect("scan");
        assert!(state.is_busy());
        drop(scan);
        assert!(!state.is_busy());
        let job = state.begin_job().expect("job");
        assert!(state.is_busy());
        drop(job);
        assert!(!state.is_busy());
    }

    #[test]
    fn control_flags_reset_on_new_scan_and_job_and_can_be_shared() {
        let state = test_state();
        state.cancel_scan();
        assert!(state.scan_cancelled());
        let scan = state.begin_scan().expect("scan");
        assert!(!state.scan_cancelled());
        state.cancel_scan();
        assert!(state.scan_cancelled());
        drop(scan);

        state.cancel_job();
        state.set_job_paused(true);
        let job = state.begin_job().expect("job");
        assert!(!state.job_cancelled());
        assert!(!state.job_paused());

        // Cloned handles (used by the elevated helper control reader) observe the same flags.
        let shared = state.control();
        shared.cancel_job();
        shared.set_job_paused(true);
        assert!(state.job_cancelled());
        assert!(state.job_paused());
        drop(job);
    }
}
