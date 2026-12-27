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

/// Verifies that `path` has a valid Authenticode signature from the expected vendor.
pub async fn verify_authenticode(path: &Path, vendor: Vendor) -> AppResult<SignatureInfo> {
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
    let info = parse_signature_json(&stdout).ok_or_else(|| {
        AppError::with_detail(
            ErrorCode::SignatureInvalid,
            format!("could not read signature status: {}", stdout.trim()),
        )
    })?;
    let detail = format!(
        "status={}, subject={}",
        info.status,
        if info.subject.is_empty() {
            "<none>"
        } else {
            info.subject.as_str()
        }
    );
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstallerOutcome {
    pub reboot_required: bool,
}

/// Maps installer exit codes: `Some(reboot_required)` for success, `None` for failure.
pub fn installer_exit_success(code: i32) -> Option<bool> {
    match code {
        0 => Some(false),
        ERROR_SUCCESS_REBOOT_REQUIRED | ERROR_SUCCESS_REBOOT_INITIATED => Some(true),
        _ => None,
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

/// Runs a downloaded installer with optional silent arguments (none = vendor wizard).
/// Stdout/stderr lines are forwarded to the log and `on_line`.
pub async fn run_installer(
    path: &Path,
    args: Option<&[String]>,
    on_line: &(dyn Fn(String) + Send + Sync),
) -> AppResult<InstallerOutcome> {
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
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let collected = Arc::new(Mutex::new(Vec::new()));

    let result = tokio::time::timeout(INSTALLER_TIMEOUT, async {
        let (_, _, status) = tokio::join!(
            pump_lines(stdout, on_line, collected.clone()),
            pump_lines(stderr, on_line, collected.clone()),
            child.wait()
        );
        status
    })
    .await;

    match result {
        Err(_) => {
            let _ = child.kill().await;
            Err(AppError::with_detail(
                ErrorCode::InstallerTimedOut,
                "installer timed out",
            ))
        }
        Ok(Err(err)) => Err(AppError::with_detail(
            ErrorCode::InstallerSpawnFailed,
            format!("waiting for installer failed: {err}"),
        )),
        Ok(Ok(status)) => match status.code() {
            Some(code) => match installer_exit_success(code) {
                Some(reboot_required) => Ok(InstallerOutcome { reboot_required }),
                None => {
                    let lines = collected.lock().map(|g| g.clone()).unwrap_or_default();
                    let output_tail = tail(&lines, OUTPUT_TAIL_CHARS);
                    let mut err = AppError::with_detail(
                        ErrorCode::InstallerFailed,
                        format!(
                            "installer exited with code {code} (0x{:08X}){}",
                            code as u32,
                            if output_tail.is_empty() {
                                String::new()
                            } else {
                                format!(": {output_tail}")
                            }
                        ),
                    )
                    .param("code", code.to_string());
                    err.detail_mut(format!(
                        "exit code {code} (0x{:08X}){}",
                        code as u32,
                        if output_tail.is_empty() {
                            String::new()
                        } else {
                            format!(": {output_tail}")
                        }
                    ));
                    Err(err)
                }
            },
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
}
