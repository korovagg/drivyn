//! Line-delimited JSON protocol between the non-elevated UI process and the elevated helper
//! process (`drivyn.exe --helper --pipe <name>`).
//!
//! The UI owns the job slot and sends one [`HelperRequest`]; the helper streams
//! [`HelperMessage`] lines back and finishes with a terminal message (`install_finished`,
//! `restore_finished`, `reboot_finished` or `error`).

use serde::{Deserialize, Serialize};

use crate::errors::AppError;
use crate::model::{InstallSummary, ItemResult, JobProgress, SafetyReport};
use crate::state::CachedItem;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum HelperRequest {
    InstallItems {
        items: Vec<CachedItem>,
        ids: Vec<String>,
    },
    RestoreDriverBackup {
        name: String,
        /// Optional relative path of one `.inf` inside the snapshot; `None` restores all drivers.
        #[serde(default)]
        inf: Option<String>,
    },
    RebootNow,
}

/// Out-of-band controls sent by the UI over the helper pipe while a job is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperControl {
    Cancel,
    Pause,
    Resume,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HelperMessage {
    Job { progress: JobProgress },
    ItemFinished { result: ItemResult },
    Safety { report: SafetyReport },
    Log { line: String },
    InstallFinished { summary: InstallSummary },
    RestoreFinished,
    RebootFinished,
    Error { error: AppError },
}

impl HelperMessage {
    /// Terminal messages complete the request; the main process stops reading afterwards.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            HelperMessage::InstallFinished { .. }
                | HelperMessage::RestoreFinished
                | HelperMessage::RebootFinished
                | HelperMessage::Error { .. }
        )
    }
}

/// Serializes a protocol value into one JSON line (without the trailing newline).
pub fn encode_line<T: Serialize>(value: &T) -> Option<String> {
    serde_json::to_string(value).ok()
}

pub fn parse_request(line: &str) -> Option<HelperRequest> {
    serde_json::from_str(line).ok()
}

pub fn parse_message(line: &str) -> Option<HelperMessage> {
    serde_json::from_str(line).ok()
}

pub fn parse_control(line: &str) -> Option<HelperControl> {
    serde_json::from_str(line).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::ErrorCode;
    use crate::model::{InstallKind, ItemKind, ItemStatus, Source, UpdateItem};
    use crate::state::ItemAction;

    fn sample_item(id: &str) -> CachedItem {
        CachedItem {
            item: UpdateItem {
                id: id.into(),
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
                package_id: id.into(),
                user_scope: false,
            },
        }
    }

    #[test]
    fn requests_round_trip() {
        let request = HelperRequest::InstallItems {
            items: vec![sample_item("app")],
            ids: vec!["app".into(), "missing".into()],
        };
        let line = encode_line(&request).unwrap();
        assert!(!line.contains('\n'));
        let parsed = parse_request(&line).unwrap();
        match parsed {
            HelperRequest::InstallItems { items, ids } => {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].item.id, "app");
                assert_eq!(ids, vec!["app", "missing"]);
            }
            other => panic!("unexpected request: {other:?}"),
        }
        assert!(matches!(
            parse_request(&encode_line(&HelperRequest::RebootNow).unwrap()),
            Some(HelperRequest::RebootNow)
        ));
        assert!(parse_request("not json").is_none());
        assert!(matches!(
            parse_request(&encode_line(&HelperRequest::RestoreDriverBackup {
                name: "20260101-000000".into(),
                inf: Some("oem12.inf".into())
            })
            .unwrap()),
            Some(HelperRequest::RestoreDriverBackup { name, inf })
                if name == "20260101-000000" && inf.as_deref() == Some("oem12.inf")
        ));
        // Legacy restore requests without `inf` still deserialize.
        assert!(matches!(
            parse_request(r#"{"method":"restore_driver_backup","name":"20260101-000000"}"#),
            Some(HelperRequest::RestoreDriverBackup { inf: None, .. })
        ));
    }

    #[test]
    fn controls_round_trip() {
        for control in [
            HelperControl::Cancel,
            HelperControl::Pause,
            HelperControl::Resume,
        ] {
            let line = encode_line(&control).unwrap();
            assert_eq!(parse_control(&line), Some(control));
        }
        assert!(parse_control("not json").is_none());
        assert!(parse_control(r#"{"method":"reboot_now"}"#).is_none());
    }

    #[test]
    fn catalog_item_round_trips_through_helper_protocol() {
        let cached = CachedItem {
            item: UpdateItem {
                id: "catalog:ven_10ec&dev_8168".into(),
                kind: ItemKind::Driver,
                source: Source::Catalog,
                category: "network".into(),
                name: "Realtek PCIe GbE Family Controller".into(),
                publisher: None,
                installed_version: Some("10.50.0.1".into()),
                available_version: "10.79.50.1003".into(),
                release_date: Some("2025-10-02".into()),
                size_bytes: Some(598_000),
                details_url: None,
                install_kind: InstallKind::CatalogDriver,
            },
            action: ItemAction::Catalog {
                update_id: "55e4c288-1590-4fed-b4c1-248ebd64da45".into(),
                hardware_ids: vec![r"PCI\VEN_10EC&DEV_8168&SUBSYS_81681849&REV_15".into()],
            },
        };
        let request = HelperRequest::InstallItems {
            items: vec![cached],
            ids: vec!["catalog:ven_10ec&dev_8168".into()],
        };
        let parsed = parse_request(&encode_line(&request).unwrap()).unwrap();
        match parsed {
            HelperRequest::InstallItems { items, .. } => match &items[0].action {
                ItemAction::Catalog {
                    update_id,
                    hardware_ids,
                } => {
                    assert_eq!(update_id, "55e4c288-1590-4fed-b4c1-248ebd64da45");
                    assert_eq!(hardware_ids.len(), 1);
                    assert_eq!(items[0].item.source, Source::Catalog);
                }
                other => panic!("unexpected action: {other:?}"),
            },
            other => panic!("unexpected request: {other:?}"),
        }
    }

    #[test]
    fn messages_round_trip_and_mark_terminal() {
        let progress = HelperMessage::Job {
            progress: JobProgress::phase("app", crate::model::JobPhase::Preparing),
        };
        assert!(!progress.is_terminal());
        assert!(parse_message(&encode_line(&progress).unwrap()).is_some());

        let log = HelperMessage::Log {
            line: "hello".into(),
        };
        assert!(!log.is_terminal());
        assert!(matches!(
            parse_message(&encode_line(&log).unwrap()),
            Some(HelperMessage::Log { line }) if line == "hello"
        ));

        let error = HelperMessage::Error {
            error: AppError::new(ErrorCode::ElevationCancelled),
        };
        assert!(error.is_terminal());
        assert!(matches!(
            parse_message(&encode_line(&error).unwrap()),
            Some(HelperMessage::Error { error }) if error.code == ErrorCode::ElevationCancelled
        ));
        assert!(HelperMessage::RestoreFinished.is_terminal());
        assert!(HelperMessage::RebootFinished.is_terminal());
        assert!(matches!(
            parse_message(&encode_line(&HelperMessage::InstallFinished {
                summary: InstallSummary {
                    results: vec![ItemResult {
                        id: "app".into(),
                        status: ItemStatus::Done,
                        error: None,
                    }],
                    reboot_required: false,
                    safety: None,
                }
            })
            .unwrap()),
            Some(HelperMessage::InstallFinished { summary }) if summary.results.len() == 1
        ));
    }
}
