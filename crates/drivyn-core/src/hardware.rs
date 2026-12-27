//! Hardware inventory through WMI: GPUs, PnP devices (with hardware ids and driver versions)
//! and the CPU vendor. Used by the vendor adapters to decide what applies to this machine.

use serde::{Deserialize, Serialize};

use crate::errors::{AppError, AppResult, ErrorCode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Vendor {
    Nvidia,
    Amd,
    Intel,
    #[default]
    Other,
}

impl Vendor {
    /// Detects a vendor from device/provider text. Order matters: a "Radeon RX Vega M" device
    /// made by Intel is an Intel package, so Intel is checked first.
    pub fn from_device_text(text: &str) -> Self {
        let lower = text.to_ascii_lowercase();
        if lower.contains("intel") {
            Vendor::Intel
        } else if lower.contains("nvidia")
            || lower.contains("geforce")
            || lower.contains("quadro")
            || lower.contains("tesla")
        {
            Vendor::Nvidia
        } else if lower.contains("advanced micro devices")
            || lower.contains("amd")
            || lower.contains("radeon")
            || lower.contains("ati technologies")
        {
            Vendor::Amd
        } else {
            Vendor::Other
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Gpu {
    pub name: String,
    pub vendor: Vendor,
    pub driver_version: String,
    /// Driver date from WMI `Win32_VideoController.DriverDate`, normalized to `YYYY-MM-DD`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_date: Option<String>,
    pub pnp_device_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PnpDevice {
    pub name: String,
    /// WMI `DeviceClass`, upper-cased: `NET`, `BLUETOOTH`, `DISPLAY`, `SYSTEM`, ...
    pub class: String,
    pub vendor: Vendor,
    /// WMI `DriverProviderName` as reported by Windows (`Microsoft`, `Realtek`, `NVIDIA`, ...).
    pub provider: String,
    pub driver_version: String,
    /// Driver date from WMI `Win32_PnPSignedDriver.DriverDate`, normalized to `YYYY-MM-DD`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_date: Option<String>,
    /// Hardware ids as reported by Windows, e.g. `PCI\VEN_8086&DEV_2725&SUBSYS_...`.
    pub hardware_ids: Vec<String>,
}

/// Normalizes a WMI `CIM_DATETIME` (`20240115000000.000000-000`) or ISO-like date to `YYYY-MM-DD`.
pub fn normalize_driver_date(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 10 && bytes[4] == b'-' && bytes[7] == b'-' {
        let date = &trimmed[..10];
        let parts: Vec<&str> = date.split('-').collect();
        if parts.len() == 3
            && parts
                .iter()
                .all(|part| part.chars().all(|ch| ch.is_ascii_digit()))
        {
            return Some(date.to_string());
        }
    }
    let digits: String = trimmed
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect();
    if digits.len() >= 8 {
        let year = &digits[0..4];
        let month = &digits[4..6];
        let day = &digits[6..8];
        let month_num: u32 = month.parse().ok()?;
        let day_num: u32 = day.parse().ok()?;
        if (1..=12).contains(&month_num) && (1..=31).contains(&day_num) {
            return Some(format!("{year}-{month}-{day}"));
        }
    }
    None
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hardware {
    pub gpus: Vec<Gpu>,
    pub pnp_devices: Vec<PnpDevice>,
    pub cpu_vendor: Vendor,
    pub cpu_name: String,
}

impl Hardware {
    pub fn gpus_of(&self, vendor: Vendor) -> impl Iterator<Item = &Gpu> {
        self.gpus.iter().filter(move |gpu| gpu.vendor == vendor)
    }

    pub fn has_gpu_of(&self, vendor: Vendor) -> bool {
        self.gpus_of(vendor).next().is_some()
    }

    /// AMD platform: an AMD CPU or at least one AMD PnP device (chipset, PSP, GPIO, ...).
    pub fn has_amd_platform(&self) -> bool {
        self.cpu_vendor == Vendor::Amd || self.pnp_devices.iter().any(|d| d.vendor == Vendor::Amd)
    }

    pub fn has_intel_platform(&self) -> bool {
        self.cpu_vendor == Vendor::Intel
            || self.pnp_devices.iter().any(|d| d.vendor == Vendor::Intel)
    }

    /// Finds the device whose hardware id matches one of `matched_ids` and returns its driver version.
    pub fn driver_version_for_hardware_ids(&self, matched_ids: &[String]) -> Option<String> {
        let mut best: Option<&str> = None;
        for device in &self.pnp_devices {
            if device.driver_version.is_empty() {
                continue;
            }
            let hit = device
                .hardware_ids
                .iter()
                .any(|id| matched_ids.iter().any(|m| m.eq_ignore_ascii_case(id)));
            if hit {
                best = Some(match best {
                    Some(current) if current >= device.driver_version.as_str() => current,
                    _ => device.driver_version.as_str(),
                });
            }
        }
        best.map(str::to_string)
    }
}

/// Real GPUs enumerate on the PCI bus; `ROOT\...` and `SWD\...` display adapters are virtual.
pub fn is_pci_device(pnp_device_id: &str) -> bool {
    let upper = pnp_device_id.trim().to_ascii_uppercase();
    upper.starts_with("PCI\\")
}

pub fn is_real_gpu(name: &str, pnp_device_id: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.contains("microsoft basic display") || lower.contains("remote display") {
        return false;
    }
    is_pci_device(pnp_device_id)
}

/// Converts WMI's processor manufacturer string to a vendor.
pub fn cpu_vendor_from_manufacturer(manufacturer: &str) -> Vendor {
    let lower = manufacturer.to_ascii_lowercase();
    if lower.contains("authenticamd") || lower.contains("amd") {
        Vendor::Amd
    } else if lower.contains("genuineintel") || lower.contains("intel") {
        Vendor::Intel
    } else {
        Vendor::Other
    }
}

#[cfg(windows)]
fn wmi_err(context: &str, err: impl std::fmt::Display) -> AppError {
    AppError::with_detail(ErrorCode::HardwareQueryFailed, format!("{context}: {err}"))
}

#[cfg(windows)]
pub fn detect() -> AppResult<Hardware> {
    use serde::Deserialize;
    use wmi::WMIConnection;

    #[allow(non_snake_case)]
    #[derive(Deserialize)]
    struct RawVideo {
        Name: Option<String>,
        DriverVersion: Option<String>,
        DriverDate: Option<String>,
        PNPDeviceID: Option<String>,
    }

    /// WMI array properties can arrive as a single string when they have one element
    /// (observed for `Win32_PnPSignedDriver.HardWareID`: `"HID\\GlideXDevice&Col03"`).
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StringOrVec {
        One(String),
        Many(Vec<String>),
    }

    impl StringOrVec {
        fn into_vec(self) -> Vec<String> {
            match self {
                StringOrVec::One(value) => vec![value],
                StringOrVec::Many(values) => values,
            }
        }
    }

    #[allow(non_snake_case)]
    #[derive(Deserialize)]
    struct RawPnp {
        DeviceName: Option<String>,
        DeviceClass: Option<String>,
        DriverProviderName: Option<String>,
        Manufacturer: Option<String>,
        DriverVersion: Option<String>,
        DriverDate: Option<String>,
        HardWareID: Option<StringOrVec>,
    }

    #[allow(non_snake_case)]
    #[derive(Deserialize)]
    struct RawCpu {
        Name: Option<String>,
        Manufacturer: Option<String>,
    }

    let conn = WMIConnection::new().map_err(|e| wmi_err("WMI connect", e))?;

    let videos: Vec<RawVideo> = conn
        .raw_query("SELECT Name, DriverVersion, DriverDate, PNPDeviceID FROM Win32_VideoController")
        .map_err(|e| wmi_err("Win32_VideoController", e))?;
    let gpus: Vec<Gpu> = videos
        .into_iter()
        .filter_map(|raw| {
            let name = raw.Name.unwrap_or_default();
            let pnp_device_id = raw.PNPDeviceID.unwrap_or_default();
            if name.trim().is_empty() || !is_real_gpu(&name, &pnp_device_id) {
                return None;
            }
            Some(Gpu {
                vendor: Vendor::from_device_text(&name),
                name,
                driver_version: raw.DriverVersion.unwrap_or_default(),
                driver_date: raw.DriverDate.as_deref().and_then(normalize_driver_date),
                pnp_device_id,
            })
        })
        .collect();

    let pnp: Vec<RawPnp> = conn
        .raw_query(
            "SELECT DeviceName, DeviceClass, DriverProviderName, Manufacturer, DriverVersion, DriverDate, HardWareID FROM Win32_PnPSignedDriver",
        )
        .map_err(|e| wmi_err("Win32_PnPSignedDriver", e))?;
    let mut pnp_devices = Vec::new();
    for raw in pnp {
        let name = raw.DeviceName.unwrap_or_default();
        if name.trim().is_empty() {
            continue;
        }
        let provider = raw.DriverProviderName.unwrap_or_default();
        let manufacturer = raw.Manufacturer.unwrap_or_default();
        let vendor = Vendor::from_device_text(&format!("{name} {provider} {manufacturer}"));
        pnp_devices.push(PnpDevice {
            name,
            class: raw.DeviceClass.unwrap_or_default().to_ascii_uppercase(),
            vendor,
            provider,
            driver_version: raw.DriverVersion.unwrap_or_default(),
            driver_date: raw.DriverDate.as_deref().and_then(normalize_driver_date),
            hardware_ids: raw
                .HardWareID
                .map(StringOrVec::into_vec)
                .unwrap_or_default(),
        });
    }

    let cpus: Vec<RawCpu> = conn
        .raw_query("SELECT Name, Manufacturer FROM Win32_Processor")
        .map_err(|e| wmi_err("Win32_Processor", e))?;
    let first_cpu = cpus.into_iter().next();
    let cpu_name = first_cpu
        .as_ref()
        .and_then(|c| c.Name.clone())
        .unwrap_or_default();
    let cpu_vendor = first_cpu
        .as_ref()
        .and_then(|c| c.Manufacturer.as_deref())
        .map(cpu_vendor_from_manufacturer)
        .unwrap_or(Vendor::Other);

    Ok(Hardware {
        gpus,
        pnp_devices,
        cpu_vendor,
        cpu_name,
    })
}

#[cfg(not(windows))]
pub fn detect() -> AppResult<Hardware> {
    Err(AppError::new(ErrorCode::HardwareQueryFailed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_wmi_driver_dates() {
        assert_eq!(
            normalize_driver_date("20261126095832.000000-000"),
            Some("2026-11-26".to_string())
        );
        assert_eq!(
            normalize_driver_date("2024-01-15T00:00:00Z"),
            Some("2024-01-15".to_string())
        );
        assert_eq!(normalize_driver_date(""), None);
        assert_eq!(normalize_driver_date("not a date"), None);
        assert_eq!(normalize_driver_date("20261340000000.000000-000"), None);
    }

    fn device(name: &str, class: &str, vendor: Vendor, version: &str, ids: &[&str]) -> PnpDevice {
        PnpDevice {
            name: name.to_string(),
            class: class.to_string(),
            vendor,
            provider: "Test Provider".to_string(),
            driver_version: version.to_string(),
            driver_date: None,
            hardware_ids: ids.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn detects_vendors_from_device_text() {
        assert_eq!(
            Vendor::from_device_text("NVIDIA GeForce GTX 1060 6GB"),
            Vendor::Nvidia
        );
        assert_eq!(
            Vendor::from_device_text("AMD Radeon RX 7900 XTX"),
            Vendor::Amd
        );
        assert_eq!(
            Vendor::from_device_text("Intel(R) Wi-Fi 6E AX211 160MHz"),
            Vendor::Intel
        );
        assert_eq!(
            Vendor::from_device_text("Intel(R) Arc(TM) A770 Graphics"),
            Vendor::Intel
        );
        // Intel packages the Radeon RX Vega M graphics: must stay Intel.
        assert_eq!(
            Vendor::from_device_text("Radeon RX Vega M GL Graphics Intel"),
            Vendor::Intel
        );
        assert_eq!(
            Vendor::from_device_text("GlideX Graphics Adapter ASUSTeK"),
            Vendor::Other
        );
    }

    #[test]
    fn only_pci_display_adapters_count_as_real_gpus() {
        assert!(is_real_gpu(
            "NVIDIA GeForce GTX 1060 6GB",
            r"PCI\VEN_10DE&DEV_1C03&SUBSYS_85AB1043&REV_A1\4&2283F625&0&0019"
        ));
        assert!(!is_real_gpu(
            "GlideX Graphics Adapter",
            r"ROOT\DISPLAY\0000"
        ));
        assert!(!is_real_gpu(
            "Microsoft Basic Display Adapter",
            r"PCI\VEN_1234&DEV_1111"
        ));
        assert!(!is_real_gpu(
            "Microsoft Remote Display Adapter",
            r"SWD\REMOTEDISPLAY\0000"
        ));
    }

    #[test]
    fn maps_cpu_manufacturers() {
        assert_eq!(cpu_vendor_from_manufacturer("AuthenticAMD"), Vendor::Amd);
        assert_eq!(cpu_vendor_from_manufacturer("GenuineIntel"), Vendor::Intel);
        assert_eq!(cpu_vendor_from_manufacturer("SomeOther"), Vendor::Other);
    }

    #[test]
    fn finds_installed_driver_version_by_hardware_id() {
        let hw = Hardware {
            gpus: vec![],
            cpu_vendor: Vendor::Amd,
            cpu_name: "AMD Ryzen 5 5600".into(),
            pnp_devices: vec![
                device(
                    "Intel(R) Wi-Fi 6E AX211",
                    "NET",
                    Vendor::Intel,
                    "23.60.1.2",
                    &["PCI\\VEN_8086&DEV_51F0&SUBSYS_00948086"],
                ),
                device(
                    "Intel(R) Wireless Bluetooth(R)",
                    "BLUETOOTH",
                    Vendor::Intel,
                    "23.60.0.1",
                    &["USB\\VID_8087&PID_0033"],
                ),
            ],
        };
        assert!(hw.has_amd_platform());
        assert!(hw.has_intel_platform());
        assert_eq!(
            hw.driver_version_for_hardware_ids(&[
                "pci\\ven_8086&dev_51f0&subsys_00948086".to_string()
            ])
            .as_deref(),
            Some("23.60.1.2")
        );
        assert_eq!(
            hw.driver_version_for_hardware_ids(&["PCI\\VEN_8086&DEV_0000".to_string()]),
            None
        );
    }

    #[test]
    fn platform_flags() {
        let mut hw = Hardware::default();
        assert!(!hw.has_amd_platform());
        hw.cpu_vendor = Vendor::Amd;
        assert!(hw.has_amd_platform());
        let hw2 = Hardware {
            cpu_vendor: Vendor::Other,
            pnp_devices: vec![device(
                "AMD PSP 11.0 Device",
                "SYSTEM",
                Vendor::Amd,
                "5.0.0.0",
                &[],
            )],
            ..Hardware::default()
        };
        assert!(hw2.has_amd_platform());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "queries live WMI on the host machine"]
    fn live_detect_returns_hardware() {
        let hw = detect().expect("WMI detection should work");
        assert!(!hw.cpu_name.is_empty());
        eprintln!("gpus: {:#?}", hw.gpus);
        eprintln!("pnp devices: {}", hw.pnp_devices.len());
    }
}
