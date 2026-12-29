//! Safety steps that run before driver installs: export third-party driver packages with
//! `pnputil` and create a best-effort System Restore point with `Checkpoint-Computer`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use chrono::{DateTime, Local};

use crate::decode;
use crate::errors::{AppError, AppResult, ErrorCode};
use crate::model::SafetyReport;
use crate::paths;

pub const RESTORE_POINT_DESCRIPTION: &str = "Drivyn driver update";
pub const RESTORE_POINT_TYPE: &str = "MODIFY_SETTINGS";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const OUTPUT_TAIL_CHARS: usize = 500;

/// Outcome of the safety step together with the backup directory (if it succeeded).
#[derive(Debug)]
pub struct SafetyOutcome {
    pub report: SafetyReport,
    pub backup_dir: Option<PathBuf>,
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

fn tail_of(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_string();
    }
    trimmed.chars().skip(count - max_chars).collect::<String>()
}

fn combined_output(output: &std::process::Output) -> String {
    let stdout = decode::decode_console_bytes(&output.stdout);
    let stderr = decode::decode_console_bytes(&output.stderr);
    tail_of(&format!("{stdout}\n{stderr}"), OUTPUT_TAIL_CHARS)
}

/// Backup directory name for a point in time, e.g. `20261226-153000`.
pub fn backup_dir_name(now: DateTime<Local>) -> String {
    now.format("%Y%m%d-%H%M%S").to_string()
}

pub fn is_backup_dir_name(name: &str) -> bool {
    name.len() == 15
        && name.as_bytes()[8] == b'-'
        && name.chars().enumerate().all(|(index, ch)| {
            if index == 8 {
                ch == '-'
            } else {
                ch.is_ascii_digit()
            }
        })
}

/// Given existing backup directory names, returns the oldest ones to delete so that at most
/// `keep` snapshots remain. Timestamp names sort chronologically.
pub fn backups_to_prune(existing: &[String], keep: usize) -> Vec<String> {
    if existing.len() <= keep {
        return Vec::new();
    }
    let mut sorted = existing.to_vec();
    sorted.sort();
    sorted[..existing.len() - keep].to_vec()
}

/// Deletes the oldest backup snapshots beyond `keep`.
pub fn rotate_backups(root: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let names: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| is_backup_dir_name(name))
        .collect();
    for name in backups_to_prune(&names, keep) {
        let path = root.join(&name);
        if let Err(err) = std::fs::remove_dir_all(&path) {
            tracing::warn!(target: "safety", "could not prune old backup {}: {err}", path.display());
        }
    }
}

/// Counts `.inf` files below `dir` (driver packages exported by pnputil).
pub fn count_inf_files(dir: &Path) -> usize {
    let mut count = 0;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            count += count_inf_files(&path);
        } else if path
            .extension()
            .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("inf"))
            .unwrap_or(false)
        {
            count += 1;
        }
    }
    count
}

/// Arguments for `pnputil.exe /export-driver * <dest>`.
pub fn pnputil_export_args(dest: &Path) -> Vec<OsString> {
    vec![
        OsString::from("/export-driver"),
        OsString::from("*"),
        dest.as_os_str().to_os_string(),
    ]
}

/// PowerShell snippet for the restore point; single quotes in the description are escaped.
pub fn restore_point_script(description: &str) -> String {
    let escaped = description.replace('\'', "''");
    format!(
        "$ErrorActionPreference = 'Stop'; Checkpoint-Computer -Description '{escaped}' -RestorePointType {RESTORE_POINT_TYPE}"
    )
}

/// Exports all third-party driver packages into a timestamped directory and prunes old snapshots
/// so that at most `keep` remain.
pub fn backup_drivers(root: &Path, keep: usize) -> AppResult<(PathBuf, usize)> {
    paths::ensure_dir(root)?;
    let dir = root.join(backup_dir_name(Local::now()));
    paths::ensure_dir(&dir)?;

    tracing::info!(target: "safety", "exporting drivers to {}", dir.display());
    let output = hidden_command("pnputil.exe")
        .args(pnputil_export_args(&dir))
        .output()
        .map_err(|err| {
            AppError::with_detail(
                ErrorCode::PnputilFailed,
                format!("cannot start pnputil: {err}"),
            )
        })?;
    if !output.status.success() {
        let _ = std::fs::remove_dir_all(&dir);
        let detail = combined_output(&output);
        let mut err = AppError::with_detail(
            ErrorCode::PnputilFailed,
            format!("pnputil exit code {:?}: {detail}", output.status.code()),
        );
        if let Some(code) = output.status.code() {
            err = err.param("exited", code.to_string());
        }
        return Err(err);
    }
    let count = count_inf_files(&dir);
    rotate_backups(root, keep);
    tracing::info!(target: "safety", "exported {count} driver package(s) to {}", dir.display());
    Ok((dir, count))
}

/// Creates a System Restore point. Fails when System Protection is off or when a restore point
/// was already created in the last 24 hours; callers treat that as a warning.
pub fn create_restore_point() -> AppResult<()> {
    tracing::info!(target: "safety", "creating a System Restore point");
    let mut cmd = hidden_command("powershell.exe");
    cmd.env(
        "PSModulePath",
        crate::install::windows_powershell_module_path(),
    );
    let output = cmd
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            restore_point_script(RESTORE_POINT_DESCRIPTION).as_str(),
        ])
        .output()
        .map_err(|err| {
            AppError::with_detail(
                ErrorCode::RestorePointFailed,
                format!("cannot start PowerShell: {err}"),
            )
        })?;
    if output.status.success() {
        tracing::info!(target: "safety", "System Restore point created");
        Ok(())
    } else {
        let detail = combined_output(&output);
        Err(AppError::with_detail(
            ErrorCode::RestorePointFailed,
            format!(
                "Checkpoint-Computer exit code {:?}: {detail}",
                output.status.code()
            ),
        ))
    }
}

/// Runs the whole safety step with an explicit backup retention count.
pub fn run_with_retention(keep: usize) -> SafetyOutcome {
    let root = paths::backups_dir();
    let keep = keep.max(1);
    let (backup_dir, backup_error) = match backup_drivers(&root, keep) {
        Ok((dir, _count)) => (Some(dir), None),
        Err(err) => (None, Some(err)),
    };
    let restore_point_error = if backup_error.is_none() {
        create_restore_point().err()
    } else {
        None
    };
    if let Some(err) = &restore_point_error {
        tracing::warn!(target: "safety", "restore point was not created (continuing): {err}");
    }
    let report = SafetyReport {
        backup_dir: backup_dir
            .as_ref()
            .map(|dir| dir.to_string_lossy().into_owned()),
        backup_error,
        restore_point_error,
    };
    SafetyOutcome { report, backup_dir }
}

/// Runs the whole safety step: driver export, then (only if the export succeeded) a restore point.
/// The retention count comes from the user's settings (3 snapshots by default).
pub fn run() -> SafetyOutcome {
    let keep = crate::settings::load(&paths::data_dir())
        .backup_retention
        .max(1) as usize;
    run_with_retention(keep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_dir_names_sort_chronologically() {
        let a = backup_dir_name(
            DateTime::parse_from_rfc3339("2026-12-26T09:00:00+02:00")
                .unwrap()
                .with_timezone(&Local),
        );
        let b = backup_dir_name(
            DateTime::parse_from_rfc3339("2026-12-27T09:00:00+02:00")
                .unwrap()
                .with_timezone(&Local),
        );
        assert!(is_backup_dir_name(&a));
        assert!(is_backup_dir_name(&b));
        assert!(a < b);
        assert!(!is_backup_dir_name("not-a-backup"));
        assert!(!is_backup_dir_name("20261226-153000-extra"));
    }

    #[test]
    fn pruning_keeps_the_newest_snapshots() {
        let existing: Vec<String> = [
            "20260101-000000",
            "20260102-000000",
            "20260103-000000",
            "20260104-000000",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(backups_to_prune(&existing, 3), vec!["20260101-000000"]);
        assert_eq!(backups_to_prune(&existing, 4), Vec::<String>::new());
        assert_eq!(backups_to_prune(&existing, 0), existing);
    }

    #[test]
    fn rotate_backups_deletes_old_directories_only() {
        let root = std::env::temp_dir().join(format!("drivyn-backup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for name in [
            "20260101-000000",
            "20260102-000000",
            "20260103-000000",
            "20260104-000000",
            "keep-me",
        ] {
            std::fs::create_dir_all(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("x.inf"), b"x").unwrap();
        }
        rotate_backups(&root, 3);
        assert!(!root.join("20260101-000000").exists());
        assert!(root.join("20260102-000000").exists());
        assert!(root.join("20260104-000000").exists());
        assert!(root.join("keep-me").exists());
        // Three remaining snapshots plus the non-snapshot "keep-me" directory that is never pruned.
        assert_eq!(count_inf_files(&root), 4);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pnputil_arguments_are_exact() {
        let args = pnputil_export_args(Path::new(
            r"C:\Program Files\Drivyn\driver-backups\20261226-153000",
        ));
        assert_eq!(args[0], "/export-driver");
        assert_eq!(args[1], "*");
        assert_eq!(
            args[2],
            r"C:\Program Files\Drivyn\driver-backups\20261226-153000"
        );
    }

    #[test]
    fn restore_point_script_escapes_quotes() {
        let script = restore_point_script("Drivyn's update");
        assert!(script.contains("-Description 'Drivyn''s update'"));
        assert!(script.contains("-RestorePointType MODIFY_SETTINGS"));
        assert!(script.contains("$ErrorActionPreference = 'Stop'"));
    }
}
