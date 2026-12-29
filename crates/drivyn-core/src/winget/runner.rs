//! Locating and running `winget.exe`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::decode;
use crate::errors::{AppError, AppResult, ErrorCode};
use crate::winget::parse::{
    parse_installed_rows, parse_upgrade_rows, WingetInstalledRow, WingetRow,
};
use crate::winget::progress::{looks_like_progress, ProgressParser, WingetProgress};

/// Do not flash a console window when spawning console tools.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const SCAN_TIMEOUT: Duration = Duration::from_secs(180);
pub const SHOW_TIMEOUT: Duration = Duration::from_secs(30);
pub const UPGRADE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

// WinGet HRESULT codes, see doc/windows/package-manager/winget/returnCodes.md in microsoft/winget-cli.
pub const ERR_SHELLEXEC_INSTALL_FAILED: u32 = 0x8A15_0006;
pub const ERR_NO_APPLICATIONS_FOUND: u32 = 0x8A15_0014;
pub const ERR_UPDATE_NOT_APPLICABLE: u32 = 0x8A15_002B;
pub const ERR_UPGRADE_VERSION_NOT_NEWER: u32 = 0x8A15_004F;
pub const ERR_PACKAGE_IS_PINNED: u32 = 0x8A15_0068;
pub const ERR_BLOCKED_BY_POLICY: u32 = 0x8A15_003A;
pub const ERR_INSTALL_PACKAGE_IN_USE: u32 = 0x8A15_0101;
pub const ERR_INSTALL_FILE_IN_USE: u32 = 0x8A15_0103;
pub const ERR_INSTALL_DISK_FULL: u32 = 0x8A15_0105;
pub const ERR_INSTALL_NO_NETWORK: u32 = 0x8A15_0107;
pub const ERR_INSTALL_REBOOT_REQUIRED_TO_FINISH: u32 = 0x8A15_0109;
pub const ERR_INSTALL_REBOOT_REQUIRED_FOR_INSTALL: u32 = 0x8A15_010A;
pub const ERR_INSTALL_REBOOT_INITIATED: u32 = 0x8A15_010B;
pub const ERR_MSI_INSTALL_FAILED: u32 = 0x8A15_0049;
pub const ERR_INSTALL_BLOCKED_BY_POLICY: u32 = 0x8A15_010F;
pub const ERR_INSTALL_PACKAGE_IN_USE_BY_APPLICATION: u32 = 0x8A15_0111;
/// Winget refuses to upgrade a per-user package from an elevated (administrator) process.
pub const ERR_INSTALL_USER_SCOPE_ELEVATED: u32 = 0x8A15_007D;
pub const ERR_INSTALL_CUSTOM_ERROR: u32 = 0x8A15_0115;

/// Formats a winget exit code as the HRESULT hex string shown to the user (`0x8A150101`).
pub fn format_winget_code(code: i32) -> String {
    format!("0x{:08X}", code as u32)
}

/// Maps a failed winget exit code to a specific, translatable error code so the UI can explain
/// the cause (for example "the program is running") instead of only showing a number.
pub fn failure_code_for_exit(code: i32) -> ErrorCode {
    match code as u32 {
        ERR_INSTALL_PACKAGE_IN_USE
        | ERR_INSTALL_FILE_IN_USE
        | ERR_INSTALL_PACKAGE_IN_USE_BY_APPLICATION => ErrorCode::WingetPackageInUse,
        // Generic installer failures: winget prints the installer exit code and log path in the
        // output but cannot tell why the installer failed (e.g. an Inno Setup installer aborts
        // silently while the program is running). The UI message suggests closing the program.
        ERR_SHELLEXEC_INSTALL_FAILED | ERR_MSI_INSTALL_FAILED | ERR_INSTALL_CUSTOM_ERROR => {
            ErrorCode::WingetInstallerFailed
        }
        ERR_INSTALL_DISK_FULL => ErrorCode::WingetDiskFull,
        ERR_INSTALL_NO_NETWORK => ErrorCode::WingetNoNetwork,
        ERR_BLOCKED_BY_POLICY | ERR_INSTALL_BLOCKED_BY_POLICY => ErrorCode::WingetBlockedByPolicy,
        ERR_INSTALL_USER_SCOPE_ELEVATED => ErrorCode::WingetUserScope,
        ERR_INSTALL_REBOOT_REQUIRED_FOR_INSTALL => ErrorCode::WingetRebootBeforeInstall,
        _ => ErrorCode::WingetInstallFailed,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WingetExit {
    Success,
    Skipped,
    RebootRequired,
    Failed,
}

/// Maps a winget process exit code to an outcome. Exit codes are HRESULTs reported as `i32`.
pub fn classify_exit(code: Option<i32>) -> WingetExit {
    match code {
        Some(0) => WingetExit::Success,
        Some(code) => match code as u32 {
            ERR_UPDATE_NOT_APPLICABLE | ERR_UPGRADE_VERSION_NOT_NEWER | ERR_PACKAGE_IS_PINNED => {
                WingetExit::Skipped
            }
            ERR_INSTALL_REBOOT_REQUIRED_TO_FINISH | ERR_INSTALL_REBOOT_INITIATED => {
                WingetExit::RebootRequired
            }
            _ => WingetExit::Failed,
        },
        None => WingetExit::Failed,
    }
}

fn is_empty_result_code(code: Option<i32>) -> bool {
    match code {
        Some(0) => true,
        Some(code) => matches!(
            code as u32,
            ERR_NO_APPLICATIONS_FOUND | ERR_UPDATE_NOT_APPLICABLE
        ),
        None => false,
    }
}

/// Finds `winget.exe`: explicit override, the per-user WindowsApps alias, PATH, then the
/// DesktopAppInstaller package directory.
pub fn find_winget() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("DRIVYN_WINGET_PATH") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let alias = PathBuf::from(local).join(r"Microsoft\WindowsApps\winget.exe");
        if alias.is_file() {
            return Some(alias);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("winget.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Some(program_files) = std::env::var_os("ProgramFiles") {
        if let Ok(entries) = std::fs::read_dir(PathBuf::from(program_files).join("WindowsApps")) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("Microsoft.DesktopAppInstaller_")
                    && name.ends_with("_x64__8wekyb3d8bbwe")
                {
                    let candidate = entry.path().join("winget.exe");
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
    }
    None
}

fn base_command(winget: &Path) -> Command {
    let mut cmd = Command::new(winget);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.stdin(Stdio::null());
    cmd
}

/// Last `max_chars` characters worth of output lines, for error details.
pub fn tail(lines: &[String], max_chars: usize) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut total = 0usize;
    for line in lines.iter().rev() {
        let len = line.chars().count() + 1;
        if total + len > max_chars && !out.is_empty() {
            break;
        }
        out.push(line.as_str());
        total += len;
    }
    out.reverse();
    out.join("\n")
}

fn tail_of_text(text: &str, max_chars: usize) -> String {
    let lines: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    tail(&lines, max_chars)
}

struct CapturedOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

async fn run_capture(winget: &Path, args: &[&str], timeout: Duration) -> AppResult<CapturedOutput> {
    let mut cmd = base_command(winget);
    cmd.args(args);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| {
            AppError::with_detail(
                ErrorCode::WingetScanFailed,
                "winget did not respond in time",
            )
        })?
        .map_err(|err| AppError::with_detail(ErrorCode::WingetSpawnFailed, err.to_string()))?;
    Ok(CapturedOutput {
        code: output.status.code(),
        stdout: decode::decode_console_bytes(&output.stdout),
        stderr: decode::decode_console_bytes(&output.stderr),
    })
}

/// Runs `winget list --upgrade-available` and returns the upgradable packages.
pub async fn list_upgrades() -> AppResult<Vec<WingetRow>> {
    let winget = find_winget().ok_or_else(|| AppError::new(ErrorCode::WingetNotFound))?;
    tracing::info!(target: "winget", "listing upgrades with {}", winget.display());
    let out = run_capture(
        &winget,
        &[
            "list",
            "--upgrade-available",
            "--disable-interactivity",
            "--accept-source-agreements",
        ],
        SCAN_TIMEOUT,
    )
    .await?;
    if let Some(rows) = parse_upgrade_rows(&out.stdout) {
        tracing::info!(target: "winget", "winget reported {} upgradable package(s)", rows.len());
        return Ok(rows);
    }
    if is_empty_result_code(out.code) {
        tracing::info!(target: "winget", "winget reported no upgradable packages (code {:?})", out.code);
        return Ok(Vec::new());
    }
    let detail = tail_of_text(&format!("{}\n{}", out.stdout, out.stderr), 600);
    Err(AppError::with_detail(
        ErrorCode::WingetScanFailed,
        format!("winget exited with code {:?}: {detail}", out.code),
    ))
}

/// Runs `winget list` (the full installed-packages table) for the "up to date" inventory.
pub async fn list_installed() -> AppResult<Vec<WingetInstalledRow>> {
    let winget = find_winget().ok_or_else(|| AppError::new(ErrorCode::WingetNotFound))?;
    tracing::info!(target: "winget", "listing installed packages");
    let out = run_capture(
        &winget,
        &[
            "list",
            "--disable-interactivity",
            "--accept-source-agreements",
        ],
        SCAN_TIMEOUT,
    )
    .await?;
    if let Some(rows) = parse_installed_rows(&out.stdout) {
        tracing::info!(target: "winget", "winget listed {} installed package(s)", rows.len());
        return Ok(rows);
    }
    if is_empty_result_code(out.code) {
        return Ok(Vec::new());
    }
    let detail = tail_of_text(&format!("{}\n{}", out.stdout, out.stderr), 600);
    Err(AppError::with_detail(
        ErrorCode::WingetScanFailed,
        format!("winget list exited with code {:?}: {detail}", out.code),
    ))
}

/// Runs `winget show` for one package and returns its raw output (for publisher / release notes).
pub async fn show_package(package_id: &str) -> AppResult<String> {
    if package_id.trim().is_empty() || package_id.starts_with('-') {
        return Err(AppError::with_detail(
            ErrorCode::InvalidRequest,
            format!("invalid winget package id: {package_id:?}"),
        ));
    }
    let winget = find_winget().ok_or_else(|| AppError::new(ErrorCode::WingetNotFound))?;
    let out = run_capture(
        &winget,
        &[
            "show",
            "--id",
            package_id,
            "-e",
            "--source",
            "winget",
            "--disable-interactivity",
            "--accept-source-agreements",
        ],
        SHOW_TIMEOUT,
    )
    .await?;
    if out.code == Some(0) {
        Ok(out.stdout)
    } else {
        let detail = tail_of_text(&format!("{}\n{}", out.stdout, out.stderr), 400);
        Err(AppError::with_detail(
            ErrorCode::WingetScanFailed,
            format!("winget show exited with code {:?}: {detail}", out.code),
        ))
    }
}

fn emit_line(
    line: String,
    on_line: &(dyn Fn(String) + Send + Sync),
    on_progress: &(dyn Fn(WingetProgress) + Send + Sync),
    parser: &Mutex<ProgressParser>,
    collected: &Mutex<Vec<String>>,
) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let progress = parser.lock().ok().and_then(|mut guard| guard.feed(trimmed));
    if let Some(progress) = progress {
        on_progress(progress);
    }
    if looks_like_progress(trimmed) {
        return;
    }
    tracing::info!(target: "winget", "{}", trimmed);
    if let Ok(mut guard) = collected.lock() {
        if guard.len() < 400 {
            guard.push(trimmed.to_string());
        }
    }
    on_line(trimmed.to_string());
}

/// Reads a stream line by line, treating both `\n` and `\r` as line separators (winget rewrites
/// its progress bar in place with carriage returns) and reports progress updates.
async fn pump_lines<R: AsyncRead + Unpin>(
    reader: Option<R>,
    on_line: &(dyn Fn(String) + Send + Sync),
    on_progress: &(dyn Fn(WingetProgress) + Send + Sync),
    parser: &Mutex<ProgressParser>,
    collected: Arc<Mutex<Vec<String>>>,
) {
    let Some(mut reader) = reader else {
        return;
    };
    let mut chunk = [0u8; 4096];
    let mut line = Vec::new();
    loop {
        let read = match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        for &byte in &chunk[..read] {
            if byte == b'\n' || byte == b'\r' {
                if !line.is_empty() {
                    let bytes = std::mem::take(&mut line);
                    let text = decode::decode_console_bytes(&bytes);
                    emit_line(text, on_line, on_progress, parser, collected.as_ref());
                }
            } else {
                line.push(byte);
            }
        }
    }
    if !line.is_empty() {
        let text = decode::decode_console_bytes(&line);
        emit_line(text, on_line, on_progress, parser, collected.as_ref());
    }
}

/// Installer exit code reported by winget in its output, e.g. `Installer failed with exit code: 6`.
fn installer_exit_code(detail_tail: &str) -> Option<String> {
    detail_tail.lines().find_map(|line| {
        line.trim()
            .strip_prefix("Installer failed with exit code:")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    })
}

/// Builds the structured error for a failed `winget upgrade`. The localized messages interpolate
/// `{{code}}`: for installer failures this is the installer exit code when winget printed it,
/// otherwise the winget HRESULT in hex (or `"unknown"` when there is no exit code).
pub fn winget_failure_error(code: Option<i32>, detail_tail: &str) -> AppError {
    let (error_code, hex) = match code {
        Some(code) => (failure_code_for_exit(code), format_winget_code(code)),
        None => (ErrorCode::WingetInstallFailed, "unknown".to_string()),
    };
    let code_param = if error_code == ErrorCode::WingetInstallerFailed {
        installer_exit_code(detail_tail).unwrap_or_else(|| hex.clone())
    } else {
        hex.clone()
    };
    let detail = if detail_tail.is_empty() {
        format!("winget exited with {hex}")
    } else {
        format!("winget exited with {hex}: {detail_tail}")
    };
    AppError::with_detail(error_code, detail).param("code", code_param)
}

/// Runs `winget upgrade --id <package_id>` unattended. Output lines are streamed to `on_line`
/// and to the log, parsed download/verify/install progress is reported to `on_progress`.
/// Returns the classified outcome, or an error for a failed upgrade.
pub async fn upgrade_package(
    package_id: &str,
    on_line: &(dyn Fn(String) + Send + Sync),
    on_progress: &(dyn Fn(WingetProgress) + Send + Sync),
) -> AppResult<WingetExit> {
    if package_id.trim().is_empty() || package_id.starts_with('-') {
        return Err(AppError::with_detail(
            ErrorCode::InvalidRequest,
            format!("invalid winget package id: {package_id:?}"),
        ));
    }
    let winget = find_winget().ok_or_else(|| AppError::new(ErrorCode::WingetNotFound))?;
    let mut cmd = base_command(&winget);
    cmd.args([
        "upgrade",
        "--id",
        package_id,
        "-e",
        "--source",
        "winget",
        "--silent",
        "--accept-package-agreements",
        "--accept-source-agreements",
        "--disable-interactivity",
    ]);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    tracing::info!(target: "winget", "upgrading {package_id}");
    let mut child = cmd
        .spawn()
        .map_err(|err| AppError::with_detail(ErrorCode::WingetSpawnFailed, err.to_string()))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let collected = Arc::new(Mutex::new(Vec::new()));
    let parser = Mutex::new(ProgressParser::default());

    let result = tokio::time::timeout(UPGRADE_TIMEOUT, async {
        let (_, _, status) = tokio::join!(
            pump_lines(stdout, on_line, on_progress, &parser, collected.clone()),
            pump_lines(stderr, on_line, on_progress, &parser, collected.clone()),
            child.wait()
        );
        status
    })
    .await;

    match result {
        Err(_) => {
            let _ = child.kill().await;
            Err(AppError::with_detail(
                ErrorCode::WingetTimeout,
                "winget upgrade timed out",
            ))
        }
        Ok(Err(err)) => Err(AppError::with_detail(
            ErrorCode::WingetSpawnFailed,
            err.to_string(),
        )),
        Ok(Ok(status)) => {
            let code = status.code();
            let exit = classify_exit(code);
            if exit == WingetExit::Failed {
                let lines = collected.lock().map(|g| g.clone()).unwrap_or_default();
                let detail = tail(&lines, 1200);
                Err(winget_failure_error(code, &detail))
            } else {
                Ok(exit)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_success_and_skipped_codes() {
        assert_eq!(classify_exit(Some(0)), WingetExit::Success);
        assert_eq!(classify_exit(Some(-1978335189)), WingetExit::Skipped); // 0x8A15002B update not applicable
        assert_eq!(classify_exit(Some(-1978335153)), WingetExit::Skipped); // 0x8A15004F version not newer
        assert_eq!(classify_exit(Some(-1978335128)), WingetExit::Skipped); // 0x8A150068 pinned
    }

    #[test]
    fn classifies_reboot_codes_and_failures() {
        assert_eq!(classify_exit(Some(-1978334967)), WingetExit::RebootRequired); // 0x8A150109
        assert_eq!(classify_exit(Some(-1978334965)), WingetExit::RebootRequired); // 0x8A15010B
        assert_eq!(classify_exit(Some(-1978335231)), WingetExit::Failed); // internal error
        assert_eq!(classify_exit(Some(1)), WingetExit::Failed);
        assert_eq!(classify_exit(None), WingetExit::Failed);
    }

    #[test]
    fn empty_result_codes_cover_no_packages_and_success() {
        assert!(is_empty_result_code(Some(0)));
        assert!(is_empty_result_code(Some(-1978335212))); // 0x8A150014 no applications found
        assert!(!is_empty_result_code(Some(-1978335231)));
        assert!(!is_empty_result_code(None));
    }

    #[tokio::test]
    #[ignore = "runs winget on the host machine"]
    async fn live_scan_lists_upgrades() {
        let rows = list_upgrades().await.expect("winget scan should succeed");
        eprintln!("winget rows: {}", rows.len());
        for row in rows.iter().take(3) {
            eprintln!(
                "  {} | {} | {:?} -> {}",
                row.name, row.id, row.installed_version, row.available_version
            );
        }
        assert!(
            !rows.is_empty(),
            "the development machine has upgradable packages"
        );
    }

    #[test]
    fn maps_failed_exit_codes_to_specific_error_codes() {
        // 0x8A150101 package in use, 0x8A150103 file in use, 0x8A150111 in use by an application
        assert_eq!(
            failure_code_for_exit(-1978334975),
            ErrorCode::WingetPackageInUse
        );
        assert_eq!(
            failure_code_for_exit(-1978334973),
            ErrorCode::WingetPackageInUse
        );
        assert_eq!(
            failure_code_for_exit(-1978334959),
            ErrorCode::WingetPackageInUse
        );
        assert_eq!(
            failure_code_for_exit(-1978334971),
            ErrorCode::WingetDiskFull
        );
        assert_eq!(
            failure_code_for_exit(-1978334969),
            ErrorCode::WingetNoNetwork
        );
        assert_eq!(
            failure_code_for_exit(-1978334961),
            ErrorCode::WingetBlockedByPolicy
        );
        assert_eq!(
            failure_code_for_exit(-1978335174),
            ErrorCode::WingetBlockedByPolicy
        );
        assert_eq!(
            failure_code_for_exit(-1978334966),
            ErrorCode::WingetRebootBeforeInstall
        );
        // 0x8A150006 shell-exec installer failed, 0x8A150049 MSI install failed,
        // 0x8A150115 custom installer error: generic installer failures.
        for code in [
            ERR_SHELLEXEC_INSTALL_FAILED,
            ERR_MSI_INSTALL_FAILED,
            ERR_INSTALL_CUSTOM_ERROR,
        ] {
            assert_eq!(
                failure_code_for_exit(code as i32),
                ErrorCode::WingetInstallerFailed
            );
        }
        assert_eq!(
            failure_code_for_exit(-1978335226), // 0x8A150006
            ErrorCode::WingetInstallerFailed
        );
        assert_eq!(
            failure_code_for_exit(-1978335231),
            ErrorCode::WingetInstallFailed
        );
        assert_eq!(
            failure_code_for_exit(-1978335107), // 0x8A15007D
            ErrorCode::WingetUserScope
        );
        assert_eq!(failure_code_for_exit(5), ErrorCode::WingetInstallFailed);
        assert_eq!(format_winget_code(-1978334975), "0x8A150101");
        assert_eq!(format_winget_code(5), "0x00000005");
    }

    #[test]
    fn failure_error_always_carries_a_code_param() {
        // Known failure code: specific error code, hex code param and the winget output as detail.
        let err = winget_failure_error(Some(-1978334975), "Application is currently running");
        assert_eq!(err.code, ErrorCode::WingetPackageInUse);
        assert_eq!(
            err.params.get("code").map(String::as_str),
            Some("0x8A150101")
        );
        assert!(err.detail.as_deref().unwrap().contains("0x8A150101"));
        assert!(err
            .detail
            .as_deref()
            .unwrap()
            .contains("Application is currently running"));

        // Generic failure code: localized message interpolates {{code}} with the hex HRESULT.
        let generic = winget_failure_error(Some(5), "");
        assert_eq!(generic.code, ErrorCode::WingetInstallFailed);
        assert_eq!(
            generic.params.get("code").map(String::as_str),
            Some("0x00000005")
        );

        // Running program with an Inno Setup package: winget reports the generic installer
        // failure code and only the installer exit code and log path in the output.
        let installer = winget_failure_error(
            Some(-1978335226),
            "Found CrystalDiskInfo [CrystalDewWorld.CrystalDiskInfo] Version 9.9.6\n\
             Starting package install...\n\
             Installer failed with exit code: 1\n\
             Installer log is available at: C:\\Logs\\CrystalDiskInfo.log",
        );
        assert_eq!(installer.code, ErrorCode::WingetInstallerFailed);
        assert_eq!(installer.params.get("code").map(String::as_str), Some("1"));
        assert!(installer
            .detail
            .as_deref()
            .unwrap_or("")
            .contains("Installer failed with exit code: 1"));

        // Process without an exit code: the {{code}} placeholder must still be filled.
        let unknown = winget_failure_error(None, "terminated");
        assert_eq!(unknown.code, ErrorCode::WingetInstallFailed);
        assert_eq!(
            unknown.params.get("code").map(String::as_str),
            Some("unknown")
        );
        assert!(unknown.detail.as_deref().unwrap().contains("terminated"));
    }

    #[tokio::test]
    #[ignore = "runs winget on the host machine"]
    async fn live_installed_inventory_lists_winget_packages() {
        let rows = list_installed()
            .await
            .expect("installed list should succeed");
        let winget_rows = rows
            .iter()
            .filter(|row| {
                row.source
                    .as_deref()
                    .map(|source| source.eq_ignore_ascii_case("winget"))
                    .unwrap_or(false)
            })
            .count();
        eprintln!(
            "installed rows: {}, winget-source rows: {winget_rows}",
            rows.len()
        );
        assert!(winget_rows > 0);
    }

    #[test]
    fn tail_keeps_last_lines_within_budget() {
        let lines: Vec<String> = (1..=10).map(|i| format!("line {i}")).collect();
        assert_eq!(tail(&lines, 15), "line 9\nline 10");
        assert_eq!(tail(&lines, 14), "line 10");
        assert_eq!(tail(&lines, 1000), lines.join("\n"));
        assert_eq!(tail(&[], 100), "");
    }
}
