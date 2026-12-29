//! AMD driver updates (Radeon graphics and Ryzen chipset).
//!
//! AMD has no public driver API, so the latest versions are read from official amd.com pages.
//!
//! * Adrenalin: `https://www.amd.com/en/support/download/drivers.html` links the auto-detect
//!   installer `.../amd-software-adrenalin-edition-<version>-minimalsetup-...exe`.
//! * Chipset: chipset download pages link `.../amd_chipset_software_<version>.exe`. The chipset
//!   package is the same across chipsets of a platform, so the page is picked from the CPU:
//!   Ryzen 1000–5000 / Athlon → AM4 page (B550), Ryzen 7000/9000 → AM5 page (B650).
//!
//! Installed versions come from the registry (`RadeonSoftwareVersion`, and the uninstall entry
//! "AMD Chipset ..." `DisplayVersion`). When the installed version is unknown, no offer is made.

use regex::Regex;

use crate::errors::{AppError, AppResult, ErrorCode};
use crate::hardware::{Hardware, Vendor};
use crate::http::Http;
use crate::model::Source;
use crate::version::is_newer;

use super::{up_to_date_item, Offer, VendorCheck};

pub const ALLOWED_HOSTS: &[&str] = &["www.amd.com", "drivers.amd.com"];
pub const DRIVERS_PAGE_URL: &str = "https://www.amd.com/en/support/download/drivers.html";
/// Chipset page for AM4 platforms (Ryzen 1000–5000, Athlon): e.g. Ryzen 5 5600 / B550.
pub const AM4_CHIPSET_PAGE_URL: &str =
    "https://www.amd.com/en/support/downloads/drivers.html/chipsets/am4/b550.html";
/// Chipset page for AM5 platforms (Ryzen 7000/9000) and the fallback for unknown CPUs.
pub const AM5_CHIPSET_PAGE_URL: &str =
    "https://www.amd.com/en/support/downloads/drivers.html/chipsets/am5/b650.html";
/// Fallback chipset page when the CPU model cannot be mapped to a platform.
pub const CHIPSET_PAGE_URL: &str = AM5_CHIPSET_PAGE_URL;
const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;
/// amd.com sits behind bot protection: requests with the default `Drivyn/...` agent or a short
/// `Mozilla/5.0 ... Drivyn` agent hang until timeout and are reset (observed during development).
/// A Chrome-compatible agent with a trailing `Drivyn/<version>` token is accepted, so the pages
/// can be fetched while still identifying the client. Do not add anything after the version
/// token: a `(+https://…)` suffix was rejected again during testing.
pub const PAGE_USER_AGENT: &str = concat!(
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Drivyn/",
    env!("CARGO_PKG_VERSION")
);

/// Akamai (`drivers.amd.com`) redirects download requests to the "Download-Incomplete" FAQ page
/// unless a same-site `Referer` is sent: without it the CDN answers `302` to
/// `https://www.amd.com/en/resources/support-articles/faqs/Download-Incomplete.html`; with
/// `Referer: https://www.amd.com/` it serves the installer (`200 application/octet-stream`).
pub const DOWNLOAD_REFERER: &str = "https://www.amd.com/";

async fn fetch_page(http: &Http, url: &str) -> AppResult<String> {
    let bytes = http
        .get_bytes_cached_with_user_agent(url, ALLOWED_HOSTS, MAX_PAGE_BYTES, Some(PAGE_USER_AGENT))
        .await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Picks the AMD chipset download page that matches the installed CPU: Ryzen 1000–5000 and Athlon
/// (model numbers starting with 1–5) use the AM4 page, Ryzen 7000/9000 (7–9) the AM5 page.
/// Everything else (Threadripper, mobile-only names, unparseable strings) falls back to the AM5 page.
pub fn chipset_page_for_cpu(cpu_name: &str) -> &'static str {
    let lower = cpu_name.to_ascii_lowercase();
    if lower.contains("threadripper") {
        return CHIPSET_PAGE_URL;
    }
    let model = lower.split_whitespace().find_map(|token| {
        let digits: String = token.chars().take_while(|ch| ch.is_ascii_digit()).collect();
        if digits.len() >= 4 {
            digits.parse::<u32>().ok()
        } else {
            None
        }
    });
    match model.map(|model| model / 1000) {
        Some(1..=5) => AM4_CHIPSET_PAGE_URL,
        _ => CHIPSET_PAGE_URL,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmdRelease {
    pub version: String,
    pub download_url: String,
}

/// Finds the Adrenalin auto-detect installer link and version on the AMD drivers page.
pub fn parse_adrenalin_page(html: &str) -> Option<AmdRelease> {
    let re = Regex::new(
        r#"(?i)https://drivers\.amd\.com/[^"'\s\\]*amd-software-adrenalin-edition-(\d+(?:\.\d+)+)-minimalsetup[^"'\s\\]*\.exe"#,
    )
    .ok()?;
    let caps = re.captures(html)?;
    Some(AmdRelease {
        version: caps[1].to_string(),
        download_url: caps[0].to_string(),
    })
}

/// Finds the chipset package link and version on a chipset download page.
pub fn parse_chipset_page(html: &str) -> Option<AmdRelease> {
    let re = Regex::new(
        r#"(?i)https://drivers\.amd\.com/[^"'\s\\]*amd_chipset_software_(\d+(?:\.\d+)+)\.exe"#,
    )
    .ok()?;
    let caps = re.captures(html)?;
    Some(AmdRelease {
        version: caps[1].to_string(),
        download_url: caps[0].to_string(),
    })
}

const DISPLAY_CLASS_KEY: &str =
    r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";

/// Installed Adrenalin (Radeon Software) version from the registry, if present.
#[cfg(windows)]
pub fn installed_adrenalin_version() -> Option<String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    let hklm = winreg::RegKey::predef(HKEY_LOCAL_MACHINE);
    if let Ok(cn) = hklm.open_subkey_with_flags(r"SOFTWARE\AMD\CN", KEY_READ | KEY_WOW64_64KEY) {
        if let Ok(version) = cn.get_value::<String, _>("RadeonSoftwareVersion") {
            let version = version.trim().to_string();
            if !version.is_empty() {
                return Some(version);
            }
        }
    }
    if let Ok(class) = hklm.open_subkey_with_flags(DISPLAY_CLASS_KEY, KEY_READ | KEY_WOW64_64KEY) {
        for index in 0..32 {
            let subkey = format!("{index:04}");
            if let Ok(adapter) = class.open_subkey(&subkey) {
                if let Ok(version) = adapter.get_value::<String, _>("RadeonSoftwareVersion") {
                    let version = version.trim().to_string();
                    if !version.is_empty() {
                        return Some(version);
                    }
                }
            }
        }
    }
    None
}

#[cfg(not(windows))]
pub fn installed_adrenalin_version() -> Option<String> {
    None
}

/// Installed AMD chipset package version from the Apps & Features (uninstall) registry entries.
#[cfg(windows)]
pub fn installed_chipset_version() -> Option<String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY};
    let hklm = winreg::RegKey::predef(HKEY_LOCAL_MACHINE);
    let locations = [
        (
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            KEY_READ | KEY_WOW64_64KEY,
        ),
        (
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            KEY_READ | KEY_WOW64_32KEY,
        ),
        (
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
            KEY_READ | KEY_WOW64_64KEY,
        ),
    ];
    for (path, flags) in locations {
        let Ok(root) = hklm.open_subkey_with_flags(path, flags) else {
            continue;
        };
        for name in root.enum_keys().flatten() {
            let Ok(entry) = root.open_subkey(&name) else {
                continue;
            };
            let display: String = entry.get_value("DisplayName").unwrap_or_default();
            let lower = display.to_ascii_lowercase();
            if lower.contains("amd chipset") || lower.contains("amd_chipset") {
                if let Ok(version) = entry.get_value::<String, _>("DisplayVersion") {
                    let version = version.trim().to_string();
                    if version.chars().any(|c| c.is_ascii_digit()) {
                        return Some(version);
                    }
                }
            }
        }
    }
    None
}

#[cfg(not(windows))]
pub fn installed_chipset_version() -> Option<String> {
    None
}

/// Checks for AMD Radeon and AMD chipset updates applicable to this machine. Devices whose
/// installed version is already the newest are returned as "up to date" entries.
pub async fn check(hw: &Hardware, http: &Http) -> AppResult<VendorCheck> {
    let mut check = VendorCheck::default();

    if let Some(gpu) = hw.gpus_of(Vendor::Amd).next() {
        match installed_adrenalin_version() {
            Some(installed) => {
                let html = fetch_page(http, DRIVERS_PAGE_URL).await?;
                let release = parse_adrenalin_page(&html).ok_or_else(|| {
                    AppError::with_detail(
                        ErrorCode::VendorUnavailable,
                        "could not find the Adrenalin download link on amd.com",
                    )
                })?;
                if is_newer(&release.version, &installed) {
                    tracing::info!(target: "amd", "Adrenalin {} -> {} available", installed, release.version);
                    check.offers.push(Offer {
                        id: "amd:gpu".to_string(),
                        source: Source::Amd,
                        category: "gpu".to_string(),
                        name: gpu.name.clone(),
                        installed_version: installed,
                        available_version: release.version,
                        release_date: None,
                        size_bytes: None,
                        details_url: Some(DRIVERS_PAGE_URL.to_string()),
                        download_url: release.download_url,
                        sha1: None,
                        silent_args: None,
                        interactive: true,
                        vendor: Vendor::Amd,
                    });
                } else {
                    check.up_to_date.push(up_to_date_item(
                        Source::Amd,
                        "gpu",
                        &gpu.name,
                        &installed,
                        &release.version,
                        Some("amd:gpu"),
                        gpu.driver_date.clone(),
                    ));
                }
            }
            None => tracing::info!(
                target: "amd",
                "installed Adrenalin version is unknown for {}; skipping AMD GPU offer",
                gpu.name
            ),
        }
    }

    if hw.has_amd_platform() {
        if let Some(installed) = installed_chipset_version() {
            let page = chipset_page_for_cpu(&hw.cpu_name);
            let html = fetch_page(http, page).await?;
            let release = parse_chipset_page(&html).ok_or_else(|| {
                AppError::with_detail(
                    ErrorCode::VendorUnavailable,
                    "could not find the AMD chipset package link on amd.com",
                )
            })?;
            if is_newer(&release.version, &installed) {
                tracing::info!(target: "amd", "AMD Chipset Software {} -> {} available (page {page})", installed, release.version);
                check.offers.push(Offer {
                    id: "amd:chipset".to_string(),
                    source: Source::Amd,
                    category: "chipset".to_string(),
                    name: "AMD Chipset Software".to_string(),
                    installed_version: installed,
                    available_version: release.version,
                    release_date: None,
                    size_bytes: None,
                    details_url: Some(page.to_string()),
                    download_url: release.download_url,
                    sha1: None,
                    silent_args: None,
                    interactive: true,
                    vendor: Vendor::Amd,
                });
            } else {
                check.up_to_date.push(up_to_date_item(
                    Source::Amd,
                    "chipset",
                    "AMD Chipset Software",
                    &installed,
                    &release.version,
                    Some("amd:chipset"),
                    None,
                ));
            }
        } else {
            tracing::info!(target: "amd", "installed AMD chipset package not found in the registry; skipping chipset offer");
        }
    }

    Ok(check)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRIVERS_SNIPPET: &str = include_str!("../../tests/fixtures/amd-drivers-snippet.html");
    const CHIPSET_SNIPPET: &str = include_str!("../../tests/fixtures/amd-chipset-snippet.html");

    #[test]
    fn parses_adrenalin_link_from_amd_page_snippet() {
        let release = parse_adrenalin_page(DRIVERS_SNIPPET).expect("Adrenalin link");
        assert_eq!(release.version, "26.12.1");
        assert_eq!(
            release.download_url,
            "https://drivers.amd.com/drivers/installer/26.20/whql/amd-software-adrenalin-edition-26.12.1-minimalsetup-261214_web.exe"
        );
    }

    #[test]
    fn parses_chipset_link_from_amd_page_snippet() {
        let release = parse_chipset_page(CHIPSET_SNIPPET).expect("chipset link");
        assert_eq!(release.version, "8.11.26.148");
        assert_eq!(
            release.download_url,
            "https://drivers.amd.com/drivers/amd_chipset_software_8.11.26.148.exe"
        );
    }

    #[test]
    fn ignores_pages_without_the_expected_links() {
        assert!(parse_adrenalin_page("<html><body>Nothing here</body></html>").is_none());
        assert!(parse_chipset_page(
            "<a href=\"https://drivers.amd.com/drivers/autodetect.exe\">x</a>"
        )
        .is_none());
        // An http link or another host must not be accepted.
        assert!(parse_chipset_page(
            "http://drivers.amd.com/drivers/amd_chipset_software_1.2.3.4.exe"
        )
        .is_none());
        assert!(parse_chipset_page(
            "https://evil.example/drivers/amd_chipset_software_1.2.3.4.exe"
        )
        .is_none());
    }

    #[test]
    fn picks_the_chipset_page_for_the_cpu_platform() {
        // AM4: Ryzen 1000–5000 and Athlon.
        for cpu in [
            "AMD Ryzen 5 5600 6-Core Processor",
            "AMD Ryzen 5 5600G with Radeon Graphics",
            "AMD Ryzen 7 5800X3D 8-Core Processor",
            "AMD Ryzen 9 5950X 16-Core Processor",
            "AMD Ryzen 5 3600 6-Core Processor",
            "AMD Ryzen 7 2700X Eight-Core Processor",
            "AMD Ryzen 3 2200G with Radeon Vega Graphics",
            "AMD Athlon 3000G with Radeon Vega Graphics",
        ] {
            assert_eq!(chipset_page_for_cpu(cpu), AM4_CHIPSET_PAGE_URL, "{cpu}");
        }
        assert!(AM4_CHIPSET_PAGE_URL.contains("/chipsets/am4/b550.html"));

        // AM5: Ryzen 7000/9000.
        for cpu in [
            "AMD Ryzen 5 7600X 6-Core Processor",
            "AMD Ryzen 7 9800X3D 8-Core Processor",
            "AMD Ryzen 9 9950X3D 16-Core Processor",
            "AMD Ryzen 5 7500F 6-Core Processor",
        ] {
            assert_eq!(chipset_page_for_cpu(cpu), AM5_CHIPSET_PAGE_URL, "{cpu}");
        }
        assert!(AM5_CHIPSET_PAGE_URL.contains("/chipsets/am5/b650.html"));

        // Unknown / unparseable / Threadripper fall back to the canonical page.
        assert_eq!(
            chipset_page_for_cpu("AMD Ryzen Threadripper 7980X 64-Cores"),
            CHIPSET_PAGE_URL
        );
        assert_eq!(chipset_page_for_cpu("Some CPU"), CHIPSET_PAGE_URL);
        assert_eq!(chipset_page_for_cpu(""), CHIPSET_PAGE_URL);
    }

    #[test]
    fn version_comparison_matches_amd_numbering() {
        assert!(is_newer("26.12.1", "26.9.1"));
        assert!(is_newer("8.11.26.148", "8.09.28.1124"));
        assert!(!is_newer("8.11.26.148", "8.11.26.148"));
        assert!(!is_newer("26.12.1", "26.12.2"));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "reads the host registry"]
    fn live_registry_versions() {
        eprintln!(
            "installed Adrenalin: {:?}, installed chipset package: {:?}",
            installed_adrenalin_version(),
            installed_chipset_version()
        );
    }

    #[tokio::test]
    #[ignore = "queries live drivers.amd.com"]
    async fn live_chipset_download_requires_and_accepts_referer() {
        let client = reqwest::Client::builder()
            .user_agent(PAGE_USER_AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(25))
            .build()
            .expect("client");
        let url = "https://drivers.amd.com/drivers/amd_chipset_software_8.11.26.148.exe";

        let without = client
            .get(url)
            .send()
            .await
            .expect("request without referer");
        eprintln!(
            "without referer: {} location={:?}",
            without.status(),
            without.headers().get("location")
        );
        assert!(without.status().is_redirection());

        let with = client
            .get(url)
            .header(reqwest::header::REFERER, DOWNLOAD_REFERER)
            .header(reqwest::header::RANGE, "bytes=0-15")
            .send()
            .await
            .expect("request with referer");
        let content_type = with
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string();
        eprintln!(
            "with referer: {} content-type={content_type}",
            with.status()
        );
        assert!(with.status().is_success());
        assert!(content_type.starts_with("application/octet-stream"));
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "queries live amd.com and reads the host registry"]
    async fn live_check_reports_chipset_state_on_this_machine() {
        let hw = crate::hardware::detect().expect("WMI");
        let http = Http::new().expect("http");
        let check = check(&hw, &http).await.expect("amd check should succeed");
        eprintln!("amd live offers: {:?}", check.offers);
        eprintln!("amd live up to date: {:?}", check.up_to_date);
        if let Some(chipset) = check.offers.iter().find(|offer| offer.id == "amd:chipset") {
            // This development machine is a Ryzen 5 5600 (AM4): the details link must point to the AM4 page.
            assert_eq!(chipset.details_url.as_deref(), Some(AM4_CHIPSET_PAGE_URL));
        } else {
            // After installing 8.11.26.148 the chipset package is already current.
            assert!(
                check
                    .up_to_date
                    .iter()
                    .any(|item| item.name == "AMD Chipset Software"),
                "chipset must be either offered or listed as up to date"
            );
        }
    }
}
