//! Headless CLI mode:
//!
//! ```text
//! drivyn --check [--json] [--drivers|--software]
//! drivyn --install <id>... [--json]
//! ```
//!
//! `--check` runs the same scan as the UI and prints the updates (optionally filtered by the
//! ignored list). `--install` scans first to resolve item ids against the current offers, then
//! installs them: per-user winget packages in this process, everything else through the same
//! elevated helper (one UAC prompt) the GUI uses.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::commands;
use crate::elevated::{self, HelperControlState};
use crate::errors::{AppError, ErrorCode};
use crate::http::Http;
use crate::install;
use crate::job::{self, JobEvents};
use crate::model::*;
use crate::paths;
use crate::settings::{self, Settings, SourceSettings};
use crate::state::{AppState, CachedItem};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Help,
    Version,
    Check { json: bool, kind: Option<ItemKind> },
    Install { json: bool, ids: Vec<String> },
}

/// Parses CLI arguments (without argv[0]). Returns `Ok(None)` for normal GUI/tray launch.
pub fn parse_args(args: &[String]) -> Result<Option<CliCommand>, String> {
    let has_cli_intent = args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--check" | "--install" | "--help" | "-h" | "--version" | "-V"
        )
    });
    if !has_cli_intent {
        return Ok(None);
    }
    let mut check = false;
    let mut install = false;
    let mut json = false;
    let mut drivers = false;
    let mut software = false;
    let mut help = false;
    let mut version = false;
    let mut ids: Vec<String> = Vec::new();
    let mut positional_only = false;
    for arg in args {
        if positional_only {
            ids.push(arg.clone());
            continue;
        }
        match arg.as_str() {
            "--" => positional_only = true,
            "--check" => check = true,
            "--install" => install = true,
            "--json" => json = true,
            "--drivers" => drivers = true,
            "--software" => software = true,
            "--help" | "-h" => help = true,
            "--version" | "-V" => version = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown option: {other}"));
            }
            other => ids.push(other.to_string()),
        }
    }
    if help {
        return Ok(Some(CliCommand::Help));
    }
    if version {
        return Ok(Some(CliCommand::Version));
    }
    if check && install {
        return Err("--check and --install cannot be combined".into());
    }
    if drivers && software {
        return Err("--drivers and --software cannot be combined".into());
    }
    let kind = if drivers {
        Some(ItemKind::Driver)
    } else if software {
        Some(ItemKind::Software)
    } else {
        None
    };
    if check {
        if !ids.is_empty() {
            return Err(format!("unexpected argument for --check: {}", ids[0]));
        }
        return Ok(Some(CliCommand::Check { json, kind }));
    }
    if install {
        if kind.is_some() {
            return Err("--drivers/--software only apply to --check".into());
        }
        if ids.is_empty() {
            return Err("--install requires at least one item id (see `drivyn --check`) ".into());
        }
        return Ok(Some(CliCommand::Install { json, ids }));
    }
    Err("nothing to do: use --check or --install".into())
}

pub fn help_text() -> String {
    let body = r#"A lightweight driver and software updater for Windows.

USAGE:
  drivyn                              Open Drivyn (tray/background checks as configured)
  drivyn --check [--json] [--drivers|--software]
                                      Scan for updates and print them
  drivyn --install <id>... [--json]   Scan, then install the selected item ids
  drivyn --version                    Print the version
  drivyn --help                       Print this help

Options:
  --json        Machine-readable JSON on stdout (logs stay on stderr)
  --drivers     Only check driver sources
  --software    Only check winget programs

Notes:
  * `--install` asks for administrator approval once when drivers or machine-wide programs
    need elevation; per-user winget packages are updated without elevation.
  * Drivers are never installed automatically; automatic updates only apply to winget
    programs when enabled in Settings.

Console notes (release build is a GUI-subsystem executable):
  * From cmd.exe, redirecting waits and captures output:
        cmd /c "drivyn --check --json > updates.json"
  * PowerShell does not wait for GUI-subsystem programs on direct invocation. Call the exe through
    `cmd /c`, use `Start-Process -Wait -RedirectStandardOutput`, or pipe its output.
  * In an interactive cmd.exe window without redirection, cmd may return to the prompt before the
    command finishes; use `start /wait drivyn ...` or redirection there.
"#;
    format!("Drivyn {}\n{body}", env!("CARGO_PKG_VERSION"))
}

struct CliEvents {
    verbose: bool,
}

impl JobEvents for CliEvents {
    fn job(&self, _progress: JobProgress) {}
    fn item_finished(&self, _result: &ItemResult) {}
    fn safety(&self, _report: &SafetyReport) {}
    fn log(&self, line: &str) {
        if self.verbose {
            eprintln!("[drivyn] {line}");
        }
    }
}

fn filtered_scan(scan: &ScanResult, settings: &Settings) -> ScanResult {
    ScanResult {
        items: scan
            .items
            .iter()
            .filter(|item| !settings.is_ignored(&item.id, &item.available_version))
            .cloned()
            .collect(),
        up_to_date: scan.up_to_date.clone(),
        source_errors: scan
            .source_errors
            .iter()
            .map(|entry| SourceError {
                source: entry.source,
                error: entry.error.clone(),
            })
            .collect(),
        hardware_error: scan.hardware_error.clone(),
        cancelled: scan.cancelled,
    }
}

fn format_check_human(scan: &ScanResult) -> String {
    let mut out = String::new();
    for (label, kind) in [
        ("Drivers", ItemKind::Driver),
        ("Software", ItemKind::Software),
    ] {
        let items: Vec<&UpdateItem> = scan.items.iter().filter(|item| item.kind == kind).collect();
        if items.is_empty() {
            continue;
        }
        out.push_str(&format!("{label}:\n"));
        for item in items {
            let installed = item.installed_version.as_deref().unwrap_or("?");
            let date = item
                .release_date
                .as_deref()
                .map(|date| format!(" ({date})"))
                .unwrap_or_default();
            out.push_str(&format!(
                "  {}  {} -> {}  [{}; {}]{}\n",
                item.name,
                installed,
                item.available_version,
                item.id,
                item.source.as_str(),
                date
            ));
        }
    }
    if scan.items.is_empty() {
        out.push_str("No updates available.\n");
    }
    if !scan.up_to_date.is_empty() {
        out.push_str(&format!("Up to date: {} item(s)\n", scan.up_to_date.len()));
    }
    if scan.cancelled {
        out.push_str("Scan was cancelled; the list above is partial.\n");
    }
    if let Some(error) = &scan.hardware_error {
        out.push_str(&format!("Hardware query failed: {error}\n"));
    }
    for entry in &scan.source_errors {
        out.push_str(&format!(
            "Source {} failed: {}\n",
            entry.source.as_str(),
            entry.error
        ));
    }
    out
}

fn format_install_human(summary: &InstallSummary, names: &HashMap<String, String>) -> String {
    let mut out = String::new();
    for result in &summary.results {
        let name = names
            .get(&result.id)
            .map(String::as_str)
            .unwrap_or(result.id.as_str());
        let status = match result.status {
            ItemStatus::Done => "done",
            ItemStatus::Failed => "failed",
            ItemStatus::Skipped => "skipped",
            ItemStatus::Cancelled => "cancelled",
        };
        match &result.error {
            Some(error) => out.push_str(&format!(
                "{status}: {name} [{id}]: {error}\n",
                id = result.id
            )),
            None => out.push_str(&format!("{status}: {name} [{}]\n", result.id)),
        }
    }
    if summary.reboot_required {
        out.push_str("A restart is required to finish the update.\n");
    }
    out
}

fn print_error(error: &AppError) -> String {
    match &error.detail {
        Some(detail) => format!(
            "{}: {detail}",
            serde_json::to_value(error.code).unwrap_or_default()
        ),
        None => format!("{}", serde_json::to_value(error.code).unwrap_or_default()),
    }
}

async fn run_check(json: bool, kind: Option<ItemKind>) -> i32 {
    let settings_now = settings::load(&paths::data_dir());
    let http = match Http::new() {
        Ok(http) => http,
        Err(err) => {
            eprintln!("drivyn: cannot initialise HTTP client: {err}");
            return 1;
        }
    };
    let state = AppState::new(http);
    match commands::scan_all(None, &state, kind, &settings_now.sources).await {
        Ok(scan) => {
            let filtered = filtered_scan(&scan, &settings_now);
            if json {
                match serde_json::to_string_pretty(&filtered) {
                    Ok(text) => println!("{text}"),
                    Err(err) => {
                        eprintln!("drivyn: cannot serialize scan result: {err}");
                        return 1;
                    }
                }
            } else {
                print!("{}", format_check_human(&filtered));
            }
            if filtered.cancelled {
                1
            } else {
                0
            }
        }
        Err(err) => {
            eprintln!("drivyn: scan failed: {}", print_error(&err));
            1
        }
    }
}

async fn run_install(json: bool, ids: Vec<String>) -> i32 {
    let settings_now = settings::load(&paths::data_dir());
    let sources: &SourceSettings = &settings_now.sources;
    let http = match Http::new() {
        Ok(http) => http,
        Err(err) => {
            eprintln!("drivyn: cannot initialise HTTP client: {err}");
            return 1;
        }
    };
    let state = AppState::new(http);
    let scan = match commands::scan_all(None, &state, None, sources).await {
        Ok(scan) => scan,
        Err(err) => {
            eprintln!("drivyn: scan failed: {}", print_error(&err));
            return 1;
        }
    };
    let visible_ids: HashSet<String> = scan
        .items
        .iter()
        .filter(|item| !settings_now.is_ignored(&item.id, &item.available_version))
        .map(|item| item.id.clone())
        .collect();

    let resolved = state.resolve(&ids);
    let mut names = HashMap::new();
    let mut local_ids = Vec::new();
    let mut elevated_items: Vec<CachedItem> = Vec::new();
    let mut elevated_ids = Vec::new();
    let mut results: HashMap<String, ItemResult> = HashMap::new();
    for (id, cached) in ids.iter().zip(resolved) {
        let Some(cached) = cached.filter(|_| visible_ids.contains(id)) else {
            results.insert(
                id.clone(),
                ItemResult {
                    id: id.clone(),
                    status: ItemStatus::Failed,
                    error: Some(AppError::new(ErrorCode::UnknownItem)),
                },
            );
            continue;
        };
        names.insert(id.clone(), cached.item.name.clone());
        if commands::is_user_scope_winget(&cached) {
            local_ids.push(id.clone());
        } else {
            elevated_ids.push(id.clone());
            elevated_items.push(cached);
        }
    }

    let events: Arc<dyn JobEvents> = Arc::new(CliEvents { verbose: !json });
    let mut reboot_required = false;
    let mut safety = None;
    let _ = tokio::task::spawn_blocking(|| install::cleanup_downloads_dir(&paths::downloads_dir()))
        .await;

    if !elevated_ids.is_empty() {
        let helper_control = HelperControlState::default();
        match elevated::install_items(
            elevated_items,
            elevated_ids,
            events.clone(),
            &helper_control,
        )
        .await
        {
            Ok(summary) => {
                reboot_required = summary.reboot_required;
                safety = summary.safety;
                for result in summary.results {
                    results.insert(result.id.clone(), result);
                }
            }
            Err(err) => {
                for id in &ids {
                    results.entry(id.clone()).or_insert_with(|| ItemResult {
                        id: id.clone(),
                        status: ItemStatus::Failed,
                        error: Some(err.clone()),
                    });
                }
            }
        }
    }
    if !local_ids.is_empty() {
        match job::install_items(&state, local_ids, &job::RealRuntime, events).await {
            Ok(summary) => {
                reboot_required = reboot_required || summary.reboot_required;
                if safety.is_none() {
                    safety = summary.safety;
                }
                for result in summary.results {
                    results.insert(result.id.clone(), result);
                }
            }
            Err(err) => {
                for id in &ids {
                    results.entry(id.clone()).or_insert_with(|| ItemResult {
                        id: id.clone(),
                        status: ItemStatus::Failed,
                        error: Some(err.clone()),
                    });
                }
            }
        }
    }

    let ordered: Vec<ItemResult> = ids.iter().filter_map(|id| results.remove(id)).collect();
    let summary = InstallSummary {
        results: ordered,
        reboot_required,
        safety,
    };
    if json {
        match serde_json::to_string_pretty(&summary) {
            Ok(text) => println!("{text}"),
            Err(err) => {
                eprintln!("drivyn: cannot serialize result: {err}");
                return 1;
            }
        }
    } else {
        print!("{}", format_install_human(&summary, &names));
    }
    let all_ok = summary
        .results
        .iter()
        .all(|result| matches!(result.status, ItemStatus::Done | ItemStatus::Skipped));
    if all_ok {
        0
    } else {
        1
    }
}

/// A release build is a GUI-subsystem executable. When invoked with CLI arguments from an
/// interactive console, attach to the parent console and point stdout/stderr at `CONOUT$` so
/// `println!`/`eprintln!` reach the terminal. Redirected/piped handles (files, pipes) are kept
/// untouched, so `drivyn --check --json > out.json` works as expected.
#[cfg(all(windows, not(debug_assertions)))]
fn prepare_console() {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::GENERIC_WRITE;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, GetFileType, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FILE_TYPE_DISK, FILE_TYPE_PIPE, OPEN_EXISTING,
    };
    use windows::Win32::System::Console::{
        AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
        STD_OUTPUT_HANDLE,
    };

    unsafe {
        if let Ok(handle) = GetStdHandle(STD_OUTPUT_HANDLE) {
            let kind = GetFileType(handle);
            if kind == FILE_TYPE_DISK || kind == FILE_TYPE_PIPE {
                return;
            }
        }
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return;
        }
        let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
        if let Ok(handle) = CreateFileW(
            PCWSTR(name.as_ptr()),
            GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) {
            let _ = SetStdHandle(STD_OUTPUT_HANDLE, handle);
            let _ = SetStdHandle(STD_ERROR_HANDLE, handle);
        }
    }
}

#[cfg(not(all(windows, not(debug_assertions))))]
fn prepare_console() {}

/// Runs a CLI command if one was requested. Returns the process exit code (`None` = GUI mode).
pub fn try_run(args: &[String]) -> Option<i32> {
    let cli_args = args.get(1..).unwrap_or(&[]);
    let parsed = parse_args(cli_args);
    if parsed.is_err() || matches!(parsed, Ok(Some(_))) {
        prepare_console();
    }
    let command = match parsed {
        Ok(Some(command)) => command,
        Ok(None) => return None,
        Err(message) => {
            eprintln!("drivyn: {message}\nTry `drivyn --help`.");
            return Some(2);
        }
    };
    match command {
        CliCommand::Help => {
            print!("{}", help_text());
            Some(0)
        }
        CliCommand::Version => {
            println!("Drivyn {}", env!("CARGO_PKG_VERSION"));
            Some(0)
        }
        CliCommand::Check { json, kind } => {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(err) => {
                    eprintln!("drivyn: cannot start async runtime: {err}");
                    return Some(1);
                }
            };
            Some(runtime.block_on(run_check(json, kind)))
        }
        CliCommand::Install { json, ids } => {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(err) => {
                    eprintln!("drivyn: cannot start async runtime: {err}");
                    return Some(1);
                }
            };
            Some(runtime.block_on(run_install(json, ids)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn no_cli_flags_means_gui_mode() {
        assert_eq!(parse_args(&[]).unwrap(), None);
        assert_eq!(parse_args(&args(&["--minimized"])).unwrap(), None);
    }

    #[test]
    fn parses_check_and_install_commands() {
        assert_eq!(
            parse_args(&args(&["--check"])).unwrap(),
            Some(CliCommand::Check {
                json: false,
                kind: None
            })
        );
        assert_eq!(
            parse_args(&args(&["--check", "--json", "--drivers"])).unwrap(),
            Some(CliCommand::Check {
                json: true,
                kind: Some(ItemKind::Driver)
            })
        );
        assert_eq!(
            parse_args(&args(&["--install", "winget:A", "nvidia:gpu", "--json"])).unwrap(),
            Some(CliCommand::Install {
                json: true,
                ids: vec!["winget:A".into(), "nvidia:gpu".into()]
            })
        );
        assert_eq!(
            parse_args(&args(&["--help"])).unwrap(),
            Some(CliCommand::Help)
        );
        assert_eq!(
            parse_args(&args(&["--version"])).unwrap(),
            Some(CliCommand::Version)
        );
    }

    #[test]
    fn rejects_invalid_combinations() {
        assert!(parse_args(&args(&["--check", "--install", "winget:A"])).is_err());
        assert!(parse_args(&args(&["--install"])).is_err());
        assert!(parse_args(&args(&["--check", "--drivers", "--software"])).is_err());
        assert!(parse_args(&args(&["--check", "unexpected"])).is_err());
        assert!(parse_args(&args(&["--install", "--bogus"])).is_err());
        assert!(parse_args(&args(&["--check", "--bogus"])).is_err());
    }

    #[test]
    fn formats_human_output() {
        let scan = ScanResult {
            items: vec![UpdateItem {
                id: "winget:App.A".into(),
                kind: ItemKind::Software,
                source: Source::Winget,
                category: "software".into(),
                name: "App A".into(),
                publisher: Some("Vendor".into()),
                installed_version: Some("1.0".into()),
                available_version: "2.0".into(),
                release_date: Some("2026-12-01".into()),
                size_bytes: None,
                details_url: None,
                install_kind: InstallKind::Winget,
            }],
            up_to_date: Vec::new(),
            source_errors: Vec::new(),
            hardware_error: None,
            cancelled: false,
        };
        let text = format_check_human(&scan);
        assert!(text.contains("Software:"));
        assert!(text.contains("App A  1.0 -> 2.0  [winget:App.A; winget] (2026-12-01)"));
        let empty = ScanResult {
            items: Vec::new(),
            up_to_date: Vec::new(),
            source_errors: Vec::new(),
            hardware_error: None,
            cancelled: false,
        };
        assert!(format_check_human(&empty).contains("No updates available."));

        let summary = InstallSummary {
            results: vec![
                ItemResult {
                    id: "winget:App.A".into(),
                    status: ItemStatus::Done,
                    error: None,
                },
                ItemResult {
                    id: "missing".into(),
                    status: ItemStatus::Failed,
                    error: Some(AppError::new(ErrorCode::UnknownItem)),
                },
            ],
            reboot_required: true,
            safety: None,
        };
        let mut names = HashMap::new();
        names.insert("winget:App.A".to_string(), "App A".to_string());
        let text = format_install_human(&summary, &names);
        assert!(text.contains("done: App A [winget:App.A]"));
        assert!(text.contains("failed: missing [missing]"));
        assert!(text.contains("restart is required"));
    }
}
