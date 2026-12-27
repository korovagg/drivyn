//! Software updates via the `winget` CLI.

pub mod parse;
pub mod runner;

use std::collections::HashSet;

use crate::errors::AppResult;
use crate::model::{InstallKind, ItemKind, Source, UpToDateItem, UpdateItem};
use parse::{WingetInstalledRow, WingetRow};

pub const ID_PREFIX: &str = "winget:";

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
            installed_version: row.installed_version,
            available_version: row.available_version,
            release_date: None,
            size_bytes: None,
            details_url: None,
            install_kind: InstallKind::Winget,
        })
        .collect()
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
        out.push(UpToDateItem {
            kind: ItemKind::Software,
            source: Source::Winget,
            category: "software".to_string(),
            name: row.name,
            latest_version: row.installed_version.clone(),
            installed_version: row.installed_version,
        });
    }
    out
}

/// Scans for software updates through winget. Available updates come from
/// `winget list --upgrade-available`; the current-packages inventory comes from `winget list`
/// and a failure of the second call never hides the available updates.
pub async fn check() -> AppResult<WingetScan> {
    let rows = runner::list_upgrades().await?;
    let items = rows_to_items(rows);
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
    let up_to_date = up_to_date_from_installed(installed, &update_ids);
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
}
