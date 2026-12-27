//! Detection of a pending Windows restart.

pub const CBS_REBOOT_PENDING_KEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending";
pub const WU_REBOOT_REQUIRED_KEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired";
pub const SESSION_MANAGER_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager";
pub const PENDING_FILE_RENAMES_VALUE: &str = "PendingFileRenameOperations";

/// True when Windows has a pending restart (CBS, Windows Update or pending file renames).
#[cfg(windows)]
pub fn pending_reboot() -> bool {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    if hklm.open_subkey(CBS_REBOOT_PENDING_KEY).is_ok() {
        return true;
    }
    if hklm.open_subkey(WU_REBOOT_REQUIRED_KEY).is_ok() {
        return true;
    }
    if let Ok(key) = hklm.open_subkey(SESSION_MANAGER_KEY) {
        if let Ok(renames) = key.get_value::<Vec<String>, _>(PENDING_FILE_RENAMES_VALUE) {
            if renames.iter().any(|entry| !entry.is_empty()) {
                return true;
            }
        }
    }
    false
}

#[cfg(not(windows))]
pub fn pending_reboot() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_paths_are_well_formed() {
        for path in [
            CBS_REBOOT_PENDING_KEY,
            WU_REBOOT_REQUIRED_KEY,
            SESSION_MANAGER_KEY,
        ] {
            assert!(!path.starts_with(r"\"));
            assert!(path.starts_with("SOFTWARE\\") || path.starts_with("SYSTEM\\"));
        }
        assert_eq!(PENDING_FILE_RENAMES_VALUE, "PendingFileRenameOperations");
    }
}
