//! Local update history stored next to the executable (`history.json`).

use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::model::{ItemKind, ItemStatus, Source, UpToDateItem};

pub const HISTORY_FILE_NAME: &str = "history.json";
/// Number of most recent entries kept on disk.
pub const HISTORY_LIMIT: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    /// UTC timestamp in RFC 3339, e.g. `2026-12-27T17:00:00Z`.
    pub timestamp: String,
    pub item_id: String,
    pub name: String,
    pub kind: ItemKind,
    pub source: Source,
    pub from_version: Option<String>,
    pub to_version: String,
    pub status: ItemStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

/// Current UTC timestamp in the format stored in history entries.
pub fn now_timestamp() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn history_path(root: &Path) -> PathBuf {
    root.join(HISTORY_FILE_NAME)
}

/// Loads entries newest-first. A missing or corrupt file yields an empty list.
pub fn load(root: &Path) -> Vec<HistoryEntry> {
    let path = history_path(root);
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    match serde_json::from_slice::<Vec<HistoryEntry>>(&bytes) {
        Ok(entries) => entries,
        Err(err) => {
            tracing::warn!(
                "ignoring unreadable update history {}: {err}",
                path.display()
            );
            Vec::new()
        }
    }
}

/// Newest successful update timestamp for an up-to-date item. Matches by item id when the source
/// provides one (`winget:<id>`, `amd:chipset`, ...), otherwise by source, kind and name, and
/// requires the recorded target version to equal the currently installed version.
pub fn last_updated_for(entries: &[HistoryEntry], item: &UpToDateItem) -> Option<String> {
    entries
        .iter()
        .find(|entry| {
            if entry.status != ItemStatus::Done
                || entry.kind != item.kind
                || entry.source != item.source
            {
                return false;
            }
            let same_item = match &item.item_id {
                Some(id) => entry.item_id == *id,
                None => entry.name.eq_ignore_ascii_case(&item.name),
            };
            if !same_item {
                return false;
            }
            match &item.latest_version {
                Some(version) => entry.to_version == *version,
                None => true,
            }
        })
        .map(|entry| entry.timestamp.clone())
}

/// Prepends new entries (newest first), trims to [`HISTORY_LIMIT`] and writes the file.
pub fn append(root: &Path, new_entries: &[HistoryEntry]) -> std::io::Result<()> {
    if new_entries.is_empty() {
        return Ok(());
    }
    let mut entries = load(root);
    let mut combined: Vec<HistoryEntry> = new_entries.iter().rev().cloned().collect();
    combined.append(&mut entries);
    combined.truncate(HISTORY_LIMIT);
    std::fs::create_dir_all(root)?;
    let data = serde_json::to_vec_pretty(&combined).map_err(std::io::Error::other)?;
    std::fs::write(history_path(root), data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, status: ItemStatus) -> HistoryEntry {
        HistoryEntry {
            timestamp: "2026-12-27T17:00:00Z".into(),
            item_id: id.into(),
            name: format!("Item {id}"),
            kind: ItemKind::Software,
            source: Source::Winget,
            from_version: Some("1.0".into()),
            to_version: "2.0".into(),
            status,
            error_code: None,
        }
    }

    #[test]
    fn append_prepends_and_round_trips() {
        let root = std::env::temp_dir().join(format!("drivyn-history-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert!(load(&root).is_empty());

        append(
            &root,
            &[entry("a", ItemStatus::Done), entry("b", ItemStatus::Failed)],
        )
        .unwrap();
        let loaded = load(&root);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].item_id, "b");
        assert_eq!(loaded[1].item_id, "a");
        assert_eq!(loaded[1].status, ItemStatus::Done);

        append(&root, &[entry("c", ItemStatus::Skipped)]).unwrap();
        let loaded = load(&root);
        assert_eq!(loaded.len(), 3);
        assert_eq!(loaded[0].item_id, "c");
        assert_eq!(loaded[2].item_id, "a");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn append_trims_to_the_limit() {
        let root =
            std::env::temp_dir().join(format!("drivyn-history-limit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let entries: Vec<HistoryEntry> = (0..HISTORY_LIMIT + 5)
            .map(|index| entry(&index.to_string(), ItemStatus::Done))
            .collect();
        append(&root, &entries).unwrap();
        let loaded = load(&root);
        assert_eq!(loaded.len(), HISTORY_LIMIT);
        assert_eq!(loaded[0].item_id, (HISTORY_LIMIT + 4).to_string());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_history_is_ignored() {
        let root = std::env::temp_dir().join(format!("drivyn-history-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(history_path(&root), b"{ not json").unwrap();
        assert!(load(&root).is_empty());
        append(&root, &[entry("a", ItemStatus::Done)]).unwrap();
        assert_eq!(load(&root).len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn matches_the_last_successful_update_of_an_item() {
        let mut older = entry("winget:App.One", ItemStatus::Done);
        older.timestamp = "2026-12-20T10:00:00Z".into();
        older.to_version = "1.0".into();
        let mut newer = entry("winget:App.One", ItemStatus::Failed);
        newer.timestamp = "2026-12-27T10:00:00Z".into();
        let mut latest = entry("winget:App.One", ItemStatus::Done);
        latest.timestamp = "2026-12-27T12:00:00Z".into();
        latest.to_version = "2.0".into();
        let entries = vec![latest, newer, older];

        let mut item = UpToDateItem {
            kind: ItemKind::Software,
            source: Source::Winget,
            category: "software".into(),
            name: "Renamed package".into(),
            installed_version: Some("2.0".into()),
            latest_version: Some("2.0".into()),
            item_id: Some("winget:App.One".into()),
            updated_at: None,
        };
        assert_eq!(
            last_updated_for(&entries, &item).as_deref(),
            Some("2026-12-27T12:00:00Z")
        );
        // A different installed version does not match the recorded update.
        item.latest_version = Some("3.0".into());
        assert_eq!(last_updated_for(&entries, &item), None);
        // Without an id the name is used.
        item.latest_version = Some("2.0".into());
        item.item_id = None;
        assert_eq!(last_updated_for(&entries, &item), None);
        item.name = "Item winget:App.One".into();
        assert_eq!(
            last_updated_for(&entries, &item).as_deref(),
            Some("2026-12-27T12:00:00Z")
        );
    }

    #[test]
    fn timestamps_are_utc_rfc3339() {
        let stamp = now_timestamp();
        assert!(stamp.ends_with('Z'));
        assert_eq!(stamp.len(), 20);
    }
}
