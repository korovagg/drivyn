//! Shared data model for scans, installs and progress events.

use serde::{Deserialize, Serialize};

use crate::errors::AppError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Driver,
    Software,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    WindowsUpdate,
    Nvidia,
    Amd,
    Intel,
    Catalog,
    Winget,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::WindowsUpdate => "windows_update",
            Source::Nvidia => "nvidia",
            Source::Amd => "amd",
            Source::Intel => "intel",
            Source::Catalog => "catalog",
            Source::Winget => "winget",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InstallKind {
    WuaUpdate,
    Winget,
    VendorInstaller { interactive: bool },
    CatalogDriver,
}

/// One updatable item shown in the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateItem {
    pub id: String,
    pub kind: ItemKind,
    pub source: Source,
    /// Category code translated by the frontend (`categories.<code>`), e.g. `gpu`, `wifi`, `software`.
    pub category: String,
    /// Display name — product/device/package name, never translated.
    pub name: String,
    /// Optional publisher shown as extra context (currently filled for winget packages).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    pub installed_version: Option<String>,
    pub available_version: String,
    pub release_date: Option<String>,
    pub size_bytes: Option<u64>,
    pub details_url: Option<String>,
    pub install_kind: InstallKind,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceError {
    pub source: Source,
    pub error: AppError,
}

/// A driver or program that was checked and is already up to date. Listed in the UI below the
/// available updates; never selectable for installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpToDateItem {
    pub kind: ItemKind,
    pub source: Source,
    pub category: String,
    pub name: String,
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    /// Stable item id when the source has one (e.g. `winget:<id>`, `amd:chipset`); used to match
    /// the local update history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    /// Date of the installed version or of the last update installed through Drivyn (ISO date or
    /// RFC 3339 timestamp), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub items: Vec<UpdateItem>,
    /// Checked items that are already current.
    pub up_to_date: Vec<UpToDateItem>,
    pub source_errors: Vec<SourceError>,
    /// Set when the hardware inventory failed; vendor adapters were skipped in that case.
    pub hardware_error: Option<AppError>,
    /// True when the user cancelled the scan; `items`/`up_to_date` hold the partial result.
    #[serde(default)]
    pub cancelled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Done,
    Failed,
    Skipped,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemResult {
    pub id: String,
    pub status: ItemStatus,
    pub error: Option<AppError>,
}

/// Result of the safety step that precedes driver installs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SafetyReport {
    /// Directory with the exported driver packages (`pnputil /export-driver`), if the backup succeeded.
    pub backup_dir: Option<String>,
    /// Error of the driver export. When set, driver items of the job are not installed.
    pub backup_error: Option<AppError>,
    /// Error of `Checkpoint-Computer`. A restore point failure is a warning, not fatal.
    pub restore_point_error: Option<AppError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallSummary {
    pub results: Vec<ItemResult>,
    pub reboot_required: bool,
    pub safety: Option<SafetyReport>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanState {
    Started,
    Finished,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    pub source: Source,
    pub state: ScanState,
    pub error: Option<AppError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobPhase {
    Queued,
    Preparing,
    Downloading,
    Verifying,
    Installing,
    Paused,
    Done,
    Failed,
    Skipped,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobProgress {
    pub id: String,
    pub phase: JobPhase,
    pub percent: Option<u8>,
    pub error: Option<AppError>,
    /// Optional non-error hint key translated by the frontend (e.g. `vendorInstallerLaunched`).
    pub message_code: Option<String>,
    /// Optional parameter for `message_code` (e.g. the vendor name).
    pub message_param: Option<String>,
}

impl JobProgress {
    pub fn phase(id: &str, phase: JobPhase) -> Self {
        Self {
            id: id.to_string(),
            phase,
            percent: None,
            error: None,
            message_code: None,
            message_param: None,
        }
    }

    pub fn percent(id: &str, phase: JobPhase, percent: Option<u8>) -> Self {
        Self {
            percent,
            ..Self::phase(id, phase)
        }
    }

    pub fn message(id: &str, phase: JobPhase, code: &str, param: impl Into<String>) -> Self {
        Self {
            message_code: Some(code.to_string()),
            message_param: Some(param.into()),
            ..Self::phase(id, phase)
        }
    }
}
