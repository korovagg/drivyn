//! NVIDIA GPU drivers through NVIDIA's public lookup endpoints:
//! `lookupValueSearch.aspx` (GPU name → product family id) and `AjaxDriverService.php`
//! (manual driver lookup for that product family, Windows 10/11 64-bit, WHQL, DCH).
//! The endpoints are not officially documented; every response is parsed defensively.

use regex::Regex;
use serde_json::Value;

use crate::errors::{AppError, AppResult, ErrorCode};
use crate::hardware::{Hardware, Vendor};
use crate::http::Http;
use crate::model::Source;
use crate::version::{is_newer, parse_decimal_size};

use super::{up_to_date_item, Offer, VendorCheck};

pub const ALLOWED_HOSTS: &[&str] = &["www.nvidia.com", "*.nvidia.com", "gfwsl.geforce.com"];
pub const LOOKUP_URL: &str = "https://www.nvidia.com/Download/API/lookupValueSearch.aspx?TypeID=3";
const DRIVER_URL_TEMPLATE: &str = "https://gfwsl.geforce.com/services_toolkit/services/com/nvidia/services/AjaxDriverService.php?func=DriverManualLookup&pfid={PFID}&osID=57&languageCode=1033&isWHQL=1&dch={DCH}&sort1=0&numberOfResults=1";
pub const SILENT_ARGS: &[&str] = &["-s", "-noreboot"];
const MAX_LOOKUP_BYTES: usize = 4 * 1024 * 1024;
const MAX_DRIVER_BYTES: usize = 1024 * 1024;

fn driver_lookup_url_with_dch(pfid: &str, dch: bool) -> String {
    DRIVER_URL_TEMPLATE
        .replace("{PFID}", pfid)
        .replace("{DCH}", if dch { "1" } else { "0" })
}

/// Newest WHQL DCH driver for a product family.
pub fn driver_lookup_url(pfid: &str) -> String {
    driver_lookup_url_with_dch(pfid, true)
}

/// Newest WHQL non-DCH (legacy) driver: cards such as GeForce 9500 GT never received DCH drivers
/// and the lookup with `dch=1` returns no result for them.
pub fn driver_lookup_url_legacy(pfid: &str) -> String {
    driver_lookup_url_with_dch(pfid, false)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupEntry {
    pub name: String,
    pub pfid: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverInfo {
    pub version: String,
    pub download_url: String,
    pub release_date: Option<String>,
    pub size_bytes: Option<u64>,
    pub details_url: Option<String>,
}

pub fn xml_unescape(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

/// Parses the `LookupValueSearch` XML into `(name, pfid)` entries.
pub fn parse_lookup_xml(xml: &str) -> Vec<LookupEntry> {
    let Ok(re) = Regex::new(
        r"(?s)<LookupValue[^>]*>\s*<Name>([^<]+)</Name>\s*<Value>(\d+)</Value>\s*</LookupValue>",
    ) else {
        return Vec::new();
    };
    re.captures_iter(xml)
        .map(|caps| LookupEntry {
            name: xml_unescape(caps[1].trim()),
            pfid: caps[2].to_string(),
        })
        .collect()
}

fn normalize_gpu_name(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    let without_brand = lower.strip_prefix("nvidia ").unwrap_or(&lower);
    without_brand
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Matches a WMI adapter name ("NVIDIA GeForce GTX 1060 6GB") to a lookup entry
/// ("GeForce GTX 1060"): exact match first, then the longest entry that is a prefix of the name.
pub fn match_gpu_pfid(gpu_name: &str, entries: &[LookupEntry]) -> Option<String> {
    let target = normalize_gpu_name(gpu_name);
    if target.is_empty() {
        return None;
    }
    if let Some(exact) = entries
        .iter()
        .find(|entry| normalize_gpu_name(&entry.name) == target)
    {
        return Some(exact.pfid.clone());
    }
    let mut best: Option<(&LookupEntry, usize)> = None;
    for entry in entries {
        let candidate = normalize_gpu_name(&entry.name);
        if candidate.is_empty() || !target.starts_with(&candidate) {
            continue;
        }
        let len = candidate.len();
        if best.map(|(_, best_len)| len > best_len).unwrap_or(true) {
            best = Some((entry, len));
        }
    }
    best.map(|(entry, _)| entry.pfid.clone())
}

/// Parses the `AjaxDriverService.php` response and returns the newest WHQL DCH driver.
pub fn parse_driver_json(json: &str) -> Option<DriverInfo> {
    let value: Value = serde_json::from_str(json).ok()?;
    let info = value.get("IDS")?.as_array()?.first()?.get("downloadInfo")?;
    let version = info.get("Version")?.as_str()?.trim().to_string();
    let download_url = info.get("DownloadURL")?.as_str()?.trim().to_string();
    if version.is_empty() || download_url.is_empty() {
        return None;
    }
    let release_date = info
        .get("ReleaseDateTime")
        .and_then(|v| v.as_str())
        .and_then(parse_nvidia_date);
    let size_bytes = info
        .get("DownloadURLFileSize")
        .and_then(|v| v.as_str())
        .and_then(parse_decimal_size);
    let details_url = info
        .get("DetailsURL")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some(DriverInfo {
        version,
        download_url,
        release_date,
        size_bytes,
        details_url,
    })
}

/// `"Tue May 02, 2023"` → `"2023-05-02"`.
pub fn parse_nvidia_date(text: &str) -> Option<String> {
    let cleaned = text.split_whitespace().collect::<Vec<_>>().join(" ");
    chrono::NaiveDate::parse_from_str(&cleaned, "%a %b %d, %Y")
        .ok()
        .map(|date| date.format("%Y-%m-%d").to_string())
}

/// Converts the Windows driver version of an NVIDIA display driver (as reported by WMI, e.g.
/// `32.0.15.8278`) into NVIDIA's marketing version (`582.78`). The last two components form a
/// six-digit number whose last five digits are `MMM.mm` (the leading `1` is the DCH marker).
pub fn marketing_version_from_wmi(wmi_version: &str) -> Option<String> {
    let parts: Vec<&str> = wmi_version.trim().split('.').collect();
    if parts.len() < 4 {
        return None;
    }
    let second_last: u32 = parts[parts.len() - 2].parse().ok()?;
    let last: u32 = parts[parts.len() - 1].parse().ok()?;
    if second_last > 99 || last > 9999 {
        return None;
    }
    let combined = format!("{second_last}{last:04}");
    if combined.len() < 5 {
        return None;
    }
    let tail = &combined[combined.len() - 5..];
    let major: u32 = tail[..3].parse().ok()?;
    let minor: u32 = tail[3..].parse().ok()?;
    Some(format!("{major}.{minor:02}"))
}

/// Checks the NVIDIA GPU driver: returns an offer when a newer driver exists, or an
/// "up to date" entry with the installed and latest versions. GPUs without a lookup match or
/// with an unmappable installed version are skipped.
pub async fn check(hw: &Hardware, http: &Http) -> AppResult<VendorCheck> {
    let Some(gpu) = hw.gpus_of(Vendor::Nvidia).next() else {
        return Ok(VendorCheck::default());
    };
    let lookup_bytes = http
        .get_bytes_cached(LOOKUP_URL, ALLOWED_HOSTS, MAX_LOOKUP_BYTES)
        .await?;
    let lookup_xml = String::from_utf8_lossy(&lookup_bytes);
    let entries = parse_lookup_xml(&lookup_xml);
    let Some(pfid) = match_gpu_pfid(&gpu.name, &entries) else {
        tracing::info!(target: "nvidia", "no lookup entry for GPU \"{}\"; skipping", gpu.name);
        return Ok(VendorCheck::default());
    };
    let driver_bytes = http
        .get_bytes_cached(&driver_lookup_url(&pfid), ALLOWED_HOSTS, MAX_DRIVER_BYTES)
        .await?;
    let driver_json = String::from_utf8_lossy(&driver_bytes);
    let latest = match parse_driver_json(&driver_json) {
        Some(info) => info,
        None => {
            // Older GPUs (e.g. GeForce 9500 GT) only have non-DCH drivers; the DCH lookup returns
            // "DriverDownloadIDNotFound" for them, so retry the same lookup without `dch=1`.
            tracing::info!(
                target: "nvidia",
                "no DCH driver for pfid {pfid}; trying the legacy WHQL lookup"
            );
            let legacy_bytes = http
                .get_bytes_cached(
                    &driver_lookup_url_legacy(&pfid),
                    ALLOWED_HOSTS,
                    MAX_DRIVER_BYTES,
                )
                .await?;
            let legacy_json = String::from_utf8_lossy(&legacy_bytes);
            parse_driver_json(&legacy_json).ok_or_else(|| {
                AppError::with_detail(
                    ErrorCode::VendorUnavailable,
                    "unrecognized NVIDIA driver response (no DCH or legacy driver found)",
                )
            })?
        }
    };
    let Some(installed) = marketing_version_from_wmi(&gpu.driver_version) else {
        tracing::warn!(
            target: "nvidia",
            "cannot map installed driver version \"{}\" of {}; skipping",
            gpu.driver_version,
            gpu.name
        );
        return Ok(VendorCheck::default());
    };
    if !is_newer(&latest.version, &installed) {
        tracing::info!(target: "nvidia", "{} driver {} is up to date (latest {})", gpu.name, installed, latest.version);
        return Ok(VendorCheck {
            offers: Vec::new(),
            up_to_date: vec![up_to_date_item(
                Source::Nvidia,
                "gpu",
                &gpu.name,
                &installed,
                &latest.version,
                Some("nvidia:gpu"),
                latest.release_date.or_else(|| gpu.driver_date.clone()),
            )],
            covered_hardware_ids: Vec::new(),
        });
    }
    tracing::info!(target: "nvidia", "{} driver {} -> {} available", gpu.name, installed, latest.version);
    Ok(VendorCheck {
        offers: vec![Offer {
            id: "nvidia:gpu".to_string(),
            source: Source::Nvidia,
            category: "gpu".to_string(),
            name: gpu.name.clone(),
            installed_version: installed,
            available_version: latest.version,
            release_date: latest.release_date,
            size_bytes: latest.size_bytes,
            details_url: latest.details_url,
            download_url: latest.download_url,
            sha1: None,
            silent_args: Some(SILENT_ARGS.iter().map(|arg| arg.to_string()).collect()),
            interactive: false,
            vendor: Vendor::Nvidia,
        }],
        up_to_date: Vec::new(),
        covered_hardware_ids: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOKUP_XML: &str = include_str!("../../tests/fixtures/nvidia-lookup.xml");
    const DRIVER_JSON: &str = include_str!("../../tests/fixtures/nvidia-driver.json");

    #[test]
    fn parses_lookup_xml_fixture() {
        let entries = parse_lookup_xml(LOOKUP_XML);
        assert!(
            entries.len() > 900,
            "expected the full lookup list, got {}",
            entries.len()
        );
        assert!(entries
            .iter()
            .any(|e| e.name == "NVIDIA GeForce RTX 4070" && e.pfid == "1015"));
        assert!(entries.iter().any(|e| e.name == "GeForce GTX 1060"));
    }

    #[test]
    fn matches_modern_and_legacy_gpu_names() {
        let entries = parse_lookup_xml(LOOKUP_XML);
        assert_eq!(
            match_gpu_pfid("NVIDIA GeForce RTX 4070", &entries).as_deref(),
            Some("1015")
        );
        // WMI reports "6GB", the lookup only lists the base model.
        let gtx = match_gpu_pfid("NVIDIA GeForce GTX 1060 6GB", &entries);
        assert!(gtx.is_some(), "GTX 1060 should match its base lookup entry");
        // A truncated model must not steal a more specific entry.
        assert!(match_gpu_pfid("NVIDIA GeForce RTX 4070 SUPER", &entries).is_some());
        assert_eq!(match_gpu_pfid("NVIDIA GeForce RTX 9999", &entries), None);
        assert_eq!(match_gpu_pfid("", &entries), None);
    }

    #[test]
    fn parses_driver_json_fixture() {
        let info = parse_driver_json(DRIVER_JSON).expect("fixture must parse");
        assert_eq!(info.version, "621.47");
        assert_eq!(
            info.download_url,
            "https://us.download.nvidia.com/Windows/621.47/621.47-desktop-win10-win11-64bit-international-dch-whql.exe"
        );
        assert!(info.size_bytes.unwrap_or(0) > 500_000_000);
        assert!(info.release_date.is_some(), "release date should parse");
        assert!(parse_driver_json("{}").is_none());
        assert!(parse_driver_json("not json").is_none());
    }

    #[test]
    fn converts_wmi_driver_versions_to_marketing_versions() {
        assert_eq!(
            marketing_version_from_wmi("32.0.15.8278").as_deref(),
            Some("582.78")
        );
        assert_eq!(
            marketing_version_from_wmi("32.0.15.6094").as_deref(),
            Some("560.94")
        );
        assert_eq!(
            marketing_version_from_wmi("31.0.15.5222").as_deref(),
            Some("552.22")
        );
        assert_eq!(
            marketing_version_from_wmi("32.0.16.2147").as_deref(),
            Some("621.47")
        );
        assert_eq!(
            marketing_version_from_wmi("30.0.14.7111").as_deref(),
            Some("471.11")
        );
        assert_eq!(marketing_version_from_wmi("invalid"), None);
        assert_eq!(marketing_version_from_wmi("32.0"), None);
    }

    #[test]
    fn parses_nvidia_dates() {
        assert_eq!(
            parse_nvidia_date("Tue May 02, 2023").as_deref(),
            Some("2023-05-02")
        );
        assert_eq!(
            parse_nvidia_date("Sat Dec 12, 2026").as_deref(),
            Some("2026-12-12")
        );
        assert_eq!(parse_nvidia_date("not a date"), None);
    }

    #[test]
    fn driver_lookup_url_embeds_pfid() {
        assert!(driver_lookup_url("1015").contains("pfid=1015&osID=57"));
        assert!(driver_lookup_url("1015").contains("isWHQL=1"));
        assert!(driver_lookup_url("1015").contains("dch=1"));
        assert!(driver_lookup_url_legacy("307").contains("pfid=307&osID=57"));
        assert!(driver_lookup_url_legacy("307").contains("dch=0"));
    }

    #[test]
    fn parses_legacy_driver_and_rejects_not_found_response() {
        let legacy = r#"{"Success":"1","IDS":[{"downloadInfo":{
            "Success":"1","Version":"342.01",
            "DownloadURL":"https://us.download.nvidia.com/Windows/342.01/342.01-desktop-win10-64bit-international-whql.exe",
            "ReleaseDateTime":"Mon Nov 21, 2016",
            "DownloadURLFileSize":"295.67 MB",
            "DetailsURL":"https://www.nvidia.com/Download/driverResults.aspx/112596/en-us"
        }}]}"#;
        let info = parse_driver_json(legacy).expect("legacy driver");
        assert_eq!(info.version, "342.01");
        assert_eq!(info.release_date.as_deref(), Some("2016-11-21"));
        assert!(info.size_bytes.unwrap_or(0) > 200_000_000);
        assert!(info.download_url.contains("342.01-desktop-win10-64bit"));

        let not_found = r#"{"Success":"0","IDS":[{"downloadInfo":{
            "Success":"0","ID":"","Messaging":[{"MessageCode":"DriverDownloadIDNotFound"}]
        }}]}"#;
        assert!(parse_driver_json(not_found).is_none());
        // 9.18.13.4201 (the WMI version of 342.01) maps to the marketing version too.
        assert_eq!(
            marketing_version_from_wmi("9.18.13.4201").as_deref(),
            Some("342.01")
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "queries live NVIDIA endpoints and WMI"]
    async fn live_check_on_this_machine() {
        let hw = crate::hardware::detect().expect("WMI");
        let http = Http::new().expect("http");
        let result = check(&hw, &http)
            .await
            .expect("nvidia check should succeed");
        eprintln!(
            "nvidia live check: {} offer(s), {} up-to-date entr(ies): {:?}",
            result.offers.len(),
            result.up_to_date.len(),
            result.up_to_date
        );
        assert!(!result.up_to_date.is_empty() || !result.offers.is_empty());
    }
}
