//! Vendor driver adapters (NVIDIA, AMD, Intel).
//!
//! Each adapter checks only the hardware that is actually present and returns a [`VendorCheck`]:
//! [`Offer`]s with everything needed to download, verify and install a newer vendor package, and
//! [`UpToDateItem`] entries for devices whose installed driver is already the newest one. All
//! network failures are mapped to [`ErrorCode::VendorUnavailable`] so one broken vendor source
//! never breaks a scan.

pub mod amd;
pub mod intel;
pub mod nvidia;

use serde::{Deserialize, Serialize};

use crate::errors::{AppError, AppResult, ErrorCode};
use crate::hardware::{Hardware, Vendor};
use crate::http::Http;
use crate::model::{InstallKind, ItemKind, Source, UpToDateItem, UpdateItem};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub id: String,
    pub source: Source,
    pub category: String,
    pub name: String,
    pub installed_version: String,
    pub available_version: String,
    pub release_date: Option<String>,
    pub size_bytes: Option<u64>,
    pub details_url: Option<String>,
    pub download_url: String,
    pub sha1: Option<String>,
    /// Silent installer arguments. `None` means the vendor wizard is expected (interactive).
    pub silent_args: Option<Vec<String>>,
    pub interactive: bool,
    pub vendor: Vendor,
}

impl Offer {
    pub fn to_item(&self) -> UpdateItem {
        UpdateItem {
            id: self.id.clone(),
            kind: ItemKind::Driver,
            source: self.source,
            category: self.category.clone(),
            name: self.name.clone(),
            installed_version: Some(self.installed_version.clone()),
            available_version: self.available_version.clone(),
            release_date: self.release_date.clone(),
            size_bytes: self.size_bytes,
            details_url: self.details_url.clone(),
            install_kind: InstallKind::VendorInstaller {
                interactive: self.interactive,
            },
        }
    }
}

/// Result of one vendor adapter: available updates plus checked items that are already current.
#[derive(Debug, Default)]
pub struct VendorCheck {
    pub offers: Vec<Offer>,
    pub up_to_date: Vec<UpToDateItem>,
    /// Hardware ids of devices this adapter has already checked. The Microsoft Update Catalog
    /// adapter skips these devices so the same hardware is not offered twice.
    pub covered_hardware_ids: Vec<String>,
}

/// Builds an "up to date" entry for a driver device.
pub fn up_to_date_item(
    source: Source,
    category: &str,
    name: &str,
    installed_version: &str,
    latest_version: &str,
    item_id: Option<&str>,
    updated_at: Option<String>,
) -> UpToDateItem {
    UpToDateItem {
        kind: ItemKind::Driver,
        source,
        category: category.to_string(),
        name: name.to_string(),
        installed_version: Some(installed_version.to_string()),
        latest_version: Some(latest_version.to_string()),
        item_id: item_id.map(str::to_string),
        updated_at,
    }
}

/// Wraps any adapter failure into the user-facing "could not check this vendor" error while
/// keeping the technical detail for the log and the details line in the UI.
pub fn vendor_unavailable(err: AppError) -> AppError {
    let detail = err.detail.unwrap_or_else(|| format!("{:?}", err.code));
    AppError::with_detail(ErrorCode::VendorUnavailable, detail)
}

/// Vendor sources that have hardware to check on this machine.
pub fn relevant_sources(hw: &Hardware) -> Vec<Source> {
    let mut sources = Vec::new();
    if hw.has_gpu_of(Vendor::Nvidia) {
        sources.push(Source::Nvidia);
    }
    if hw.has_amd_platform() {
        sources.push(Source::Amd);
    }
    if hw.has_intel_platform() {
        sources.push(Source::Intel);
    }
    sources
}

/// Reads the currently installed version of a vendor item that can be checked from the registry
/// after its installer finished (AMD chipset and Adrenalin; the same values the scan compares
/// with). `None` for items without a post-install check.
pub fn installed_version_for_item(item_id: &str) -> Option<String> {
    match item_id {
        "amd:chipset" => amd::installed_chipset_version(),
        "amd:gpu" => amd::installed_adrenalin_version(),
        _ => None,
    }
}

/// Download host allowlist of a vendor adapter.
pub fn allowed_hosts(vendor: Vendor) -> &'static [&'static str] {
    match vendor {
        Vendor::Nvidia => nvidia::ALLOWED_HOSTS,
        Vendor::Amd => amd::ALLOWED_HOSTS,
        Vendor::Intel => intel::ALLOWED_HOSTS,
        Vendor::Other => &[],
    }
}

/// Runs the vendor adapters that are relevant for this machine. Each result carries the source
/// it belongs to so the orchestrator can report partial failures.
pub async fn check_all(hw: &Hardware, http: &Http) -> Vec<(Source, AppResult<VendorCheck>)> {
    let mut results = Vec::new();
    if hw.has_gpu_of(Vendor::Nvidia) {
        results.push((
            Source::Nvidia,
            nvidia::check(hw, http).await.map_err(vendor_unavailable),
        ));
    }
    if hw.has_amd_platform() {
        results.push((
            Source::Amd,
            amd::check(hw, http).await.map_err(vendor_unavailable),
        ));
    }
    if hw.has_intel_platform() {
        results.push((
            Source::Intel,
            intel::check(hw, http).await.map_err(vendor_unavailable),
        ));
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_install_check_is_only_defined_for_amd_items() {
        assert_eq!(installed_version_for_item("nvidia:gpu"), None);
        assert_eq!(installed_version_for_item("intel:932855"), None);
        assert_eq!(installed_version_for_item("amd:gpu"), {
            #[cfg(windows)]
            {
                amd::installed_adrenalin_version()
            }
            #[cfg(not(windows))]
            {
                None
            }
        });
    }
}
