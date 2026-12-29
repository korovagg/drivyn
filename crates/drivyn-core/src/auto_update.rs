//! Selection rules for automatic software updates.
//!
//! Only winget programs are ever installed automatically; drivers always stay manual. The
//! `auto_update_selected` allowlist makes the feature opt-in per program when non-empty (an empty
//! list means "all programs", while ignored updates are always skipped).

use crate::model::{ItemKind, Source, UpdateItem};
use crate::settings::Settings;

/// True when `item` is a program that may be updated automatically under `settings`.
pub fn is_auto_update_eligible(item: &UpdateItem, settings: &Settings) -> bool {
    settings.auto_update_software
        && item.kind == ItemKind::Software
        && item.source == Source::Winget
        && !settings.is_ignored(&item.id, &item.available_version)
        && (settings.auto_update_selected.is_empty()
            || settings
                .auto_update_selected
                .iter()
                .any(|selected| selected == &item.id))
}

/// Returns ids of updates that should be installed automatically, preserving scan order.
pub fn eligible_auto_update_ids(items: &[UpdateItem], settings: &Settings) -> Vec<String> {
    items
        .iter()
        .filter(|item| is_auto_update_eligible(item, settings))
        .map(|item| item.id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::InstallKind;
    use crate::settings::IgnoredUpdate;

    fn item(id: &str, kind: ItemKind, source: Source, available: &str) -> UpdateItem {
        UpdateItem {
            id: id.to_string(),
            kind,
            source,
            category: if kind == ItemKind::Driver {
                "gpu".into()
            } else {
                "software".into()
            },
            name: id.to_string(),
            publisher: None,
            installed_version: Some("1.0".into()),
            available_version: available.to_string(),
            release_date: None,
            size_bytes: None,
            details_url: None,
            install_kind: if kind == ItemKind::Software {
                InstallKind::Winget
            } else {
                InstallKind::VendorInstaller { interactive: false }
            },
        }
    }

    #[test]
    fn disabled_by_default_and_never_includes_drivers() {
        let items = vec![
            item("winget:App.A", ItemKind::Software, Source::Winget, "2.0"),
            item("nvidia:gpu", ItemKind::Driver, Source::Nvidia, "2.0"),
        ];
        let mut settings = Settings::default();
        assert!(!settings.auto_update_software);
        assert!(eligible_auto_update_ids(&items, &settings).is_empty());

        settings.auto_update_software = true;
        assert_eq!(
            eligible_auto_update_ids(&items, &settings),
            vec!["winget:App.A".to_string()]
        );
        // Even a software-kind item from another source is not touched.
        let foreign = vec![item(
            "other:app",
            ItemKind::Software,
            Source::Catalog,
            "2.0",
        )];
        assert!(eligible_auto_update_ids(&foreign, &settings).is_empty());
    }

    #[test]
    fn respects_ignored_versions_and_selected_allowlist() {
        let items = vec![
            item("winget:App.A", ItemKind::Software, Source::Winget, "2.0"),
            item("winget:App.B", ItemKind::Software, Source::Winget, "3.0"),
            item("winget:App.C", ItemKind::Software, Source::Winget, "4.0"),
        ];
        let mut settings = Settings {
            auto_update_software: true,
            ..Settings::default()
        };
        settings.ignored.push(IgnoredUpdate {
            id: "winget:App.A".into(),
            name: "App A".into(),
            version: "2.0".into(),
        });
        assert_eq!(
            eligible_auto_update_ids(&items, &settings),
            vec!["winget:App.B".to_string(), "winget:App.C".to_string()]
        );

        // A non-empty allowlist restricts auto-updates to the listed packages.
        settings.auto_update_selected = vec!["winget:App.C".into()];
        assert_eq!(
            eligible_auto_update_ids(&items, &settings),
            vec!["winget:App.C".to_string()]
        );
        // An older ignored version does not hide a newer offered version.
        settings.auto_update_selected = vec!["winget:App.A".into()];
        settings.ignored[0].version = "1.5".into();
        assert_eq!(
            eligible_auto_update_ids(&items, &settings),
            vec!["winget:App.A".to_string()]
        );
    }
}
