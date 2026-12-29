//! Privileged helper: the UI process runs non-elevated and starts the same executable with
//! `--helper --pipe <name>` through UAC (`runas`). The helper executes privileged operations
//! (driver/program installation, backup restore, reboot) and streams NDJSON messages over a
//! named pipe.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, WriteHalf};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
use tokio::sync::mpsc::UnboundedSender;

use crate::errors::{AppError, AppResult, ErrorCode};
use crate::helper::{self, HelperControl, HelperMessage, HelperRequest};
use crate::http::Http;
use crate::job::{self, JobEvents};
use crate::model::{InstallSummary, ItemResult, JobProgress, SafetyReport};
use crate::state::{AppState, CachedItem, ControlFlags};
use crate::{backups, install, paths};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(120);
/// HRESULT_FROM_WIN32(ERROR_CANCELLED): the user declined the UAC prompt.
const HRESULT_CANCELLED: i32 = 0x8007_04C7u32 as i32;

/// Holds the control channel to the currently running elevated helper, so cancel/pause commands
/// can reach it while it executes a job.
#[derive(Default)]
pub struct HelperControlState {
    sender: Mutex<Option<UnboundedSender<HelperControl>>>,
}

impl HelperControlState {
    pub fn send(&self, control: HelperControl) {
        if let Ok(guard) = self.sender.lock() {
            if let Some(sender) = guard.as_ref() {
                let _ = sender.send(control);
            }
        }
    }

    fn install(&self, sender: UnboundedSender<HelperControl>) -> ControlSenderGuard<'_> {
        if let Ok(mut guard) = self.sender.lock() {
            *guard = Some(sender);
        }
        ControlSenderGuard { state: self }
    }
}

struct ControlSenderGuard<'a> {
    state: &'a HelperControlState,
}

impl Drop for ControlSenderGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.sender.lock() {
            *guard = None;
        }
    }
}

/// Starts the elevated helper with `runas` and returns its process id.
fn launch_elevated_helper(pipe_name: &str) -> AppResult<u32> {
    use std::os::windows::ffi::OsStrExt;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::GetProcessId;
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let exe = std::env::current_exe().map_err(|err| {
        AppError::with_detail(
            ErrorCode::HelperUnavailable,
            format!("cannot resolve the application path: {err}"),
        )
    })?;
    let params = format!("--helper --pipe {pipe_name}");
    let verb: Vec<u16> = "runas\0".encode_utf16().collect();
    let file: Vec<u16> = exe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let parameters: Vec<u16> = params.encode_utf16().chain(std::iter::once(0)).collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    if let Err(err) = unsafe { ShellExecuteExW(&mut info) } {
        if err.code().0 == HRESULT_CANCELLED {
            return Err(AppError::new(ErrorCode::ElevationCancelled));
        }
        return Err(AppError::with_detail(
            ErrorCode::HelperUnavailable,
            format!("ShellExecuteExW failed: {err}"),
        ));
    }
    let helper_pid = if info.hProcess.is_invalid() {
        0
    } else {
        let pid = unsafe { GetProcessId(info.hProcess) };
        let _ = unsafe { CloseHandle(info.hProcess) };
        pid
    };
    if helper_pid == 0 {
        return Err(AppError::with_detail(
            ErrorCode::HelperUnavailable,
            "the elevated helper process was not created",
        ));
    }
    Ok(helper_pid)
}

/// Process id of the client connected to our helper pipe.
fn pipe_client_pid(server: &tokio::net::windows::named_pipe::NamedPipeServer) -> AppResult<u32> {
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Pipes::GetNamedPipeClientProcessId;

    let mut pid = 0u32;
    unsafe { GetNamedPipeClientProcessId(HANDLE(server.as_raw_handle()), &mut pid) }.map_err(
        |err| {
            AppError::with_detail(
                ErrorCode::HelperUnavailable,
                format!("cannot identify the helper process: {err}"),
            )
        },
    )?;
    Ok(pid)
}

async fn write_loop(
    mut write_half: WriteHalf<NamedPipeServer>,
    request_line: String,
    mut controls: tokio::sync::mpsc::UnboundedReceiver<HelperControl>,
) {
    if write_half.write_all(request_line.as_bytes()).await.is_err() {
        return;
    }
    let _ = write_half.flush().await;
    while let Some(control) = controls.recv().await {
        let Some(line) = helper::encode_line(&control) else {
            continue;
        };
        if write_half.write_all(line.as_bytes()).await.is_err() {
            return;
        }
        if write_half.write_all(b"\n").await.is_err() {
            return;
        }
        let _ = write_half.flush().await;
    }
}

/// Launches the helper, sends one request and forwards non-terminal messages until the helper
/// replies with a terminal message (or an error). While the helper runs, control messages
/// (cancel/pause/resume) can be sent over the same pipe through `control`.
async fn call_helper<F>(
    request: HelperRequest,
    control: Option<&HelperControlState>,
    mut on_message: F,
) -> AppResult<HelperMessage>
where
    F: FnMut(HelperMessage),
{
    let pipe_name = format!(r"\\.\pipe\drivyn-helper-{}", uuid::Uuid::new_v4());
    let server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&pipe_name)
        .map_err(|err| {
            AppError::with_detail(
                ErrorCode::HelperUnavailable,
                format!("cannot create the helper pipe: {err}"),
            )
        })?;
    let launch_name = pipe_name.clone();
    let helper_pid = tokio::task::spawn_blocking(move || launch_elevated_helper(&launch_name))
        .await
        .map_err(|err| {
            AppError::with_detail(
                ErrorCode::HelperUnavailable,
                format!("helper launch task failed: {err}"),
            )
        })??;
    match tokio::time::timeout(CONNECT_TIMEOUT, server.connect()).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            return Err(AppError::with_detail(
                ErrorCode::HelperUnavailable,
                format!("helper connection failed: {err}"),
            ));
        }
        Err(_) => {
            return Err(AppError::with_detail(
                ErrorCode::HelperUnavailable,
                "helper did not connect in time",
            ));
        }
    }
    // Only the helper process we started may answer on this pipe.
    let client_pid = pipe_client_pid(&server)?;
    if client_pid != helper_pid {
        return Err(AppError::with_detail(
            ErrorCode::HelperUnavailable,
            format!(
                "unexpected client on the helper pipe (pid {client_pid}, expected {helper_pid})"
            ),
        ));
    }

    let (read_half, write_half) = tokio::io::split(server);
    let mut line = serde_json::to_string(&request).map_err(|err| {
        AppError::with_detail(
            ErrorCode::Internal,
            format!("cannot encode the helper request: {err}"),
        )
    })?;
    line.push('\n');

    let (control_tx, control_rx) = tokio::sync::mpsc::unbounded_channel();
    let control_guard = control.map(|state| state.install(control_tx));
    let writer = tokio::spawn(write_loop(write_half, line, control_rx));

    let result = async {
        let mut reader = BufReader::new(read_half);
        let mut buffer = String::new();
        loop {
            buffer.clear();
            let read = reader.read_line(&mut buffer).await.map_err(|err| {
                AppError::with_detail(
                    ErrorCode::HelperUnavailable,
                    format!("helper connection failed: {err}"),
                )
            })?;
            if read == 0 {
                return Err(AppError::with_detail(
                    ErrorCode::HelperUnavailable,
                    "helper closed the connection unexpectedly",
                ));
            }
            let Some(message) = helper::parse_message(buffer.trim_end()) else {
                continue;
            };
            if message.is_terminal() {
                return match message {
                    HelperMessage::Error { error } => Err(error),
                    other => Ok(other),
                };
            }
            on_message(message);
        }
    }
    .await;

    drop(control_guard);
    writer.abort();
    result
}

/// Runs an install job in the elevated helper and forwards its events to the UI.
pub async fn install_items(
    items: Vec<CachedItem>,
    ids: Vec<String>,
    events: Arc<dyn JobEvents>,
    control: &HelperControlState,
) -> AppResult<InstallSummary> {
    let request = HelperRequest::InstallItems { items, ids };
    let reply = call_helper(request, Some(control), |message| match message {
        HelperMessage::Job { progress } => events.job(progress),
        HelperMessage::ItemFinished { result } => events.item_finished(&result),
        HelperMessage::Safety { report } => events.safety(&report),
        HelperMessage::Log { line } => {
            tracing::info!("{line}");
            events.log(&line);
        }
        _ => {}
    })
    .await?;
    match reply {
        HelperMessage::InstallFinished { summary } => Ok(summary),
        _ => Err(AppError::with_detail(
            ErrorCode::HelperUnavailable,
            "unexpected helper response",
        )),
    }
}

/// Restores a driver backup snapshot (or one `.inf` from it) in the elevated helper.
pub async fn restore_driver_backup(name: String, inf: Option<String>) -> AppResult<()> {
    let request = HelperRequest::RestoreDriverBackup { name, inf };
    let reply = call_helper(request, None, |_| {}).await?;
    match reply {
        HelperMessage::RestoreFinished => Ok(()),
        _ => Err(AppError::with_detail(
            ErrorCode::HelperUnavailable,
            "unexpected helper response",
        )),
    }
}

/// Restarts Windows from the elevated helper.
pub async fn reboot_now() -> AppResult<()> {
    let reply = call_helper(HelperRequest::RebootNow, None, |_| {}).await?;
    match reply {
        HelperMessage::RebootFinished => Ok(()),
        _ => Err(AppError::with_detail(
            ErrorCode::HelperUnavailable,
            "unexpected helper response",
        )),
    }
}

fn send_message(tx: &UnboundedSender<String>, message: HelperMessage) {
    if let Some(line) = helper::encode_line(&message) {
        let _ = tx.send(line);
    }
}

struct PipeEvents {
    tx: UnboundedSender<String>,
}

impl PipeEvents {
    fn send(&self, message: HelperMessage) {
        send_message(&self.tx, message);
    }
}

impl JobEvents for PipeEvents {
    fn job(&self, progress: JobProgress) {
        self.send(HelperMessage::Job { progress });
    }

    fn item_finished(&self, result: &ItemResult) {
        self.send(HelperMessage::ItemFinished {
            result: result.clone(),
        });
    }

    fn safety(&self, report: &SafetyReport) {
        self.send(HelperMessage::Safety {
            report: report.clone(),
        });
    }

    fn log(&self, line: &str) {
        self.send(HelperMessage::Log {
            line: line.to_string(),
        });
    }
}

/// Entry point of the elevated helper mode (`drivyn.exe --helper --pipe <name>`).
pub fn run_helper(pipe_name: &str) -> ! {
    let code = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => match runtime.block_on(helper_session(pipe_name)) {
            Ok(()) => 0,
            Err(err) => {
                eprintln!("drivyn helper: {err}");
                1
            }
        },
        Err(err) => {
            eprintln!("drivyn helper: cannot start the runtime: {err}");
            1
        }
    };
    std::process::exit(code);
}

/// Verifies that the pipe server belongs to the Drivyn executable (the non-elevated UI), so a
/// helper started for another process cannot be driven by it.
fn verify_pipe_server(client: &tokio::net::windows::named_pipe::NamedPipeClient) -> AppResult<()> {
    use std::os::windows::io::AsRawHandle;

    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let mut server_pid = 0u32;
    unsafe { GetNamedPipeServerProcessId(HANDLE(client.as_raw_handle()), &mut server_pid) }
        .map_err(|err| {
            AppError::with_detail(
                ErrorCode::HelperUnavailable,
                format!("cannot identify the UI pipe: {err}"),
            )
        })?;
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, server_pid) }
        .map_err(|err| {
            AppError::with_detail(
                ErrorCode::HelperUnavailable,
                format!("cannot open the UI process: {err}"),
            )
        })?;
    let mut buffer = vec![0u16; 1024];
    let mut length = buffer.len() as u32;
    let query = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
    };
    let _ = unsafe { CloseHandle(process) };
    query.map_err(|err| {
        AppError::with_detail(
            ErrorCode::HelperUnavailable,
            format!("cannot read the UI image path: {err}"),
        )
    })?;
    let server_path = String::from_utf16_lossy(&buffer[..length as usize]);
    let own_path = std::env::current_exe().map_err(|err| {
        AppError::with_detail(
            ErrorCode::HelperUnavailable,
            format!("cannot resolve the helper path: {err}"),
        )
    })?;
    if !server_path.eq_ignore_ascii_case(&own_path.to_string_lossy()) {
        return Err(AppError::with_detail(
            ErrorCode::HelperUnavailable,
            format!("helper pipe belongs to an unexpected process: {server_path}"),
        ));
    }
    Ok(())
}

async fn helper_session(pipe_name: &str) -> AppResult<()> {
    if !pipe_name.starts_with(r"\\.\pipe\drivyn-helper-") {
        return Err(AppError::with_detail(
            ErrorCode::InvalidRequest,
            "invalid helper pipe name",
        ));
    }
    let mut client = None;
    for _ in 0..50 {
        match ClientOptions::new().open(pipe_name) {
            Ok(connected) => {
                client = Some(connected);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    let client = client.ok_or_else(|| {
        AppError::with_detail(
            ErrorCode::HelperUnavailable,
            "cannot connect to the UI pipe",
        )
    })?;
    verify_pipe_server(&client)?;

    let (read_half, write_half) = tokio::io::split(client);
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    reader.read_line(&mut line).await.map_err(|err| {
        AppError::with_detail(
            ErrorCode::HelperUnavailable,
            format!("cannot read the helper request: {err}"),
        )
    })?;
    let request = helper::parse_request(line.trim_end()).ok_or_else(|| {
        AppError::with_detail(ErrorCode::InvalidRequest, "invalid helper request")
    })?;

    // Control messages (cancel / pause / resume) can arrive on the same pipe while the job runs.
    let flags = ControlFlags::default();
    let reader_flags = flags.clone();
    let control_reader = tokio::spawn(async move {
        let mut buffer = String::new();
        loop {
            buffer.clear();
            match reader.read_line(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if let Some(control) = helper::parse_control(buffer.trim_end()) {
                        match control {
                            HelperControl::Cancel => reader_flags.cancel_job(),
                            HelperControl::Pause => reader_flags.set_job_paused(true),
                            HelperControl::Resume => reader_flags.set_job_paused(false),
                        }
                    }
                }
            }
        }
    });

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        let mut out = write_half;
        while let Some(line) = rx.recv().await {
            if out.write_all(line.as_bytes()).await.is_err() {
                return;
            }
            if out.write_all(b"\n").await.is_err() {
                return;
            }
        }
        let _ = out.flush().await;
    });

    match request {
        HelperRequest::InstallItems { items, ids } => {
            let _ = tokio::task::spawn_blocking(|| {
                install::cleanup_downloads_dir(&paths::downloads_dir())
            })
            .await;
            let result = async {
                let http = Http::new()?;
                let state = AppState::new_with_control(http, flags.clone());
                state.replace_cache(items);
                let events: Arc<dyn JobEvents> = Arc::new(PipeEvents { tx: tx.clone() });
                job::install_items(&state, ids, &job::RealRuntime, events).await
            }
            .await;
            match result {
                Ok(summary) => send_message(&tx, HelperMessage::InstallFinished { summary }),
                Err(error) => send_message(&tx, HelperMessage::Error { error }),
            }
        }
        HelperRequest::RestoreDriverBackup { name, inf } => {
            let root = paths::backups_dir();
            let result = tokio::task::spawn_blocking(move || match inf {
                Some(inf) => backups::restore_backup_driver(&root, &name, &inf),
                None => backups::restore_backup(&root, &name),
            })
            .await
            .map_err(|err| {
                AppError::with_detail(
                    ErrorCode::Internal,
                    format!("driver restore task failed: {err}"),
                )
            })
            .and_then(|result| result);
            match result {
                Ok(()) => send_message(&tx, HelperMessage::RestoreFinished),
                Err(error) => send_message(&tx, HelperMessage::Error { error }),
            }
        }
        HelperRequest::RebootNow => {
            match std::process::Command::new("shutdown.exe")
                .args(["/r", "/t", "0"])
                .spawn()
            {
                Ok(_) => send_message(&tx, HelperMessage::RebootFinished),
                Err(err) => send_message(
                    &tx,
                    HelperMessage::Error {
                        error: AppError::with_detail(ErrorCode::RebootFailed, err.to_string()),
                    },
                ),
            }
        }
    }

    control_reader.abort();
    drop(tx);
    let _ = writer.await;
    Ok(())
}
