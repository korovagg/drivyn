//! Driver backup snapshots: listing and restoring the exports created by `safety.rs`.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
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

/// Parsed metadata of one driver package inside a backup snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupDriver {
    /// Relative path inside the snapshot (forward slashes), e.g. `oem12.inf`.
    pub inf: String,
    pub name: String,
    pub provider: Option<String>,
    pub version: Option<String>,
    pub date: Option<String>,
    pub class: Option<String>,
    pub hardware_ids: Vec<String>,
}

fn decode_inf(bytes: &[u8]) -> String {
    // UTF-16 LE with BOM.
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let (pairs, _) = bytes[2..].as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        return String::from_utf16_lossy(&units);
    }
    // UTF-16 LE without BOM: ASCII keys produce NUL bytes in odd positions.
    if bytes.len() >= 4
        && bytes
            .iter()
            .skip(1)
            .step_by(2)
            .take(16)
            .filter(|byte| **byte == 0)
            .count()
            >= 4
    {
        let (pairs, _) = bytes.as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        return String::from_utf16_lossy(&units);
    }
    let text = String::from_utf8_lossy(bytes);
    text.strip_prefix('\u{feff}').unwrap_or(&text).to_string()
}

fn collect_inf_files(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() && !file_type.is_symlink() {
            collect_inf_files(&path, base, out);
        } else if path
            .extension()
            .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("inf"))
            .unwrap_or(false)
        {
            let rel = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
}

fn strip_inf_comment(line: &str) -> &str {
    // A semicolon starts a comment in INF files unless quoted.
    let mut in_quotes = false;
    for (index, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => return &line[..index],
            _ => {}
        }
    }
    line
}

fn parse_inf_sections(text: &str) -> HashMap<String, Vec<(String, Option<String>)>> {
    let mut sections: HashMap<String, Vec<(String, Option<String>)>> = HashMap::new();
    let mut current = String::new();
    let mut pending_continuation = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        // Join lines ending with a backslash continuation.
        if !pending_continuation.is_empty() {
            pending_continuation.pop(); // remove the continuation backslash
            pending_continuation.push_str(line);
            if pending_continuation.ends_with('\\') {
                continue;
            }
            let joined = std::mem::take(&mut pending_continuation);
            parse_inf_line(&joined, &mut sections, &mut current);
            continue;
        }
        if line.ends_with('\\') {
            pending_continuation.push_str(line);
            continue;
        }
        parse_inf_line(line, &mut sections, &mut current);
    }
    sections
}

fn parse_inf_line(
    raw: &str,
    sections: &mut HashMap<String, Vec<(String, Option<String>)>>,
    current: &mut String,
) {
    let line = strip_inf_comment(raw).trim();
    if line.is_empty() {
        return;
    }
    if line.starts_with('[') && line.ends_with(']') {
        *current = line[1..line.len() - 1].trim().to_ascii_lowercase();
        sections.entry(current.clone()).or_default();
        return;
    }
    if current.is_empty() {
        return;
    }
    let entry = sections.entry(current.clone()).or_default();
    match line.split_once('=') {
        Some((key, value)) => entry.push((
            key.trim().to_string(),
            Some(value.trim().trim_matches('"').to_string()),
        )),
        None => entry.push((line.to_string(), None)),
    }
}

fn resolve_inf_string(value: &str, strings: &HashMap<String, String>) -> String {
    let mut current = value.trim().trim_matches('"').to_string();
    for _ in 0..4 {
        if !(current.starts_with('%') && current.ends_with('%') && current.len() > 2) {
            break;
        }
        let key = current[1..current.len() - 1].to_ascii_lowercase();
        match strings.get(&key) {
            Some(replacement) if *replacement != current => current = replacement.clone(),
            _ => break,
        }
    }
    current.trim_matches('"').trim().to_string()
}

/// Normalizes an INF `DriverVer` date (`MM/DD/YYYY`) to `YYYY-MM-DD`.
fn normalize_inf_date(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw.trim().split('/').collect();
    if parts.len() != 3 {
        return None;
    }
    let month: u32 = parts[0].parse().ok()?;
    let day: u32 = parts[1].parse().ok()?;
    let year: u32 = parts[2].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(1900..=3000).contains(&year) {
        return None;
    }
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// Extracts display name, provider, version/date, class and supported hardware ids from an INF.
pub fn parse_inf_details(rel_inf: &str, bytes: &[u8]) -> BackupDriver {
    let text = decode_inf(bytes);
    let sections = parse_inf_sections(&text);

    let mut strings: HashMap<String, String> = HashMap::new();
    if let Some(entries) = sections.get("strings") {
        for (key, value) in entries {
            if let Some(value) = value {
                strings.insert(key.to_ascii_lowercase(), value.clone());
            }
        }
    }

    let version_entries = sections.get("version");
    let lookup = |name: &str| -> Option<String> {
        version_entries?.iter().find_map(|(key, value)| {
            if key.eq_ignore_ascii_case(name) {
                value
                    .as_deref()
                    .map(|raw| resolve_inf_string(raw, &strings))
            } else {
                None
            }
        })
    };
    let provider = lookup("Provider").filter(|value| !value.is_empty());
    let class = lookup("Class").filter(|value| !value.is_empty());
    let (version, date) = match lookup("DriverVer") {
        Some(driver_ver) => {
            let mut parts = driver_ver.splitn(2, ',');
            let date = parts
                .next()
                .and_then(normalize_inf_date)
                .filter(|_| driver_ver.contains(','));
            let version = parts
                .next()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            (version, date)
        }
        None => (None, None),
    };

    let mut name: Option<String> = None;
    let mut hardware_ids: Vec<String> = Vec::new();
    if let Some(entries) = sections.get("manufacturer") {
        for (_key, value) in entries {
            let Some(value) = value else { continue };
            // `%Manufacturer%=ModelsSection,NTamd64...` or `%Manufacturer%=ModelsSection`
            let base_section = value
                .split(',')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if base_section.is_empty() {
                continue;
            }
            for (section_name, models) in &sections {
                if section_name != &base_section
                    && !section_name.starts_with(&format!("{base_section}."))
                {
                    continue;
                }
                for (raw_desc, raw_models) in models {
                    let Some(raw_models) = raw_models else {
                        continue;
                    };
                    let desc = resolve_inf_string(raw_desc, &strings);
                    if !desc.is_empty() && name.is_none() {
                        name = Some(desc);
                    }
                    // `install-section, HWID1, HWID2`
                    let mut parts = raw_models.split(',');
                    let _install_section = parts.next();
                    for hwid in parts {
                        let hwid = hwid.trim();
                        if hwid.is_empty() || hwid.starts_with('%') {
                            continue;
                        }
                        if !hardware_ids
                            .iter()
                            .any(|known| known.eq_ignore_ascii_case(hwid))
                        {
                            hardware_ids.push(hwid.to_string());
                        }
                    }
                }
            }
        }
    }
    if name.is_none() {
        // Fall back to common description string keys.
        for key in ["devicedesc", "driverdesc", "providername"] {
            if let Some(value) = strings.get(key) {
                if !value.trim().is_empty() {
                    name = Some(resolve_inf_string(value, &strings));
                    break;
                }
            }
        }
    }
    let fallback_name = Path::new(rel_inf)
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| rel_inf.to_string());
    let name = name
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(fallback_name);

    BackupDriver {
        inf: rel_inf.to_string(),
        name,
        provider,
        version,
        date,
        class,
        hardware_ids,
    }
}

/// Lists the individual driver packages inside a backup snapshot, sorted by display name.
pub fn list_backup_drivers(root: &Path, name: &str) -> AppResult<Vec<BackupDriver>> {
    let dir = resolve_backup(root, name)?;
    let mut files = Vec::new();
    collect_inf_files(&dir, &dir, &mut files);
    let mut drivers: Vec<BackupDriver> = files
        .into_iter()
        .map(|(rel, path)| match std::fs::read(&path) {
            Ok(bytes) => parse_inf_details(&rel, &bytes),
            Err(err) => {
                tracing::warn!(target: "safety", "cannot read {}: {err}", path.display());
                BackupDriver {
                    inf: rel.clone(),
                    name: rel,
                    provider: None,
                    version: None,
                    date: None,
                    class: None,
                    hardware_ids: Vec::new(),
                }
            }
        })
        .collect();
    drivers.sort_by(|left, right| {
        left.name
            .to_ascii_lowercase()
            .cmp(&right.name.to_ascii_lowercase())
            .then_with(|| left.inf.cmp(&right.inf))
    });
    Ok(drivers)
}

/// Resolves a relative `.inf` path inside a backup snapshot, rejecting traversal and paths outside.
pub fn resolve_backup_inf(root: &Path, name: &str, inf: &str) -> AppResult<PathBuf> {
    let dir = resolve_backup(root, name)?;
    let trimmed = inf.trim();
    if trimmed.is_empty() {
        return Err(AppError::with_detail(
            ErrorCode::DriverRestoreFailed,
            "empty driver package path",
        ));
    }
    let normalized = trimmed.replace('\\', "/");
    let rel = Path::new(&normalized);
    if rel.is_absolute()
        || rel
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(AppError::with_detail(
            ErrorCode::DriverRestoreFailed,
            format!("invalid driver package path: {inf:?}"),
        ));
    }
    let is_inf = rel
        .extension()
        .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("inf"))
        .unwrap_or(false);
    if !is_inf {
        return Err(AppError::with_detail(
            ErrorCode::DriverRestoreFailed,
            format!("not an .inf file: {inf:?}"),
        ));
    }
    let candidate = dir.join(rel);
    if !candidate.is_file() {
        return Err(AppError::with_detail(
            ErrorCode::DriverRestoreFailed,
            format!("driver package not found: {}", candidate.display()),
        ));
    }
    // Canonicalize both sides so a symlink/junction inside the snapshot cannot escape it.
    let canonical_dir = dir.canonicalize().map_err(|err| {
        AppError::with_detail(
            ErrorCode::DriverRestoreFailed,
            format!("cannot resolve {}: {err}", dir.display()),
        )
    })?;
    let canonical_file = candidate.canonicalize().map_err(|err| {
        AppError::with_detail(
            ErrorCode::DriverRestoreFailed,
            format!("cannot resolve {}: {err}", candidate.display()),
        )
    })?;
    if !canonical_file.starts_with(&canonical_dir) {
        return Err(AppError::with_detail(
            ErrorCode::DriverRestoreFailed,
            format!("driver package path escapes the backup: {inf:?}"),
        ));
    }
    Ok(canonical_file)
}

/// Arguments for `pnputil.exe /add-driver <inf> /install`.
pub fn restore_driver_args(inf: &Path) -> Vec<OsString> {
    vec![
        OsString::from("/add-driver"),
        inf.as_os_str().to_os_string(),
        OsString::from("/install"),
    ]
}

fn run_pnputil(args: Vec<OsString>, log_message: &str) -> AppResult<()> {
    let output = hidden_command("pnputil.exe")
        .args(args)
        .output()
        .map_err(|err| {
            AppError::with_detail(
                ErrorCode::DriverRestoreFailed,
                format!("cannot start pnputil: {err}"),
            )
        })?;
    if output.status.success() {
        tracing::info!(target: "safety", "{log_message}");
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

/// Re-installs all driver packages from the named backup snapshot with `pnputil`.
pub fn restore_backup(root: &Path, name: &str) -> AppResult<()> {
    let dir = resolve_backup(root, name)?;
    tracing::info!(target: "safety", "restoring drivers from {}", dir.display());
    run_pnputil(
        restore_args(&dir),
        &format!("restored drivers from backup {name}"),
    )
}

/// Re-installs one driver package `.inf` from the named backup snapshot.
pub fn restore_backup_driver(root: &Path, name: &str, inf: &str) -> AppResult<()> {
    let path = resolve_backup_inf(root, name, inf)?;
    tracing::info!(target: "safety", "restoring one driver from {}", path.display());
    run_pnputil(
        restore_driver_args(&path),
        &format!("restored driver package {inf} from backup {name}"),
    )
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

    const SAMPLE_INF: &str = "\
; Sample exported driver package
[Version]
Signature=\"$Windows NT$\"
Provider=%ProviderName%
Class=Net
DriverVer=11/07/2026,10.79.50.1003

[Manufacturer]
%ManufacturerName%=Realtek,NTamd64.10.0

[Realtek.NTamd64.10.0]
%DeviceDesc%=Install, PCI\\VEN_10EC&DEV_8168, PCI\\VEN_10EC&DEV_8169

[Strings]
ProviderName=\"Realtek Semiconductor Corp.\"
ManufacturerName=\"Realtek\"
DeviceDesc=\"Realtek PCIe GbE Family Controller\"
";

    #[test]
    fn parses_inf_metadata_and_hardware_ids() {
        let details = parse_inf_details("oem12.inf", SAMPLE_INF.as_bytes());
        assert_eq!(details.inf, "oem12.inf");
        assert_eq!(details.name, "Realtek PCIe GbE Family Controller");
        assert_eq!(
            details.provider.as_deref(),
            Some("Realtek Semiconductor Corp.")
        );
        assert_eq!(details.version.as_deref(), Some("10.79.50.1003"));
        assert_eq!(details.date.as_deref(), Some("2026-11-07"));
        assert_eq!(details.class.as_deref(), Some("Net"));
        assert_eq!(
            details.hardware_ids,
            vec![r"PCI\VEN_10EC&DEV_8168", r"PCI\VEN_10EC&DEV_8169"]
        );
    }

    #[test]
    fn parses_utf16_inf_and_falls_back_to_string_keys() {
        let text = "[Version]\r\nProvider=%P%\r\n[Strings]\r\nP=\"Vendor\"\r\nDeviceDesc=\"Fallback Device\"\r\n";
        let mut bytes = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        let details = parse_inf_details("nested/oem7.inf", &bytes);
        assert_eq!(details.name, "Fallback Device");
        assert_eq!(details.provider.as_deref(), Some("Vendor"));
        assert_eq!(details.version, None);
        assert_eq!(details.date, None);
        assert!(details.hardware_ids.is_empty());
        // Unknown/noparse INF still gets a readable fallback name.
        let empty = parse_inf_details("dir/oem99.inf", b"garbage");
        assert_eq!(empty.name, "oem99");
    }

    #[test]
    fn lists_individual_drivers_and_rejects_path_traversal() {
        let root = std::env::temp_dir().join(format!(
            "drivyn-backup-drivers-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let snapshot = root.join("20260101-000000");
        std::fs::create_dir_all(snapshot.join("sub")).unwrap();
        std::fs::write(snapshot.join("oem12.inf"), SAMPLE_INF).unwrap();
        std::fs::write(
            snapshot.join("sub").join("oem7.inf"),
            b"[Version]\nProvider=Acme\n",
        )
        .unwrap();
        std::fs::write(root.join("outside.inf"), SAMPLE_INF).unwrap();

        let drivers = list_backup_drivers(&root, "20260101-000000").unwrap();
        assert_eq!(drivers.len(), 2);
        let names: Vec<&str> = drivers.iter().map(|driver| driver.name.as_str()).collect();
        assert!(names.contains(&"Realtek PCIe GbE Family Controller"));
        assert!(drivers.iter().any(|driver| driver.inf == "sub/oem7.inf"));

        let resolved = resolve_backup_inf(&root, "20260101-000000", "sub/oem7.inf").unwrap();
        assert!(resolved.ends_with("oem7.inf"));
        for bad in [
            "../outside.inf",
            "sub/../../outside.inf",
            "oem12.sys",
            "",
            r"C:\Windows\System32\drivers\etc\hosts",
            "missing.inf",
        ] {
            let err = resolve_backup_inf(&root, "20260101-000000", bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::DriverRestoreFailed, "{bad}");
        }

        let args = restore_driver_args(Path::new(r"C:\backups\oem12.inf"));
        assert_eq!(args[0], "/add-driver");
        assert_eq!(args[1], r"C:\backups\oem12.inf");
        assert_eq!(args[2], "/install");
        assert_eq!(args.len(), 3);

        let _ = std::fs::remove_dir_all(&root);
    }
}
