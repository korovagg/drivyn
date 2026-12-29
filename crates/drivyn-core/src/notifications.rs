//! Deduplication state for “updates available” notifications.
//!
//! A background check runs every few hours, so notifying on every scan would spam the user. The
//! rule is: notify when at least one update is new compared to the last notification, or when the
//! same set is still pending after 24 hours. When all updates have been installed the state is
//! cleared so the next batch is announced as new again.

use std::path::Path;

use serde::{Deserialize, Serialize};

pub const NOTIFICATION_STATE_FILE: &str = "notifications.json";
/// Re-notify about an unchanged set of pending updates after 24 hours.
pub const RENOTIFY_INTERVAL_SECS: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NotificationState {
    /// Keys of updates included in the last notification (`id@version`).
    pub notified: Vec<String>,
    /// Unix timestamp (seconds) of the last notification.
    pub last_notified_at: Option<u64>,
}

/// Builds stable dedup keys from `(id, version)` pairs and sorts them for comparison.
pub fn update_keys(pairs: impl IntoIterator<Item = (String, String)>) -> Vec<String> {
    let mut keys: Vec<String> = pairs
        .into_iter()
        .map(|(id, version)| format!("{id}@{version}"))
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

/// True when a notification should be shown for `keys` at time `now`.
pub fn should_notify(state: &NotificationState, keys: &[String], now: u64) -> bool {
    if keys.is_empty() {
        return false;
    }
    let has_new = keys.iter().any(|key| !state.notified.contains(key));
    if has_new {
        return true;
    }
    match state.last_notified_at {
        Some(last) => now.saturating_sub(last) >= RENOTIFY_INTERVAL_SECS,
        None => true,
    }
}

/// Records that `keys` were just notified at time `now`.
pub fn record_notification(state: &mut NotificationState, keys: &[String], now: u64) {
    state.notified = keys.to_vec();
    state.last_notified_at = Some(now);
}

/// Clears the pending markers when there is nothing to notify about anymore.
pub fn clear_notified(state: &mut NotificationState) {
    state.notified.clear();
    state.last_notified_at = None;
}

/// Loads the notification state from `root/notifications.json` (missing/invalid = empty).
pub fn load_state(root: &Path) -> NotificationState {
    std::fs::read_to_string(root.join(NOTIFICATION_STATE_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Persists the notification state; failures are logged and otherwise ignored.
pub fn save_state(root: &Path, state: &NotificationState) {
    if let Err(err) = crate::settings::write_json_atomic(&root.join(NOTIFICATION_STATE_FILE), state)
    {
        tracing::warn!("cannot save notification state: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(values: &[(&str, &str)]) -> Vec<String> {
        update_keys(
            values
                .iter()
                .map(|(id, version)| (id.to_string(), version.to_string())),
        )
    }

    #[test]
    fn keys_are_sorted_and_deduplicated() {
        assert_eq!(
            keys(&[("b", "2"), ("a", "1"), ("b", "2")]),
            vec!["a@1".to_string(), "b@2".to_string()]
        );
        assert_eq!(keys(&[]), Vec::<String>::new());
    }

    #[test]
    fn notifies_on_new_updates_and_at_most_once_a_day_for_same_set() {
        let current = keys(&[("a", "1"), ("b", "2")]);
        let state = NotificationState::default();
        assert!(should_notify(&state, &current, 100));
        assert!(!should_notify(&state, &[], 100));

        let mut state = state;
        record_notification(&mut state, &current, 1_000);
        // Same set soon after: no notification.
        assert!(!should_notify(&state, &current, 1_000 + 3600));
        // A new update appears: notify immediately.
        let with_new = keys(&[("a", "1"), ("b", "2"), ("c", "3")]);
        assert!(should_notify(&state, &with_new, 1_000 + 3600));
        // The same set 24 hours later: remind once.
        assert!(should_notify(
            &state,
            &current,
            1_000 + RENOTIFY_INTERVAL_SECS
        ));
        // A version bump is a new key too.
        let bumped = keys(&[("a", "1"), ("b", "3")]);
        assert!(should_notify(&state, &bumped, 1_000 + 60));
    }

    #[test]
    fn clearing_resets_pending_markers() {
        let current = keys(&[("a", "1")]);
        let mut state = NotificationState::default();
        record_notification(&mut state, &current, 100);
        assert!(!should_notify(&state, &current, 200));
        clear_notified(&mut state);
        assert!(should_notify(&state, &current, 200));
    }

    #[test]
    fn state_round_trips_on_disk() {
        let root = std::env::temp_dir().join(format!(
            "drivyn-notifications-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let state = NotificationState {
            notified: vec!["a@1".into()],
            last_notified_at: Some(42),
        };
        save_state(&root, &state);
        assert_eq!(load_state(&root), state);
        let _ = std::fs::remove_dir_all(&root);
    }
}
