//! Filesystem locations. Everything machine-wide lives under `%ProgramData%\Drivyn`
//! (the app always runs elevated). `DRIVYN_DATA_DIR` overrides the root for development and tests.

use std::path::{Path, PathBuf};

pub const APP_DIR_NAME: &str = "Drivyn";
pub const LOG_FILE_NAME: &str = "drivyn.log";
pub const LOG_ROTATED_NAME: &str = "drivyn.log.1";
/// Size at which the log is rotated on startup.
pub const LOG_ROTATE_BYTES: u64 = 5 * 1024 * 1024;
/// How many driver backup snapshots are kept.
pub const BACKUPS_TO_KEEP: usize = 3;

pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("DRIVYN_DATA_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    let program_data = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    program_data.join(APP_DIR_NAME)
}

pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}

pub fn downloads_dir() -> PathBuf {
    data_dir().join("downloads")
}

pub fn backups_dir() -> PathBuf {
    data_dir().join("driver-backups")
}

pub fn ensure_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subdirectories_live_under_the_data_dir() {
        let root = data_dir();
        assert!(logs_dir().starts_with(&root));
        assert!(downloads_dir().starts_with(&root));
        assert!(backups_dir().starts_with(&root));
        assert_eq!(logs_dir().file_name().unwrap(), "logs");
        assert_eq!(downloads_dir().file_name().unwrap(), "downloads");
        assert_eq!(backups_dir().file_name().unwrap(), "driver-backups");
    }

    #[test]
    fn data_dir_ends_with_app_name_without_override() {
        // Note: tests run in parallel; only assert the suffix when no override is set.
        if std::env::var_os("DRIVYN_DATA_DIR").is_none() {
            assert_eq!(data_dir().file_name().unwrap(), APP_DIR_NAME);
        }
    }
}
