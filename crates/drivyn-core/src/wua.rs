//! Driver updates through the Windows Update Agent (WUA) COM API.
//!
//! Search uses `IsInstalled=0 and IsHidden=0 and Type='Driver'` with the default server
//! selection: Drivyn never changes Windows Update policies and never registers Microsoft Update
//! on its own. Installation re-runs the search and picks the update by its stable
//! `UpdateID` + `RevisionNumber` (the update object is not kept between calls).

use crate::errors::{AppError, AppResult, ErrorCode};
use crate::model::{InstallKind, ItemKind, Source, UpdateItem};

pub const SEARCH_CRITERIA: &str = "IsInstalled=0 and IsHidden=0 and Type='Driver'";
pub const CLIENT_APPLICATION_ID: &str = "Drivyn";
pub const ID_PREFIX: &str = "wu:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WuaDescriptor {
    pub update_id: String,
    pub revision: i32,
    /// Hardware id of the device the update is intended for, when Windows reports it.
    /// Used to keep devices with a pending Windows Update driver out of the "up to date" list.
    pub hardware_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WuaInstallOutcome {
    pub reboot_required: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WuaPhase {
    Downloading,
    Installing,
}

pub fn item_id(update_id: &str, revision: i32) -> String {
    format!("{ID_PREFIX}{update_id}:{revision}")
}

/// Parses `wu:<UpdateID>:<Revision>` back into its parts.
pub fn parse_item_id(id: &str) -> Option<(&str, i32)> {
    let rest = id.strip_prefix(ID_PREFIX)?;
    let (update_id, revision) = rest.rsplit_once(':')?;
    let revision = revision.parse::<i32>().ok()?;
    if update_id.is_empty() {
        None
    } else {
        Some((update_id, revision))
    }
}

/// Extracts a trailing dotted version from a driver update title, e.g.
/// `"Intel - Net - 23.60.1.2"` → `"23.60.1.2"`.
pub fn extract_version_from_title(title: &str) -> Option<String> {
    let re = regex::Regex::new(r"(\d+(?:\.\d+){1,3})\s*$").ok()?;
    re.captures(title.trim())
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_string())
}

/// Converts an OLE Automation date (days since 1899-12-30, as used by `DriverVerDate`) to `YYYY-MM-DD`.
pub fn ole_date_to_ymd(ole: f64) -> Option<String> {
    if !ole.is_finite() || ole < 0.0 || ole > 2_958_465.0 {
        return None;
    }
    let days = ole.trunc() as i64;
    let base = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?;
    let date = base.checked_add_signed(chrono::Duration::days(days))?;
    Some(date.format("%Y-%m-%d").to_string())
}

/// Maps a WUA `DriverClass` (`Display`, `Net`, `System`, ...) to a category code translated by the UI.
pub fn category_from_class(class: &str) -> String {
    match class.trim().to_ascii_lowercase().as_str() {
        "display" => "gpu".to_string(),
        "net" => "network".to_string(),
        "bluetooth" => "bluetooth".to_string(),
        "system" => "chipset".to_string(),
        "media" => "media".to_string(),
        "image" => "camera".to_string(),
        "usb" => "usb".to_string(),
        "hidclass" => "input".to_string(),
        "firmware" => "firmware".to_string(),
        other if !other.is_empty() => other.replace(' ', "_"),
        _ => "other".to_string(),
    }
}

/// Best-effort HRESULT classification. Returns `fallback` (with the HRESULT formatted into the
/// detail by the caller) for unknown codes.
pub fn classify_hr(hr: i32, fallback: ErrorCode) -> ErrorCode {
    match hr as u32 {
        0x80072EE2 | 0x80072EE7 | 0x80072EFD | 0x80072EFE | 0x80072F78 | 0x8024402C
        | 0x8024401C | 0x80244022 => ErrorCode::WuaNoNetwork,
        0x8024001E => ErrorCode::WuaServiceDisabled,
        _ => fallback,
    }
}

pub fn format_hr(hr: i32) -> String {
    format!("0x{:08X}", hr as u32)
}

/// Builds an [`UpdateItem`] from the raw fields of a WUA driver update. Kept pure for tests.
#[allow(clippy::too_many_arguments)]
pub fn build_item(
    title: String,
    update_id: String,
    revision: i32,
    driver_class: Option<&str>,
    driver_date: Option<f64>,
) -> (UpdateItem, WuaDescriptor) {
    let category = driver_class
        .map(category_from_class)
        .unwrap_or_else(|| "other".to_string());
    let release_date = driver_date.and_then(ole_date_to_ymd);
    let available_version = extract_version_from_title(&title)
        .or_else(|| release_date.clone())
        .unwrap_or_else(|| "—".to_string());
    let item = UpdateItem {
        id: item_id(&update_id, revision),
        kind: ItemKind::Driver,
        source: Source::WindowsUpdate,
        category,
        name: title,
        publisher: None,
        installed_version: None,
        available_version,
        release_date,
        size_bytes: None,
        details_url: None,
        install_kind: InstallKind::WuaUpdate,
    };
    (
        item,
        WuaDescriptor {
            update_id,
            revision,
            hardware_id: None,
        },
    )
}

#[cfg(windows)]
mod imp {
    use super::*;

    use windows::core::{Error as WinError, Interface, BSTR};
    use windows::Win32::Foundation::VARIANT_BOOL;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::UpdateAgent::{
        IUpdate, IUpdateCollection, IUpdateInstallationResult, IUpdateSession,
        IWindowsDriverUpdate, UpdateCollection, UpdateSession,
    };

    const ORC_SUCCEEDED: i32 = 2;
    const ORC_SUCCEEDED_WITH_ERRORS: i32 = 3;

    fn win_err(code: ErrorCode, err: &WinError) -> AppError {
        let hr = err.code().0;
        AppError::with_detail(classify_hr(hr, code), format!("HRESULT {}", format_hr(hr)))
    }

    fn with_err(code: ErrorCode, context: &str, err: &WinError) -> AppError {
        let hr = err.code().0;
        AppError::with_detail(
            classify_hr(hr, code),
            format!("{context}: HRESULT {}", format_hr(hr)),
        )
    }

    fn with_com<T>(f: impl FnOnce() -> AppResult<T>) -> AppResult<T> {
        unsafe {
            let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let uninit = init.is_ok();
            let result = f();
            if uninit {
                CoUninitialize();
            }
            result
        }
    }

    unsafe fn create_session() -> windows::core::Result<IUpdateSession> {
        CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER)
    }

    unsafe fn search_driver_updates(
        session: &IUpdateSession,
    ) -> windows::core::Result<Vec<IUpdate>> {
        let searcher = session.CreateUpdateSearcher()?;
        searcher.SetClientApplicationID(&BSTR::from(CLIENT_APPLICATION_ID))?;
        searcher.SetOnline(VARIANT_BOOL::from(true))?;
        let result = searcher.Search(&BSTR::from(SEARCH_CRITERIA))?;
        let updates: IUpdateCollection = result.Updates()?;
        let count = updates.Count()?;
        let mut out = Vec::with_capacity(count.max(0) as usize);
        for index in 0..count {
            out.push(updates.get_Item(index)?);
        }
        Ok(out)
    }

    unsafe fn item_from_update(
        update: &IUpdate,
    ) -> windows::core::Result<(UpdateItem, WuaDescriptor)> {
        let title = update.Title()?.display().to_string();
        let identity = update.Identity()?;
        let update_id = identity.UpdateID()?.display().to_string();
        let revision = identity.RevisionNumber()?;
        let mut driver_class: Option<String> = None;
        let mut driver_date: Option<f64> = None;
        let mut driver_hardware_id: Option<String> = None;
        if let Ok(driver) = update.cast::<IWindowsDriverUpdate>() {
            if let Ok(class) = driver.DriverClass() {
                driver_class = Some(class.display().to_string());
            }
            if let Ok(date) = driver.DriverVerDate() {
                driver_date = Some(date);
            }
            if let Ok(hardware_id) = driver.DriverHardwareID() {
                let value = hardware_id.display().to_string();
                let value = value.trim().to_string();
                if !value.is_empty() {
                    driver_hardware_id = Some(value);
                }
            }
        }
        let (item, mut descriptor) = build_item(
            title,
            update_id,
            revision,
            driver_class.as_deref(),
            driver_date,
        );
        descriptor.hardware_id = driver_hardware_id;
        Ok((item, descriptor))
    }

    /// Searches Windows Update for applicable, not installed driver updates.
    pub fn search() -> AppResult<Vec<(UpdateItem, WuaDescriptor)>> {
        tracing::info!(target: "wua", "searching driver updates");
        let items = with_com(|| unsafe {
            let session = create_session().map_err(|e| win_err(ErrorCode::WuaSearchFailed, &e))?;
            let updates = search_driver_updates(&session)
                .map_err(|e| win_err(ErrorCode::WuaSearchFailed, &e))?;
            let mut items = Vec::with_capacity(updates.len());
            for update in &updates {
                match item_from_update(update) {
                    Ok(pair) => items.push(pair),
                    Err(err) => tracing::warn!(
                        target: "wua",
                        "skipping update with unreadable properties: HRESULT {}",
                        format_hr(err.code().0)
                    ),
                }
            }
            Ok(items)
        })?;
        tracing::info!(target: "wua", "Windows Update offered {} driver update(s)", items.len());
        Ok(items)
    }

    /// Downloads and installs one driver update previously returned by [`search`].
    pub fn install(
        descriptor: &WuaDescriptor,
        on_phase: &(dyn Fn(WuaPhase) + Send + Sync),
    ) -> AppResult<WuaInstallOutcome> {
        with_com(|| unsafe {
            let session = create_session().map_err(|e| win_err(ErrorCode::WuaInstallFailed, &e))?;
            let updates = search_driver_updates(&session)
                .map_err(|e| win_err(ErrorCode::WuaSearchFailed, &e))?;

            let mut selected: Option<IUpdate> = None;
            for update in &updates {
                let Ok(identity) = update.Identity() else {
                    continue;
                };
                let matches_id = identity
                    .UpdateID()
                    .map(|id| id.display().to_string() == descriptor.update_id)
                    .unwrap_or(false);
                let matches_revision = identity
                    .RevisionNumber()
                    .map(|rev| rev == descriptor.revision)
                    .unwrap_or(false);
                if matches_id && matches_revision {
                    selected = Some(update.clone());
                    break;
                }
            }
            let update = selected.ok_or_else(|| {
                AppError::with_detail(
                    ErrorCode::WuaInstallFailed,
                    "the selected driver update is no longer offered by Windows Update",
                )
            })?;

            let collection: IUpdateCollection =
                CoCreateInstance(&UpdateCollection, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| with_err(ErrorCode::WuaInstallFailed, "UpdateCollection", &e))?;
            collection
                .Add(&update)
                .map_err(|e| with_err(ErrorCode::WuaInstallFailed, "collection.Add", &e))?;

            let already_downloaded = update
                .IsDownloaded()
                .map(|value| value.as_bool())
                .unwrap_or(false);
            if !already_downloaded {
                on_phase(WuaPhase::Downloading);
                let downloader = session.CreateUpdateDownloader().map_err(|e| {
                    with_err(ErrorCode::WuaDownloadFailed, "CreateUpdateDownloader", &e)
                })?;
                downloader.SetUpdates(&collection).map_err(|e| {
                    with_err(ErrorCode::WuaDownloadFailed, "downloader.SetUpdates", &e)
                })?;
                let download_result = downloader
                    .Download()
                    .map_err(|e| win_err(ErrorCode::WuaDownloadFailed, &e))?;
                let code = download_result
                    .ResultCode()
                    .map(|result| result.0)
                    .unwrap_or(-1);
                if code != ORC_SUCCEEDED {
                    let hr = download_result.HResult().unwrap_or(0);
                    return Err(AppError::with_detail(
                        ErrorCode::WuaDownloadFailed,
                        format!("download failed: result {code}, HRESULT {}", format_hr(hr)),
                    ));
                }
            }

            on_phase(WuaPhase::Installing);
            let installer = session
                .CreateUpdateInstaller()
                .map_err(|e| with_err(ErrorCode::WuaInstallFailed, "CreateUpdateInstaller", &e))?;
            installer
                .SetUpdates(&collection)
                .map_err(|e| with_err(ErrorCode::WuaInstallFailed, "installer.SetUpdates", &e))?;
            let install_result = installer
                .Install()
                .map_err(|e| win_err(ErrorCode::WuaInstallFailed, &e))?;
            let result_code = install_result
                .ResultCode()
                .map(|result| result.0)
                .unwrap_or(-1);
            let mut reboot_required = install_result
                .RebootRequired()
                .map(|value| value.as_bool())
                .unwrap_or(false);

            let per_update =
                install_result
                    .GetUpdateResult(0)
                    .ok()
                    .map(|result: IUpdateInstallationResult| {
                        let code = result.ResultCode().map(|r| r.0).unwrap_or(-1);
                        let hr = result.HResult().unwrap_or(0);
                        let reboot = result
                            .RebootRequired()
                            .map(|v| v.as_bool())
                            .unwrap_or(false);
                        (code, hr, reboot)
                    });

            if let Some((code, hr, reboot)) = per_update {
                reboot_required |= reboot;
                if code != ORC_SUCCEEDED && code != ORC_SUCCEEDED_WITH_ERRORS {
                    return Err(AppError::with_detail(
                        ErrorCode::WuaInstallFailed,
                        format!("install failed: result {code}, HRESULT {}", format_hr(hr)),
                    ));
                }
                if hr != 0 {
                    tracing::warn!(
                        target: "wua",
                        "driver install finished with result {code} and HRESULT {} (treated as success with warnings)",
                        format_hr(hr)
                    );
                }
            }

            if result_code != ORC_SUCCEEDED && result_code != ORC_SUCCEEDED_WITH_ERRORS {
                return Err(AppError::with_detail(
                    ErrorCode::WuaInstallFailed,
                    format!("install failed: result {result_code}"),
                ));
            }
            tracing::info!(target: "wua", "driver install finished (result {result_code}, reboot required: {reboot_required})");
            Ok(WuaInstallOutcome { reboot_required })
        })
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn search() -> AppResult<Vec<(UpdateItem, WuaDescriptor)>> {
        Err(AppError::new(ErrorCode::WuaSearchFailed))
    }

    pub fn install(
        _descriptor: &WuaDescriptor,
        _on_phase: &(dyn Fn(WuaPhase) + Send + Sync),
    ) -> AppResult<WuaInstallOutcome> {
        Err(AppError::new(ErrorCode::WuaInstallFailed))
    }
}

pub use imp::{install, search};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_id_round_trips() {
        let guid = "{B4B9E6A1-2C3D-4E5F-9A8B-7C6D5E4F3A2B}";
        let id = item_id(guid, 3);
        assert_eq!(id, "wu:{B4B9E6A1-2C3D-4E5F-9A8B-7C6D5E4F3A2B}:3");
        assert_eq!(parse_item_id(&id), Some((guid, 3)));
        assert_eq!(parse_item_id("wu:nope"), None);
        assert_eq!(parse_item_id("winget:Mozilla.Firefox"), None);
    }

    #[test]
    fn extracts_versions_from_driver_titles() {
        assert_eq!(
            extract_version_from_title("Intel - Net - 23.60.1.2").as_deref(),
            Some("23.60.1.2")
        );
        assert_eq!(
            extract_version_from_title("NVIDIA - Display - 31.0.15.8278").as_deref(),
            Some("31.0.15.8278")
        );
        assert_eq!(
            extract_version_from_title("Realtek - Extension - 1.0").as_deref(),
            Some("1.0")
        );
        assert_eq!(
            extract_version_from_title("Some vendor driver (update)"),
            None
        );
        assert_eq!(extract_version_from_title("Driver 2024-05-01"), None);
    }

    #[test]
    fn converts_ole_dates() {
        assert_eq!(ole_date_to_ymd(45292.0).as_deref(), Some("2024-01-01"));
        assert_eq!(ole_date_to_ymd(45292.75).as_deref(), Some("2024-01-01"));
        assert_eq!(ole_date_to_ymd(f64::NAN), None);
        assert_eq!(ole_date_to_ymd(-5.0), None);
        assert_eq!(ole_date_to_ymd(1e12), None);
    }

    #[test]
    fn maps_driver_classes_to_categories() {
        assert_eq!(category_from_class("Display"), "gpu");
        assert_eq!(category_from_class("Net"), "network");
        assert_eq!(category_from_class(" Bluetooth "), "bluetooth");
        assert_eq!(category_from_class("System"), "chipset");
        assert_eq!(category_from_class("HIDClass"), "input");
        assert_eq!(category_from_class(""), "other");
        assert_eq!(
            category_from_class("Smart Card Reader"),
            "smart_card_reader"
        );
    }

    #[test]
    fn classifies_network_and_service_errors() {
        assert_eq!(
            classify_hr(0x80072EE2u32 as i32, ErrorCode::WuaSearchFailed),
            ErrorCode::WuaNoNetwork
        );
        assert_eq!(
            classify_hr(0x8024402Cu32 as i32, ErrorCode::WuaSearchFailed),
            ErrorCode::WuaNoNetwork
        );
        assert_eq!(
            classify_hr(0x8024001Eu32 as i32, ErrorCode::WuaSearchFailed),
            ErrorCode::WuaServiceDisabled
        );
        assert_eq!(
            classify_hr(0x80240001u32 as i32, ErrorCode::WuaInstallFailed),
            ErrorCode::WuaInstallFailed
        );
        assert_eq!(format_hr(0x8024402Cu32 as i32), "0x8024402C");
    }

    #[test]
    fn builds_items_from_update_fields() {
        let (item, descriptor) = build_item(
            "Intel - Net - 23.60.1.2".to_string(),
            "{GUID}".to_string(),
            2,
            Some("Net"),
            Some(45292.0),
        );
        assert_eq!(item.id, "wu:{GUID}:2");
        assert_eq!(item.kind, ItemKind::Driver);
        assert_eq!(item.source, Source::WindowsUpdate);
        assert_eq!(item.category, "network");
        assert_eq!(item.installed_version, None);
        assert_eq!(item.available_version, "23.60.1.2");
        assert_eq!(item.release_date.as_deref(), Some("2024-01-01"));
        assert_eq!(item.install_kind, InstallKind::WuaUpdate);
        assert_eq!(
            descriptor,
            WuaDescriptor {
                update_id: "{GUID}".into(),
                revision: 2,
                hardware_id: None
            }
        );

        let (fallback, _) = build_item(
            "Vendor driver update".into(),
            "{G}".into(),
            1,
            None,
            Some(45292.0),
        );
        assert_eq!(fallback.available_version, "2024-01-01");
        assert_eq!(fallback.category, "other");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "queries the live Windows Update service"]
    fn live_search_returns_without_error() {
        let result = search();
        eprintln!("WUA search: {result:?}");
        assert!(result.is_ok());
    }
}
