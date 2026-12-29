//! Single source of truth for user settings, stored next to the app data as `settings.json`.
//!
//! The Rust side owns the file so the tray-only background worker and the WebView UI always read
//! the same values. Older versions kept most settings in the WebView's `localStorage` and mirrored
//! a subset into `background.json`; [`load`] still reads that legacy file when `settings.json`
//! does not exist yet.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::errors::{AppError, AppResult, ErrorCode};
use crate::model::Source;

pub const SETTINGS_FILE: &str = "settings.json";
pub const LEGACY_BACKGROUND_FILE: &str = "background.json";

pub const SUPPORTED_LANGUAGES: &[&str] = &["en", "ru", "de", "fr", "es", "pl"];
pub const LANGUAGE_SETTINGS: &[&str] = &["auto", "en", "ru", "de", "fr", "es", "pl"];
pub const THEME_SETTINGS: &[&str] = &["system", "light", "dark"];
pub const BACKGROUND_INTERVAL_OPTIONS: [u32; 5] = [1, 3, 6, 12, 24];
pub const DEFAULT_BACKGROUND_INTERVAL_HOURS: u32 = 3;
pub const BACKUP_RETENTION_OPTIONS: [u32; 4] = [1, 3, 5, 10];
pub const DEFAULT_BACKUP_RETENTION: u32 = 3;

/// One ignored update version, keyed by item id and available version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IgnoredUpdate {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub version: String,
}

/// Source switches use snake_case keys (`windows_update`, `nvidia`, …) to match `Source` and the
/// frontend `SourceSettings` type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceSettings {
    #[serde(default = "default_true")]
    pub windows_update: bool,
    #[serde(default = "default_true")]
    pub nvidia: bool,
    #[serde(default = "default_true")]
    pub amd: bool,
    #[serde(default = "default_true")]
    pub intel: bool,
    #[serde(default = "default_true")]
    pub catalog: bool,
    #[serde(default = "default_true")]
    pub winget: bool,
}

fn default_true() -> bool {
    true
}

impl Default for SourceSettings {
    fn default() -> Self {
        Self {
            windows_update: true,
            nvidia: true,
            amd: true,
            intel: true,
            catalog: true,
            winget: true,
        }
    }
}

impl SourceSettings {
    pub fn is_enabled(&self, source: Source) -> bool {
        match source {
            Source::WindowsUpdate => self.windows_update,
            Source::Nvidia => self.nvidia,
            Source::Amd => self.amd,
            Source::Intel => self.intel,
            Source::Catalog => self.catalog,
            Source::Winget => self.winget,
        }
    }

    /// True when at least one driver source is enabled.
    pub fn any_driver(&self) -> bool {
        self.windows_update || self.nvidia || self.amd || self.intel || self.catalog
    }

    /// True when any source at all is enabled.
    pub fn any_enabled(&self) -> bool {
        self.any_driver() || self.winget
    }

    pub fn set(&mut self, source: Source, enabled: bool) {
        match source {
            Source::WindowsUpdate => self.windows_update = enabled,
            Source::Nvidia => self.nvidia = enabled,
            Source::Amd => self.amd = enabled,
            Source::Intel => self.intel = enabled,
            Source::Catalog => self.catalog = enabled,
            Source::Winget => self.winget = enabled,
        }
    }
}

/// All persisted user settings. Unknown or invalid values are normalized on load and save.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// `"auto"` or a supported language code.
    pub language: String,
    /// `"system"`, `"light"` or `"dark"`.
    pub theme: String,
    pub auto_scan: bool,
    pub auto_app_updates: bool,
    pub background_checks: bool,
    pub background_interval_hours: u32,
    pub start_minimized: bool,
    /// Opt-in automatic installation of winget program updates (drivers stay manual).
    pub auto_update_software: bool,
    /// Item ids (`winget:<PackageId>`) eligible for automatic updates. Empty means all programs;
    /// non-empty restricts automatic updates to the listed packages.
    pub auto_update_selected: Vec<String>,
    pub sources: SourceSettings,
    /// How many driver backup snapshots are kept.
    pub backup_retention: u32,
    pub ignored: Vec<IgnoredUpdate>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: "auto".to_string(),
            theme: "system".to_string(),
            auto_scan: true,
            auto_app_updates: true,
            background_checks: true,
            background_interval_hours: DEFAULT_BACKGROUND_INTERVAL_HOURS,
            start_minimized: true,
            auto_update_software: false,
            auto_update_selected: Vec::new(),
            sources: SourceSettings::default(),
            backup_retention: DEFAULT_BACKUP_RETENTION,
            ignored: Vec::new(),
        }
    }
}

/// Accepts only known language settings; anything else becomes `"auto"`.
pub fn normalize_language(value: &str) -> String {
    let normalized = value.trim().to_ascii_lowercase().replace('_', "-");
    if LANGUAGE_SETTINGS.contains(&normalized.as_str()) {
        return normalized;
    }
    let prefix = normalized.split('-').next().unwrap_or("");
    if SUPPORTED_LANGUAGES.contains(&prefix) {
        return prefix.to_string();
    }
    "auto".to_string()
}

/// Accepts only known theme settings; anything else becomes `"system"`.
pub fn normalize_theme(value: &str) -> String {
    let normalized = value.trim().to_ascii_lowercase();
    if THEME_SETTINGS.contains(&normalized.as_str()) {
        return normalized;
    }
    "system".to_string()
}

pub fn normalize_background_interval(value: u32) -> u32 {
    if BACKGROUND_INTERVAL_OPTIONS.contains(&value) {
        value
    } else {
        DEFAULT_BACKGROUND_INTERVAL_HOURS
    }
}

pub fn normalize_backup_retention(value: u32) -> u32 {
    if BACKUP_RETENTION_OPTIONS.contains(&value) {
        value
    } else {
        DEFAULT_BACKUP_RETENTION
    }
}

impl Settings {
    pub fn normalized(mut self) -> Self {
        self.language = normalize_language(&self.language);
        self.theme = normalize_theme(&self.theme);
        self.background_interval_hours =
            normalize_background_interval(self.background_interval_hours);
        self.backup_retention = normalize_backup_retention(self.backup_retention);

        let mut selected = Vec::new();
        let mut seen_selected = HashSet::new();
        for id in self.auto_update_selected.drain(..) {
            let id = id.trim().to_string();
            if !id.is_empty() && seen_selected.insert(id.clone()) {
                selected.push(id);
            }
        }
        self.auto_update_selected = selected;

        let mut ignored = Vec::new();
        let mut seen_ignored = HashSet::new();
        for mut entry in self.ignored.drain(..) {
            entry.id = entry.id.trim().to_string();
            entry.version = entry.version.trim().to_string();
            if entry.id.is_empty() || entry.version.is_empty() {
                continue;
            }
            if seen_ignored.insert(format!("{}@{}", entry.id, entry.version)) {
                ignored.push(entry);
            }
        }
        // Keep `name` filled for older entries that only stored id/version.
        for entry in &mut ignored {
            if entry.name.trim().is_empty() {
                entry.name = entry.id.clone();
            }
        }
        self.ignored = ignored;
        self
    }

    /// Language used for tray labels and notifications ("auto" resolves from Windows).
    pub fn effective_language(&self) -> String {
        resolve_language(&self.language)
    }

    /// True when `item` is in the ignored list for its available version.
    pub fn is_ignored(&self, id: &str, available_version: &str) -> bool {
        self.ignored
            .iter()
            .any(|entry| entry.id == id && entry.version == available_version)
    }
}

/// Resolves `"auto"` (or an empty value) to a supported language code from Windows.
pub fn resolve_language(setting: &str) -> String {
    let normalized = normalize_language(setting);
    if normalized == "auto" {
        system_language()
    } else {
        normalized
    }
}

/// Maps a Windows locale name (e.g. `de-DE`, `ru-RU`) to a supported language code.
pub fn language_from_locale(tag: &str) -> &'static str {
    let normalized = tag.trim().replace('_', "-").to_ascii_lowercase();
    let prefix = normalized.split('-').next().unwrap_or("");
    match prefix {
        "ru" => "ru",
        "de" => "de",
        "fr" => "fr",
        "es" => "es",
        "pl" => "pl",
        "en" => "en",
        _ => "en",
    }
}

#[cfg(windows)]
pub fn system_language() -> String {
    use windows::Win32::Globalization::GetUserDefaultLocaleName;

    let mut buffer = [0u16; 85];
    let length = unsafe { GetUserDefaultLocaleName(&mut buffer) };
    if length > 1 {
        let tag = String::from_utf16_lossy(&buffer[..(length as usize - 1)]);
        return language_from_locale(&tag).to_string();
    }
    "en".to_string()
}

#[cfg(not(windows))]
pub fn system_language() -> String {
    "en".to_string()
}

/// Loads settings from `settings.json`, falling back to the legacy `background.json`, then to
/// defaults. Invalid files are ignored (with a log line) instead of blocking the app.
pub fn load(root: &Path) -> Settings {
    let path = root.join(SETTINGS_FILE);
    match std::fs::read_to_string(&path) {
        // The installer pre-creates an empty `{}` file so the non-elevated UI has write access;
        // treat it like a missing file so the legacy `background.json` migration still works.
        Ok(raw) if raw.trim() != "{}" => match serde_json::from_str::<Settings>(&raw) {
            Ok(settings) => return settings.normalized(),
            Err(err) => tracing::warn!("invalid settings file {}: {err}", path.display()),
        },
        Ok(_) => {}
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!("cannot read {}: {err}", path.display());
        }
        Err(_) => {}
    }

    let legacy = root.join(LEGACY_BACKGROUND_FILE);
    if let Ok(raw) = std::fs::read_to_string(&legacy) {
        match serde_json::from_str::<Settings>(&raw) {
            Ok(settings) => {
                // The old background.json stored the already-resolved UI language ("en"/"ru"),
                // not the user's "auto" choice. Reset it to "auto"; the frontend one-time
                // localStorage migration restores an explicit language if one was saved there.
                let mut normalized = settings.normalized();
                normalized.language = "auto".to_string();
                return normalized;
            }
            Err(err) => tracing::warn!("invalid legacy {}: {err}", legacy.display()),
        }
    }
    Settings::default()
}

/// Writes a pretty-printed JSON file atomically when possible (temp file + rename), falling back
/// to an in-place write of the existing file.
///
/// The fallback matters for `C:\Program Files\Drivyn\settings.json` / `notifications.json`: the
/// installer grants Users write access to those existing files, but a non-elevated process may
/// not create a new temporary file next to them in Program Files.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            AppError::with_detail(
                ErrorCode::IoFailed,
                format!("cannot create {}: {err}", parent.display()),
            )
        })?;
    }
    let json = serde_json::to_string_pretty(value).map_err(|err| {
        AppError::with_detail(ErrorCode::IoFailed, format!("cannot serialize JSON: {err}"))
    })?;
    let content = format!("{json}\n");
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, &content).is_ok() {
        if std::fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        // Windows can refuse to replace an existing file depending on sharing flags; retry once
        // after removing the target.
        let _ = std::fs::remove_file(path);
        if std::fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&tmp);
    }
    std::fs::write(path, content).map_err(|err| {
        AppError::with_detail(
            ErrorCode::IoFailed,
            format!("cannot write {}: {err}", path.display()),
        )
    })
}

/// Normalizes and saves settings into `root/settings.json`, returning the normalized value.
pub fn save(root: &Path, settings: Settings) -> AppResult<Settings> {
    let settings = settings.normalized();
    write_json_atomic(&root.join(SETTINGS_FILE), &settings)?;
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(label: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "drivyn-settings-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn defaults_are_sane() {
        let settings = Settings::default();
        assert_eq!(settings.language, "auto");
        assert_eq!(settings.theme, "system");
        assert!(settings.auto_scan);
        assert!(settings.auto_app_updates);
        assert!(settings.background_checks);
        assert_eq!(settings.background_interval_hours, 3);
        assert!(settings.start_minimized);
        assert!(!settings.auto_update_software);
        assert!(settings.auto_update_selected.is_empty());
        assert!(settings.sources.any_driver());
        assert!(settings.sources.winget);
        assert_eq!(settings.backup_retention, 3);
        assert!(settings.ignored.is_empty());
    }

    #[test]
    fn normalizes_invalid_values_and_deduplicates_lists() {
        let raw = r#"{
            "language": "de-DE",
            "theme": "neon",
            "backgroundIntervalHours": 7,
            "backupRetention": 42,
            "autoUpdateSelected": [" winget:A ", "winget:A", "", "winget:B"],
            "ignored": [
                {"id": "winget:A", "version": "2.0"},
                {"id": "winget:A", "name": "A", "version": "2.0"},
                {"id": "", "version": "1.0"},
                {"id": "winget:B", "name": "B", "version": "1.0"}
            ],
            "sources": {"catalog": false}
        }"#;
        let settings: Settings = serde_json::from_str(raw).unwrap();
        let normalized = settings.normalized();
        assert_eq!(normalized.language, "de");
        assert_eq!(normalized.theme, "system");
        assert_eq!(normalized.background_interval_hours, 3);
        assert_eq!(normalized.backup_retention, 3);
        assert_eq!(
            normalized.auto_update_selected,
            vec!["winget:A", "winget:B"]
        );
        assert_eq!(normalized.ignored.len(), 2);
        assert_eq!(normalized.ignored[0].name, "winget:A");
        assert_eq!(normalized.ignored[1].name, "B");
        // Missing fields in the nested struct default to enabled, explicit false is respected.
        assert!(!normalized.sources.catalog);
        assert!(normalized.sources.windows_update);
        assert!(normalized.sources.winget);
        assert!(normalized.auto_scan);
    }

    #[test]
    fn resolves_locale_tags_and_language_settings() {
        assert_eq!(language_from_locale("ru-RU"), "ru");
        assert_eq!(language_from_locale("de_DE"), "de");
        assert_eq!(language_from_locale("fr-CA"), "fr");
        assert_eq!(language_from_locale("es-ES"), "es");
        assert_eq!(language_from_locale("pl-PL"), "pl");
        assert_eq!(language_from_locale("en-US"), "en");
        assert_eq!(language_from_locale("ja-JP"), "en");
        assert_eq!(language_from_locale(""), "en");
        assert_eq!(normalize_language("PL"), "pl");
        assert_eq!(normalize_language("pt-BR"), "auto");
        assert_eq!(normalize_language("garbage"), "auto");
        let settings = Settings {
            language: "fr".into(),
            ..Settings::default()
        };
        assert_eq!(settings.effective_language(), "fr");
    }

    #[test]
    fn loads_legacy_background_json_when_settings_file_is_missing() {
        let root = temp_root("legacy");
        let legacy = r#"{
            "language": "ru",
            "autoScan": false,
            "autoAppUpdates": false,
            "backgroundChecks": false,
            "backgroundIntervalHours": 12,
            "ignored": [{"id": "winget:A", "version": "2.0"}]
        }"#;
        std::fs::write(root.join(LEGACY_BACKGROUND_FILE), legacy).unwrap();
        let settings = load(&root);
        // The legacy file stored the resolved language; the frontend localStorage migration
        // restores an explicit choice, so the Rust fallback stays on "auto".
        assert_eq!(settings.language, "auto");
        assert!(!settings.auto_scan);
        assert!(!settings.auto_app_updates);
        assert!(!settings.background_checks);
        assert_eq!(settings.background_interval_hours, 12);
        assert_eq!(settings.ignored.len(), 1);
        assert_eq!(settings.ignored[0].id, "winget:A");
        assert_eq!(settings.ignored[0].name, "winget:A");
        // New fields keep their defaults.
        assert!(settings.sources.winget);
        assert_eq!(settings.backup_retention, 3);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn installer_placeholder_file_does_not_hide_legacy_settings() {
        let root = temp_root("placeholder");
        std::fs::write(root.join(SETTINGS_FILE), "{}\n").unwrap();
        std::fs::write(
            root.join(LEGACY_BACKGROUND_FILE),
            r#"{"language":"de","autoScan":false}"#,
        )
        .unwrap();
        let settings = load(&root);
        assert_eq!(settings.language, "auto");
        assert!(!settings.auto_scan);
        // Without a legacy file the placeholder simply yields defaults.
        std::fs::remove_file(root.join(LEGACY_BACKGROUND_FILE)).unwrap();
        assert_eq!(load(&root), Settings::default());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn saved_settings_win_over_legacy_and_survive_a_round_trip() {
        let root = temp_root("roundtrip");
        std::fs::write(root.join(LEGACY_BACKGROUND_FILE), r#"{"language":"ru"}"#).unwrap();
        let mut settings = Settings {
            language: "es".into(),
            theme: "dark".into(),
            auto_update_software: true,
            auto_update_selected: vec!["winget:A".into()],
            backup_retention: 5,
            ..Settings::default()
        };
        settings.sources.set(Source::Nvidia, false);
        settings.ignored.push(IgnoredUpdate {
            id: "winget:A".into(),
            name: "App".into(),
            version: "2.0".into(),
        });
        let saved = save(&root, settings.clone()).unwrap();
        assert_eq!(saved, settings);
        let loaded = load(&root);
        assert_eq!(loaded, settings);
        // Invalid settings.json falls back to the legacy file, then defaults.
        std::fs::write(root.join(SETTINGS_FILE), "not json").unwrap();
        let fallback = load(&root);
        assert_eq!(fallback.language, "auto");
        assert_eq!(fallback.theme, "system");
        std::fs::write(root.join(SETTINGS_FILE), "not json").unwrap();
        let _ = std::fs::remove_file(root.join(LEGACY_BACKGROUND_FILE));
        let defaults = load(&root);
        assert_eq!(defaults, Settings::default());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn source_keys_serialize_in_snake_case_like_the_frontend_expects() {
        let mut settings = Settings::default();
        settings.sources.set(Source::WindowsUpdate, false);
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(json["sources"]["windows_update"], false);
        assert_eq!(json["sources"]["nvidia"], true);
        assert!(json["sources"].get("windowsUpdate").is_none());
        let parsed: Settings = serde_json::from_value(json).unwrap();
        assert!(!parsed.sources.windows_update);
        assert!(parsed.sources.winget);
    }

    #[test]
    fn source_toggles_control_enabled_sources() {
        let mut sources = SourceSettings::default();
        assert!(sources.any_driver());
        assert!(sources.any_enabled());
        for source in [
            Source::WindowsUpdate,
            Source::Nvidia,
            Source::Amd,
            Source::Intel,
            Source::Catalog,
        ] {
            sources.set(source, false);
        }
        assert!(!sources.any_driver());
        assert!(sources.any_enabled());
        assert!(sources.is_enabled(Source::Winget));
        sources.set(Source::Winget, false);
        assert!(!sources.any_enabled());
        assert!(!sources.is_enabled(Source::Winget));
    }
}
