//! Driver backup snapshots: listing and restoring the exports created by `safety.rs`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;

use crate::decode;
use crate::errors::{AppError, AppResult, ErrorCode};
use crate::safety::{count_inf_files, is_backup_dir_name};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const OUTPUT_TAIL_CHARS: usize = 600;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupInfo {
    /// Snapshot directory name, e.g. `20261227-181332`.
    pub name: String,
    pub driver_count: usize,
    pub size_bytes: u64,
}

fn hidden_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.stdin(Stdio::null());
    cmd
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0;
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let child = entry.path();
        if child.is_dir() {
            total += dir_size(&child);
        } else if let Ok(meta) = entry.metadata() {
            total += meta.len();
        }
    }
    total
}

/// Lists valid backup snapshots, newest first. Other directories and missing roots are ignored.
pub fn list_backups(root: &Path) -> Vec<BackupInfo> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut backups: Vec<BackupInfo> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if !is_backup_dir_name(&name) {
                return None;
            }
            let path = entry.path();
            Some(BackupInfo {
                driver_count: count_inf_files(&path),
                size_bytes: dir_size(&path),
                name,
            })
        })
        .collect();
    backups.sort_by(|left, right| right.name.cmp(&left.name));
    backups
}

/// Resolves a snapshot name below `root`, rejecting anything that is not a backup directory name.
pub fn resolve_backup(root: &Path, name: &str) -> AppResult<PathBuf> {
    if !is_backup_dir_name(name) {
        return Err(AppError::with_detail(
            ErrorCode::DriverRestoreFailed,
            format!("invalid backup name: {name:?}"),
        ));
    }
    let dir = root.join(name);
    if !dir.is_dir() {
        return Err(AppError::with_detail(
            ErrorCode::DriverRestoreFailed,
            format!("backup not found: {}", dir.display()),
        ));
    }
    Ok(dir)
}

/// Arguments for `pnputil.exe /add-driver <dir>\*.inf /subdirs /install`.
pub fn restore_args(dir: &Path) -> Vec<OsString> {
    vec![
        OsString::from("/add-driver"),
        dir.join("*.inf").into_os_string(),
        OsString::from("/subdirs"),
        OsString::from("/install"),
    ]
}

fn output_tail(output: &std::process::Output) -> String {
    let text = format!(
        "{}\n{}",
        decode::decode_console_bytes(&output.stdout),
        decode::decode_console_bytes(&output.stderr)
    );
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= OUTPUT_TAIL_CHARS {
        trimmed.to_string()
    } else {
        trimmed.chars().skip(count - OUTPUT_TAIL_CHARS).collect()
    }
}

/// Re-installs all driver packages from the named backup snapshot with `pnputil`.
pub fn restore_backup(root: &Path, name: &str) -> AppResult<()> {
    let dir = resolve_backup(root, name)?;
    tracing::info!(target: "safety", "restoring drivers from {}", dir.display());
    let output = hidden_command("pnputil.exe")
        .args(restore_args(&dir))
        .output()
        .map_err(|err| {
            AppError::with_detail(
                ErrorCode::DriverRestoreFailed,
                format!("cannot start pnputil: {err}"),
            )
        })?;
    if output.status.success() {
        tracing::info!(target: "safety", "restored drivers from backup {name}");
        Ok(())
    } else {
        Err(AppError::with_detail(
            ErrorCode::DriverRestoreFailed,
            format!(
                "pnputil exit code {:?}: {}",
                output.status.code(),
                output_tail(&output)
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_only_valid_backup_directories_newest_first() {
        let root = std::env::temp_dir().join(format!("drivyn-list-backups-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for name in ["20260101-000000", "20260301-120000", "keep-me"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        std::fs::write(root.join("20260101-000000").join("a.inf"), b"12345").unwrap();
        std::fs::write(root.join("20260101-000000").join("b.inf"), b"123").unwrap();
        std::fs::write(root.join("20260301-120000").join("c.inf"), b"1").unwrap();

        let backups = list_backups(&root);
        assert_eq!(
            backups.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(),
            vec!["20260301-120000", "20260101-000000"]
        );
        assert_eq!(backups[1].driver_count, 2);
        assert_eq!(backups[1].size_bytes, 8);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_root_has_no_backups() {
        let root = std::env::temp_dir().join("drivyn-no-such-backups-root");
        let _ = std::fs::remove_dir_all(&root);
        assert!(list_backups(&root).is_empty());
    }

    #[test]
    fn resolve_rejects_invalid_or_missing_names() {
        let root =
            std::env::temp_dir().join(format!("drivyn-resolve-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("20260101-000000")).unwrap();
        assert!(resolve_backup(&root, "20260101-000000").is_ok());
        for bad in [
            "../20260101-000000",
            "not-a-backup",
            "20260101-000000\\..",
            "20260102-000000",
        ] {
            let err = resolve_backup(&root, bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::DriverRestoreFailed, "{bad}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_arguments_are_exact() {
        let args = restore_args(Path::new(
            r"C:\Program Files\Drivyn\driver-backups\20261226-153000",
        ));
        assert_eq!(args[0], "/add-driver");
        assert_eq!(
            args[1],
            r"C:\Program Files\Drivyn\driver-backups\20261226-153000\*.inf"
        );
        assert_eq!(args[2], "/subdirs");
        assert_eq!(args[3], "/install");
    }
}
