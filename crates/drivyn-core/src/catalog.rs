//! Driver updates from the Microsoft Update Catalog.
//!
//! The catalog has no public API, so this adapter uses its HTML/ASP.NET endpoints:
//! `Search.aspx` (hardware id search, sorted by date), `ScopedViewInline.aspx` (update details
//! with the supported hardware ids, architecture and driver version) and `DownloadDialog.aspx`
//! (POST that returns the `.cab` download URL and checksums).
//!
//! Only packages whose details list one of the device hardware ids are offered. Installing a
//! package downloads the `.cab`, verifies its checksum, extracts it with `expand.exe`, finds the
//! INF that matches the device and the expected driver version, verifies the catalog signature
//! (`.cat`) and installs the INF with `pnputil /add-driver ... /install`.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use base64::Engine as _;
use futures_util::StreamExt;
use regex::Regex;
use sha2::{Digest, Sha256};

use crate::decode;
use crate::devices;
use crate::errors::{AppError, AppResult, ErrorCode};
use crate::hardware::{self, Hardware, Vendor};
use crate::http::{DownloadHeaders, Http};
use crate::install;
use crate::model::{InstallKind, ItemKind, Source, UpToDateItem, UpdateItem};
use crate::paths;
use crate::version::{compare_numeric, is_newer, parse_numeric_version, satisfies_version};

pub const SEARCH_URL: &str = "https://www.catalog.update.microsoft.com/Search.aspx";
pub const DETAILS_URL: &str = "https://www.catalog.update.microsoft.com/ScopedViewInline.aspx";
pub const DOWNLOAD_DIALOG_URL: &str =
    "https://www.catalog.update.microsoft.com/DownloadDialog.aspx";
pub const SEARCH_HOSTS: &[&str] = &["www.catalog.update.microsoft.com"];
pub const DOWNLOAD_HOSTS: &[&str] = &[
    "catalog.s.download.windowsupdate.com",
    "download.windowsupdate.com",
    "*.download.windowsupdate.com",
    "catalog.sf.dl.delivery.mp.microsoft.com",
];
pub const ID_PREFIX: &str = "catalog:";
const DOWNLOAD_REFERER: &str = "https://www.catalog.update.microsoft.com/";
const MAX_SEARCH_BYTES: usize = 3 * 1024 * 1024;
const MAX_DETAILS_BYTES: usize = 1024 * 1024;
const MAX_DIALOG_BYTES: usize = 512 * 1024;
const MAX_RESULT_PAGES: usize = 3;
const MAX_DETAILS_PER_DEVICE: usize = 5;
const SEARCH_CONCURRENCY: usize = 4;
const OUTPUT_TAIL_CHARS: usize = 600;

/// One row of the catalog search results table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchEntry {
    pub update_id: String,
    pub title: String,
    pub products: String,
    pub classification: String,
    /// `Last Updated` column as `YYYY-MM-DD`.
    pub last_updated: Option<String>,
    /// Driver version from the `Version` column, or from the title when the column says `n/a`.
    pub version: Option<String>,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchPage {
    pub entries: Vec<SearchEntry>,
    pub has_next_page: bool,
}

/// Fields used from `ScopedViewInline.aspx?updateid=…`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DetailsPage {
    /// `Supported Hardware IDs`, lower-cased as printed by the catalog.
    pub hardware_ids: Vec<String>,
    /// `Architecture` entries, upper-cased (e.g. `AMD64`, `ARM64`).
    pub architectures: Vec<String>,
    pub version: Option<String>,
    /// `Version Date` as `YYYY-MM-DD`.
    pub version_date: Option<String>,
    pub driver_class: Option<String>,
    /// `Driver Provider` as printed by the catalog (e.g. `Realtek`, `Microsoft`).
    pub driver_provider: Option<String>,
}

/// Download link and checksums returned by `DownloadDialog.aspx`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadInfo {
    pub url: String,
    pub sha1_hex: Option<String>,
    pub sha256_hex: Option<String>,
    pub file_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogPackage {
    pub update_id: String,
    pub version: String,
    pub release_date: Option<String>,
    pub size_bytes: Option<u64>,
    pub title: String,
    /// Driver provider from the catalog details (used to tell vendor packages from Microsoft
    /// inbox packages).
    pub provider: Option<String>,
}

/// A device group (one base hardware id token) that the catalog should be asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogCandidate {
    /// Upper-case base token, e.g. `VEN_10EC&DEV_8168` or `VID_046D&PID_C539`.
    pub token: String,
    pub name: String,
    pub category: String,
    pub hardware_ids: Vec<String>,
    pub installed_version: Option<String>,
    pub driver_date: Option<String>,
    pub device_count: usize,
    /// True when the currently installed driver is a generic Microsoft-provided driver (for
    /// example an inbox driver on third-party hardware).
    pub provider_is_microsoft: bool,
}

/// A catalog update ready to be shown in the UI and installed by the elevated helper.
#[derive(Debug, Clone)]
pub struct CatalogOffer {
    pub update_id: String,
    pub hardware_ids: Vec<String>,
    pub item: UpdateItem,
}

#[derive(Debug, Clone, Default)]
pub struct CatalogCheck {
    pub offers: Vec<CatalogOffer>,
    pub up_to_date: Vec<UpToDateItem>,
    /// Hardware ids of devices that were actually looked up in the catalog.
    pub checked_hardware_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsFamily {
    Windows10,
    Windows11,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsTarget {
    pub family: OsFamily,
    pub build: u32,
    /// `DisplayVersion` from the registry (e.g. `24H2`, `26H2`), when present.
    pub display_version: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogPhase {
    Downloading,
    Paused,
    Verifying,
    Installing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatalogInstallOutcome {
    pub reboot_required: bool,
}

/// Parsed INF metadata used to verify a downloaded catalog package before installing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfInfo {
    pub name: String,
    pub version: Option<String>,
    pub hardware_ids: Vec<String>,
}

/// Item id for a catalog device group: stable across scans and OS updates.
pub fn item_id(token: &str) -> String {
    format!("{ID_PREFIX}{}", token.trim().to_ascii_lowercase())
}

// ---------------------------------------------------------------------------------------------
// HTML / JS parsing (pure)
// ---------------------------------------------------------------------------------------------

fn html_unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if ch != '&' {
            out.push(ch);
            continue;
        }
        let rest = &text[index..];
        let Some(semi) = rest.find(';').filter(|semi| *semi <= 12) else {
            out.push(ch);
            continue;
        };
        let entity = &rest[1..semi];
        let replacement = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            other if other.starts_with('#') => {
                let code = if let Some(hex) = other[1..].strip_prefix(['x', 'X']) {
                    u32::from_str_radix(hex, 16).ok()
                } else {
                    other[1..].parse::<u32>().ok()
                };
                code.and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(replacement) = replacement {
            out.push(replacement);
            let consumed = index + semi + 1;
            while let Some((next_index, _)) = chars.peek().copied() {
                if next_index < consumed {
                    chars.next();
                } else {
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Text content of an HTML fragment: tags removed, entities decoded, whitespace collapsed.
fn strip_tags(fragment: &str) -> String {
    let mut out = String::with_capacity(fragment.len());
    let mut in_tag = false;
    for ch in fragment.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    collapse_whitespace(&html_unescape(&out))
}

/// `"7/29/2026"` → `"2026-07-29"`.
pub fn parse_catalog_date(raw: &str) -> Option<String> {
    let mut parts = raw.trim().split('/');
    let month: u32 = parts.next()?.trim().parse().ok()?;
    let day: u32 = parts.next()?.trim().parse().ok()?;
    let year: i32 = parts.next()?.trim().parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    chrono::NaiveDate::from_ymd_opt(year, month, day).map(|d| d.format("%Y-%m-%d").to_string())
}

/// Driver version from a catalog update title, e.g. `"Realtek Net Driver Update (10.79.50.1003)"`
/// or `"Logitech - USB - 1.1.55.3120"`.
pub fn version_from_title(title: &str) -> Option<String> {
    let trimmed = title.trim();
    if let Some(close) = trimmed.rfind(')') {
        if let Some(open) = trimmed[..close].rfind('(') {
            let inner = trimmed[open + 1..close].trim();
            if inner.contains('.')
                && inner.chars().all(|c| c.is_ascii_digit() || c == '.')
                && parse_numeric_version(inner).is_some()
            {
                return Some(inner.to_string());
            }
        }
    }
    let start = trimmed.len()
        - trimmed
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .map(char::len_utf8)
            .sum::<usize>();
    let candidate = trimmed[start..].trim_matches('.');
    if candidate.contains('.') && parse_numeric_version(candidate).is_some() {
        Some(candidate.to_string())
    } else {
        None
    }
}

/// Parses a catalog search results page. Returns `None` when the page is not a catalog search
/// response (e.g. an error or bot-check page).
pub fn parse_search_page(html: &str) -> Option<SearchPage> {
    let table_marker = "id=\"ctl00_catalogBody_updateMatches\"";
    let no_results = html.contains("We did not find any results")
        || html.contains("ctl00_catalogBody_noResultText");
    let table_pos = html.find(table_marker);
    if table_pos.is_none() && !no_results {
        return None;
    }
    let has_next_page = html.contains("id=\"ctl00_catalogBody_nextPageLink\"");
    let Some(table_pos) = table_pos else {
        return Some(SearchPage {
            entries: Vec::new(),
            has_next_page: false,
        });
    };
    let table_rest = &html[table_pos..];
    let table = match table_rest.find("</table>") {
        Some(end) => &table_rest[..end],
        None => table_rest,
    };
    let row_re = Regex::new(
        r#"(?s)<tr\b[^>]*\bid="([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})_R\d+"[^>]*>(.*?)</tr>"#,
    )
    .ok()?;
    let cell_re = Regex::new(r"(?s)<td\b[^>]*>(.*?)</td>").ok()?;
    let size_re = Regex::new(r#"_originalSize"[^>]*>\s*(\d+)"#).ok()?;
    let mut entries = Vec::new();
    for caps in row_re.captures_iter(table) {
        let update_id = caps[1].to_ascii_lowercase();
        let row = &caps[2];
        let cells: Vec<&str> = cell_re
            .captures_iter(row)
            .map(|cell| cell.get(1).map(|m| m.as_str()).unwrap_or(""))
            .collect();
        if cells.len() < 7 {
            continue;
        }
        let title = strip_tags(cells[1]);
        let products = strip_tags(cells[2]);
        let classification = strip_tags(cells[3]);
        let last_updated = parse_catalog_date(&strip_tags(cells[4]));
        let version_raw = strip_tags(cells[5]);
        let version = if parse_numeric_version(&version_raw).is_some() {
            Some(version_raw)
        } else {
            version_from_title(&title)
        };
        let size_bytes = size_re
            .captures(cells[6])
            .and_then(|caps| caps[1].parse::<u64>().ok())
            .or_else(|| crate::version::parse_decimal_size(&strip_tags(cells[6])));
        entries.push(SearchEntry {
            update_id,
            title,
            products,
            classification,
            last_updated,
            version,
            size_bytes,
        });
    }
    Some(SearchPage {
        entries,
        has_next_page,
    })
}

fn span_text(html: &str, id: &str) -> Option<String> {
    let needle = format!("id=\"{id}\"");
    let start = html.find(&needle)?;
    let after = &html[start + needle.len()..];
    let gt = after.find('>')?;
    let rest = &after[gt + 1..];
    let lt = rest.find('<')?;
    let text = strip_tags(&rest[..lt]);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn parse_details_hardware_ids(html: &str) -> Vec<String> {
    let Some(start) = html.find("id=\"driverhwIDs\"") else {
        return Vec::new();
    };
    let section = &html[start..];
    let end = section
        .find("Supported Update IDs")
        .unwrap_or_else(|| section.len().min(400_000));
    let block = &section[..end];
    let mut ids = Vec::new();
    let mut rest = block;
    while let Some(pos) = rest.find("<div") {
        let after = &rest[pos..];
        let Some(gt) = after.find('>') else {
            break;
        };
        let content = &after[gt + 1..];
        let Some(lt) = content.find("</div>") else {
            break;
        };
        let text = strip_tags(&content[..lt]);
        if let Some(first) = text.split_whitespace().next() {
            if first.contains('\\') {
                let id = first.to_ascii_lowercase();
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        rest = &content[lt + "</div>".len()..];
    }
    ids
}

fn parse_details_architectures(html: &str) -> Vec<String> {
    let Some(start) = html.find("id=\"archDiv\"") else {
        return Vec::new();
    };
    let after = &html[start..];
    let Some(gt) = after.find('>') else {
        return Vec::new();
    };
    let rest = &after[gt + 1..];
    let end = rest.find("</div>").unwrap_or(rest.len());
    let text = strip_tags(&rest[..end]);
    let text = text.strip_prefix("Architecture:").unwrap_or(&text);
    text.split(',')
        .map(|part| part.trim().to_ascii_uppercase())
        .filter(|part| !part.is_empty())
        .collect()
}

/// Parses an update details page. Returns `None` when the page is not a catalog details page.
pub fn parse_details_page(html: &str) -> Option<DetailsPage> {
    let recognized = html.contains("ScopedViewHandler_version")
        || html.contains("driverhwIDs")
        || html.contains("Update Details");
    if !recognized {
        return None;
    }
    Some(DetailsPage {
        hardware_ids: parse_details_hardware_ids(html),
        architectures: parse_details_architectures(html),
        version: span_text(html, "ScopedViewHandler_version")
            .filter(|value| parse_numeric_version(value).is_some()),
        version_date: span_text(html, "ScopedViewHandler_versionDate")
            .and_then(|value| parse_catalog_date(&value)),
        driver_class: span_text(html, "ScopedViewHandler_driverClass"),
        driver_provider: span_text(html, "ScopedViewHandler_driverProvider"),
    })
}

fn extract_js_string(html: &str, key: &str) -> Option<String> {
    let index = html.find(key)?;
    let rest = &html[index + key.len()..];
    let eq = rest.find('=')?;
    let after = rest[eq + 1..].trim_start();
    let quote = after.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let body = &after[quote.len_utf8()..];
    let end = body.find(quote)?;
    let value = body[..end].trim().to_string();
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

/// Decodes a base64 digest printed by `DownloadDialog.aspx` into lower-case hex.
pub fn decode_base64_hex(encoded: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Parses the JavaScript returned by `DownloadDialog.aspx` and returns the first file.
pub fn parse_download_dialog(html: &str) -> Option<DownloadInfo> {
    let url = extract_js_string(html, "downloadInformation[0].files[0].url")?;
    let sha1_hex = extract_js_string(html, "downloadInformation[0].files[0].digest")
        .and_then(|value| decode_base64_hex(&value));
    let sha256_hex = extract_js_string(html, "downloadInformation[0].files[0].sha256")
        .and_then(|value| decode_base64_hex(&value));
    let file_name = extract_js_string(html, "downloadInformation[0].files[0].fileName");
    Some(DownloadInfo {
        url,
        sha1_hex,
        sha256_hex,
        file_name,
    })
}

// ---------------------------------------------------------------------------------------------
// Device selection (pure)
// ---------------------------------------------------------------------------------------------

fn extract_pair(text: &str, key1: &str, key2: &str) -> Option<(String, String)> {
    let mut offset = 0;
    while let Some(rel) = text[offset..].find(key1) {
        let start = offset + rel + key1.len();
        let rest = &text[start..];
        let first_len = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .count();
        if (2..=4).contains(&first_len) && rest[first_len..].starts_with(key2) {
            let after = &rest[first_len + key2.len()..];
            let second_len = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .count();
            if (2..=4).contains(&second_len) {
                return Some((
                    rest[..first_len].to_string(),
                    after[..second_len].to_string(),
                ));
            }
        }
        offset = start;
    }
    None
}

/// Extracts the base hardware id token from a Windows hardware id:
/// `PCI\VEN_10EC&DEV_8168&SUBSYS_…` → `VEN_10EC&DEV_8168`,
/// `USB\VID_046D&PID_C539&REV_…` → `VID_046D&PID_C539`.
pub fn hardware_token(hardware_id: &str) -> Option<String> {
    let upper = hardware_id.trim().to_ascii_uppercase();
    for (key1, key2) in [("VEN_", "&DEV_"), ("VID_", "&PID_")] {
        if let Some((first, second)) = extract_pair(&upper, key1, key2) {
            return Some(format!("{key1}{first}{key2}{second}"));
        }
    }
    None
}

/// True when a device hardware id and a supported hardware id (from the catalog details or an
/// INF) refer to the same hardware. One may be a prefix of the other at a `&` or `\` boundary.
pub fn hardware_id_matches(device: &str, supported: &str) -> bool {
    let device = device.trim().to_ascii_lowercase();
    let supported = supported.trim().to_ascii_lowercase();
    if device.is_empty() || supported.is_empty() {
        return false;
    }
    if device == supported {
        return true;
    }
    fn boundary_prefix(short: &str, long: &str) -> bool {
        long.starts_with(short)
            && matches!(long.as_bytes().get(short.len()), Some(b'&') | Some(b'\\'))
    }
    boundary_prefix(&supported, &device) || boundary_prefix(&device, &supported)
}

/// OS-generic platform tokens (ACPI/PNP pseudo devices and Microsoft system devices) have no
/// driver packages in the catalog — verified live with "We did not find any results" — and are
/// updated only through Windows updates.
const GENERIC_HARDWARE_VENDORS: &[&str] = &["VEN_PNP", "VEN_ACPI", "VEN_MSFT"];
/// Vendor ids owned by the dedicated GPU/chipset adapters even when Windows labels the device
/// with a generic Microsoft driver name (e.g. "PCI standard host CPU bridge").
const ADAPTER_HARDWARE_VENDORS: &[&str] = &["VEN_1002", "VEN_1022", "VEN_10DE", "VEN_12D2"];

fn token_vendor(token: &str) -> &str {
    token.split('&').next().unwrap_or(token)
}

fn is_generic_hardware_token(token: &str) -> bool {
    let vendor = token_vendor(token);
    GENERIC_HARDWARE_VENDORS
        .iter()
        .any(|known| vendor.eq_ignore_ascii_case(known))
}

fn is_adapter_hardware_token(token: &str) -> bool {
    let vendor = token_vendor(token);
    ADAPTER_HARDWARE_VENDORS
        .iter()
        .any(|known| vendor.eq_ignore_ascii_case(known))
}

fn is_microsoft_provider(provider: &str) -> bool {
    let lower = provider.trim().to_ascii_lowercase();
    lower.is_empty() || lower.starts_with("microsoft")
}

/// Selects the device groups the catalog should check: everything that is not owned by a
/// dedicated vendor adapter, has no pending Windows Update driver and lives on a real bus.
/// OS-generic platform devices (`VEN_PNP`, `VEN_ACPI`, `VEN_MSFT`) and NVIDIA/AMD hardware ids
/// are skipped regardless of how Windows names their current driver.
pub fn candidates(
    hw: &Hardware,
    covered_hardware_ids: &[String],
    pending_hardware_ids: &[String],
) -> Vec<CatalogCandidate> {
    let mut out: Vec<CatalogCandidate> = Vec::new();
    for device in &hw.pnp_devices {
        if matches!(device.vendor, Vendor::Nvidia | Vendor::Amd) {
            continue;
        }
        if devices::matches_pending_update(&device.hardware_ids, covered_hardware_ids)
            || devices::matches_pending_update(&device.hardware_ids, pending_hardware_ids)
        {
            continue;
        }
        if !devices::is_real_hardware(&device.hardware_ids) {
            continue;
        }
        let Some(token) = device.hardware_ids.iter().find_map(|id| hardware_token(id)) else {
            continue;
        };
        if is_generic_hardware_token(&token) || is_adapter_hardware_token(&token) {
            continue;
        }
        let category = devices::category_for_device_class(&device.class).unwrap_or("other");
        let installed = if device.driver_version.trim().is_empty() {
            None
        } else {
            Some(device.driver_version.clone())
        };
        let provider_is_microsoft = is_microsoft_provider(&device.provider);
        if let Some(existing) = out.iter_mut().find(|candidate| candidate.token == token) {
            existing.device_count += 1;
            for id in &device.hardware_ids {
                if !existing
                    .hardware_ids
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(id))
                {
                    existing.hardware_ids.push(id.clone());
                }
            }
            let replace = match (&existing.installed_version, &installed) {
                (Some(current), Some(new)) => is_newer(new, current),
                (None, Some(_)) => true,
                _ => false,
            };
            if replace {
                existing.installed_version = installed;
                existing.driver_date = device.driver_date.clone();
                existing.provider_is_microsoft = provider_is_microsoft;
            } else if existing.driver_date.is_none() {
                existing.driver_date = device.driver_date.clone();
            }
        } else {
            out.push(CatalogCandidate {
                token,
                name: device.name.clone(),
                category: category.to_string(),
                hardware_ids: device.hardware_ids.clone(),
                installed_version: installed,
                driver_date: device.driver_date.clone(),
                device_count: 1,
                provider_is_microsoft,
            });
        }
    }
    out.sort_by(|a, b| a.token.cmp(&b.token));
    out
}

// ---------------------------------------------------------------------------------------------
// OS applicability (pure)
// ---------------------------------------------------------------------------------------------

#[cfg(windows)]
pub fn current_os_target() -> Option<OsTarget> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    let hklm = winreg::RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = hklm
        .open_subkey_with_flags(
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            KEY_READ | KEY_WOW64_64KEY,
        )
        .ok()?;
    let build: u32 = key
        .get_value::<String, _>("CurrentBuildNumber")
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let display_version = key
        .get_value::<String, _>("DisplayVersion")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    Some(OsTarget {
        family: if build >= 22000 {
            OsFamily::Windows11
        } else {
            OsFamily::Windows10
        },
        build,
        display_version,
    })
}

#[cfg(not(windows))]
pub fn current_os_target() -> Option<OsTarget> {
    None
}

fn windows_11_version(label: &str) -> Option<(u32, u32)> {
    let upper = label.trim().to_ascii_uppercase();
    let (year, half) = upper.split_once('H')?;
    let year: u32 = year.parse().ok()?;
    let half: u32 = half.parse().ok()?;
    if (20..=40).contains(&year) && (1..=2).contains(&half) {
        Some((year, half))
    } else {
        None
    }
}

fn windows_10_min_build(label: &str) -> Option<u32> {
    match label.trim().to_ascii_lowercase().as_str() {
        "1809" => Some(17763),
        "1903" => Some(18362),
        "1909" => Some(18363),
        "2004" => Some(19041),
        "20h2" => Some(19042),
        "21h1" => Some(19043),
        "21h2" => Some(19044),
        "22h2" => Some(19045),
        _ => None,
    }
}

fn current_windows_11_release(os: &OsTarget) -> Option<(u32, u32)> {
    if let Some(release) = os.display_version.as_deref().and_then(windows_11_version) {
        return Some(release);
    }
    if os.build >= 26200 {
        Some((25, 2))
    } else if os.build >= 26100 {
        Some((24, 2))
    } else if os.build >= 22631 {
        Some((23, 2))
    } else if os.build >= 22621 {
        Some((22, 2))
    } else if os.build >= 22000 {
        Some((21, 2))
    } else {
        None
    }
}

/// True when a package's `Products` cell lists at least one product applicable to `os`.
pub fn product_applies(products: &str, os: &OsTarget) -> bool {
    let normalized = collapse_whitespace(&html_unescape(products)).to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    // Windows 10 legacy product names without a numbered version.
    if os.family == OsFamily::Windows10 {
        if normalized.contains("vibranium and later") && os.build >= 19041 {
            return true;
        }
        if normalized.contains("anniversary update and later")
            || normalized.contains("windows 10 and later drivers")
            || normalized.contains("windows 10 and later upgrade")
        {
            return true;
        }
    }
    // Versioned products: "Windows 11 Client, version 24H2 and later, Servicing Drivers",
    // "Windows 10, version 1809 and later, …", "Windows - Client, version 21H2 and later, …".
    let mut search_from = 0;
    while let Some(rel) = normalized[search_from..].find("version ") {
        let pos = search_from + rel;
        let rest = &normalized[pos + "version ".len()..];
        let label = rest.split_whitespace().next().unwrap_or("");
        let after_label = rest[label.len()..].trim_start();
        if after_label.starts_with("and later") {
            let context_start = normalized[..pos].rfind("windows").unwrap_or(0);
            let context = &normalized[context_start..pos];
            if context.contains("windows 10") {
                if os.family == OsFamily::Windows10 {
                    if let Some(min_build) = windows_10_min_build(label) {
                        if os.build >= min_build {
                            return true;
                        }
                    }
                }
            } else if context.contains("client") && os.family == OsFamily::Windows11 {
                if let Some(required) = windows_11_version(label) {
                    if let Some(current) = current_windows_11_release(os) {
                        if current >= required {
                            return true;
                        }
                    }
                }
            }
        }
        search_from = pos + "version ".len();
    }
    false
}

/// Filters search results to applicable driver packages and orders them from the newest version
/// to the oldest, then by date.
pub fn applicable_entries(entries: &[SearchEntry], os: &OsTarget) -> Vec<SearchEntry> {
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<SearchEntry> = Vec::new();
    for entry in entries {
        if !entry
            .classification
            .trim()
            .to_ascii_lowercase()
            .starts_with("drivers")
        {
            continue;
        }
        if !product_applies(&entry.products, os) {
            continue;
        }
        let Some(version) = entry.version.as_deref() else {
            continue;
        };
        if parse_numeric_version(version).is_none() {
            continue;
        }
        if seen.iter().any(|id| id == &entry.update_id) {
            continue;
        }
        seen.push(entry.update_id.clone());
        out.push(entry.clone());
    }
    out.sort_by(|a, b| {
        let a_version = a.version.as_deref().unwrap_or("");
        let b_version = b.version.as_deref().unwrap_or("");
        compare_numeric(b_version, a_version)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.last_updated.cmp(&a.last_updated))
            .then_with(|| a.update_id.cmp(&b.update_id))
    });
    out
}

/// True when the catalog details apply to the device and support 64-bit x86 Windows.
pub fn details_match(details: &DetailsPage, hardware_ids: &[String]) -> bool {
    if !details.architectures.is_empty()
        && !details
            .architectures
            .iter()
            .any(|arch| arch.eq_ignore_ascii_case("AMD64") || arch.eq_ignore_ascii_case("X64"))
    {
        return false;
    }
    details.hardware_ids.iter().any(|supported| {
        hardware_ids
            .iter()
            .any(|device| hardware_id_matches(device, supported))
    })
}

// ---------------------------------------------------------------------------------------------
// Network lookup
// ---------------------------------------------------------------------------------------------

async fn fetch_search_page(token: &str, page: usize, http: &Http) -> AppResult<SearchPage> {
    let encoded: String = url::form_urlencoded::byte_serialize(token.as_bytes()).collect();
    let mut url = format!("{SEARCH_URL}?q={encoded}&scol=DateComputed&sdir=desc");
    if page > 0 {
        url.push_str(&format!("&p={page}"));
    }
    let bytes = http
        .get_bytes_cached(&url, SEARCH_HOSTS, MAX_SEARCH_BYTES)
        .await?;
    let html = String::from_utf8_lossy(&bytes);
    parse_search_page(&html).ok_or_else(|| {
        AppError::with_detail(
            ErrorCode::CatalogUnavailable,
            "unrecognized catalog search response",
        )
    })
}

async fn fetch_details(update_id: &str, http: &Http) -> AppResult<DetailsPage> {
    let url = format!("{DETAILS_URL}?updateid={update_id}");
    let bytes = http
        .get_bytes_cached(&url, SEARCH_HOSTS, MAX_DETAILS_BYTES)
        .await?;
    let html = String::from_utf8_lossy(&bytes);
    parse_details_page(&html).ok_or_else(|| {
        AppError::with_detail(
            ErrorCode::CatalogUnavailable,
            format!("unrecognized catalog details page for {update_id}"),
        )
    })
}

async fn find_package(
    candidate: &CatalogCandidate,
    os: &OsTarget,
    http: &Http,
) -> AppResult<Option<CatalogPackage>> {
    let mut entries = Vec::new();
    for page in 0..MAX_RESULT_PAGES {
        let result = fetch_search_page(&candidate.token, page, http).await?;
        let has_next = result.has_next_page;
        let empty = result.entries.is_empty();
        entries.extend(result.entries);
        if !has_next || empty {
            break;
        }
    }
    let ranked = applicable_entries(&entries, os);
    for (index, entry) in ranked.into_iter().enumerate() {
        if index >= MAX_DETAILS_PER_DEVICE {
            break;
        }
        let details = fetch_details(&entry.update_id, http).await?;
        if !details_match(&details, &candidate.hardware_ids) {
            continue;
        }
        let version = details.version.clone().or_else(|| entry.version.clone());
        let Some(version) = version else {
            continue;
        };
        if parse_numeric_version(&version).is_none() {
            continue;
        }
        return Ok(Some(CatalogPackage {
            update_id: entry.update_id,
            version,
            release_date: entry.last_updated.or(details.version_date),
            size_bytes: entry.size_bytes,
            title: entry.title,
            provider: details.driver_provider,
        }));
    }
    Ok(None)
}

/// True when a catalog package should be offered for a device with the installed driver.
///
/// Normally the catalog version must be newer. Devices running a generic Microsoft inbox driver
/// (provider `Microsoft`, version `10.0.x`) also accept a vendor package from the catalog even
/// when the vendor version scheme is numerically lower (for example Realtek audio 6.0.x versus
/// the Windows inbox driver 10.0.x). Packages whose provider is Microsoft are compared
/// numerically only, so an inbox package is never downgraded.
pub fn should_offer(
    available: &str,
    available_provider: Option<&str>,
    installed: Option<&str>,
    installed_provider_is_microsoft: bool,
) -> bool {
    let Some(current) = installed else {
        return true;
    };
    if is_newer(available, current) {
        return true;
    }
    if !installed_provider_is_microsoft || !current.starts_with("10.0.") {
        return false;
    }
    let vendor_package = available_provider
        .map(|provider| !is_microsoft_provider(provider))
        .unwrap_or(false);
    if !vendor_package {
        return false;
    }
    matches!(
        compare_numeric(available, current),
        Some(std::cmp::Ordering::Less) | Some(std::cmp::Ordering::Greater)
    )
}

fn push_up_to_date(
    check: &mut CatalogCheck,
    candidate: &CatalogCandidate,
    id: &str,
    installed: Option<String>,
    latest: Option<String>,
) {
    check.up_to_date.push(UpToDateItem {
        kind: ItemKind::Driver,
        source: Source::Catalog,
        category: candidate.category.clone(),
        name: candidate.name.clone(),
        installed_version: installed,
        latest_version: latest,
        item_id: Some(id.to_string()),
        updated_at: candidate.driver_date.clone(),
    });
}

/// Checks the Microsoft Update Catalog for the devices of `hw` that are not covered by dedicated
/// vendor adapters and returns updates, up-to-date entries and the hardware ids that were checked.
pub async fn check(
    hw: &Hardware,
    covered_hardware_ids: &[String],
    pending_hardware_ids: &[String],
    http: &Http,
    cancel: Option<&crate::state::ControlFlags>,
) -> AppResult<CatalogCheck> {
    let candidates = candidates(hw, covered_hardware_ids, pending_hardware_ids);
    if candidates.is_empty() {
        return Ok(CatalogCheck::default());
    }
    let Some(os) = current_os_target() else {
        return Err(AppError::with_detail(
            ErrorCode::CatalogUnavailable,
            "cannot determine the Windows version",
        ));
    };
    tracing::info!(
        target: "catalog",
        "checking {} device group(s) in the Microsoft Update Catalog",
        candidates.len()
    );
    let futures = candidates
        .iter()
        .cloned()
        .enumerate()
        .map(|(index, candidate)| {
            let os = os.clone();
            async move { (index, find_package(&candidate, &os, http).await) }
        });
    let mut results: Vec<(usize, AppResult<Option<CatalogPackage>>)> = Vec::new();
    {
        let mut stream = futures_util::stream::iter(futures).buffer_unordered(SEARCH_CONCURRENCY);
        while let Some(result) = stream.next().await {
            results.push(result);
            if cancel.is_some_and(|flags| flags.scan_cancelled()) {
                tracing::info!(
                    target: "catalog",
                    "catalog check cancelled after {} completed lookup(s)",
                    results.len()
                );
                break;
            }
        }
    }
    results.sort_by_key(|(index, _)| *index);

    let mut check = CatalogCheck::default();
    let mut failed = 0usize;
    let mut first_error: Option<AppError> = None;
    for (index, result) in results {
        let candidate = &candidates[index];
        match result {
            Ok(found) => {
                check
                    .checked_hardware_ids
                    .extend(candidate.hardware_ids.iter().cloned());
                let id = item_id(&candidate.token);
                let installed = candidate.installed_version.clone();
                match found {
                    Some(package)
                        if should_offer(
                            &package.version,
                            package.provider.as_deref(),
                            installed.as_deref(),
                            candidate.provider_is_microsoft,
                        ) =>
                    {
                        let details_url = format!("{DETAILS_URL}?updateid={}", package.update_id);
                        check.offers.push(CatalogOffer {
                            update_id: package.update_id,
                            hardware_ids: candidate.hardware_ids.clone(),
                            item: UpdateItem {
                                id,
                                kind: ItemKind::Driver,
                                source: Source::Catalog,
                                category: candidate.category.clone(),
                                name: candidate.name.clone(),
                                publisher: None,
                                installed_version: installed,
                                available_version: package.version,
                                release_date: package.release_date,
                                size_bytes: package.size_bytes,
                                details_url: Some(details_url),
                                install_kind: InstallKind::CatalogDriver,
                            },
                        });
                    }
                    Some(_) => {
                        push_up_to_date(&mut check, candidate, &id, installed.clone(), installed);
                    }
                    None => {
                        if installed.is_some() {
                            push_up_to_date(
                                &mut check,
                                candidate,
                                &id,
                                installed.clone(),
                                installed,
                            );
                        }
                    }
                }
            }
            Err(err) => {
                failed += 1;
                tracing::warn!(
                    target: "catalog",
                    "lookup for {} failed: {err}",
                    candidate.token
                );
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        }
    }
    if failed == candidates.len() {
        let detail = first_error
            .map(|err| err.to_string())
            .unwrap_or_else(|| "catalog lookup failed".to_string());
        return Err(AppError::with_detail(ErrorCode::CatalogUnavailable, detail));
    }
    check.offers.sort_by(|a, b| {
        a.item
            .category
            .cmp(&b.item.category)
            .then_with(|| a.item.name.cmp(&b.item.name))
    });
    check.up_to_date.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then_with(|| a.name.cmp(&b.name))
    });
    tracing::info!(
        target: "catalog",
        "catalog check: {} update(s), {} up-to-date device(s), {} lookup failure(s)",
        check.offers.len(),
        check.up_to_date.len(),
        failed
    );
    Ok(check)
}

// ---------------------------------------------------------------------------------------------
// Installation
// ---------------------------------------------------------------------------------------------

fn cab_path(item_id: &str) -> PathBuf {
    paths::downloads_dir().join(format!("{}.cab", install::sanitize_file_stem(item_id)))
}

fn extract_dir(item_id: &str) -> PathBuf {
    paths::downloads_dir().join(format!("{}.files", install::sanitize_file_stem(item_id)))
}

async fn resolve_download(update_id: &str, http: &Http) -> AppResult<DownloadInfo> {
    let payload = format!(
        r#"[{{"size":0,"languages":"","uidInfo":"{update_id}","updateID":"{update_id}"}}]"#
    );
    let bytes = http
        .post_form_bytes(
            DOWNLOAD_DIALOG_URL,
            SEARCH_HOSTS,
            MAX_DIALOG_BYTES,
            &[("updateIDs", payload.as_str())],
            Some(DOWNLOAD_REFERER),
        )
        .await?;
    let html = String::from_utf8_lossy(&bytes);
    let mut info = parse_download_dialog(&html).ok_or_else(|| {
        AppError::with_detail(
            ErrorCode::CatalogPackageInvalid,
            format!("no download link in the catalog response for {update_id}"),
        )
    })?;
    // Older catalog links are http://www.download.windowsupdate.com/...; the hosts serve https.
    if let Some(rest) = info.url.strip_prefix("http://") {
        info.url = format!("https://{rest}");
    }
    if info.sha256_hex.is_none() && info.sha1_hex.is_none() {
        return Err(AppError::with_detail(
            ErrorCode::CatalogPackageInvalid,
            format!("the catalog response for {update_id} has no checksum"),
        ));
    }
    Ok(info)
}

fn sha256_file_hex(path: &Path) -> AppResult<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|err| {
        AppError::with_detail(
            ErrorCode::DownloadFailed,
            format!("cannot open {}: {err}", path.display()),
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|err| AppError::with_detail(ErrorCode::DownloadFailed, err.to_string()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn verify_download(path: &Path, info: &DownloadInfo) -> AppResult<()> {
    if let Some(expected) = info.sha256_hex.as_deref() {
        let actual = sha256_file_hex(path)?;
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(AppError::with_detail(
                ErrorCode::ChecksumMismatch,
                format!("expected SHA-256 {expected}, got {actual}"),
            ));
        }
        return Ok(());
    }
    if let Some(expected) = info.sha1_hex.as_deref() {
        return install::verify_sha1(path, expected);
    }
    Err(AppError::with_detail(
        ErrorCode::CatalogPackageInvalid,
        "no checksum in the catalog response",
    ))
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> AppResult<()> {
    let entries = std::fs::read_dir(dir).map_err(|err| {
        AppError::with_detail(
            ErrorCode::CatalogPackageInvalid,
            format!("cannot read {}: {err}", dir.display()),
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            AppError::with_detail(
                ErrorCode::CatalogPackageInvalid,
                format!("cannot read {}: {err}", dir.display()),
            )
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

fn files_with_extension(dir: &Path, extension: &str) -> AppResult<Vec<PathBuf>> {
    let mut files = Vec::new();
    collect_files(dir, &mut files)?;
    files.retain(|path| {
        path.extension()
            .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case(extension))
            .unwrap_or(false)
    });
    files.sort();
    Ok(files)
}

/// Driver version from an INF `DriverVer=` directive: `DriverVer=02/27/2026, 1.1.84.7627`.
pub fn parse_driver_ver(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("driverver") {
            continue;
        }
        let version = value.rsplit(',').next()?.trim();
        if parse_numeric_version(version).is_some() {
            return Some(version.to_string());
        }
    }
    None
}

/// Hardware ids referenced in an INF (models lines, ignored comments).
pub fn inf_hardware_ids(text: &str) -> Vec<String> {
    const BUSES: &[&str] = &[
        "PCI\\",
        "USB\\",
        "HID\\",
        "HDAUDIO\\",
        "ACPI\\",
        "SCSI\\",
        "IDE\\",
        "STORAGE\\",
        "SD\\",
        "UART\\",
        "I2C\\",
        "SPI\\",
    ];
    let mut ids: Vec<String> = Vec::new();
    for line in text.lines() {
        let code = line.split(';').next().unwrap_or("");
        let upper = code.to_ascii_uppercase();
        for bus in BUSES {
            let mut from = 0;
            while let Some(rel) = upper[from..].find(bus) {
                let start = from + rel;
                let rest = &code[start..];
                let end = rest
                    .find(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == '"')
                    .unwrap_or(rest.len());
                let id = rest[..end].trim_matches(',').to_string();
                if id.len() > bus.len() && !ids.iter().any(|known| known.eq_ignore_ascii_case(&id))
                {
                    ids.push(id);
                }
                from = start + bus.len();
            }
        }
    }
    ids
}

pub fn parse_inf(name: &str, text: &str) -> InfInfo {
    InfInfo {
        name: name.to_string(),
        version: parse_driver_ver(text),
        hardware_ids: inf_hardware_ids(text),
    }
}

/// True when this INF targets one of the device hardware ids and has the expected (or newer)
/// driver version.
pub fn inf_matches(info: &InfInfo, hardware_ids: &[String], expected_version: &str) -> bool {
    let version_ok = info
        .version
        .as_deref()
        .map(|version| satisfies_version(version, expected_version))
        .unwrap_or(false);
    let device_ok = info.hardware_ids.iter().any(|inf_id| {
        hardware_ids
            .iter()
            .any(|device| hardware_id_matches(device, inf_id))
    });
    version_ok && device_ok
}

/// First INF matching the device hardware ids and the expected version.
pub fn select_inf(
    files: &[InfInfo],
    hardware_ids: &[String],
    expected_version: &str,
) -> Option<InfInfo> {
    files
        .iter()
        .find(|info| inf_matches(info, hardware_ids, expected_version))
        .cloned()
}

fn load_infs(dir: &Path) -> AppResult<Vec<(PathBuf, InfInfo)>> {
    let mut out = Vec::new();
    for path in files_with_extension(dir, "inf")? {
        let bytes = std::fs::read(&path).map_err(|err| {
            AppError::with_detail(
                ErrorCode::CatalogPackageInvalid,
                format!("cannot read {}: {err}", path.display()),
            )
        })?;
        let text = decode::decode_console_bytes(&bytes);
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        out.push((path, parse_inf(&name, &text)));
    }
    Ok(out)
}

fn output_tail(output: &std::process::Output) -> String {
    let text = format!(
        "{}\n{}",
        decode::decode_console_bytes(&output.stdout),
        decode::decode_console_bytes(&output.stderr)
    );
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= OUTPUT_TAIL_CHARS {
        trimmed.to_string()
    } else {
        trimmed
            .chars()
            .skip(count - OUTPUT_TAIL_CHARS)
            .collect::<String>()
    }
}

fn extract_cab(cab: &Path, dest: &Path) -> AppResult<()> {
    let mut cmd = std::process::Command::new("expand.exe");
    cmd.arg("-F:*").arg(cab).arg(dest);
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(install::CREATE_NO_WINDOW);
    }
    let output = cmd.output().map_err(|err| {
        AppError::with_detail(
            ErrorCode::CatalogPackageInvalid,
            format!("cannot start expand.exe: {err}"),
        )
    })?;
    if !output.status.success() {
        return Err(AppError::with_detail(
            ErrorCode::CatalogPackageInvalid,
            format!(
                "expand.exe failed (exit code {:?}): {}",
                output.status.code(),
                output_tail(&output)
            ),
        ));
    }
    Ok(())
}

/// Arguments for `pnputil.exe /add-driver <inf> /install`.
pub fn pnputil_add_driver_args(inf: &Path) -> Vec<std::ffi::OsString> {
    vec![
        std::ffi::OsString::from("/add-driver"),
        inf.as_os_str().to_os_string(),
        std::ffi::OsString::from("/install"),
    ]
}

fn run_pnputil_add_driver(inf: &Path) -> AppResult<i32> {
    let mut cmd = std::process::Command::new("pnputil.exe");
    cmd.args(pnputil_add_driver_args(inf));
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(install::CREATE_NO_WINDOW);
    }
    let output = cmd.output().map_err(|err| {
        AppError::with_detail(
            ErrorCode::DriverInstallFailed,
            format!("cannot start pnputil: {err}"),
        )
        .param("code", "spawn")
    })?;
    let code = output.status.code().unwrap_or(-1);
    if install::installer_exit_success(code).is_some() {
        tracing::info!(
            target: "catalog",
            "pnputil installed {}: exit code {code}",
            inf.display()
        );
        Ok(code)
    } else {
        Err(AppError::with_detail(
            ErrorCode::DriverInstallFailed,
            format!("pnputil exit code {code}: {}", output_tail(&output)),
        )
        .param("code", code.to_string()))
    }
}

fn verify_installed_version(hardware_ids: &[String], expected_version: &str) -> AppResult<()> {
    let hw = hardware::detect()?;
    let installed = hw.driver_version_for_hardware_ids(hardware_ids);
    match installed.as_deref() {
        Some(version) if satisfies_version(version, expected_version) => Ok(()),
        Some(version) => Err(AppError::with_detail(
            ErrorCode::UpdateNotApplied,
            format!("installed version is {version}, expected {expected_version}"),
        )
        .param("installed", version)
        .param("available", expected_version)),
        None => Err(AppError::with_detail(
            ErrorCode::UpdateNotApplied,
            format!(
                "no installed driver version found for the device after installation (expected {expected_version})"
            ),
        )
        .param("installed", "unknown")
        .param("available", expected_version)),
    }
}

struct PreparedPackage {
    inf_path: PathBuf,
    cats: Vec<PathBuf>,
}

fn prepare_package(
    cab: &Path,
    dir: &Path,
    download: &DownloadInfo,
    hardware_ids: &[String],
    expected_version: &str,
) -> AppResult<PreparedPackage> {
    verify_download(cab, download)?;
    {
        use std::io::Read;
        let mut head = [0u8; 4];
        std::fs::File::open(cab)
            .and_then(|mut file| file.read_exact(&mut head))
            .map_err(|err| {
                AppError::with_detail(
                    ErrorCode::CatalogPackageInvalid,
                    format!("cannot read {}: {err}", cab.display()),
                )
            })?;
        if &head != b"MSCF" {
            return Err(AppError::with_detail(
                ErrorCode::CatalogPackageInvalid,
                "the downloaded file is not a .cab archive",
            ));
        }
    }
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir)?;
    extract_cab(cab, dir)?;
    let infs = load_infs(dir)?;
    let selected = infs
        .iter()
        .find(|(_, info)| inf_matches(info, hardware_ids, expected_version))
        .ok_or_else(|| {
            let found = infs
                .iter()
                .map(|(_, info)| {
                    format!(
                        "{} ({})",
                        info.name,
                        info.version.as_deref().unwrap_or("no version")
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            AppError::with_detail(
                ErrorCode::CatalogPackageInvalid,
                format!(
                    "no INF matches this device and driver version {expected_version}; package INFs: {found}"
                ),
            )
        })?;
    let cats = files_with_extension(dir, "cat")?;
    if cats.is_empty() {
        return Err(AppError::with_detail(
            ErrorCode::SignatureInvalid,
            "the driver package has no catalog signature file (.cat)",
        ));
    }
    Ok(PreparedPackage {
        inf_path: selected.0.clone(),
        cats,
    })
}

#[allow(clippy::too_many_arguments)]
async fn install_inner(
    item_id: &str,
    update_id: &str,
    hardware_ids: &[String],
    expected_version: &str,
    http: &Http,
    control: Option<&crate::state::ControlFlags>,
    on_phase: &(dyn Fn(CatalogPhase) + Send + Sync),
    dir: &Path,
) -> AppResult<CatalogInstallOutcome> {
    if control.is_some_and(|flags| flags.job_cancelled()) {
        return Err(AppError::new(ErrorCode::Cancelled));
    }
    let download = resolve_download(update_id, http).await?;
    if control.is_some_and(|flags| flags.job_cancelled()) {
        return Err(AppError::new(ErrorCode::Cancelled));
    }
    let cab = cab_path(item_id);
    on_phase(CatalogPhase::Downloading);
    if let Err(err) = http
        .download_to_file(
            &download.url,
            DOWNLOAD_HOSTS,
            &cab,
            DownloadHeaders::default(),
            control,
            |_, _| {},
            |paused| {
                on_phase(if paused {
                    CatalogPhase::Paused
                } else {
                    CatalogPhase::Downloading
                });
            },
        )
        .await
    {
        let _ = std::fs::remove_file(&cab);
        return Err(err);
    }
    if control.is_some_and(|flags| flags.job_cancelled()) {
        let _ = std::fs::remove_file(&cab);
        return Err(AppError::new(ErrorCode::Cancelled));
    }

    on_phase(CatalogPhase::Verifying);
    let cab_for_task = cab.clone();
    let dir_for_task = dir.to_path_buf();
    let download_for_task = download.clone();
    let hardware_ids_for_task = hardware_ids.to_vec();
    let expected_for_task = expected_version.to_string();
    let prepared = tokio::task::spawn_blocking(move || {
        prepare_package(
            &cab_for_task,
            &dir_for_task,
            &download_for_task,
            &hardware_ids_for_task,
            &expected_for_task,
        )
    })
    .await
    .map_err(|err| {
        AppError::with_detail(
            ErrorCode::Internal,
            format!("catalog verification task failed: {err}"),
        )
    })?;
    let _ = std::fs::remove_file(&cab);
    let prepared = prepared?;

    for cat in &prepared.cats {
        install::verify_any_authenticode(cat).await?;
    }
    if control.is_some_and(|flags| flags.job_cancelled()) {
        return Err(AppError::new(ErrorCode::Cancelled));
    }
    tracing::info!(
        target: "catalog",
        "verified catalog package: {} ({} signature file(s))",
        prepared.inf_path.display(),
        prepared.cats.len()
    );

    on_phase(CatalogPhase::Installing);
    let inf_path = prepared.inf_path.clone();
    let code = tokio::task::spawn_blocking(move || run_pnputil_add_driver(&inf_path))
        .await
        .map_err(|err| {
            AppError::with_detail(ErrorCode::Internal, format!("pnputil task failed: {err}"))
        })??;
    if install::installer_exit_success(code).unwrap_or(false) {
        return Ok(CatalogInstallOutcome {
            reboot_required: true,
        });
    }

    let hardware_ids_for_check = hardware_ids.to_vec();
    let expected_for_check = expected_version.to_string();
    tokio::task::spawn_blocking(move || {
        verify_installed_version(&hardware_ids_for_check, &expected_for_check)
    })
    .await
    .map_err(|err| {
        AppError::with_detail(
            ErrorCode::Internal,
            format!("catalog post-install check failed: {err}"),
        )
    })??;
    Ok(CatalogInstallOutcome {
        reboot_required: false,
    })
}

/// Downloads, verifies and installs one catalog driver package.
pub async fn install(
    item_id: &str,
    update_id: &str,
    hardware_ids: &[String],
    expected_version: &str,
    http: &Http,
    control: Option<&crate::state::ControlFlags>,
    on_phase: &(dyn Fn(CatalogPhase) + Send + Sync),
) -> AppResult<CatalogInstallOutcome> {
    let dir = extract_dir(item_id);
    let result = install_inner(
        item_id,
        update_id,
        hardware_ids,
        expected_version,
        http,
        control,
        on_phase,
        &dir,
    )
    .await;
    let _ = std::fs::remove_file(cab_path(item_id));
    let _ = std::fs::remove_dir_all(&dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::PnpDevice;

    const SEARCH_LOGITECH: &str = include_str!("../tests/fixtures/catalog-search-logitech.html");
    const SEARCH_REALTEK: &str = include_str!("../tests/fixtures/catalog-search-realtek-net.html");
    const SEARCH_EMPTY: &str = include_str!("../tests/fixtures/catalog-search-empty.html");
    const DETAILS_LOGITECH: &str = include_str!("../tests/fixtures/catalog-details-logitech.html");
    const DETAILS_REALTEK: &str =
        include_str!("../tests/fixtures/catalog-details-realtek-net.html");
    const DOWNLOAD_DIALOG: &str = include_str!("../tests/fixtures/catalog-download-dialog.html");

    fn win11(build: u32, display: &str) -> OsTarget {
        OsTarget {
            family: OsFamily::Windows11,
            build,
            display_version: Some(display.to_string()),
        }
    }

    fn win10(build: u32, display: &str) -> OsTarget {
        OsTarget {
            family: OsFamily::Windows10,
            build,
            display_version: Some(display.to_string()),
        }
    }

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
            hardware_ids: ids.iter().map(|id| id.to_string()).collect(),
        }
    }

    fn hardware(devices: Vec<PnpDevice>) -> Hardware {
        Hardware {
            pnp_devices: devices,
            ..Hardware::default()
        }
    }

    #[test]
    fn parses_search_results_fixture() {
        let page = parse_search_page(SEARCH_LOGITECH).expect("logitech search page");
        assert_eq!(page.entries.len(), 6);
        assert!(!page.has_next_page);
        let first = &page.entries[0];
        assert_eq!(first.update_id, "4d975fab-1840-4cc7-9b49-80c899183333");
        assert_eq!(first.title, "Logitech USB Driver Update (1.1.84.7627)");
        assert_eq!(first.version.as_deref(), Some("1.1.84.7627"));
        assert_eq!(first.last_updated.as_deref(), Some("2026-02-26"));
        assert_eq!(first.size_bytes, Some(3_599_925));
        assert!(first.classification.starts_with("Drivers"));
        assert!(first.products.contains("Windows 11 Client"));
        // An older package has no version column, but the title carries it.
        let old = page
            .entries
            .iter()
            .find(|entry| entry.title.contains("1.1.55.3120"))
            .expect("older logitech package");
        assert_eq!(old.version.as_deref(), Some("1.1.55.3120"));

        let realtek = parse_search_page(SEARCH_REALTEK).expect("realtek search page");
        assert!(!realtek.entries.is_empty());
        assert!(realtek.has_next_page);
        let net = realtek
            .entries
            .iter()
            .find(|entry| entry.title.contains("10.79.50.1003"))
            .expect("realtek net entry");
        assert_eq!(net.version.as_deref(), Some("10.79.50.1003"));
        assert_eq!(net.last_updated.as_deref(), Some("2025-10-02"));
    }

    #[test]
    fn parses_empty_search_and_rejects_foreign_pages() {
        let empty = parse_search_page(SEARCH_EMPTY).expect("empty search page");
        assert!(empty.entries.is_empty());
        assert!(!empty.has_next_page);
        assert!(parse_search_page("<html>not the catalog</html>").is_none());
    }

    #[test]
    fn parses_details_pages() {
        let logitech = parse_details_page(DETAILS_LOGITECH).expect("logitech details");
        assert_eq!(logitech.version.as_deref(), Some("1.1.84.7627"));
        assert_eq!(logitech.driver_class.as_deref(), Some("OtherHardware"));
        assert_eq!(logitech.driver_provider.as_deref(), Some("Logitech"));
        assert!(logitech
            .hardware_ids
            .iter()
            .any(|id| id == "usb\\vid_046d&pid_c539"));
        assert!(logitech.architectures.iter().any(|arch| arch == "AMD64"));

        let realtek = parse_details_page(DETAILS_REALTEK).expect("realtek details");
        assert_eq!(realtek.version.as_deref(), Some("10.79.50.1003"));
        assert_eq!(realtek.driver_class.as_deref(), Some("Networking"));
        assert_eq!(realtek.driver_provider.as_deref(), Some("Realtek"));
        assert!(realtek
            .hardware_ids
            .iter()
            .any(|id| id == "pci\\ven_10ec&dev_8168&subsys_337517aa&rev_1b"));
        assert!(parse_details_page("<html>nope</html>").is_none());
    }

    #[test]
    fn parses_download_dialog_fixture() {
        let info = parse_download_dialog(DOWNLOAD_DIALOG).expect("download dialog");
        assert_eq!(
            info.url,
            "https://catalog.s.download.windowsupdate.com/c/msdownload/update/driver/drvs/2026/04/drivers_64b23e8d5e948a5d4759df80f2d290e1a87dc6ef.cab"
        );
        assert_eq!(
            info.sha256_hex.as_deref(),
            Some("ba83c7316f3fa2580e790072671d404fcb70560f66cf2b934ea798b97b5c440e")
        );
        assert_eq!(
            info.sha1_hex.as_deref(),
            Some("64b23e8d5e948a5d4759df80f2d290e1a87dc6ef")
        );
        assert_eq!(
            info.file_name.as_deref(),
            Some("drivers_64b23e8d5e948a5d4759df80f2d290e1a87dc6ef.cab")
        );
        assert!(parse_download_dialog("<html>nothing</html>").is_none());
    }

    #[test]
    fn decodes_dates_sizes_and_versions() {
        assert_eq!(
            parse_catalog_date("7/29/2026").as_deref(),
            Some("2026-07-29")
        );
        assert_eq!(
            parse_catalog_date("10/2/2025").as_deref(),
            Some("2025-10-02")
        );
        assert_eq!(parse_catalog_date("n/a"), None);
        assert_eq!(
            version_from_title("Realtek Net Driver Update (10.79.50.1003)").as_deref(),
            Some("10.79.50.1003")
        );
        assert_eq!(
            version_from_title("Logitech - USB - 1.1.55.3120").as_deref(),
            Some("1.1.55.3120")
        );
        assert_eq!(version_from_title("Some driver 2024-05-01"), None);
        assert_eq!(
            decode_base64_hex("uoPHMW8/olgOeQByZx1AT8twVg9mzyuTTqeYuXtcRA4=").as_deref(),
            Some("ba83c7316f3fa2580e790072671d404fcb70560f66cf2b934ea798b97b5c440e")
        );
        assert_eq!(decode_base64_hex(""), None);
    }

    #[test]
    fn extracts_hardware_tokens() {
        assert_eq!(
            hardware_token(r"PCI\VEN_10EC&DEV_8168&SUBSYS_81681849&REV_15").as_deref(),
            Some("VEN_10EC&DEV_8168")
        );
        assert_eq!(
            hardware_token(r"USB\VID_046D&PID_C539&REV_0200").as_deref(),
            Some("VID_046D&PID_C539")
        );
        assert_eq!(
            hardware_token(r"HDAUDIO\FUNC_01&VEN_10EC&DEV_1220&SUBSYS_18492228&REV_1001")
                .as_deref(),
            Some("VEN_10EC&DEV_1220")
        );
        assert_eq!(
            hardware_token(r"ACPI\VEN_AMDI&DEV_0030").as_deref(),
            Some("VEN_AMDI&DEV_0030")
        );
        assert_eq!(hardware_token(r"ROOT\KDNIC\0000"), None);
        assert_eq!(hardware_token(r"PCI\VEN_10EC"), None);
    }

    #[test]
    fn matches_hardware_ids_at_boundaries() {
        assert!(hardware_id_matches(
            r"PCI\VEN_10EC&DEV_8168&SUBSYS_81681849&REV_15",
            r"pci\ven_10ec&dev_8168&subsys_81681849&rev_15"
        ));
        assert!(hardware_id_matches(
            r"PCI\VEN_10EC&DEV_8168&SUBSYS_81681849&REV_15",
            r"pci\ven_10ec&dev_8168"
        ));
        assert!(hardware_id_matches(
            r"PCI\VEN_10EC&DEV_8168",
            r"pci\ven_10ec&dev_8168&subsys_337517aa&rev_1b"
        ));
        assert!(!hardware_id_matches(
            r"PCI\VEN_10EC&DEV_8168&SUBSYS_11111111&REV_15",
            r"pci\ven_10ec&dev_8168&subsys_22222222&rev_15"
        ));
        assert!(!hardware_id_matches(
            r"PCI\VEN_10EC&DEV_816",
            r"pci\ven_10ec&dev_8168"
        ));
        assert!(!hardware_id_matches("", r"pci\ven_10ec"));
    }

    #[test]
    fn filters_products_by_windows_version() {
        let win11_24h2 = win11(26100, "24H2");
        let win11_25h2 = win11(26200, "25H2");
        let win11_26h2 = win11(26300, "26H2");
        let win10_22h2 = win10(19045, "22H2");
        let win10_1809 = win10(17763, "1809");

        let w11_22h2 = "Windows 11 Client, version 22H2 and later, Servicing Drivers, Windows 11 Client, version 22H2 and later, Upgrade & Servicing Drivers";
        let w11_24h2 = "Windows 11 Client, version 24H2 and later, Servicing Drivers, Windows 11 Client S, version 24H2 and later, Servicing Drivers";
        let w11_25h2 = "Windows 11 Client, version 25H2 and later, Servicing Drivers";
        let w11_26h1 = "Windows 11 Client, version 26H1 and later, Servicing Drivers";
        let w10_1809 = "Windows 10, version 1809 and later, Servicing Drivers, Windows 10 S, version 1809 and later, Servicing Drivers";
        let w10_vibranium = "Windows 10, Vibranium and later, Servicing Drivers, Windows 10 S, Vibranium and later, Servicing Drivers";
        let w10_anniversary = "Windows 10 Anniversary Update and Later Servicing Drivers";
        let w81 = "Windows 8.1 Drivers";

        assert!(product_applies(w11_22h2, &win11_24h2));
        assert!(product_applies(w11_24h2, &win11_24h2));
        assert!(!product_applies(w11_25h2, &win11_24h2));
        assert!(product_applies(w11_25h2, &win11_25h2));
        assert!(product_applies(w11_26h1, &win11_26h2));
        assert!(!product_applies(w11_26h1, &win11_25h2));
        assert!(!product_applies(w11_22h2, &win10_22h2));

        assert!(product_applies(w10_1809, &win10_1809));
        assert!(!product_applies(w10_1809, &win11_24h2));
        assert!(product_applies(w10_vibranium, &win10_22h2));
        assert!(!product_applies(w10_vibranium, &win10_1809));
        assert!(product_applies(w10_anniversary, &win10_1809));
        assert!(!product_applies(w10_1809, &win11_24h2));
        assert!(!product_applies(w81, &win10_22h2));

        // The catalog sometimes prints Windows 11 client entries without "11".
        assert!(product_applies(
            "Windows - Client, version 21H2 and later, Servicing Drivers",
            &win11(22621, "22H2")
        ));
        // Mixed product lists: the Windows 10 entry must not make the Windows 11 one apply wrongly.
        let mixed = format!("{w10_1809}, {w11_25h2}");
        assert!(product_applies(&mixed, &win10_22h2));
        assert!(product_applies(&mixed, &win11_26h2));
        assert!(!product_applies(&mixed, &win11_24h2));
    }

    #[test]
    fn ranks_applicable_entries_and_skips_non_drivers() {
        let os = win11(26100, "24H2");
        let products = "Windows 11 Client, version 22H2 and later, Servicing Drivers";
        let making =
            |id: &str, classification: &str, version: Option<&str>, date: &str| SearchEntry {
                update_id: id.to_string(),
                title: "Test Driver Update (1.0)".to_string(),
                products: products.to_string(),
                classification: classification.to_string(),
                last_updated: parse_catalog_date(date),
                version: version.map(str::to_string),
                size_bytes: None,
            };
        let entries = vec![
            making(
                "a",
                "Drivers (Networking)",
                Some("10.79.50.1003"),
                "10/2/2025",
            ),
            making(
                "b",
                "Drivers (Networking)",
                Some("10.74.1128.2024"),
                "11/27/2024",
            ),
            making("c", "Updates", Some("99.0.0.0"), "12/1/2026"),
            making("d", "Drivers (Networking)", None, "1/1/2026"),
            making("e", "Drivers (Networking)", Some("10.80.0.1"), "1/1/2026"),
            making("e", "Drivers (Networking)", Some("10.80.0.1"), "1/1/2026"),
        ];
        let ranked = applicable_entries(&entries, &os);
        let ids: Vec<&str> = ranked
            .iter()
            .map(|entry| entry.update_id.as_str())
            .collect();
        assert_eq!(ids, vec!["e", "a", "b"]);
    }

    #[test]
    fn details_must_match_hardware_and_x64() {
        let details = DetailsPage {
            hardware_ids: vec![r"usb\vid_046d&pid_c539".to_string()],
            architectures: vec!["AMD64".to_string(), "ARM64".to_string()],
            ..DetailsPage::default()
        };
        let ids = vec![r"USB\VID_046D&PID_C539&REV_0200".to_string()];
        assert!(details_match(&details, &ids));
        assert!(!details_match(
            &details,
            &[r"USB\VID_046D&PID_C53A".to_string()]
        ));

        let arm_only = DetailsPage {
            architectures: vec!["ARM64".to_string()],
            ..details.clone()
        };
        assert!(!details_match(&arm_only, &ids));
        let no_arch = DetailsPage {
            architectures: Vec::new(),
            ..details
        };
        assert!(details_match(&no_arch, &ids));
    }

    #[test]
    fn selects_candidates_not_covered_by_adapters() {
        let mut audio = device(
            "Realtek High Definition Audio",
            "MEDIA",
            Vendor::Other,
            "Realtek Semiconductor Corp.",
            "6.0.9618.1",
            &[r"HDAUDIO\FUNC_01&VEN_10EC&DEV_1220&SUBSYS_18492228&REV_1001"],
        );
        audio.driver_date = Some("2026-03-14".into());
        let hw = hardware(vec![
            audio,
            device(
                "Realtek PCIe GbE Family Controller",
                "NET",
                Vendor::Other,
                "Realtek",
                "10.50.0.1",
                &[r"PCI\VEN_10EC&DEV_8168&SUBSYS_81681849&REV_15"],
            ),
            device(
                "Realtek PCIe GbE Family Controller",
                "NET",
                Vendor::Other,
                "Realtek",
                "10.60.0.1",
                &[r"PCI\VEN_10EC&DEV_8168&SUBSYS_81681849&REV_15"],
            ),
            // Generic Microsoft driver on third-party hardware is still checked.
            device(
                "High Definition Audio Device",
                "MEDIA",
                Vendor::Other,
                "Microsoft",
                "10.0.26100.1",
                &[r"HDAUDIO\FUNC_01&VEN_10EC&DEV_0897&SUBSYS_10431234&REV_1001"],
            ),
            // Dedicated adapters own these vendors.
            device(
                "NVIDIA GeForce GTX 1060",
                "DISPLAY",
                Vendor::Nvidia,
                "NVIDIA",
                "32.0.15.8278",
                &[r"PCI\VEN_10DE&DEV_1C03&SUBSYS_85AB1043&REV_A1"],
            ),
            device(
                "AMD PSP 11.0 Device",
                "SECURITYDEVICES",
                Vendor::Amd,
                "AMD",
                "5.53.0.0",
                &[r"PCI\VEN_1022&DEV_1486&SUBSYS_14861022&REV_00"],
            ),
            // Intel devices matched by the Intel DSA adapter are covered.
            device(
                "Intel(R) Wi-Fi 6E AX211",
                "NET",
                Vendor::Intel,
                "Intel Corporation",
                "23.60.1.2",
                &[r"PCI\VEN_8086&DEV_51F0&SUBSYS_00948086&REV_01"],
            ),
            // Intel LAN/ME are not in the DSA scope and go through the catalog.
            device(
                "Intel(R) Ethernet Connection I219-V",
                "NET",
                Vendor::Intel,
                "Intel",
                "12.19.2.1",
                &[r"PCI\VEN_8086&DEV_15BC&SUBSYS_86721043&REV_10"],
            ),
            // Pending Windows Update driver: already offered by WUA.
            device(
                "TP-Link Bluetooth USB Adapter",
                "BLUETOOTH",
                Vendor::Other,
                "TP-Link",
                "1.9.1038.3023",
                &[r"USB\VID_2357&PID_0604&REV_0200"],
            ),
            // Virtual/software devices and ids without a token are skipped.
            device(
                "Microsoft Kernel Debug Network Adapter",
                "NET",
                Vendor::Other,
                "Microsoft",
                "10.0.26100.1",
                &[r"ROOT\KDNIC\0000"],
            ),
            device(
                "PCI Express Root Port",
                "SYSTEM",
                Vendor::Other,
                "Microsoft",
                "10.0.26100.1",
                &[r"ACPI\PNP0C0F"],
            ),
        ]);
        let covered = vec![r"PCI\VEN_8086&DEV_51F0&SUBSYS_00948086&REV_01".to_string()];
        let pending = vec![r"USB\VID_2357&PID_0604".to_string()];
        let candidates = candidates(&hw, &covered, &pending);
        let tokens: Vec<&str> = candidates
            .iter()
            .map(|candidate| candidate.token.as_str())
            .collect();
        assert_eq!(
            tokens,
            vec![
                "VEN_10EC&DEV_0897",
                "VEN_10EC&DEV_1220",
                "VEN_10EC&DEV_8168",
                "VEN_8086&DEV_15BC",
            ]
        );
        let nic = candidates
            .iter()
            .find(|candidate| candidate.token == "VEN_10EC&DEV_8168")
            .unwrap();
        assert_eq!(nic.device_count, 2);
        assert_eq!(nic.installed_version.as_deref(), Some("10.60.0.1"));
        assert_eq!(nic.category, "network");
        assert_eq!(nic.name, "Realtek PCIe GbE Family Controller");
        let audio = candidates
            .iter()
            .find(|candidate| candidate.token == "VEN_10EC&DEV_1220")
            .unwrap();
        assert_eq!(audio.category, "audio");
        assert_eq!(audio.driver_date.as_deref(), Some("2026-03-14"));
        assert!(!audio.provider_is_microsoft);
        let generic_audio = candidates
            .iter()
            .find(|candidate| candidate.token == "VEN_10EC&DEV_0897")
            .unwrap();
        assert!(generic_audio.provider_is_microsoft);
        assert_eq!(item_id("VEN_10EC&DEV_8168"), "catalog:ven_10ec&dev_8168");
    }

    #[test]
    fn skips_generic_platform_tokens_and_adapter_vendors() {
        let hw = hardware(vec![
            device(
                "ACPI Power Button",
                "SYSTEM",
                Vendor::Other,
                "Microsoft",
                "10.0.26100.9974",
                &[r"ACPI\VEN_PNP&DEV_0C0C"],
            ),
            device(
                "ACPI Processor Container Device",
                "SYSTEM",
                Vendor::Other,
                "Microsoft",
                "10.0.26100.9974",
                &[r"ACPI\VEN_ACPI&DEV_0010"],
            ),
            device(
                "Trusted Platform Module 2.0",
                "SYSTEM",
                Vendor::Other,
                "Microsoft",
                "10.0.26100.10248",
                &[r"ACPI\VEN_MSFT&DEV_0101"],
            ),
            // AMD chipset / NVIDIA audio devices with generic Microsoft driver names still belong
            // to the dedicated adapters (raw vendor ids).
            device(
                "PCI standard host CPU bridge",
                "SYSTEM",
                Vendor::Other,
                "Microsoft",
                "10.0.26100.9974",
                &[r"PCI\VEN_1022&DEV_1440&SUBSYS_00000000&REV_00"],
            ),
            device(
                "High Definition Audio Controller",
                "SYSTEM",
                Vendor::Other,
                "Microsoft",
                "10.0.26100.10248",
                &[r"PCI\VEN_10DE&DEV_10F1&SUBSYS_00000000&REV_A1"],
            ),
            device(
                "Realtek High Definition Audio",
                "MEDIA",
                Vendor::Other,
                "Realtek Semiconductor Corp.",
                "6.0.9618.1",
                &[r"HDAUDIO\FUNC_01&VEN_10EC&DEV_1220&SUBSYS_18492228&REV_1001"],
            ),
            // Third-party USB device on the generic Microsoft driver: still checked.
            device(
                "USB Input Device",
                "HIDCLASS",
                Vendor::Other,
                "Microsoft",
                "10.0.26100.10248",
                &[r"USB\VID_1234&PID_5678&REV_0100"],
            ),
        ]);
        let candidates = candidates(&hw, &[], &[]);
        let tokens: Vec<&str> = candidates
            .iter()
            .map(|candidate| candidate.token.as_str())
            .collect();
        assert_eq!(tokens, vec!["VEN_10EC&DEV_1220", "VID_1234&PID_5678"]);
        assert!(!candidates[0].provider_is_microsoft);
        assert!(candidates[1].provider_is_microsoft);
    }

    #[test]
    fn offers_vendor_packages_over_windows_inbox_drivers() {
        // No installed version → always an update.
        assert!(should_offer("1.0.0.0", Some("Realtek"), None, true));
        // Numerically newer → update regardless of provider.
        assert!(should_offer(
            "10.79.50.1003",
            Some("Realtek"),
            Some("10.50.0.1"),
            false
        ));
        // Numerically older on a vendor driver → never a downgrade.
        assert!(!should_offer(
            "6.0.9618.1",
            Some("Realtek"),
            Some("6.0.9700.1"),
            false
        ));
        // Windows inbox driver (Microsoft, 10.0.x) on third-party hardware accepts a vendor
        // package with its own version scheme even when the number is lower.
        assert!(should_offer(
            "6.0.10023.1",
            Some("Realtek"),
            Some("10.0.26100.1"),
            true
        ));
        // The same vendor package is not offered when the installed driver is not Microsoft's.
        assert!(!should_offer(
            "6.0.10023.1",
            Some("Realtek"),
            Some("10.0.26100.1"),
            false
        ));
        // A Microsoft package is compared numerically only: no inbox downgrade, no equal offer.
        assert!(!should_offer(
            "10.0.26100.0",
            Some("Microsoft"),
            Some("10.0.26100.1"),
            true
        ));
        assert!(!should_offer(
            "10.0.26100.1",
            Some("Microsoft Corporation"),
            Some("10.0.26100.1"),
            true
        ));
        assert!(!should_offer(
            "10.0.26100.1",
            None,
            Some("10.0.26100.1"),
            true
        ));
        // The inbox fallback only applies to Windows inbox-style versions and known vendor providers.
        assert!(!should_offer(
            "6.0.10023.1",
            Some("Realtek"),
            Some("11.0.1.0"),
            true
        ));
        assert!(!should_offer(
            "6.0.10023.1",
            Some("Microsoft"),
            Some("10.0.26100.1"),
            true
        ));
        assert!(!should_offer(
            "6.0.10023.1",
            None,
            Some("10.0.26100.1"),
            true
        ));
    }

    #[test]
    fn parses_inf_version_hardware_ids_and_selects_the_matching_inf() {
        let inf_text = "\
[Version]
DriverVer=02/27/2026, 1.1.84.7627

[Manufacturer]
%Logitech%=Logitech, NTamd64

[Logitech.NTamd64]
%LS2RecvName%=LS2Recv, USB\\VID_046D&PID_C539  ; LIGHTSPEED Receiver
%OtherName%=Other, USB\\VID_046D&PID_C53A
";
        assert_eq!(parse_driver_ver(inf_text).as_deref(), Some("1.1.84.7627"));
        let ids = inf_hardware_ids(inf_text);
        assert_eq!(
            ids,
            vec![r"USB\VID_046D&PID_C539", r"USB\VID_046D&PID_C53A"]
        );
        let inf = parse_inf("logi_usb.inf", inf_text);
        let device_ids = vec![r"USB\VID_046D&PID_C539&REV_0200".to_string()];
        assert!(inf_matches(&inf, &device_ids, "1.1.84.7627"));
        assert!(!inf_matches(&inf, &device_ids, "1.1.85.0"));
        assert!(!inf_matches(
            &inf,
            &[r"USB\VID_046D&PID_C540".to_string()],
            "1.1.84.7627"
        ));

        let other = parse_inf(
            "other.inf",
            "[Version]\nDriverVer=01/01/2026, 1.0.0.0\n[Models]\n%x%=x, USB\\VID_046D&PID_C539\n",
        );
        let selected = select_inf(&[other, inf.clone()], &device_ids, "1.1.84.7600").unwrap();
        assert_eq!(selected.name, "logi_usb.inf");
        assert!(select_inf(&[parse_inf("bad.inf", "[Version]\n")], &device_ids, "1.0").is_none());
    }

    #[test]
    fn pnputil_arguments_are_exact() {
        let args = pnputil_add_driver_args(Path::new(r"C:\Drivyn\downloads\pkg\driver.inf"));
        assert_eq!(args[0], "/add-driver");
        assert_eq!(args[1], r"C:\Drivyn\downloads\pkg\driver.inf");
        assert_eq!(args[2], "/install");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "queries the live Microsoft Update Catalog"]
    fn live_catalog_checks_realtek_audio() {
        // One of the SUBSYS ids present in the current catalog Realtek audio package.
        let hw = hardware(vec![device(
            "Realtek High Definition Audio",
            "MEDIA",
            Vendor::Other,
            "Realtek Semiconductor Corp.",
            "6.0.9618.1",
            &[r"HDAUDIO\FUNC_01&VEN_10EC&DEV_1220&SUBSYS_155866A7&REV_1001"],
        )]);
        let http = Http::new().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let result = runtime
            .block_on(check(&hw, &[], &[], &http, None))
            .expect("catalog check");
        eprintln!(
            "live catalog check: {} offer(s), {} up-to-date, checked ids {:?}",
            result.offers.len(),
            result.up_to_date.len(),
            result.checked_hardware_ids
        );
        for offer in &result.offers {
            eprintln!(
                "  offer: {} {} -> {} ({:?})",
                offer.item.name,
                offer.item.installed_version.as_deref().unwrap_or("?"),
                offer.item.available_version,
                offer.item.release_date
            );
        }
        for item in &result.up_to_date {
            eprintln!(
                "  current: {} {} (latest {:?})",
                item.name,
                item.installed_version.as_deref().unwrap_or("?"),
                item.latest_version
            );
        }
        assert!(!result.checked_hardware_ids.is_empty());
        assert_eq!(result.offers.len(), 1, "expected a Realtek audio update");
        assert!(is_newer(
            &result.offers[0].item.available_version,
            "6.0.9618.1"
        ));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "queries WMI and the live Microsoft Update Catalog on this machine"]
    fn live_catalog_checks_this_machine() {
        let hw = hardware::detect().expect("WMI hardware detection");
        eprintln!("os: {:?}", current_os_target());
        let candidates = candidates(&hw, &[], &[]);
        for candidate in &candidates {
            eprintln!(
                "candidate: {} [{}] token={} installed={:?} devices={}",
                candidate.name,
                candidate.category,
                candidate.token,
                candidate.installed_version,
                candidate.device_count
            );
        }
        let http = Http::new().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let result = runtime
            .block_on(check(&hw, &[], &[], &http, None))
            .expect("catalog check");
        eprintln!("offers: {}", result.offers.len());
        for offer in &result.offers {
            eprintln!(
                "  OFFER: {} {} -> {} ({:?}) [{}]",
                offer.item.name,
                offer.item.installed_version.as_deref().unwrap_or("?"),
                offer.item.available_version,
                offer.item.release_date,
                offer.update_id
            );
        }
        eprintln!("up to date: {}", result.up_to_date.len());
        for item in &result.up_to_date {
            eprintln!(
                "  current: {} {} -> {:?} [{}]",
                item.name,
                item.installed_version.as_deref().unwrap_or("?"),
                item.latest_version,
                item.category
            );
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "downloads a package from the live Microsoft Update Catalog"]
    fn live_catalog_downloads_extracts_and_verifies_package() {
        let http = Http::new().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let download = runtime
            .block_on(resolve_download(
                "4c1ee655-40d5-4b65-8c5f-3ac93ee73750",
                &http,
            ))
            .expect("download info");
        let root = std::env::temp_dir().join(format!("drivyn-catalog-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let cab = root.join("pkg.cab");
        runtime
            .block_on(http.download_to_file(
                &download.url,
                DOWNLOAD_HOSTS,
                &cab,
                DownloadHeaders::default(),
                None,
                |_, _| {},
                |_| {},
            ))
            .expect("download");
        let dir = root.join("files");
        let ids = vec![r"USB\VID_046D&PID_C539&REV_0200".to_string()];
        let prepared =
            prepare_package(&cab, &dir, &download, &ids, "1.1.84.7627").expect("prepare package");
        assert!(prepared.inf_path.ends_with("logi_lamparray_usb.inf"));
        assert!(!prepared.cats.is_empty());
        let info = runtime
            .block_on(install::verify_any_authenticode(&prepared.cats[0]))
            .expect("signature");
        eprintln!(
            "live catalog package: {} signer {}",
            prepared.inf_path.display(),
            info.subject
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
