//! Extra package context from `winget show` (publisher, homepage, release notes URL and release
//! date) used to show richer details in the update list.

use serde::{Deserialize, Serialize};

/// Optional details extracted from `winget show --id <PackageId> -e --source winget`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WingetDetails {
    pub publisher: Option<String>,
    pub homepage: Option<String>,
    pub release_notes_url: Option<String>,
    pub release_date: Option<String>,
}

impl WingetDetails {
    pub fn is_empty(&self) -> bool {
        self.publisher.is_none()
            && self.homepage.is_none()
            && self.release_notes_url.is_none()
            && self.release_date.is_none()
    }

    /// Best link for the row's "Details" action: release notes first, then homepage.
    pub fn details_url(&self) -> Option<&str> {
        self.release_notes_url
            .as_deref()
            .or(self.homepage.as_deref())
    }
}

/// Strips ANSI escape sequences winget may emit while running with or without console output.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if matches!(chars.peek(), Some('[')) {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn clean_value(raw: &str) -> Option<String> {
    // Winget may wrap long values onto the next line with indentation; keep the first line only
    // for URLs and simple fields.
    let value = raw.trim().trim_matches('"').trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn valid_https_url(value: &str) -> Option<String> {
    let url = url::Url::parse(value).ok()?;
    if url.scheme() != "https" || url.host_str().is_none() {
        return None;
    }
    Some(url.to_string())
}

fn is_publisher_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    lower == "publisher"
        || lower == "издатель"
        || lower == "herausgeber"
        || lower == "éditeur"
        || lower == "editeur"
        || lower == "editor"
        || lower == "wydawca"
}

fn is_release_notes_url_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    (lower.contains("release notes") && lower.contains("url"))
        || (lower.contains("заметок о выпуске") && lower.contains("url"))
        || (lower.contains("versionshinweise") && lower.contains("url"))
        || (lower.contains("notes de publication") && lower.contains("url"))
        || (lower.contains("notas de la versión") && lower.contains("url"))
        || (lower.contains("notas de la version") && lower.contains("url"))
        || (lower.contains("informacji o wersji") && lower.contains("url"))
}

fn is_homepage_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    matches!(
        lower.as_str(),
        "homepage"
            | "домашняя страница"
            | "page d'accueil"
            | "página principal"
            | "pagina principal"
            | "strona główna"
            | "strona glowna"
    )
}

fn is_release_date_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    matches!(
        lower.as_str(),
        "release date"
            | "дата выпуска"
            | "veröffentlichungsdatum"
            | "veroffentlichungsdatum"
            | "date de publication"
            | "fecha de publicación"
            | "fecha de publicacion"
            | "data wydania"
    )
}

/// Parses the output of `winget show`. Unknown fields and indented installer details are ignored.
pub fn parse_show_output(text: &str) -> WingetDetails {
    let cleaned = strip_ansi(text);
    let mut details = WingetDetails::default();
    for raw_line in cleaned.lines() {
        // `Release Date` is indented under the `Installer:` section in real `winget show`
        // output, so indentation is ignored; only known field labels are accepted.
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if is_publisher_key(key) {
            if details.publisher.is_none() {
                details.publisher = clean_value(value);
            }
        } else if is_release_notes_url_key(key) {
            if details.release_notes_url.is_none() {
                details.release_notes_url = valid_https_url(value);
            }
        } else if is_homepage_key(key) {
            if details.homepage.is_none() {
                details.homepage = valid_https_url(value);
            }
        } else if is_release_date_key(key) && details.release_date.is_none() {
            details.release_date = normalize_release_date(value);
        }
    }
    details
}

fn normalize_release_date(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    // ISO `YYYY-MM-DD`, optionally followed by time.
    if trimmed.len() >= 10 {
        let candidate = &trimmed[..10];
        let bytes = candidate.as_bytes();
        if bytes[4] == b'-'
            && bytes[7] == b'-'
            && bytes
                .iter()
                .enumerate()
                .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
        {
            return Some(candidate.to_string());
        }
    }
    None
}

/// True when `url` may be opened by the "Details" button (https, any host — winget manifests
/// usually point to the vendor's own release notes).
pub fn is_openable_details_url(url: &str) -> bool {
    match url::Url::parse(url) {
        Ok(parsed) => {
            parsed.scheme() == "https"
                && parsed.host_str().is_some_and(|host| !host.is_empty())
                && parsed.username().is_empty()
                && parsed.password().is_none()
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOW_EN: &str = "Found 7-Zip [7zip.7zip]\n\
Version: 26.06\n\
Publisher: Igor Pavlov\n\
Publisher Url: https://7-zip.org/\n\
Homepage: https://7-zip.org/download.html\n\
License: LGPL-2.1\n\
Release Notes:\n\
  - Improved support for split files\n\
Release Notes Url: https://github.com/ip7z/7zip/releases/tag/26.06\n\
Installer:\n\
  Installer Type: wix\n\
  Release Date: 2026-11-07\n";

    #[test]
    fn parses_english_winget_show_output() {
        let details = parse_show_output(SHOW_EN);
        assert_eq!(details.publisher.as_deref(), Some("Igor Pavlov"));
        assert_eq!(
            details.homepage.as_deref(),
            Some("https://7-zip.org/download.html")
        );
        assert_eq!(
            details.release_notes_url.as_deref(),
            Some("https://github.com/ip7z/7zip/releases/tag/26.06")
        );
        assert_eq!(details.release_date.as_deref(), Some("2026-11-07"));
        assert_eq!(
            details.details_url(),
            Some("https://github.com/ip7z/7zip/releases/tag/26.06")
        );
    }

    #[test]
    fn parses_localized_labels_ansi_and_fallbacks() {
        let text = "\x1b[1mFound App [Vendor.App]\x1b[0m\r\n\
Издатель: ООО Ромашка\r\n\
Домашняя страница: https://example.ru/app\r\n\
URL-адрес заметок о выпуске: http://insecure.example/notes\r\n\
Дата выпуска: 2026-05-01T00:00:00Z\r\n";
        let details = parse_show_output(text);
        assert_eq!(details.publisher.as_deref(), Some("ООО Ромашка"));
        assert_eq!(details.homepage.as_deref(), Some("https://example.ru/app"));
        // Non-https release notes are rejected, homepage is used as fallback.
        assert_eq!(details.release_notes_url, None);
        assert_eq!(details.details_url(), Some("https://example.ru/app"));
        assert_eq!(details.release_date.as_deref(), Some("2026-05-01"));
        let empty = parse_show_output("Found App\nVersion: 1.0\n");
        assert!(empty.is_empty());
    }

    #[test]
    fn details_urls_allow_any_https_host_but_no_credentials_or_other_schemes() {
        assert!(is_openable_details_url("https://example.com/notes"));
        assert!(!is_openable_details_url("http://example.com/notes"));
        assert!(!is_openable_details_url(
            "https://user:pass@example.com/notes"
        ));
        assert!(!is_openable_details_url("javascript:alert(1)"));
        assert!(!is_openable_details_url("not a url"));
        assert!(!is_openable_details_url(""));
    }
}
