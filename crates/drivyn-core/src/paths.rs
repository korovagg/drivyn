//! Filesystem locations. Everything Drivyn writes (logs, downloads, driver backups) lives in the
//! folder the program is installed in (`C:\Program Files\Drivyn\…` for the installed app), so no
//! data is scattered into `%ProgramData%`. `DRIVYN_DATA_DIR` overrides the root for development
//! and tests.

use std::path::{Path, PathBuf};

pub const LOG_FILE_NAME: &str = "drivyn.log";
pub const LOG_ROTATED_NAME: &str = "drivyn.log.1";
/// Size at which the log is rotated on startup.
pub const LOG_ROTATE_BYTES: u64 = 5 * 1024 * 1024;
/// How many driver backup snapshots are kept.
pub const BACKUPS_TO_KEEP: usize = 3;

/// The folder that contains the running executable (the installation folder).
pub fn exe_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.parent().map(Path::to_path_buf)
}

/// Root folder for logs, downloads and driver backups: the installation folder (next to the exe),
/// unless `DRIVYN_DATA_DIR` is set.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("DRIVYN_DATA_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    exe_dir().unwrap_or_else(|| PathBuf::from("."))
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

/// Writable per-user cache for HTTP metadata (ETag/Last-Modified bodies). It lives inside the
/// WebView2 profile folder so the uninstaller removes it together with the profile.
pub fn cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("DRIVYN_CACHE_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        if !local.is_empty() {
            return PathBuf::from(local)
                .join("win.korowin.drivyn")
                .join("cache");
        }
    }
    data_dir().join("cache")
}

/// Free bytes available to the current user on the volume that contains `path`.
#[cfg(windows)]
pub fn free_disk_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;

    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut probe = path.to_path_buf();
    while !probe.exists() {
        if !probe.pop() {
            break;
        }
    }
    let wide: Vec<u16> = probe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut available = 0u64;
    let result = unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut available),
            None::<*mut u64>,
            None::<*mut u64>,
        )
    };
    result.ok().map(|_| available)
}

#[cfg(not(windows))]
pub fn free_disk_space(_path: &Path) -> Option<u64> {
    None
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
    fn data_dir_defaults_to_the_folder_with_the_executable() {
        // Note: tests run in parallel; only assert the default when no override is set.
        if std::env::var_os("DRIVYN_DATA_DIR").is_none() {
            let expected = std::env::current_exe()
                .expect("current exe")
                .parent()
                .expect("exe parent")
                .to_path_buf();
            assert_eq!(data_dir(), expected);
            assert_eq!(exe_dir().as_deref(), Some(expected.as_path()));
        }
    }

    #[test]
    fn data_dir_contains_no_program_data_segment() {
        if std::env::var_os("DRIVYN_DATA_DIR").is_none() {
            let lower = data_dir().to_string_lossy().to_ascii_lowercase();
            assert!(
                !lower.contains("programdata"),
                "unexpected data dir: {lower}"
            );
        }
    }
}
