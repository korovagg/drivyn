//! Intel driver updates through the data feed used by Intel Driver & Support Assistant:
//! `https://dsadata.intel.com/data/en` is a zip archive with `software-configurations.json`.
//! Each entry lists components with `DetectionValues` (hardware id patterns), the driver version
//! to compare with the installed device, and a downloadable package (`Files[]`, SHA-1, size).
//! The feed is not an officially documented API; parsing is defensive and covered by a fixture.

use std::io::{Cursor, Read};

use serde::Deserialize;

use crate::errors::{AppError, AppResult, ErrorCode};
use crate::hardware::{Hardware, Vendor};
use crate::http::Http;
use crate::model::{Source, UpToDateItem};
use crate::version::is_newer;

use super::{up_to_date_item, Offer, VendorCheck};

pub const FEED_URL: &str = "https://dsadata.intel.com/data/en";
pub const ALLOWED_HOSTS: &[&str] = &["dsadata.intel.com", "downloadmirror.intel.com"];
pub const FEED_CONFIG_NAME: &str = "software-configurations.json";
const MAX_FEED_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct IntelComponent {
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub detection_values: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct IntelFile {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub hash: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub operating_systems: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct IntelConfig {
    pub id: u64,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub display_release_date: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub install_options: Option<String>,
    #[serde(default)]
    pub allow_silent_installation: bool,
    #[serde(default)]
    pub files: Vec<IntelFile>,
    #[serde(default)]
    pub components: Vec<IntelComponent>,
}

/// Everything needed to offer one Intel package for this machine. `is_update` is true when the
/// feed version is newer than the installed driver; otherwise the device is already up to date
/// and `available_version` is the newest version published in the feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntelMatch {
    pub category: String,
    pub installed_version: String,
    pub available_version: String,
    pub is_update: bool,
    pub download_url: String,
    pub sha1: Option<String>,
    pub size_bytes: Option<u64>,
    pub silent_args: Option<Vec<String>>,
    pub interactive: bool,
    pub details_url: Option<String>,
    pub release_date: Option<String>,
    /// Hardware ids of the devices this package matched; returned by `check` so the Microsoft
    /// Update Catalog adapter does not check the same devices again.
    pub matched_hardware_ids: Vec<String>,
}

/// Extracts `software-configurations.json` from the feed zip archive.
pub fn extract_configs_json(zip_bytes: &[u8]) -> AppResult<String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes)).map_err(|err| {
        AppError::with_detail(
            ErrorCode::VendorUnavailable,
            format!("bad Intel feed archive: {err}"),
        )
    })?;
    let mut file = archive.by_name(FEED_CONFIG_NAME).map_err(|err| {
        AppError::with_detail(
            ErrorCode::VendorUnavailable,
            format!("{FEED_CONFIG_NAME} is missing in the Intel feed: {err}"),
        )
    })?;
    let mut text = String::new();
    file.read_to_string(&mut text).map_err(|err| {
        AppError::with_detail(
            ErrorCode::VendorUnavailable,
            format!("cannot read {FEED_CONFIG_NAME}: {err}"),
        )
    })?;
    if let Some(stripped) = text.strip_prefix('\u{feff}') {
        text = stripped.to_string();
    }
    Ok(text)
}

/// Keeps only driver packages in the scope of Drivyn (graphics, Wi-Fi, Bluetooth) and maps the
/// package name to a category. Software bundles, Killer/ProSet suites and the NPU are ignored.
pub fn category_for_config(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    const EXCLUDED: &[&str] = &[
        "killer",
        "proset",
        "arc control",
        "arct control",
        "utility",
        "suite",
        "identification",
        "npu",
        "performance package",
        "connectivity",
        "media accelerator",
    ];
    if EXCLUDED.iter().any(|word| lower.contains(word)) {
        return None;
    }
    if lower.contains("bluetooth") {
        Some("bluetooth")
    } else if lower.contains("wi-fi") || lower.contains("wireless") {
        Some("wifi")
    } else if lower.contains("graphics") {
        Some("gpu")
    } else {
        None
    }
}

/// Matches a DSA detection value (e.g. `VEN_8086&DEV_02F0&SUBSYS_*8086`) against a Windows
/// hardware id (`PCI\VEN_8086&DEV_02F0&SUBSYS_00948086&REV_01`). The bus prefix is ignored,
/// `*` matches any text, segments must appear in order and trailing hardware id parts are allowed.
pub fn pattern_matches_hardware_id(pattern: &str, hardware_id: &str) -> bool {
    let pattern = pattern.trim().to_ascii_uppercase();
    let hardware_id = hardware_id.trim().to_ascii_uppercase();
    if pattern.is_empty() || hardware_id.is_empty() {
        return false;
    }
    let normalized = hardware_id
        .split_once('\\')
        .map(|(_, rest)| rest)
        .unwrap_or(hardware_id.as_str());
    let parts: Vec<&str> = pattern.split('*').collect();
    if !normalized.starts_with(parts[0]) {
        return false;
    }
    if parts.len() == 1 {
        // Without wildcards the next character must be a separator, not the middle of a value.
        return normalized.len() == pattern.len()
            || normalized[pattern.len()..].starts_with(['&', '\\']);
    }
    let mut pos = parts[0].len();
    for part in parts.iter().skip(1) {
        if part.is_empty() {
            continue;
        }
        match normalized[pos..].find(part) {
            Some(index) => pos += index + part.len(),
            None => return false,
        }
    }
    true
}

/// Windows 11 starts at build 22000; everything below is Windows 10.
pub fn os_family_from_build(build: u32) -> &'static str {
    if build >= 22000 {
        "windows-11"
    } else {
        "windows-10"
    }
}

/// True when the package lists a 64-bit OS of the current family (e.g. `windows-11-25h2-64`).
pub fn os_supported(operating_systems: &[String], family: &str) -> bool {
    operating_systems.iter().any(|os| {
        let lower = os.to_ascii_lowercase();
        lower.starts_with(family) && lower.ends_with("-64")
    })
}

#[cfg(windows)]
pub fn current_os_family() -> Option<&'static str> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    let hklm = winreg::RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = hklm
        .open_subkey_with_flags(
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            KEY_READ | KEY_WOW64_64KEY,
        )
        .ok()?;
    let build: String = key.get_value("CurrentBuildNumber").ok()?;
    let build: u32 = build.trim().parse().ok()?;
    Some(os_family_from_build(build))
}

#[cfg(not(windows))]
pub fn current_os_family() -> Option<&'static str> {
    None
}

/// Silent arguments are used only when the feed explicitly allows silent installation.
pub fn silent_args_for(config: &IntelConfig) -> Option<Vec<String>> {
    if !config.allow_silent_installation {
        return None;
    }
    let options = config
        .install_options
        .as_deref()
        .map(str::trim)
        .unwrap_or("");
    if options.is_empty() {
        Some(vec!["-s".to_string()])
    } else {
        Some(options.split_whitespace().map(str::to_string).collect())
    }
}

/// Evaluates `config` against this machine: matches the package scope, OS family and hardware
/// ids, then compares the component version with the installed driver version. An available
/// update wins over an up-to-date match of the same package; within the same class the highest
/// version wins. Returns `None` when nothing in the package applies to this machine.
pub fn evaluate(
    config: &IntelConfig,
    hw: &Hardware,
    os_family: Option<&str>,
) -> Option<IntelMatch> {
    let category = category_for_config(config.name.as_deref()?)?;
    let file = config.files.iter().find(|file| {
        file.url.is_some()
            && os_family
                .map(|family| os_supported(&file.operating_systems, family))
                .unwrap_or(true)
    })?;
    let download_url = file.url.clone()?;

    // (installed, available, is_update)
    let mut best: Option<(String, String, bool)> = None;
    let mut matched_hardware_ids: Vec<String> = Vec::new();
    for component in &config.components {
        let Some(available_raw) = component.version.as_deref() else {
            continue;
        };
        let available = available_raw.trim();
        if !available.chars().any(|c| c.is_ascii_digit()) {
            continue;
        }
        for pattern in &component.detection_values {
            for device in &hw.pnp_devices {
                if device.driver_version.is_empty() {
                    continue;
                }
                let device_matches = device
                    .hardware_ids
                    .iter()
                    .any(|id| pattern_matches_hardware_id(pattern, id));
                if !device_matches {
                    continue;
                }
                for id in &device.hardware_ids {
                    if !matched_hardware_ids
                        .iter()
                        .any(|known| known.eq_ignore_ascii_case(id))
                    {
                        matched_hardware_ids.push(id.clone());
                    }
                }
                let is_update = is_newer(available, &device.driver_version);
                let better = match &best {
                    None => true,
                    Some((_, best_available, best_is_update)) => {
                        (is_update && !*best_is_update)
                            || (is_update == *best_is_update && is_newer(available, best_available))
                    }
                };
                if better {
                    best = Some((
                        device.driver_version.clone(),
                        available.to_string(),
                        is_update,
                    ));
                }
            }
        }
    }
    let (installed_version, available_version, is_update) = best?;
    let silent_args = silent_args_for(config);
    let release_date = config
        .display_release_date
        .as_deref()
        .map(|date| date.chars().take(10).collect::<String>())
        .filter(|date| date.len() == 10);
    Some(IntelMatch {
        category: category.to_string(),
        installed_version,
        available_version,
        is_update,
        download_url,
        sha1: file
            .hash
            .clone()
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty()),
        size_bytes: file.size,
        interactive: silent_args.is_none(),
        silent_args,
        details_url: config.url.clone(),
        release_date,
        matched_hardware_ids,
    })
}

/// Returns the package when it offers an update (feed version newer than the installed driver).
pub fn select_match(
    config: &IntelConfig,
    hw: &Hardware,
    os_family: Option<&str>,
) -> Option<IntelMatch> {
    evaluate(config, hw, os_family).filter(|found| found.is_update)
}

/// Returns the package when a matching device is already at (or above) the feed version.
pub fn select_current(
    config: &IntelConfig,
    hw: &Hardware,
    os_family: Option<&str>,
) -> Option<IntelMatch> {
    evaluate(config, hw, os_family).filter(|found| !found.is_update)
}

/// Checks the Intel feed for driver updates (graphics, Wi-Fi, Bluetooth) and for devices that are
/// already up to date.
pub async fn check(hw: &Hardware, http: &Http) -> AppResult<VendorCheck> {
    if !hw.has_intel_platform() {
        return Ok(VendorCheck::default());
    }
    let zip_bytes = http
        .get_bytes_cached(FEED_URL, ALLOWED_HOSTS, MAX_FEED_BYTES)
        .await?;
    let json = extract_configs_json(&zip_bytes)?;
    let configs: Vec<IntelConfig> = serde_json::from_str(&json).map_err(|err| {
        AppError::with_detail(
            ErrorCode::VendorUnavailable,
            format!("unrecognized Intel feed: {err}"),
        )
    })?;
    let family = current_os_family();
    let mut offers = Vec::new();
    let mut up_to_date: Vec<UpToDateItem> = Vec::new();
    let mut covered_hardware_ids: Vec<String> = Vec::new();
    for config in &configs {
        let Some(found) = evaluate(config, hw, family) else {
            continue;
        };
        for id in &found.matched_hardware_ids {
            if !covered_hardware_ids
                .iter()
                .any(|known| known.eq_ignore_ascii_case(id))
            {
                covered_hardware_ids.push(id.clone());
            }
        }
        let name = config
            .name
            .clone()
            .unwrap_or_else(|| format!("Intel package {}", config.id));
        let item_id = format!("intel:{}", config.id);
        if found.is_update {
            offers.push(Offer {
                id: item_id,
                source: Source::Intel,
                category: found.category,
                name,
                installed_version: found.installed_version,
                available_version: found.available_version,
                release_date: found.release_date,
                size_bytes: found.size_bytes,
                details_url: found.details_url,
                download_url: found.download_url,
                sha1: found.sha1,
                silent_args: found.silent_args,
                interactive: found.interactive,
                vendor: Vendor::Intel,
            });
        } else {
            up_to_date.push(up_to_date_item(
                Source::Intel,
                &found.category,
                &name,
                &found.installed_version,
                &found.available_version,
                Some(&item_id),
                found.release_date,
            ));
        }
    }
    offers.sort_by(|a, b| a.category.cmp(&b.category).then_with(|| a.id.cmp(&b.id)));
    up_to_date.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then_with(|| a.name.cmp(&b.name))
    });
    tracing::info!(
        target: "intel",
        "{} Intel update(s) applicable, {} device package(s) up to date",
        offers.len(),
        up_to_date.len()
    );
    Ok(VendorCheck {
        offers,
        up_to_date,
        covered_hardware_ids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{PnpDevice, Vendor as HwVendor};

    const FEED_FIXTURE: &str =
        include_str!("../../tests/fixtures/intel-software-configurations.json");

    fn fixture_configs() -> Vec<IntelConfig> {
        serde_json::from_str(FEED_FIXTURE).expect("fixture must deserialize")
    }

    fn device(name: &str, class: &str, version: &str, ids: &[&str]) -> PnpDevice {
        PnpDevice {
            name: name.to_string(),
            class: class.to_string(),
            vendor: HwVendor::Intel,
            provider: "Intel Corporation".to_string(),
            driver_version: version.to_string(),
            driver_date: None,
            hardware_ids: ids.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn deserializes_trimmed_feed_fixture() {
        let configs = fixture_configs();
        assert_eq!(configs.len(), 7);
        let wifi = configs.iter().find(|c| c.id == 932855).unwrap();
        assert_eq!(wifi.version.as_deref(), Some("24.90.0"));
        assert_eq!(wifi.files.len(), 1);
        assert_eq!(
            wifi.files[0].url.as_deref(),
            Some("https://downloadmirror.intel.com/932855/WiFi-24.90.0-Driver64-Win10-Win11.exe")
        );
        assert_eq!(
            wifi.files[0].hash.as_deref(),
            Some("69c6d8d98950759bc141a3744641a13b8c182c75")
        );
        assert_eq!(wifi.components[0].version.as_deref(), Some("24.90.0.3"));
    }

    #[test]
    fn matches_hardware_id_patterns() {
        assert!(pattern_matches_hardware_id(
            "VEN_8086&DEV_02F0&SUBSYS_*8086",
            r"PCI\VEN_8086&DEV_02F0&SUBSYS_00948086&REV_01"
        ));
        assert!(!pattern_matches_hardware_id(
            "VEN_8086&DEV_02F0&SUBSYS_*8086",
            r"PCI\VEN_8086&DEV_02F0&SUBSYS_00948087&REV_01"
        ));
        assert!(pattern_matches_hardware_id(
            "VEN_8086&DEV_4626",
            r"PCI\VEN_8086&DEV_4626&SUBSYS_12345678&REV_02"
        ));
        // Plain patterns must not match the middle of another device id.
        assert!(!pattern_matches_hardware_id(
            "VEN_8086&DEV_462",
            r"PCI\VEN_8086&DEV_4626&SUBSYS_12345678"
        ));
        assert!(pattern_matches_hardware_id(
            "VID_8087&PID_0033",
            r"USB\VID_8087&PID_0033\5&1234&0&1"
        ));
        assert!(!pattern_matches_hardware_id(
            "VEN_8086&DEV_9999",
            r"PCI\VEN_8086&DEV_02F0"
        ));
        assert!(!pattern_matches_hardware_id("", r"PCI\VEN_8086"));
    }

    #[test]
    fn maps_os_families() {
        assert_eq!(os_family_from_build(19045), "windows-10");
        assert_eq!(os_family_from_build(26100), "windows-11");
        assert_eq!(os_family_from_build(22000), "windows-11");
        let os = vec![
            "windows-10-22h2-64".to_string(),
            "windows-11-24h2-64".to_string(),
        ];
        assert!(os_supported(&os, "windows-11"));
        assert!(os_supported(&os, "windows-10"));
        assert!(!os_supported(&os, "windows-8"));
        assert!(!os_supported(
            &["windows-10-22h2-32".to_string()],
            "windows-10"
        ));
    }

    #[test]
    fn filters_packages_by_scope() {
        assert_eq!(
            category_for_config("IntelR Wireless Wi-Fi Drivers for WindowsR 10 and Windows 11*"),
            Some("wifi")
        );
        assert_eq!(
            category_for_config(
                "IntelR Wireless BluetoothR Drivers for WindowsR 10 and Windows 11*"
            ),
            Some("bluetooth")
        );
        assert_eq!(
            category_for_config("IntelR ArcT Graphics - Windows*"),
            Some("gpu")
        );
        assert_eq!(
            category_for_config("IntelR 11th - 14th Gen Processor Graphics - Windows*"),
            Some("gpu")
        );
        assert_eq!(
            category_for_config(
                "IntelR KillerT Performance Suite Drivers for IntelR KillerT Wi-Fi 6 AX1650"
            ),
            None
        );
        assert_eq!(category_for_config("IntelR NPU Driver - Windows*"), None);
        assert_eq!(category_for_config("IntelR ArcT Control"), None);
        assert_eq!(
            category_for_config(
                "IntelR Connectivity Performance Suite (ICPS) for IntelR Wireless Products"
            ),
            None
        );
    }

    #[test]
    fn selects_wifi_update_for_older_installed_driver() {
        let configs = fixture_configs();
        let wifi = configs.iter().find(|c| c.id == 932855).unwrap();
        let hw = Hardware {
            cpu_vendor: HwVendor::Intel,
            pnp_devices: vec![device(
                "Intel(R) Wi-Fi 6E AX211 160MHz",
                "NET",
                "23.60.1.2",
                &[r"PCI\VEN_8086&DEV_51F0&SUBSYS_00948086&REV_01"],
            )],
            ..Hardware::default()
        };
        let found = select_match(wifi, &hw, Some("windows-11")).expect("wifi update expected");
        assert_eq!(found.category, "wifi");
        assert_eq!(found.installed_version, "23.60.1.2");
        assert_eq!(found.available_version, "24.90.0.3");
        assert_eq!(
            found.sha1.as_deref(),
            Some("69c6d8d98950759bc141a3744641a13b8c182c75")
        );
        assert_eq!(found.size_bytes, Some(66_323_056));
        assert_eq!(
            found.matched_hardware_ids,
            vec![r"PCI\VEN_8086&DEV_51F0&SUBSYS_00948086&REV_01".to_string()]
        );
        // The feed does not allow silent installation for this package → vendor wizard.
        assert!(found.interactive);
        assert!(found.silent_args.is_none());
        assert_eq!(found.release_date.as_deref().map(str::len), Some(10));

        // Up-to-date device yields nothing.
        let current = Hardware {
            cpu_vendor: HwVendor::Intel,
            pnp_devices: vec![device(
                "Intel(R) Wi-Fi 6E AX211 160MHz",
                "NET",
                "24.90.0.3",
                &[r"PCI\VEN_8086&DEV_51F0&SUBSYS_00948086&REV_01"],
            )],
            ..Hardware::default()
        };
        assert_eq!(select_match(wifi, &current, Some("windows-11")), None);

        // A machine without this hardware never matches.
        assert_eq!(
            select_match(wifi, &Hardware::default(), Some("windows-11")),
            None
        );
    }

    #[test]
    fn selects_bluetooth_update_from_usb_detection_values() {
        let configs = fixture_configs();
        let bluetooth = configs.iter().find(|c| c.id == 932829).unwrap();
        let hw = Hardware {
            cpu_vendor: HwVendor::Intel,
            pnp_devices: vec![device(
                "Intel(R) Wireless Bluetooth(R)",
                "BLUETOOTH",
                "23.60.0.1",
                &[r"USB\VID_8087&PID_0033\5&2f0e1a2b&0&10"],
            )],
            ..Hardware::default()
        };
        let found =
            select_match(bluetooth, &hw, Some("windows-11")).expect("bluetooth update expected");
        assert_eq!(found.category, "bluetooth");
        assert_eq!(found.available_version, "24.90.0.3");
    }

    #[test]
    fn selects_graphics_update_and_skips_old_packages() {
        let configs = fixture_configs();
        let hw = Hardware {
            cpu_vendor: HwVendor::Intel,
            pnp_devices: vec![device(
                "Intel(R) Arc(TM) A770 Graphics",
                "DISPLAY",
                "32.0.101.7095",
                &[r"PCI\VEN_8086&DEV_5690&SUBSYS_10258086&REV_08"],
            )],
            ..Hardware::default()
        };
        let mut offers = Vec::new();
        for config in &configs {
            if let Some(found) = select_match(config, &hw, Some("windows-11")) {
                offers.push((config.id, found));
            }
        }
        assert_eq!(
            offers.len(),
            1,
            "only the Arc graphics package should apply, got {offers:?}"
        );
        assert_eq!(offers[0].0, 934965);
        assert_eq!(offers[0].1.category, "gpu");
        assert_eq!(offers[0].1.available_version, "32.0.101.9261");
        assert!(
            offers[0].1.interactive,
            "graphics package is installed by the Intel wizard"
        );
        assert_eq!(
            offers[0].1.download_url,
            "https://downloadmirror.intel.com/934965/gfx_win_101.9261.exe"
        );
    }

    #[test]
    fn silent_arguments_follow_the_feed_flag() {
        let mut config = fixture_configs()
            .into_iter()
            .find(|c| c.id == 932855)
            .unwrap();
        assert_eq!(silent_args_for(&config), None);
        config.allow_silent_installation = true;
        config.install_options = Some("-s -overwrite".into());
        assert_eq!(
            silent_args_for(&config),
            Some(vec!["-s".into(), "-overwrite".into()])
        );
        config.install_options = Some("  ".into());
        assert_eq!(silent_args_for(&config), Some(vec!["-s".into()]));
    }

    #[test]
    fn current_devices_are_reported_as_up_to_date() {
        let configs = fixture_configs();
        let wifi = configs.iter().find(|c| c.id == 932855).unwrap();
        let hw = Hardware {
            cpu_vendor: HwVendor::Intel,
            pnp_devices: vec![device(
                "Intel(R) Wi-Fi 6E AX211 160MHz",
                "NET",
                "24.90.0.3",
                &[r"PCI\VEN_8086&DEV_51F0&SUBSYS_00948086&REV_01"],
            )],
            ..Hardware::default()
        };
        assert!(select_match(wifi, &hw, Some("windows-11")).is_none());
        let current =
            select_current(wifi, &hw, Some("windows-11")).expect("up-to-date entry expected");
        assert!(!current.is_update);
        assert_eq!(current.category, "wifi");
        assert_eq!(current.installed_version, "24.90.0.3");
        assert_eq!(current.available_version, "24.90.0.3");

        // An installed driver newer than the feed version is also "up to date".
        let newer = Hardware {
            cpu_vendor: HwVendor::Intel,
            pnp_devices: vec![device(
                "Intel(R) Wi-Fi 6E AX211 160MHz",
                "NET",
                "24.95.0.1",
                &[r"PCI\VEN_8086&DEV_51F0&SUBSYS_00948086&REV_01"],
            )],
            ..Hardware::default()
        };
        let current =
            select_current(wifi, &newer, Some("windows-11")).expect("up-to-date entry expected");
        assert_eq!(current.installed_version, "24.95.0.1");
        assert_eq!(current.available_version, "24.90.0.3");

        // A device with an older driver is an update, never "up to date".
        let older = Hardware {
            cpu_vendor: HwVendor::Intel,
            pnp_devices: vec![device(
                "Intel(R) Wi-Fi 6E AX211 160MHz",
                "NET",
                "23.60.1.2",
                &[r"PCI\VEN_8086&DEV_51F0&SUBSYS_00948086&REV_01"],
            )],
            ..Hardware::default()
        };
        assert!(select_current(wifi, &older, Some("windows-11")).is_none());
        assert!(select_match(wifi, &older, Some("windows-11")).is_some());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "queries the live Intel feed and WMI"]
    fn live_feed_downloads_and_parses() {
        let zip_bytes = {
            let http = Http::new().unwrap();
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(http.get_bytes(FEED_URL, ALLOWED_HOSTS, MAX_FEED_BYTES))
                .expect("feed download")
        };
        let json = extract_configs_json(&zip_bytes).expect("config json");
        let configs: Vec<IntelConfig> = serde_json::from_str(&json).expect("feed must deserialize");
        assert!(configs.len() > 10);
        eprintln!(
            "live Intel feed: {} configurations, family {:?}",
            configs.len(),
            current_os_family()
        );
        for c in configs
            .iter()
            .filter(|c| category_for_config(c.name.as_deref().unwrap_or("")).is_some())
        {
            eprintln!(
                "  in scope: {} {} {}",
                c.id,
                c.version.as_deref().unwrap_or(""),
                c.name.as_deref().unwrap_or("")
            );
        }
    }
}
