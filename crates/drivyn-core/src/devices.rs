//! Installed hardware drivers that are already current according to Windows Update.
//!
//! Windows Update only reports driver updates that are *pending*, so "everything is current" is
//! shown by listing the real hardware devices with third-party drivers that no dedicated vendor
//! adapter covers (NVIDIA / AMD / Intel devices are reported by the adapters themselves). Devices
//! of these vendors are excluded here, as are virtual/software components (`ROOT\…`, `SWC\…`,
//! monitors, audio effects) and devices that have a pending Windows Update driver.

use crate::hardware::{Hardware, Vendor};
use crate::model::{ItemKind, Source, UpToDateItem};
use crate::version::is_newer;

/// Bus prefixes of real hardware. Virtual and software devices enumerate under `ROOT\`,
/// `SWD\`, `SWC\`, `*VMnet…`, `{GUID}\…` and similar.
const REAL_BUS_PREFIXES: &[&str] = &["PCI\\", "USB\\", "HDAUDIO\\", "ACPI\\"];

/// Maps a WMI `DeviceClass` of a real hardware device to a UI category. Classes that are not
/// drivers in the usual sense (software components, audio processing objects, monitors, firmware)
/// return `None`; display adapters are handled by the GPU vendor adapters.
pub fn category_for_device_class(class: &str) -> Option<&'static str> {
    match class.trim().to_ascii_uppercase().as_str() {
        "NET" | "MODEM" => Some("network"),
        "BLUETOOTH" => Some("bluetooth"),
        "SYSTEM" | "SECURITYDEVICES" => Some("chipset"),
        "MEDIA" => Some("audio"),
        "IMAGE" => Some("camera"),
        "HIDCLASS" => Some("input"),
        "USB" => Some("usb"),
        "SCSIADAPTER" => Some("storage"),
        "PORTS" => Some("other"),
        _ => None,
    }
}

/// True when at least one hardware id belongs to a real hardware bus.
pub fn is_real_hardware(hardware_ids: &[String]) -> bool {
    hardware_ids.iter().any(|id| {
        let upper = id.trim().to_ascii_uppercase();
        REAL_BUS_PREFIXES
            .iter()
            .any(|prefix| upper.starts_with(prefix))
    })
}

fn is_microsoft_provider(provider: &str) -> bool {
    let lower = provider.trim().to_ascii_lowercase();
    lower.is_empty() || lower.starts_with("microsoft")
}

/// True when the device is targeted by a pending Windows Update driver (hardware id match).
pub fn matches_pending_update(hardware_ids: &[String], pending_hardware_ids: &[String]) -> bool {
    hardware_ids.iter().any(|id| {
        let device = id.trim().to_ascii_uppercase();
        if device.is_empty() {
            return false;
        }
        pending_hardware_ids.iter().any(|pending| {
            let pending = pending.trim().to_ascii_uppercase();
            !pending.is_empty()
                && (device == pending
                    || device.starts_with(&pending)
                    || pending.starts_with(&device))
        })
    })
}

/// Builds the "up to date" entries for third-party hardware devices checked through Windows
/// Update. Should only be called after a successful Windows Update driver search.
///
/// `checked_hardware_ids` lists hardware ids of devices that another source (the Microsoft Update
/// Catalog adapter) has already checked and reports itself; those devices are skipped here.
pub fn windows_update_up_to_date(
    hw: &Hardware,
    pending_hardware_ids: &[String],
    checked_hardware_ids: &[String],
) -> Vec<UpToDateItem> {
    let mut out: Vec<UpToDateItem> = Vec::new();
    for device in &hw.pnp_devices {
        if device.driver_version.trim().is_empty() {
            continue;
        }
        if is_microsoft_provider(&device.provider) {
            continue;
        }
        // NVIDIA / AMD / Intel devices are covered by their dedicated adapters.
        if device.vendor != Vendor::Other {
            continue;
        }
        let Some(category) = category_for_device_class(&device.class) else {
            continue;
        };
        if !is_real_hardware(&device.hardware_ids) {
            continue;
        }
        if matches_pending_update(&device.hardware_ids, pending_hardware_ids) {
            continue;
        }
        if matches_pending_update(&device.hardware_ids, checked_hardware_ids) {
            continue;
        }

        // Several instances of the same device (e.g. two AMD-style GPIO/PCI functions or a
        // multi-port NIC) are shown once with the highest installed driver version.
        if let Some(existing) = out
            .iter_mut()
            .find(|item| item.category == category && item.name.eq_ignore_ascii_case(&device.name))
        {
            let replace = existing
                .installed_version
                .as_deref()
                .map(|current| is_newer(&device.driver_version, current))
                .unwrap_or(true);
            if replace {
                existing.installed_version = Some(device.driver_version.clone());
                existing.latest_version = Some(device.driver_version.clone());
                existing.updated_at = device.driver_date.clone();
            }
            continue;
        }

        out.push(UpToDateItem {
            kind: ItemKind::Driver,
            source: Source::WindowsUpdate,
            category: category.to_string(),
            name: device.name.clone(),
            installed_version: Some(device.driver_version.clone()),
            latest_version: Some(device.driver_version.clone()),
            item_id: None,
            updated_at: device.driver_date.clone(),
        });
    }
    out.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::PnpDevice;

    fn device(
        name: &str,
        class: &str,
        vendor: Vendor,
        provider: &str,
        version: &str,
        ids: &[&str],
    ) -> PnpDevice {
        PnpDevice {
            name: name.to_string(),
            class: class.to_string(),
            vendor,
            provider: provider.to_string(),
            driver_version: version.to_string(),
            driver_date: None,
            hardware_ids: ids.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn carries_the_driver_date_to_the_up_to_date_entry() {
        let mut audio = device(
            "Realtek High Definition Audio",
            "MEDIA",
            Vendor::Other,
            "Realtek Semiconductor Corp.",
            "6.0.9618.1",
            &[r"HDAUDIO\FUNC_01&VEN_10EC&DEV_1220&SUBSYS_18492228&REV_1001"],
        );
        audio.driver_date = Some("2026-03-14".into());
        let items = windows_update_up_to_date(&hardware(vec![audio]), &[], &[]);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].updated_at.as_deref(), Some("2026-03-14"));
    }

    fn hardware(devices: Vec<PnpDevice>) -> Hardware {
        Hardware {
            pnp_devices: devices,
            ..Hardware::default()
        }
    }

    #[test]
    fn maps_relevant_device_classes_to_categories() {
        assert_eq!(category_for_device_class("NET"), Some("network"));
        assert_eq!(category_for_device_class("MEDIA"), Some("audio"));
        assert_eq!(category_for_device_class("BLUETOOTH"), Some("bluetooth"));
        assert_eq!(category_for_device_class("SYSTEM"), Some("chipset"));
        assert_eq!(
            category_for_device_class("SECURITYDEVICES"),
            Some("chipset")
        );
        assert_eq!(category_for_device_class("IMAGE"), Some("camera"));
        assert_eq!(category_for_device_class("SCSIADAPTER"), Some("storage"));
        assert_eq!(category_for_device_class("DISPLAY"), None);
        assert_eq!(category_for_device_class("SOFTWARECOMPONENT"), None);
        assert_eq!(category_for_device_class("AUDIOPROCESSINGOBJECT"), None);
        assert_eq!(category_for_device_class("MONITOR"), None);
    }

    #[test]
    fn lists_third_party_hardware_and_skips_virtual_or_covered_devices() {
        let hw = hardware(vec![
            // Real third-party hardware: listed.
            device(
                "Realtek High Definition Audio",
                "MEDIA",
                Vendor::Other,
                "Realtek Semiconductor Corp.",
                "6.0.9618.1",
                &[r"HDAUDIO\FUNC_01&VEN_10EC&DEV_1220&SUBSYS_18492228&REV_1001"],
            ),
            device(
                "Realtek PCIe GbE Family Controller",
                "NET",
                Vendor::Other,
                "Realtek",
                "1168.31.603.2026",
                &[r"PCI\VEN_10EC&DEV_8168&SUBSYS_81681849&REV_15"],
            ),
            device(
                "TP-Link Bluetooth USB Adapter",
                "BLUETOOTH",
                Vendor::Other,
                "TP-Link Systems Inc.",
                "1.9.1038.3023",
                &[r"USB\VID_2357&PID_0604&REV_0200"],
            ),
            device(
                "Logitech USB Receiver",
                "HIDCLASS",
                Vendor::Other,
                "Logitech",
                "1.0.0.0",
                &[r"USB\VID_046D&PID_C539&REV_1"],
            ),
            // Vendors with dedicated adapters: reported by the adapters, not here.
            device(
                "NVIDIA High Definition Audio",
                "MEDIA",
                Vendor::Nvidia,
                "NVIDIA Corporation",
                "1.4.6.6",
                &[r"HDAUDIO\FUNC_01&VEN_10DE&DEV_0084&SUBSYS_104385AB&REV_1001"],
            ),
            device(
                "AMD PSP 11.0 Device",
                "SECURITYDEVICES",
                Vendor::Amd,
                "Advanced Micro Devices Inc.",
                "5.53.0.0",
                &[r"PCI\VEN_1022&DEV_1486&SUBSYS_14861022&REV_00"],
            ),
            // Microsoft-provided drivers.
            device(
                "Microsoft Kernel Debug Network Adapter",
                "NET",
                Vendor::Other,
                "Microsoft",
                "10.0.26100.1",
                &[r"ROOT\KDNIC\0000"],
            ),
            // Virtual / software devices.
            device(
                "VMware VMCI Host Device",
                "SYSTEM",
                Vendor::Other,
                "Broadcom Inc.",
                "9.8.32.0",
                &[r"ROOT\VMWVMCIHOSTDEV"],
            ),
            device(
                "VMware Virtual Ethernet Adapter for VMnet1",
                "NET",
                Vendor::Other,
                "Broadcom Inc.",
                "26.5.0.1",
                &[r"*VMnetAdapter1"],
            ),
            device(
                "Realtek Asio Component",
                "SOFTWARECOMPONENT",
                Vendor::Other,
                "Realtek",
                "1.0.15.1",
                &[r"SWC\VEN_10EC&ASIO_ID_0001"],
            ),
            device(
                "ViewSonic VX2428-FHD",
                "MONITOR",
                Vendor::Other,
                "ViewSonic",
                "1.0.0.0",
                &[r"MONITOR\VSC273E"],
            ),
            device(
                "GlideX Graphics Adapter",
                "DISPLAY",
                Vendor::Other,
                "ASUSTeK Computer Inc.",
                "1.0.7.0",
                &[r"ROOT\DISPLAY\0000"],
            ),
        ]);

        let items = windows_update_up_to_date(&hw, &[], &[]);
        let names: Vec<&str> = items.iter().map(|item| item.name.as_str()).collect();
        // Sorted by category (audio, bluetooth, input, network), then by device name.
        assert_eq!(
            names,
            vec![
                "Realtek High Definition Audio",
                "TP-Link Bluetooth USB Adapter",
                "Logitech USB Receiver",
                "Realtek PCIe GbE Family Controller",
            ]
        );
        for item in &items {
            assert_eq!(item.kind, ItemKind::Driver);
            assert_eq!(item.source, Source::WindowsUpdate);
            assert_eq!(item.installed_version, item.latest_version);
            assert!(item.installed_version.is_some());
        }
        let audio = items
            .iter()
            .find(|item| item.name == "Realtek High Definition Audio")
            .unwrap();
        assert_eq!(audio.category, "audio");
        assert_eq!(audio.installed_version.as_deref(), Some("6.0.9618.1"));
    }

    #[test]
    fn duplicate_device_instances_are_merged_with_the_highest_version() {
        let hw = hardware(vec![
            device(
                "AMD GPIO Controller",
                "SYSTEM",
                Vendor::Other,
                "Vendor X",
                "2.2.0.137",
                &[r"ACPI\VEN_AMDI&DEV_0030"],
            ),
            device(
                "AMD GPIO Controller",
                "SYSTEM",
                Vendor::Other,
                "Vendor X",
                "3.0.5.0",
                &[r"ACPI\VEN_AMDI&DEV_F030"],
            ),
            device(
                "AMD GPIO Controller",
                "SYSTEM",
                Vendor::Other,
                "Vendor X",
                "1.9.0.0",
                &[r"ACPI\VEN_AMDI&DEV_0001"],
            ),
        ]);
        let items = windows_update_up_to_date(&hw, &[], &[]);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].installed_version.as_deref(), Some("3.0.5.0"));
        assert_eq!(items[0].category, "chipset");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "queries live WMI on the host machine"]
    fn live_devices_up_to_date_on_this_machine() {
        let hw = crate::hardware::detect().expect("WMI");
        let items = windows_update_up_to_date(&hw, &[], &[]);
        eprintln!("live up-to-date devices from WMI ({}):", items.len());
        for item in &items {
            eprintln!(
                "  [{}] {} — {}",
                item.category,
                item.name,
                item.installed_version.as_deref().unwrap_or("")
            );
        }
        assert!(!items.is_empty());
    }

    #[test]
    fn devices_with_a_pending_windows_update_driver_are_excluded() {
        let hw = hardware(vec![
            device(
                "Realtek PCIe GbE Family Controller",
                "NET",
                Vendor::Other,
                "Realtek",
                "1168.31.603.2026",
                &[r"PCI\VEN_10EC&DEV_8168&SUBSYS_81681849&REV_15"],
            ),
            device(
                "Realtek High Definition Audio",
                "MEDIA",
                Vendor::Other,
                "Realtek",
                "6.0.9618.1",
                &[r"HDAUDIO\FUNC_01&VEN_10EC&DEV_1220&SUBSYS_18492228&REV_1001"],
            ),
        ]);
        let pending = vec![r"pci\ven_10ec&dev_8168&subsys_81681849&rev_15".to_string()];
        let items = windows_update_up_to_date(&hw, &pending, &[]);
        let names: Vec<&str> = items.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, vec!["Realtek High Definition Audio"]);

        // A pending id that is a prefix of the device id also matches; empty ids never match.
        let pending_prefix = vec![r"PCI\VEN_10EC&DEV_8168".to_string()];
        assert_eq!(
            windows_update_up_to_date(&hw, &pending_prefix, &[]).len(),
            1
        );
        assert_eq!(
            windows_update_up_to_date(&hw, &["".to_string()], &[]).len(),
            2
        );
    }

    #[test]
    fn devices_checked_by_the_catalog_are_not_listed_again() {
        let hw = hardware(vec![
            device(
                "Realtek PCIe GbE Family Controller",
                "NET",
                Vendor::Other,
                "Realtek",
                "1168.31.603.2026",
                &[r"PCI\VEN_10EC&DEV_8168&SUBSYS_81681849&REV_15"],
            ),
            device(
                "Realtek High Definition Audio",
                "MEDIA",
                Vendor::Other,
                "Realtek",
                "6.0.9618.1",
                &[r"HDAUDIO\FUNC_01&VEN_10EC&DEV_1220&SUBSYS_18492228&REV_1001"],
            ),
        ]);
        let checked = vec![r"PCI\VEN_10EC&DEV_8168&SUBSYS_81681849&REV_15".to_string()];
        let items = windows_update_up_to_date(&hw, &[], &checked);
        let names: Vec<&str> = items.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, vec!["Realtek High Definition Audio"]);
    }
}
