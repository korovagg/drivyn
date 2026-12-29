//! Software updates via the `winget` CLI.

pub mod details;
pub mod parse;
pub mod progress;
pub mod runner;

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use futures_util::StreamExt;

use crate::errors::AppResult;
use crate::model::{InstallKind, ItemKind, Source, UpToDateItem, UpdateItem};
use details::WingetDetails;
use parse::{WingetInstalledRow, WingetRow};

pub const ID_PREFIX: &str = "winget:";

/// Index of packages installed in the current user scope (per-user registry entries). Winget
/// refuses to upgrade such packages from an elevated process, so Drivyn runs those upgrades in
/// the non-elevated UI process.
#[derive(Debug, Default)]
pub struct InstalledScopes {
    user_keys: Vec<String>,
    user_names: Vec<String>,
}

impl InstalledScopes {
    pub fn load() -> Self {
        load_installed_scopes()
    }

    pub fn is_user_scope(&self, package_id: &str, name: &str) -> bool {
        let id = package_id.trim().to_ascii_lowercase();
        if !id.is_empty()
            && self
                .user_keys
                .iter()
                .any(|key| key == &id || key.starts_with(&format!("{id}_")))
        {
            return true;
        }
        let name = normalize_display_name(name);
        !name.is_empty() && self.user_names.contains(&name)
    }
}

#[cfg(windows)]
fn load_installed_scopes() -> InstalledScopes {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let mut scopes = InstalledScopes::default();
    for path in [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    ] {
        let Ok(root) = hkcu.open_subkey_with_flags(path, KEY_READ) else {
            continue;
        };
        for key in root.enum_keys().flatten() {
            scopes.user_keys.push(key.to_lowercase());
            if let Ok(entry) = root.open_subkey(&key) {
                let display: String = entry.get_value("DisplayName").unwrap_or_default();
                let name = normalize_display_name(&display);
                if !name.is_empty() {
                    scopes.user_names.push(name);
                }
            }
        }
    }
    scopes
}

#[cfg(not(windows))]
fn load_installed_scopes() -> InstalledScopes {
    InstalledScopes::default()
}

/// Result of a winget scan: packages with an available upgrade and packages that are current.
#[derive(Debug, Default)]
pub struct WingetScan {
    pub items: Vec<UpdateItem>,
    pub up_to_date: Vec<UpToDateItem>,
}

/// Converts parsed winget rows into update items. Rows from sources other than `winget`
/// (for example `msstore`) are skipped because Drivyn upgrades only from the `winget` source.
pub fn rows_to_items(rows: Vec<WingetRow>) -> Vec<UpdateItem> {
    rows.into_iter()
        .filter(|row| {
            row.source
                .as_deref()
                .map(|source| source.eq_ignore_ascii_case("winget"))
                .unwrap_or(true)
        })
        .map(|row| UpdateItem {
            id: format!("{ID_PREFIX}{}", row.id),
            kind: ItemKind::Software,
            source: Source::Winget,
            category: "software".to_string(),
            name: row.name,
            publisher: None,
            installed_version: row.installed_version,
            available_version: row.available_version,
            release_date: None,
            size_bytes: None,
            details_url: None,
            install_kind: InstallKind::Winget,
        })
        .collect()
}

const DETAILS_CONCURRENCY: usize = 4;

fn details_cache() -> &'static Mutex<HashMap<String, WingetDetails>> {
    static CACHE: OnceLock<Mutex<HashMap<String, WingetDetails>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn fetch_package_details(package_id: &str, version: &str) -> Option<WingetDetails> {
    let key = format!("{package_id}@{version}");
    if let Ok(cache) = details_cache().lock() {
        if let Some(hit) = cache.get(&key) {
            return Some(hit.clone());
        }
    }
    let cache_file = crate::paths::cache_dir()
        .join("winget-details")
        .join(format!(
            "{}-{}.json",
            crate::install::sanitize_file_stem(package_id),
            crate::install::sanitize_file_stem(version)
        ));
    if let Ok(raw) = std::fs::read_to_string(&cache_file) {
        if let Ok(details) = serde_json::from_str::<WingetDetails>(&raw) {
            if !details.is_empty() {
                if let Ok(mut cache) = details_cache().lock() {
                    cache.insert(key, details.clone());
                }
                return Some(details);
            }
        }
    }
    let output = runner::show_package(package_id).await.ok()?;
    let details = details::parse_show_output(&output);
    if details.is_empty() {
        return None;
    }
    if let Err(err) =
        std::fs::create_dir_all(cache_file.parent().unwrap_or(&crate::paths::cache_dir()))
    {
        tracing::debug!(target: "winget", "cannot create winget details cache: {err}");
    } else if let Ok(json) = serde_json::to_string(&details) {
        if let Err(err) = std::fs::write(&cache_file, json) {
            tracing::debug!(target: "winget", "cannot write winget details cache: {err}");
        }
    }
    if let Ok(mut cache) = details_cache().lock() {
        cache.insert(key, details.clone());
    }
    Some(details)
}

/// Applies parsed `winget show` details to one update item.
pub fn apply_details_to_item(item: &mut UpdateItem, details: &WingetDetails) {
    if item.publisher.is_none() {
        item.publisher = details.publisher.clone();
    }
    if item.details_url.is_none() {
        item.details_url = details.details_url().map(str::to_string);
    }
    if item.release_date.is_none() {
        item.release_date = details.release_date.clone();
    }
}

/// Fetches publisher / release notes / release date for the given winget update items (bounded
/// concurrency). Failures are ignored so a slow or missing `winget show` never blocks a scan.
async fn enrich_with_details(items: &mut [UpdateItem]) {
    let targets: Vec<(usize, String, String)> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let package_id = package_id_from_item_id(&item.id)?.to_string();
            Some((index, package_id, item.available_version.clone()))
        })
        .collect();
    if targets.is_empty() {
        return;
    }
    let fut = targets
        .into_iter()
        .map(|(index, package_id, version)| async move {
            let details = fetch_package_details(&package_id, &version).await;
            (index, details)
        });
    let results: Vec<(usize, Option<WingetDetails>)> = futures_util::stream::iter(fut)
        .buffer_unordered(DETAILS_CONCURRENCY)
        .collect()
        .await;
    for (index, details) in results {
        if let (Some(item), Some(details)) = (items.get_mut(index), details) {
            apply_details_to_item(item, &details);
        }
    }
}

/// Extracts the winget package id from an item id (`winget:<PackageId>`).
pub fn package_id_from_item_id(item_id: &str) -> Option<&str> {
    item_id.strip_prefix(ID_PREFIX).filter(|id| !id.is_empty())
}

/// Builds the "up to date" list from the installed-packages inventory: only packages that come
/// from the `winget` source and are not part of the available-updates list. Packages from ARP /
/// MSIX / msstore sources are not managed by `winget upgrade --source winget` and are skipped.
pub fn up_to_date_from_installed(
    installed: Vec<WingetInstalledRow>,
    update_ids: &HashSet<String>,
) -> Vec<UpToDateItem> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for row in installed {
        let from_winget = row
            .source
            .as_deref()
            .map(|source| source.eq_ignore_ascii_case("winget"))
            .unwrap_or(false);
        if !from_winget || update_ids.contains(&row.id) || !seen.insert(row.id.clone()) {
            continue;
        }
        let item_id = format!("{ID_PREFIX}{}", row.id);
        out.push(UpToDateItem {
            kind: ItemKind::Software,
            source: Source::Winget,
            category: "software".to_string(),
            name: row.name,
            latest_version: row.installed_version.clone(),
            installed_version: row.installed_version,
            item_id: Some(item_id),
            updated_at: None,
        });
    }
    out
}

fn normalize_display_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Converts an uninstall-registry `InstallDate` (`YYYYMMDD`) to `YYYY-MM-DD`.
fn normalize_install_date(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() != 8 || !trimmed.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    let month: u32 = trimmed[4..6].parse().ok()?;
    let day: u32 = trimmed[6..8].parse().ok()?;
    if (1..=12).contains(&month) && (1..=31).contains(&day) {
        Some(format!(
            "{}-{}-{}",
            &trimmed[0..4],
            &trimmed[4..6],
            &trimmed[6..8]
        ))
    } else {
        None
    }
}

/// Reads `InstallDate` values from the Windows uninstall registry, keyed by normalized
/// `DisplayName`. Best effort: unreadable keys are skipped.
#[cfg(windows)]
fn installed_dates() -> HashMap<String, String> {
    use winreg::enums::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    };
    use winreg::RegKey;

    let uninstall = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    let mut out = HashMap::new();
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    for (path, flags) in [
        (uninstall, KEY_READ | KEY_WOW64_64KEY),
        (uninstall, KEY_READ | KEY_WOW64_32KEY),
        (
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
            KEY_READ | KEY_WOW64_64KEY,
        ),
    ] {
        let Ok(root) = hklm.open_subkey_with_flags(path, flags) else {
            continue;
        };
        collect_install_dates(&root, &mut out);
    }
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(root) = hkcu.open_subkey_with_flags(uninstall, KEY_READ) {
        collect_install_dates(&root, &mut out);
    }
    out
}

#[cfg(windows)]
fn collect_install_dates(root: &winreg::RegKey, out: &mut HashMap<String, String>) {
    for name in root.enum_keys().flatten() {
        let Ok(entry) = root.open_subkey(&name) else {
            continue;
        };
        let display: String = entry.get_value("DisplayName").unwrap_or_default();
        let key = normalize_display_name(&display);
        if key.is_empty() {
            continue;
        }
        let raw: String = entry.get_value("InstallDate").unwrap_or_default();
        let Some(date) = normalize_install_date(&raw) else {
            continue;
        };
        match out.get(&key) {
            Some(existing) if existing.as_str() >= date.as_str() => {}
            _ => {
                out.insert(key, date);
            }
        }
    }
}

#[cfg(not(windows))]
fn installed_dates() -> HashMap<String, String> {
    HashMap::new()
}

fn apply_install_dates_from(up_to_date: &mut [UpToDateItem], dates: &HashMap<String, String>) {
    for item in up_to_date.iter_mut() {
        if item.updated_at.is_some() {
            continue;
        }
        if let Some(date) = dates.get(&normalize_display_name(&item.name)) {
            item.updated_at = Some(date.clone());
        }
    }
}

/// Fills the date of winget packages that were installed outside Drivyn from the Windows
/// uninstall registry when an exact display-name match is available.
fn apply_install_dates(up_to_date: &mut [UpToDateItem]) {
    let dates = installed_dates();
    apply_install_dates_from(up_to_date, &dates);
}

/// Scans for software updates through winget. Available updates come from
/// `winget list --upgrade-available`; the current-packages inventory comes from `winget list`
/// and a failure of the second call never hides the available updates.
pub async fn check() -> AppResult<WingetScan> {
    let rows = runner::list_upgrades().await?;
    let mut items = rows_to_items(rows);
    enrich_with_details(&mut items).await;
    let update_ids: HashSet<String> = items
        .iter()
        .filter_map(|item| package_id_from_item_id(&item.id).map(str::to_string))
        .collect();

    let installed = match runner::list_installed().await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(target: "winget", "installed-packages inventory failed: {err}");
            Vec::new()
        }
    };
    let mut up_to_date = up_to_date_from_installed(installed, &update_ids);
    apply_install_dates(&mut up_to_date);
    Ok(WingetScan { items, up_to_date })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, id: &str, source: Option<&str>) -> WingetRow {
        WingetRow {
            name: name.to_string(),
            id: id.to_string(),
            installed_version: Some("1.0".into()),
            available_version: "2.0".into(),
            source: source.map(str::to_string),
        }
    }

    fn installed(
        name: &str,
        id: &str,
        version: Option<&str>,
        source: Option<&str>,
    ) -> WingetInstalledRow {
        WingetInstalledRow {
            name: name.to_string(),
            id: id.to_string(),
            installed_version: version.map(str::to_string),
            source: source.map(str::to_string),
        }
    }

    #[test]
    fn maps_rows_to_software_items() {
        let items = rows_to_items(vec![
            row("Mozilla Firefox", "Mozilla.Firefox", Some("winget")),
            row("Store App", "9ABC", Some("msstore")),
            row("No Source", "Vendor.App", None),
        ]);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "winget:Mozilla.Firefox");
        assert_eq!(items[0].kind, ItemKind::Software);
        assert_eq!(items[0].source, Source::Winget);
        assert_eq!(items[0].category, "software");
        assert_eq!(items[0].install_kind, InstallKind::Winget);
        assert_eq!(items[1].id, "winget:Vendor.App");
    }

    #[test]
    fn extracts_package_id_from_item_id() {
        assert_eq!(
            package_id_from_item_id("winget:Mozilla.Firefox"),
            Some("Mozilla.Firefox")
        );
        assert_eq!(package_id_from_item_id("winget:"), None);
        assert_eq!(package_id_from_item_id("wu:abc"), None);
    }

    #[test]
    fn up_to_date_list_keeps_only_current_winget_packages() {
        let update_ids: HashSet<String> = ["Google.Antigravity".to_string()].into_iter().collect();
        let installed_rows = vec![
            installed(
                "Antigravity",
                "Google.Antigravity",
                Some("2.42.0"),
                Some("winget"),
            ),
            installed(
                "WizTree v4.35",
                "AntibodySoftware.WizTree",
                Some("4.35"),
                Some("winget"),
            ),
            installed("Some ARP entry", r"ARP\Machine\X86\Tool", Some("1.0"), None),
            installed("Store App", "9ABC", Some("1.0"), Some("msstore")),
            installed(
                "WizTree duplicate",
                "AntibodySoftware.WizTree",
                Some("4.35"),
                Some("winget"),
            ),
            installed(
                "Unknown version app",
                "Vendor.Unknown",
                None,
                Some("winget"),
            ),
        ];
        let up_to_date = up_to_date_from_installed(installed_rows, &update_ids);
        let ids: Vec<&str> = up_to_date.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(ids, vec!["WizTree v4.35", "Unknown version app"]);
        assert_eq!(up_to_date[0].installed_version.as_deref(), Some("4.35"));
        assert_eq!(up_to_date[0].latest_version.as_deref(), Some("4.35"));
        assert_eq!(up_to_date[0].kind, ItemKind::Software);
        assert_eq!(up_to_date[0].source, Source::Winget);
        assert_eq!(up_to_date[1].installed_version, None);
    }

    #[test]
    #[ignore = "reads the host registry"]
    fn live_user_scope_index_detects_per_user_packages() {
        let scopes = InstalledScopes::load();
        assert!(scopes.is_user_scope("Gyan.FFmpeg", "FFmpeg"));
        assert!(scopes.is_user_scope("BurntSushi.ripgrep.MSVC", "RipGrep MSVC"));
        assert!(!scopes.is_user_scope("Some.Nonexistent.Package", "Nonexistent App"));
    }

    #[test]
    fn detects_user_scope_packages_by_registry_key_or_name() {
        let scopes = InstalledScopes {
            user_keys: vec!["burntsushi.ripgrep.msvc_microsoft.winget.source_8wekyb3d8bbwe".into()],
            user_names: vec![normalize_display_name("FFmpeg")],
        };
        assert!(scopes.is_user_scope("BurntSushi.ripgrep.MSVC", "RipGrep MSVC"));
        assert!(scopes.is_user_scope("Gyan.FFmpeg", "FFmpeg"));
        assert!(!scopes.is_user_scope("Mozilla.Firefox", "Mozilla Firefox"));
        assert!(!scopes.is_user_scope("BurntSushi.ripgrep", "RipGrep"));
    }

    #[test]
    fn normalizes_winget_install_dates() {
        assert_eq!(
            normalize_install_date("20261227"),
            Some("2026-12-27".to_string())
        );
        assert_eq!(
            normalize_install_date(" 20260105 "),
            Some("2026-01-05".to_string())
        );
        assert_eq!(normalize_install_date(""), None);
        assert_eq!(normalize_install_date("2026-12-27"), None);
        assert_eq!(normalize_install_date("20261301"), None);
        assert_eq!(normalize_install_date("20261232"), None);
    }

    #[test]
    fn fills_missing_update_dates_from_the_uninstall_registry_map() {
        let entry = |name: &str, updated_at: Option<&str>| UpToDateItem {
            kind: ItemKind::Software,
            source: Source::Winget,
            category: "software".to_string(),
            name: name.to_string(),
            installed_version: Some("1.0".into()),
            latest_version: Some("1.0".into()),
            item_id: None,
            updated_at: updated_at.map(str::to_string),
        };
        let mut items = vec![
            entry("WizTree v4.35", None),
            entry("Existing App", Some("2026-01-01")),
            entry("Unknown App", None),
        ];
        let mut dates = HashMap::new();
        dates.insert(
            normalize_display_name("WizTree v4.35"),
            "2026-12-27".to_string(),
        );
        dates.insert(
            normalize_display_name("Existing App"),
            "2026-05-05".to_string(),
        );
        apply_install_dates_from(&mut items, &dates);
        assert_eq!(items[0].updated_at.as_deref(), Some("2026-12-27"));
        assert_eq!(items[1].updated_at.as_deref(), Some("2026-01-01"));
        assert_eq!(items[2].updated_at, None);
    }
}
