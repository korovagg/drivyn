//! Downloading, checksum/signature verification and running vendor installers.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha1::{Digest, Sha1};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;

use crate::decode;
use crate::errors::{AppError, AppResult, ErrorCode};
use crate::hardware::Vendor;
use crate::version::satisfies_version;

pub const INSTALLER_TIMEOUT: Duration = Duration::from_secs(60 * 60);
pub const ERROR_SUCCESS_REBOOT_REQUIRED: i32 = 3010;
pub const ERROR_SUCCESS_REBOOT_INITIATED: i32 = 1641;
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const SIGNATURE_TIMEOUT: Duration = Duration::from_secs(90);
const OUTPUT_TAIL_CHARS: usize = 600;

/// File-system safe stem derived from an item id (`intel:932855` → `intel_932855`).
pub fn sanitize_file_stem(item_id: &str) -> String {
    let stem: String = item_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = stem.trim_matches('_');
    if trimmed.is_empty() {
        "installer".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Where a vendor installer for `item_id` is cached.
pub fn download_path(item_id: &str) -> PathBuf {
    crate::paths::downloads_dir().join(format!("{}.exe", sanitize_file_stem(item_id)))
}

/// Extra headroom required next to an advertised download size (extraction, temporary files).
pub const DOWNLOAD_SPACE_MARGIN_BYTES: u64 = 64 * 1024 * 1024;

/// Formats a byte count for error messages ("640 MB", "1.2 GB").
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.0} MB", value / MB)
    } else if value >= KB {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Fails with [`ErrorCode::InsufficientDiskSpace`] when the volume that contains `dir` cannot fit
/// a download of `size` plus [`DOWNLOAD_SPACE_MARGIN_BYTES`]. Unknown sizes are not checked.
pub fn ensure_disk_space(dir: &Path, size: Option<u64>) -> AppResult<()> {
    let Some(size) = size.filter(|size| *size > 0) else {
        return Ok(());
    };
    let required = size.saturating_add(DOWNLOAD_SPACE_MARGIN_BYTES);
    let Some(available) = crate::paths::free_disk_space(dir) else {
        return Ok(());
    };
    if available < required {
        return Err(AppError::with_detail(
            ErrorCode::InsufficientDiskSpace,
            format!(
                "need {} at {}, {} free",
                format_size(required),
                dir.display(),
                format_size(available)
            ),
        )
        .param("required", format_size(required))
        .param("available", format_size(available)));
    }
    Ok(())
}

/// Removes leftover files from `dir` (for example an interrupted download after a crash).
/// Returns the number of removed entries; missing directories are ignored.
pub fn cleanup_downloads_dir(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let result = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        match result {
            Ok(()) => removed += 1,
            Err(err) => tracing::warn!(
                target: "install",
                "could not remove leftover download {}: {err}",
                path.display()
            ),
        }
    }
    removed
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn sha1_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    to_hex(&hasher.finalize())
}

pub fn sha1_file_hex(path: &Path) -> AppResult<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|err| {
        AppError::with_detail(
            ErrorCode::DownloadFailed,
            format!("cannot open {}: {err}", path.display()),
        )
    })?;
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|err| AppError::with_detail(ErrorCode::DownloadFailed, err.to_string()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(to_hex(&hasher.finalize()))
}

/// Verifies the SHA-1 of a downloaded file against the checksum from the vendor feed.
pub fn verify_sha1(path: &Path, expected_hex: &str) -> AppResult<()> {
    let expected = expected_hex.trim();
    if expected.is_empty() {
        return Ok(());
    }
    let actual = sha1_file_hex(path)?;
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(AppError::with_detail(
            ErrorCode::ChecksumMismatch,
            format!("expected SHA-1 {expected}, got {actual}"),
        ))
    }
}

/// Exact organization / common names (`O` / `CN`) accepted as the signer of a vendor package.
/// Only full legal names are listed: substring aliases such as `AMD` or `Intel` would accept
/// unrelated certificates like `CN=Amdadul Karimov` or `CN=Intellex Systems LLC`.
pub fn vendor_signer_names(vendor: Vendor) -> &'static [&'static str] {
    match vendor {
        Vendor::Nvidia => &["NVIDIA Corporation"],
        Vendor::Amd => &["Advanced Micro Devices, Inc.", "Advanced Micro Devices"],
        Vendor::Intel => &["Intel Corporation"],
        Vendor::Other => &[],
    }
}

fn normalize_signer_name(value: &str) -> String {
    value
        .trim()
        .trim_end_matches('.')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn split_unescaped(input: &str, separator: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            current.push(ch);
            if let Some(next) = chars.next() {
                current.push(next);
            }
        } else if ch == separator {
            parts.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
    }
    parts.push(current);
    parts
}

fn unescape_dn_value(raw: &str) -> String {
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(trimmed);
    let mut out = String::new();
    let mut chars = unquoted.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Parses an X.500 distinguished name string as printed by .NET (`Subject`), e.g.
/// `CN=Intel Corporation, O=Intel Corporation, C=US` or `CN=Advanced Micro Devices\, Inc., …`.
/// Returns lower-cased `(attribute, value)` pairs; escaped separators (`\,`, `\+`, `\\`) and
/// multi-valued RDNs joined by `+` are handled.
pub fn parse_dn_attributes(subject: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for rdn in split_unescaped(subject, ',') {
        for raw_part in split_unescaped(&rdn, '+') {
            let Some((attribute, value)) = raw_part.split_once('=') else {
                continue;
            };
            let attribute = attribute.trim().to_ascii_lowercase();
            let value = unescape_dn_value(value);
            if !attribute.is_empty() && !value.trim().is_empty() {
                pairs.push((attribute, value));
            }
        }
    }
    pairs
}

/// True when the certificate subject's `CN` or `O` attribute exactly equals the vendor's legal
/// name (case-insensitive, ignoring a trailing dot). Substrings never match.
pub fn subject_matches_vendor(subject: &str, vendor: Vendor) -> bool {
    let accepted: Vec<String> = vendor_signer_names(vendor)
        .iter()
        .map(|name| normalize_signer_name(name))
        .collect();
    if accepted.is_empty() {
        return false;
    }
    parse_dn_attributes(subject)
        .into_iter()
        .any(|(attribute, value)| {
            matches!(attribute.as_str(), "cn" | "o")
                && accepted
                    .iter()
                    .any(|name| *name == normalize_signer_name(&value))
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureInfo {
    pub status: String,
    pub subject: String,
}

/// Parses the compact JSON printed by the PowerShell signature check.
pub fn parse_signature_json(text: &str) -> Option<SignatureInfo> {
    let value: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
    let status = value.get("status")?.as_str()?.to_string();
    let subject = value
        .get("subject")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Some(SignatureInfo { status, subject })
}

/// PowerShell snippet: checks the Authenticode signature of the file named by
/// `$env:DRIVYN_SIGNATURE_PATH` and prints `{status, subject}` as compact JSON.
pub fn signature_script() -> &'static str {
    "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $s = Get-AuthenticodeSignature -LiteralPath $env:DRIVYN_SIGNATURE_PATH; [pscustomobject]@{ status = [string]$s.Status; subject = if ($s.SignerCertificate) { $s.SignerCertificate.Subject } else { '' } } | ConvertTo-Json -Compress"
}

fn signature_detail(info: &SignatureInfo) -> String {
    format!(
        "status={}, subject={}",
        info.status,
        if info.subject.is_empty() {
            "<none>"
        } else {
            info.subject.as_str()
        }
    )
}

/// Module path for Windows PowerShell 5.1 helper processes. PowerShell 7 puts its own module
/// directories into `PSModulePath`, and Windows PowerShell 5.1 then fails to autoload
/// `Microsoft.PowerShell.Security` (`Get-AuthenticodeSignature`) when the app (or a test) is
/// started from a PowerShell 7 session.
pub(crate) fn windows_powershell_module_path() -> std::ffi::OsString {
    let system_root =
        std::env::var_os("SystemRoot").unwrap_or_else(|| std::ffi::OsString::from(r"C:\Windows"));
    let mut modules = std::path::PathBuf::from(system_root);
    modules.push(r"System32\WindowsPowerShell\v1.0\Modules");
    let mut out = modules.into_os_string();
    if let Some(program_files) = std::env::var_os("ProgramFiles") {
        let mut shared = std::path::PathBuf::from(program_files);
        shared.push(r"WindowsPowerShell\Modules");
        out.push(";");
        out.push(shared);
    }
    out
}

async fn signature_info(path: &Path) -> AppResult<SignatureInfo> {
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        signature_script(),
    ]);
    cmd.env("DRIVYN_SIGNATURE_PATH", path);
    cmd.env("PSModulePath", windows_powershell_module_path());
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let output = tokio::time::timeout(SIGNATURE_TIMEOUT, cmd.output())
        .await
        .map_err(|_| {
            AppError::with_detail(ErrorCode::SignatureInvalid, "signature check timed out")
        })?
        .map_err(|err| AppError::with_detail(ErrorCode::InstallerSpawnFailed, err.to_string()))?;
    let stdout = decode::decode_console_bytes(&output.stdout);
    parse_signature_json(&stdout).ok_or_else(|| {
        AppError::with_detail(
            ErrorCode::SignatureInvalid,
            format!("could not read signature status: {}", stdout.trim()),
        )
    })
}

/// Verifies that `path` has a valid Authenticode signature from the expected vendor.
pub async fn verify_authenticode(path: &Path, vendor: Vendor) -> AppResult<SignatureInfo> {
    let info = signature_info(path).await?;
    let detail = signature_detail(&info);
    if !info.status.eq_ignore_ascii_case("Valid") {
        return Err(AppError::with_detail(ErrorCode::SignatureInvalid, detail));
    }
    if !subject_matches_vendor(&info.subject, vendor) {
        return Err(AppError::with_detail(
            ErrorCode::SignatureInvalid,
            format!("unexpected signer: {detail}"),
        ));
    }
    Ok(info)
}

/// Verifies that `path` has a valid Authenticode signature from any trusted signer. Used for the
/// `.cat` files inside Microsoft-hosted catalog driver packages (usually signed by the Microsoft
/// Windows Hardware Compatibility Publisher).
pub async fn verify_any_authenticode(path: &Path) -> AppResult<SignatureInfo> {
    let info = signature_info(path).await?;
    if !info.status.eq_ignore_ascii_case("Valid") {
        return Err(AppError::with_detail(
            ErrorCode::SignatureInvalid,
            signature_detail(&info),
        ));
    }
    Ok(info)
}

/// Result of the installer executable finishing, after any processes it started also exited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallerRun {
    /// Exit code of the executable Drivyn started directly.
    pub exit_code: i32,
    /// True when processes started by the installer were still running after the launched
    /// executable exited and Drivyn waited for them. AMD's chipset installer is an NSIS wrapper
    /// that `Exec`s the real Qt installer and exits with code 2 while the real installer keeps
    /// running in the window it opened.
    pub waited_for_children: bool,
    /// Last stdout/stderr lines of the installer, for failure details.
    pub output_tail: String,
}

/// Outcome of a vendor installer after the optional post-install version check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstallerVerdict {
    pub reboot_required: bool,
    /// The launcher exit code was a failure code, but the update is confirmed to be installed.
    pub verified_after_failure: bool,
}

/// Maps installer exit codes: `Some(reboot_required)` for success, `None` for failure.
pub fn installer_exit_success(code: i32) -> Option<bool> {
    match code {
        0 => Some(false),
        ERROR_SUCCESS_REBOOT_REQUIRED | ERROR_SUCCESS_REBOOT_INITIATED => Some(true),
        _ => None,
    }
}

impl InstallerRun {
    /// Meaning of the direct exit code (`Some(reboot_required)` for success codes).
    pub fn direct_success(&self) -> Option<bool> {
        installer_exit_success(self.exit_code)
    }

    /// The `InstallerFailed` error describing the direct exit code and captured output.
    pub fn failure_error(&self) -> AppError {
        let suffix = if self.output_tail.is_empty() {
            String::new()
        } else {
            format!(": {}", self.output_tail)
        };
        AppError::with_detail(
            ErrorCode::InstallerFailed,
            format!(
                "exit code {} (0x{:08X}){suffix}",
                self.exit_code, self.exit_code as u32
            ),
        )
        .param("code", self.exit_code.to_string())
    }
}

fn update_not_applied_error(
    run: &InstallerRun,
    available_version: &str,
    installed_after: Option<&str>,
) -> AppError {
    let installed = installed_after.unwrap_or("unknown");
    AppError::with_detail(
        ErrorCode::UpdateNotApplied,
        format!(
            "installed version is {installed}, expected {available_version} (launcher exit code {})",
            run.exit_code
        ),
    )
    .param("installed", installed)
    .param("available", available_version)
}

/// Decides whether a vendor installer succeeded. `installed_after` is the version read from the
/// system after the installer finished (post-install check for AMD items) and `available_version`
/// is the offered version:
/// * `Some(installed)` that satisfies `available_version` → success, even when the launcher exit
///   code was a failure code (AMD's NSIS wrapper starts the Qt installer and exits with code 2);
/// * `Some(installed)` older than `available_version` → [`ErrorCode::UpdateNotApplied`] (the
///   wizard was cancelled or the installer finished without applying the update);
/// * `None` (no post-install check) → the exit code alone decides, as before.
pub fn resolve_installer_run(
    run: &InstallerRun,
    available_version: &str,
    installed_after: Option<&str>,
) -> Result<InstallerVerdict, AppError> {
    let applied = installed_after.map(|installed| satisfies_version(installed, available_version));
    match run.direct_success() {
        Some(reboot_required) => match applied {
            Some(false) => Err(update_not_applied_error(
                run,
                available_version,
                installed_after,
            )),
            _ => Ok(InstallerVerdict {
                reboot_required,
                verified_after_failure: false,
            }),
        },
        None => {
            if applied == Some(true) {
                Ok(InstallerVerdict {
                    reboot_required: false,
                    verified_after_failure: true,
                })
            } else if run.waited_for_children && applied == Some(false) {
                Err(update_not_applied_error(
                    run,
                    available_version,
                    installed_after,
                ))
            } else {
                Err(run.failure_error())
            }
        }
    }
}

fn tail(lines: &[String], max_chars: usize) -> String {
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

async fn pump_lines<R: AsyncRead + Unpin>(
    reader: Option<R>,
    on_line: &(dyn Fn(String) + Send + Sync),
    collected: Arc<Mutex<Vec<String>>>,
) {
    let Some(reader) = reader else {
        return;
    };
    let mut reader = BufReader::new(reader);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let text = decode::decode_console_bytes(&buf);
                let line = text.trim_end_matches(['\r', '\n']).to_string();
                if line.trim().is_empty() {
                    continue;
                }
                tracing::info!(target: "installer", "{}", line);
                if let Ok(mut guard) = collected.lock() {
                    if guard.len() < 400 {
                        guard.push(line.clone());
                    }
                }
                on_line(line);
            }
        }
    }
}

/// Windows job object that tracks the installer and every process it starts (children inherit
/// the job). This lets Drivyn wait for the real installer when the launcher that was started
/// exits early, and lets it terminate the whole installer tree on timeout.
#[cfg(windows)]
mod job {
    use std::ffi::c_void;
    use std::mem::size_of;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
        QueryInformationJobObject, TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    };

    pub struct JobObject {
        handle: HANDLE,
    }

    // The handle is a Win32 kernel handle; all methods are thread-safe kernel calls.
    unsafe impl Send for JobObject {}
    unsafe impl Sync for JobObject {}

    impl JobObject {
        pub fn new() -> Option<Self> {
            let handle = unsafe { CreateJobObjectW(None, PCWSTR::null()) }.ok()?;
            Some(Self { handle })
        }

        pub fn assign(&self, process: HANDLE) -> bool {
            unsafe { AssignProcessToJobObject(self.handle, process) }.is_ok()
        }

        pub fn active_processes(&self) -> Option<u32> {
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            unsafe {
                QueryInformationJobObject(
                    Some(self.handle),
                    JobObjectBasicAccountingInformation,
                    &mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION as *mut c_void,
                    size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    None,
                )
            }
            .ok()?;
            Some(info.ActiveProcesses)
        }

        pub fn terminate(&self) {
            let _ = unsafe { TerminateJobObject(self.handle, 1) };
        }
    }

    impl Drop for JobObject {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }
}

#[cfg(windows)]
fn attach_job(child: &tokio::process::Child) -> Option<job::JobObject> {
    use windows::Win32::Foundation::HANDLE;

    let job = job::JobObject::new()?;
    let Some(raw) = child.raw_handle() else {
        tracing::warn!(target: "installer", "cannot track installer processes: no process handle");
        return None;
    };
    if job.assign(HANDLE(raw)) {
        Some(job)
    } else {
        tracing::warn!(
            target: "installer",
            "cannot track installer processes: AssignProcessToJobObject failed"
        );
        None
    }
}

/// Runs a downloaded installer with optional silent arguments (none = vendor wizard).
/// Stdout/stderr lines are forwarded to the log and `on_line`. The returned [`InstallerRun`]
/// describes the exit code and whether processes the installer started outlived it and were
/// awaited; the caller decides success from that (see [`resolve_installer_run`]).
pub async fn run_installer(
    path: &Path,
    args: Option<&[String]>,
    on_line: &(dyn Fn(String) + Send + Sync),
) -> AppResult<InstallerRun> {
    if !path.is_file() {
        return Err(AppError::with_detail(
            ErrorCode::InstallerSpawnFailed,
            format!("installer file not found: {}", path.display()),
        ));
    }
    let mut cmd = Command::new(path);
    if let Some(args) = args {
        cmd.args(args);
    }
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    tracing::info!(target: "installer", "launching {} {:?}", path.display(), args.unwrap_or(&[]));
    let mut child = cmd.spawn().map_err(|err| {
        AppError::with_detail(
            ErrorCode::InstallerSpawnFailed,
            format!("cannot start {}: {err}", path.display()),
        )
    })?;
    #[cfg(windows)]
    let job = attach_job(&child);
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let collected = Arc::new(Mutex::new(Vec::new()));

    let result = tokio::time::timeout(INSTALLER_TIMEOUT, async {
        let (_, _, status) = tokio::join!(
            pump_lines(stdout, on_line, collected.clone()),
            pump_lines(stderr, on_line, collected.clone()),
            child.wait()
        );
        let mut waited_for_children = false;
        #[cfg(windows)]
        if let (Some(job), Ok(_)) = (job.as_ref(), &status) {
            // The launcher may have started the real installer and exited (AMD's NSIS wrapper
            // does this): wait until every process it started has finished as well.
            if let Some(active) = job.active_processes() {
                if active > 0 {
                    waited_for_children = true;
                    tracing::info!(
                        target: "installer",
                        "launcher exited; waiting for {active} installer process(es) it started"
                    );
                    loop {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        if matches!(job.active_processes(), Some(0) | None) {
                            break;
                        }
                    }
                }
            }
        }
        (status, waited_for_children)
    })
    .await;

    match result {
        Err(_) => {
            #[cfg(windows)]
            if let Some(job) = job.as_ref() {
                job.terminate();
            }
            let _ = child.kill().await;
            Err(AppError::with_detail(
                ErrorCode::InstallerTimedOut,
                "installer timed out",
            ))
        }
        Ok((Err(err), _)) => Err(AppError::with_detail(
            ErrorCode::InstallerSpawnFailed,
            format!("waiting for installer failed: {err}"),
        )),
        Ok((Ok(status), waited_for_children)) => match status.code() {
            Some(exit_code) => {
                let lines = collected.lock().map(|g| g.clone()).unwrap_or_default();
                Ok(InstallerRun {
                    exit_code,
                    waited_for_children,
                    output_tail: tail(&lines, OUTPUT_TAIL_CHARS),
                })
            }
            None => Err(AppError::with_detail(
                ErrorCode::InstallerFailed,
                "installer was terminated before it finished",
            )
            .param("code", "unknown")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes_for_error_messages() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "2 KB");
        assert_eq!(format_size(640 * 1024 * 1024), "640 MB");
        assert_eq!(format_size(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
    }

    #[test]
    fn disk_space_check_rejects_impossible_download_sizes() {
        let dir = std::env::temp_dir();
        assert!(ensure_disk_space(&dir, None).is_ok());
        assert!(ensure_disk_space(&dir, Some(0)).is_ok());
        // A size far beyond any disk catches the insufficient-space path on every platform.
        let err = ensure_disk_space(&dir, Some(u64::MAX / 2)).unwrap_err();
        assert_eq!(err.code, ErrorCode::InsufficientDiskSpace);
        assert!(err.params.contains_key("required"));
        assert!(err.params.contains_key("available"));
    }

    #[test]
    fn cleanup_removes_leftover_files_and_directories() {
        let dir = std::env::temp_dir().join(format!(
            "drivyn-cleanup-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.exe"), b"a").unwrap();
        std::fs::write(dir.join("sub").join("b.cab"), b"b").unwrap();
        assert_eq!(cleanup_downloads_dir(&dir), 2);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        // Missing directory is a no-op.
        assert_eq!(cleanup_downloads_dir(&dir.join("missing")), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitizes_file_stems() {
        assert_eq!(sanitize_file_stem("intel:932855"), "intel_932855");
        assert_eq!(sanitize_file_stem("amd:chipset"), "amd_chipset");
        assert_eq!(sanitize_file_stem("nvidia:gpu"), "nvidia_gpu");
        assert_eq!(sanitize_file_stem(":::"), "installer");
        assert_eq!(sanitize_file_stem("wu:{GUID}:1"), "wu__GUID__1");
    }

    #[test]
    fn sha1_matches_known_vectors() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn verify_sha1_accepts_matching_and_rejects_other_checksums() {
        let path =
            std::env::temp_dir().join(format!("drivyn-sha1-test-{}.txt", std::process::id()));
        std::fs::write(&path, b"abc").unwrap();
        assert!(verify_sha1(&path, "a9993e364706816aba3e25717850c26c9cd0d89d").is_ok());
        assert!(verify_sha1(&path, "A9993E364706816ABA3E25717850C26C9CD0D89D").is_ok());
        assert!(verify_sha1(&path, "").is_ok());
        let err = verify_sha1(&path, "0000000000000000000000000000000000000000").unwrap_err();
        assert_eq!(err.code, ErrorCode::ChecksumMismatch);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn signer_subjects_are_checked_per_vendor() {
        // Real-world style subjects of vendor-signed installers (note escaped commas in AMD's name).
        assert!(subject_matches_vendor(
            "CN=NVIDIA Corporation, OU=Driver Development, O=NVIDIA Corporation, L=Santa Clara, S=California, C=US",
            Vendor::Nvidia
        ));
        assert!(subject_matches_vendor(
            r"CN=Advanced Micro Devices\, Inc., OU=User Experience, O=Advanced Micro Devices\, Inc., L=Santa Clara, S=California, C=US",
            Vendor::Amd
        ));
        assert!(subject_matches_vendor(
            "CN=Intel Corporation, OU=Client Computing Group, O=Intel Corporation, L=Santa Clara, S=California, C=US",
            Vendor::Intel
        ));
        assert!(subject_matches_vendor(
            "CN=Advanced Micro Devices, Inc.",
            Vendor::Amd
        ));
        assert!(subject_matches_vendor(
            "O=\"Intel Corporation\", C=US",
            Vendor::Intel
        ));
    }

    #[test]
    fn signer_matching_rejects_lookalike_and_cross_vendor_names() {
        // Substring tricks that a `contains` check would have accepted.
        assert!(!subject_matches_vendor(
            "CN=Intellex Systems LLC, O=Intellex Systems LLC, C=US",
            Vendor::Intel
        ));
        assert!(!subject_matches_vendor(
            "CN=Amdadul Karimov, O=Amdadul Karimov",
            Vendor::Amd
        ));
        assert!(!subject_matches_vendor(
            "CN=NVIDIA Corporation Employees, O=NVIDIA Corporation Employees",
            Vendor::Nvidia
        ));
        assert!(!subject_matches_vendor(
            "CN=Intel Corporation Holdings, O=Intel Corporation Holdings",
            Vendor::Intel
        ));
        // The vendor name in another attribute or inside a longer value must not count.
        assert!(!subject_matches_vendor(
            "CN=Some Publisher, OU=Intel Corporation, O=Some Publisher LLC",
            Vendor::Intel
        ));
        assert!(!subject_matches_vendor(
            "CN=Reseller of Intel Corporation, O=Reseller Ltd",
            Vendor::Intel
        ));
        // Cross-vendor and unknown publishers.
        assert!(!subject_matches_vendor(
            r"CN=Advanced Micro Devices\, Inc., O=Advanced Micro Devices\, Inc.",
            Vendor::Nvidia
        ));
        assert!(!subject_matches_vendor(
            "CN=Intel Corporation, O=Intel Corporation",
            Vendor::Amd
        ));
        assert!(!subject_matches_vendor(
            "CN=Intel Corporation",
            Vendor::Other
        ));
        assert!(!subject_matches_vendor("", Vendor::Intel));
    }

    #[test]
    fn dn_parser_handles_escapes_and_multi_valued_rdns() {
        let pairs = parse_dn_attributes(
            r"CN=Advanced Micro Devices\, Inc.+OU=Code Signing, O=Advanced Micro Devices\, Inc., C=US",
        );
        assert_eq!(
            pairs,
            vec![
                ("cn".to_string(), "Advanced Micro Devices, Inc.".to_string()),
                ("ou".to_string(), "Code Signing".to_string()),
                ("o".to_string(), "Advanced Micro Devices, Inc.".to_string()),
                ("c".to_string(), "US".to_string()),
            ]
        );
    }

    #[test]
    fn parses_compact_signature_json() {
        let info = parse_signature_json(
            r#"{"status":"Valid","subject":"CN=Intel Corporation, O=Intel Corporation"}"#,
        )
        .unwrap();
        assert_eq!(info.status, "Valid");
        assert_eq!(info.subject, "CN=Intel Corporation, O=Intel Corporation");
        let invalid = parse_signature_json(r#"{"status":"NotSigned","subject":""}"#).unwrap();
        assert_eq!(invalid.status, "NotSigned");
        assert_eq!(invalid.subject, "");
        assert!(parse_signature_json("not json").is_none());
        assert!(parse_signature_json("{}").is_none());
    }

    #[test]
    fn installer_exit_codes() {
        assert_eq!(installer_exit_success(0), Some(false));
        assert_eq!(installer_exit_success(3010), Some(true));
        assert_eq!(installer_exit_success(1641), Some(true));
        assert_eq!(installer_exit_success(1603), None);
        assert_eq!(installer_exit_success(-1), None);
    }

    fn run(exit_code: i32, waited_for_children: bool) -> InstallerRun {
        InstallerRun {
            exit_code,
            waited_for_children,
            output_tail: String::new(),
        }
    }

    #[test]
    fn failed_launcher_is_verified_by_the_installed_version() {
        // AMD's NSIS wrapper starts the Qt installer and exits with code 2; the Qt installer
        // then applies the update. The re-read installed version proves the success.
        let launcher = run(2, true);
        let verdict = resolve_installer_run(&launcher, "8.11.26.148", Some("8.11.26.148")).unwrap();
        assert!(verdict.verified_after_failure);
        assert!(!verdict.reboot_required);

        // Even without job tracking the version check confirms a failed-looking exit code.
        let verdict =
            resolve_installer_run(&run(2, false), "8.11.26.148", Some("8.11.27.0")).unwrap();
        assert!(verdict.verified_after_failure);
    }

    #[test]
    fn launcher_failure_without_update_reports_not_applied_or_failed() {
        let waited = InstallerRun {
            output_tail: "detail".into(),
            ..run(2, true)
        };
        let err = resolve_installer_run(&waited, "8.11.26.148", Some("7.09.23.2230")).unwrap_err();
        assert_eq!(err.code, ErrorCode::UpdateNotApplied);
        assert_eq!(
            err.params.get("installed").map(String::as_str),
            Some("7.09.23.2230")
        );
        assert_eq!(
            err.params.get("available").map(String::as_str),
            Some("8.11.26.148")
        );
        assert!(err.detail.as_deref().unwrap_or("").contains("exit code 2"));

        // The launcher failed before starting the real installer: keep the exit-code error.
        let direct = InstallerRun {
            output_tail: "boom".into(),
            ..run(2, false)
        };
        let err = resolve_installer_run(&direct, "8.11.26.148", Some("7.09.23.2230")).unwrap_err();
        assert_eq!(err.code, ErrorCode::InstallerFailed);
        assert_eq!(err.params.get("code").map(String::as_str), Some("2"));
        assert!(err.detail.as_deref().unwrap_or("").contains("boom"));
    }

    #[test]
    fn successful_exit_code_still_requires_the_update_to_be_installed() {
        let ok = run(0, false);
        assert!(resolve_installer_run(&ok, "8.11.26.148", Some("8.11.26.148")).is_ok());
        assert!(resolve_installer_run(&ok, "8.11.26.148", None).is_ok());
        // A cancelled wizard can finish with code 0; the unchanged version reveals it.
        let err = resolve_installer_run(&ok, "8.11.26.148", Some("7.09.23.2230")).unwrap_err();
        assert_eq!(err.code, ErrorCode::UpdateNotApplied);

        let verdict =
            resolve_installer_run(&run(3010, false), "8.11.26.148", Some("8.11.26.148")).unwrap();
        assert!(verdict.reboot_required);
        assert!(!verdict.verified_after_failure);
    }

    #[test]
    fn failure_without_post_install_check_uses_the_exit_code() {
        let failed = InstallerRun {
            output_tail: "fatal".into(),
            ..run(1603, true)
        };
        let err = resolve_installer_run(&failed, "1.0", None).unwrap_err();
        assert_eq!(err.code, ErrorCode::InstallerFailed);
        let detail = err.detail.as_deref().unwrap_or("");
        assert!(detail.contains("exit code 1603"));
        assert!(detail.contains("fatal"));

        // Exit code 0 with no check (NVIDIA/Intel) still succeeds.
        assert!(resolve_installer_run(&run(0, true), "1.0", None).is_ok());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn waits_for_installer_processes_started_by_a_launcher() {
        use std::time::Instant;

        // Mimics AMD's NSIS wrapper: starts the "real installer" (a process it does not wait
        // for) and exits immediately with code 2.
        let dir = std::env::temp_dir().join(format!("drivyn-job-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("launcher.ps1");
        std::fs::write(
            &script,
            "Start-Process -FilePath \"$env:SystemRoot\\System32\\PING.EXE\" -ArgumentList '-n','4','127.0.0.1' -WindowStyle Hidden\nexit 2\n",
        )
        .unwrap();
        let powershell = std::path::PathBuf::from(
            std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()),
        )
        .join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
        let args = vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-ExecutionPolicy".to_string(),
            "Bypass".to_string(),
            "-File".to_string(),
            script.to_string_lossy().into_owned(),
        ];
        let started = Instant::now();
        let outcome = run_installer(&powershell, Some(&args), &|_| {})
            .await
            .expect("launcher should finish");
        let elapsed = started.elapsed();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(outcome.exit_code, 2);
        assert!(
            outcome.waited_for_children,
            "should wait for the process started by the launcher"
        );
        assert!(
            elapsed >= Duration::from_millis(1500),
            "returned before the started process finished: {elapsed:?}"
        );
    }
}
