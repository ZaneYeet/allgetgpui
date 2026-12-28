//! Single-shot UAC elevation using a persistent same-binary helper process.
//!
//! Root-cause fixes:
//! - Uses an explicit Win32 DACL + Medium Mandatory Label (`S:(ML;;NW;;;ME)`) on the
//!   named pipe so an unelevated (Medium Integrity) GUI process can connect to its
//!   elevated (High Integrity) helper instead of hitting `ERROR_ACCESS_DENIED (5)`.
//! - Stores `authorized` in a lock-free `AtomicBool` so `render()` **never** blocks
//!   on a mutex while UAC or helper startup is in flight (fixes "Not Responding").
//! - Passes `--parent-pid <pid>` so the helper exits automatically when the GUI exits.
//! - Retries `ERROR_PIPE_BUSY` via `WaitNamedPipeW` and logs exact Win32 error codes.

use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::error::{ParcelError, Result};
use crate::logger;
use crate::model::{is_safe_package_id, is_safe_uninstall_id, PackageManager, TaskKind};
use crate::progress::ProgressSnapshot;

/// Strictly typed IPC request sent to the elevated helper (no arbitrary shell execution).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HelperRequest {
    Ping,
    RunPackage {
        manager: PackageManager,
        kind: TaskKind,
        package_id: String,
        silent: bool,
    },
    Shutdown,
}

/// Streaming IPC response line sent back by the elevated helper.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum HelperResponse {
    Pong {
        pid: u32,
    },
    Started {
        pid: u32,
    },
    Progress {
        snapshot: ProgressSnapshot,
    },
    Done {
        ok: bool,
        message: String,
    },
}

/// Return true if this process is already running with Administrator privileges.
#[cfg(target_os = "windows")]
#[must_use]
pub fn is_process_elevated() -> bool {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: Standard Win32 token elevation query with properly sized output struct
    // and deterministic handle cleanup.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation: TOKEN_ELEVATION = zeroed();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        CloseHandle(token);
        ok != 0 && elevation.TokenIsElevated != 0
    }
}

#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn is_process_elevated() -> bool {
    false
}

/// Inner state shared across UI & worker threads.
struct SessionInner {
    authorized: AtomicBool,
    helper_pid: AtomicU32,
    #[cfg(target_os = "windows")]
    pipe_name: Mutex<Option<String>>,
    /// Serializes `ensure_authorized` without ever blocking `is_authorized()` on the UI thread.
    auth_gate: Mutex<()>,
}

/// Shared handle to an optionally active elevated helper session.
#[derive(Clone)]
pub struct ElevatedSession {
    inner: Arc<SessionInner>,
}

impl Default for ElevatedSession {
    fn default() -> Self {
        Self {
            inner: Arc::new(SessionInner {
                authorized: AtomicBool::new(is_process_elevated()),
                helper_pid: AtomicU32::new(if is_process_elevated() {
                    std::process::id()
                } else {
                    0
                }),
                #[cfg(target_os = "windows")]
                pipe_name: Mutex::new(None),
                auth_gate: Mutex::new(()),
            }),
        }
    }
}

impl ElevatedSession {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Lock-free check suitable for `render()` — never blocks the UI thread.
    #[must_use]
    pub fn is_authorized(&self) -> bool {
        self.inner.authorized.load(Ordering::Relaxed)
    }

    /// Return the elevated helper process PID when active (lock-free).
    #[must_use]
    pub fn helper_pid(&self) -> Option<u32> {
        let pid = self.inner.helper_pid.load(Ordering::Relaxed);
        (pid != 0).then_some(pid)
    }

    /// Authorize Administrator access **once** by launching the same binary elevated.
    ///
    /// Returns immediately if already elevated or if a helper is already active.
    pub fn ensure_authorized(&self) -> Result<()> {
        if self.is_authorized() {
            return Ok(());
        }

        let _gate = self
            .inner
            .auth_gate
            .lock()
            .map_err(|_| ParcelError::Helper("authorization gate poisoned".into()))?;
        if self.is_authorized() {
            return Ok(());
        }

        self.authorize_inner()
    }

    fn authorize_inner(&self) -> Result<()> {
        #[cfg(target_os = "windows")]
        {
            let pipe_name = generate_pipe_name()?;
            logger::info(&format!("Requesting UAC elevation for helper pipe {pipe_name}"));

            spawn_elevated_helper(&pipe_name, std::process::id())?;
            logger::info("ShellExecuteW(runas) succeeded; waiting for helper handshake");

            // Allow up to 30s after UAC returns (first-run Defender scan can add a few seconds).
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                let last_err = match send_once(&pipe_name, &HelperRequest::Ping, &mut |_| {}, &mut |_| {}) {
                    Ok(HelperResponse::Pong { pid }) => {
                        if let Ok(mut guard) = self.inner.pipe_name.lock() {
                            *guard = Some(pipe_name);
                        }
                        self.inner.helper_pid.store(pid, Ordering::Relaxed);
                        self.inner.authorized.store(true, Ordering::Relaxed);
                        logger::info(&format!("Elevated helper handshake succeeded (pid={pid})"));
                        return Ok(());
                    }
                    Ok(other) => format!("unexpected response: {other:?}"),
                    Err(err) => err.to_string(),
                };
                if std::time::Instant::now() >= deadline {
                    logger::error(&format!("Helper handshake timed out: {last_err}"));
                    return Err(ParcelError::Helper(format!(
                        "Helper started but pipe handshake failed ({last_err}). Check %LOCALAPPDATA%\\allgetgpui\\allgetgpui.log"
                    )));
                }
                std::thread::sleep(std::time::Duration::from_millis(120));
            }
        }

        #[cfg(not(target_os = "windows"))]
        {
            Err(ParcelError::ElevationDeclined)
        }
    }

    /// Run a package command inside the elevated helper, streaming live progress updates.
    pub fn run_package(
        &self,
        manager: PackageManager,
        kind: TaskKind,
        package_id: &str,
        silent: bool,
        on_pid: &mut dyn FnMut(u32),
        on_progress: &mut dyn FnMut(ProgressSnapshot),
    ) -> Result<()> {
        let id_ok = match kind {
            TaskKind::Uninstall | TaskKind::ForceUninstall => is_safe_uninstall_id(package_id),
            TaskKind::Install | TaskKind::Update => is_safe_package_id(package_id),
        };
        if !id_ok {
            return Err(ParcelError::InvalidPackageId(package_id.to_string()));
        }

        #[cfg(target_os = "windows")]
        {
            let pipe = {
                let guard = self
                    .inner
                    .pipe_name
                    .lock()
                    .map_err(|_| ParcelError::Helper("session lock poisoned".into()))?;
                guard.clone().ok_or(ParcelError::ElevationDeclined)?
            };

            let req = HelperRequest::RunPackage {
                manager,
                kind,
                package_id: package_id.to_string(),
                silent,
            };

            match send_once(&pipe, &req, on_pid, on_progress) {
                Ok(HelperResponse::Done { ok: true, .. }) => Ok(()),
                Ok(HelperResponse::Done { ok: false, message }) => Err(ParcelError::ProcessFailed {
                    code: -1,
                    message,
                }),
                Ok(_) => Err(ParcelError::Helper("unexpected response".into())),
                Err(err) => {
                    logger::error(&format!("Helper pipe error during {package_id}: {err}"));
                    // Only clear the session if the helper pipe truly disappeared (ERROR_FILE_NOT_FOUND = 2
                    // or ERROR_BROKEN_PIPE = 109). NEVER drop the session on ERROR_PIPE_BUSY (231) —
                    // doing so caused duplicate UAC prompts and multiple helpers!
                    let helper_gone = matches!(
                        &err,
                        ParcelError::Io(io_err)
                            if matches!(io_err.raw_os_error(), Some(2 | 109))
                    );
                    if helper_gone
                        && let Ok(mut guard) = self.inner.pipe_name.lock()
                        && guard.as_deref() == Some(pipe.as_str())
                    {
                        *guard = None;
                        self.inner.helper_pid.store(0, Ordering::Relaxed);
                        self.inner.authorized.store(false, Ordering::Relaxed);
                    }
                    Err(err)
                }
            }
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = (manager, kind, package_id, silent, on_pid, on_progress);
            Err(ParcelError::ElevationDeclined)
        }
    }

    /// Gracefully shut down the elevated helper if running (short timeout so closing never hangs).
    pub fn shutdown(&self) {
        self.inner
            .authorized
            .store(is_process_elevated(), Ordering::Relaxed);
        self.inner.helper_pid.store(
            if is_process_elevated() {
                std::process::id()
            } else {
                0
            },
            Ordering::Relaxed,
        );
        #[cfg(target_os = "windows")]
        {
            let pipe = self.inner.pipe_name.lock().ok().and_then(|mut g| g.take());
            if let Some(name) = pipe {
                logger::info("Shutting down elevated helper");
                // Send shutdown with a short timeout on a detached thread so UI exit never blocks.
                std::thread::Builder::new()
                    .name("allgetgpui-helper-shutdown".into())
                    .spawn(move || {
                        let _ = send_once_timeout(
                            &name,
                            &HelperRequest::Shutdown,
                            std::time::Duration::from_millis(300),
                            &mut |_| {},
                            &mut |_| {},
                        );
                    })
                    .ok();
            }
        }
    }
}

impl Drop for ElevatedSession {
    fn drop(&mut self) {
        if Arc::strong_count(&self.inner) == 1 && !is_process_elevated() {
            self.shutdown();
        }
    }
}

/// Validate strict pipe name format: `\\.\pipe\allgetgpui-elevated-<digits>-<32 hex chars>`.
fn is_valid_pipe_name(pipe_name: &str) -> bool {
    let Some(rest) = pipe_name.strip_prefix(r"\\.\pipe\allgetgpui-elevated-") else {
        return false;
    };
    let Some((pid_part, hex_part)) = rest.split_once('-') else {
        return false;
    };
    !pid_part.is_empty()
        && pid_part.chars().all(|c| c.is_ascii_digit())
        && hex_part.len() == 32
        && hex_part.chars().all(|c| c.is_ascii_hexdigit())
}

/// Validate a Windows SID string (`S-1-...` containing only ASCII digits and hyphens).
fn is_valid_sid(sid: &str) -> bool {
    sid.starts_with("S-1-")
        && sid.len() <= 128
        && sid.chars().all(|c| c == 'S' || c == '-' || c.is_ascii_digit())
}

/// Retrieve the current process user's SID string (e.g. `S-1-5-21-...`).
#[cfg(target_os = "windows")]
fn current_user_sid() -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut needed = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            CloseHandle(token);
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        let token_user = &*(buf.as_ptr().cast::<TOKEN_USER>());
        let mut str_sid: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(token_user.User.Sid, &mut str_sid) == 0 || str_sid.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *str_sid.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(str_sid, len);
        let result = String::from_utf16_lossy(slice);
        LocalFree(str_sid.cast());
        is_valid_sid(&result).then_some(result)
    }
}

/// Entry point when invoked as its own elevated helper (`allgetgpui.exe --helper-pipe <name> --parent-pid <pid> --client-sid <sid>`).
#[cfg(target_os = "windows")]
pub fn run_helper_server(
    pipe_name: &str,
    parent_pid: Option<u32>,
    client_sid: Option<&str>,
) -> Result<()> {
    use std::ffi::OsStr;
    use std::fs::File;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    if !is_valid_pipe_name(pipe_name) {
        return Err(ParcelError::Helper("invalid helper pipe name format".into()));
    }

    logger::info(&format!(
        "Elevated helper started (elevated={}, parent_pid={parent_pid:?}, pipe={pipe_name})",
        is_process_elevated()
    ));

    // Watchdog: exit automatically when parent GUI terminates so helpers never leak.
    if let Some(pid) = parent_pid {
        std::thread::Builder::new()
            .name("allgetgpui-parent-watch".into())
            .spawn(move || watch_parent_exit(pid))
            .ok();
    }

    // Security audit hardening: restrict pipe DACL strictly to SYSTEM (SY), Administrators (BA),
    // and the **exact caller user SID** (never broad `IU` = any Interactive User on multi-user hosts).
    // Keep Medium Mandatory Label so the unelevated same-user GUI connects cleanly.
    let sddl = match client_sid.filter(|s| is_valid_sid(s)) {
        Some(sid) => format!("D:(A;;GRGW;;;SY)(A;;GRGW;;;BA)(A;;GRGW;;;{sid})S:(ML;;NW;;;ME)"),
        None => match current_user_sid() {
            Some(sid) => format!("D:(A;;GRGW;;;SY)(A;;GRGW;;;BA)(A;;GRGW;;;{sid})S:(ML;;NW;;;ME)"),
            None => "D:(A;;GRGW;;;SY)(A;;GRGW;;;BA)S:(ML;;NW;;;ME)".to_string(),
        },
    };
    let wide_sddl: Vec<u16> = OsStr::new(&sddl)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut sd: *mut core::ffi::c_void = std::ptr::null_mut();
    let sd_ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide_sddl.as_ptr(),
            1, // SDDL_REVISION_1
            &mut sd,
            std::ptr::null_mut(),
        )
    };
    if sd_ok == 0 {
        let err = std::io::Error::last_os_error();
        logger::error(&format!("Failed to build pipe security descriptor: {err}"));
        return Err(ParcelError::Io(err));
    }

    let wide_name: Vec<u16> = OsStr::new(pipe_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // Spawn 4 concurrent pipe acceptors so parallel installs/updates never hit
    // ERROR_PIPE_BUSY (231) while another client is connecting.
    let should_stop = Arc::new(AtomicBool::new(false));
    let sd_addr = sd as usize;
    std::thread::scope(|scope| {
        for worker_ix in 0..4 {
            let name_ref = &wide_name;
            let stop_ref = &should_stop;
            scope.spawn(move || {
                let sa = SECURITY_ATTRIBUTES {
                    nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: sd_addr as *mut core::ffi::c_void,
                    bInheritHandle: 0,
                };
                while !stop_ref.load(Ordering::Relaxed) {
                    // SAFETY: Valid null-terminated UTF-16 pipe path, valid SECURITY_ATTRIBUTES
                    // pointing to `sd` (alive for the entire scope), local-only via PIPE_REJECT_REMOTE_CLIENTS.
                    let handle = unsafe {
                        CreateNamedPipeW(
                            name_ref.as_ptr(),
                            PIPE_ACCESS_DUPLEX,
                            PIPE_TYPE_BYTE
                                | PIPE_READMODE_BYTE
                                | PIPE_WAIT
                                | PIPE_REJECT_REMOTE_CLIENTS,
                            32,
                            64 * 1024,
                            64 * 1024,
                            0,
                            &sa,
                        )
                    };
                    if handle == INVALID_HANDLE_VALUE {
                        let err = std::io::Error::last_os_error();
                        logger::error(&format!("CreateNamedPipeW[{worker_ix}] failed: {err}"));
                        std::thread::sleep(std::time::Duration::from_millis(50));
                        continue;
                    }

                    let connected = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
                    if connected == 0 {
                        let err = std::io::Error::last_os_error();
                        // ERROR_PIPE_CONNECTED (535) means the client connected between create & connect.
                        if err.raw_os_error() != Some(535) {
                            logger::warn(&format!("ConnectNamedPipe[{worker_ix}] failed: {err}"));
                            unsafe {
                                CloseHandle(handle);
                            }
                            continue;
                        }
                    }

                    // SAFETY: `handle` is an open, connected, valid Win32 handle exclusively owned here.
                    let file = unsafe { File::from_raw_handle(handle) };
                    let stop_flag = stop_ref.clone();
                    std::thread::Builder::new()
                        .name("allgetgpui-helper-conn".into())
                        .spawn(move || {
                            if handle_helper_client(file) {
                                stop_flag.store(true, Ordering::Relaxed);
                                std::process::exit(0);
                            }
                        })
                        .ok();
                }
            });
        }
    });

    unsafe {
        LocalFree(sd);
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn watch_parent_exit(parent_pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, parent_pid);
        if handle.is_null() {
            return;
        }
        WaitForSingleObject(handle, INFINITE);
        CloseHandle(handle);
    }
    logger::info("Parent GUI exited; elevated helper shutting down");
    std::process::exit(0);
}

#[cfg(not(target_os = "windows"))]
pub fn run_helper_server(
    _pipe_name: &str,
    _parent_pid: Option<u32>,
    _client_sid: Option<&str>,
) -> Result<()> {
    Err(ParcelError::Helper("helper only supported on Windows".into()))
}

#[cfg(target_os = "windows")]
fn handle_helper_client(pipe: std::fs::File) -> bool {
    let mut writer = match pipe.try_clone() {
        Ok(w) => w,
        Err(_) => return false,
    };
    // Security hardening: cap IPC request line to 8 KiB so a same-user process cannot
    // exhaust the elevated helper's memory by sending an unbounded line.
    const MAX_IPC_LINE_BYTES: u64 = 8 * 1024;
    let mut reader = BufReader::with_capacity(4096, pipe.take(MAX_IPC_LINE_BYTES));
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
        return false;
    }

    let req: HelperRequest = match serde_json::from_str(line.trim()) {
        Ok(r) => r,
        Err(err) => {
            logger::warn(&format!("Malformed helper request: {err}"));
            let _ = write_json_line(
                &mut writer,
                &HelperResponse::Done {
                    ok: false,
                    message: format!("Malformed request: {err}"),
                },
            );
            return false;
        }
    };

    match req {
        HelperRequest::Ping => {
            let _ = write_json_line(
                &mut writer,
                &HelperResponse::Pong {
                    pid: std::process::id(),
                },
            );
            false
        }
        HelperRequest::Shutdown => {
            logger::info("Helper received Shutdown");
            let _ = write_json_line(
                &mut writer,
                &HelperResponse::Done {
                    ok: true,
                    message: "shutting down".into(),
                },
            );
            true
        }
        HelperRequest::RunPackage {
            manager,
            kind,
            package_id,
            silent,
        } => {
            let id_ok = match kind {
                TaskKind::Uninstall | TaskKind::ForceUninstall => is_safe_uninstall_id(&package_id),
                TaskKind::Install | TaskKind::Update => is_safe_package_id(&package_id),
            };
            if !id_ok || manager.runs_unelevated() {
                let _ = write_json_line(
                    &mut writer,
                    &HelperResponse::Done {
                        ok: false,
                        message: "Rejected unsafe or unelevated-only request".into(),
                    },
                );
                return false;
            }

            logger::info(&format!(
                "Helper executing {} {} via {}",
                kind.verb(),
                package_id,
                manager.as_str()
            ));

            let writer_cell = std::cell::RefCell::new(&mut writer);
            let res = crate::engine::execute_package_local(
                manager,
                kind,
                &package_id,
                silent,
                None,
                &mut |pid| {
                    if let Ok(mut w) = writer_cell.try_borrow_mut() {
                        let _ = write_json_line(&mut **w, &HelperResponse::Started { pid });
                    }
                },
                &mut |snapshot| {
                    if let Ok(mut w) = writer_cell.try_borrow_mut() {
                        let _ = write_json_line(&mut **w, &HelperResponse::Progress { snapshot });
                    }
                },
            );

            let response = match res {
                Ok(()) => {
                    logger::info(&format!("Helper completed {} {}", kind.verb(), package_id));
                    HelperResponse::Done {
                        ok: true,
                        message: String::new(),
                    }
                }
                Err(ParcelError::UpdateNotApplicable(msg)) => {
                    logger::info(&format!(
                        "Helper skipped inapplicable {} {}: {msg}",
                        kind.verb(),
                        package_id
                    ));
                    HelperResponse::Done {
                        ok: false,
                        message: format!("Update skipped: {msg}"),
                    }
                }
                Err(ParcelError::RequiresUserScope(msg)) => {
                    logger::info(&format!(
                        "Helper handing user-scope {} {} back to unelevated UI",
                        kind.verb(),
                        package_id
                    ));
                    HelperResponse::Done {
                        ok: false,
                        message: format!("Requires user scope: {msg}"),
                    }
                }
                Err(err) => {
                    logger::error(&format!("Helper failed {} {}: {err}", kind.verb(), package_id));
                    HelperResponse::Done {
                        ok: false,
                        message: err.to_string(),
                    }
                }
            };
            let _ = write_json_line(&mut writer, &response);
            false
        }
    }
}

#[cfg(target_os = "windows")]
fn write_json_line(writer: &mut impl Write, payload: &HelperResponse) -> std::io::Result<()> {
    serde_json::to_writer(&mut *writer, payload)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    writer.write_all(b"\n")?;
    writer.flush()
}

#[cfg(target_os = "windows")]
fn generate_pipe_name() -> Result<String> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce)
        .map_err(|err| ParcelError::Helper(format!("CSPRNG failed: {err}")))?;
    let mut hex = String::with_capacity(32);
    for byte in nonce {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(format!(
        r"\\.\pipe\allgetgpui-elevated-{}-{hex}",
        std::process::id()
    ))
}

#[cfg(target_os = "windows")]
fn spawn_elevated_helper(pipe_name: &str, parent_pid: u32) -> Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let exe = std::env::current_exe()?;
    let verb: Vec<u16> = OsStr::new("runas")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let file: Vec<u16> = exe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let sid_arg = current_user_sid()
        .map(|sid| format!(" --client-sid {sid}"))
        .unwrap_or_default();
    let params_str = format!("--helper-pipe {pipe_name} --parent-pid {parent_pid}{sid_arg}");
    let params: Vec<u16> = OsStr::new(&params_str)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: All string pointers are null-terminated UTF-16 buffers alive for the duration of the call.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_HIDE,
        )
    };
    let code = result as isize;
    if code <= 32 {
        logger::warn(&format!("ShellExecuteW(runas) failed with code {code}"));
        return Err(ParcelError::ElevationDeclined);
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn open_pipe_with_timeout(
    pipe_name: &str,
    timeout: std::time::Duration,
) -> std::io::Result<std::fs::File> {
    use std::ffi::OsStr;
    use std::fs::OpenOptions;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;

    let wide: Vec<u16> = OsStr::new(pipe_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match OpenOptions::new().read(true).write(true).open(pipe_name) {
            Ok(file) => return Ok(file),
            Err(err) if err.raw_os_error() == Some(231) && std::time::Instant::now() < deadline => {
                // ERROR_PIPE_BUSY: wait for an available instance and retry cleanly.
                let wait_ms = timeout.as_millis().clamp(50, 1000) as u32;
                unsafe {
                    WaitNamedPipeW(wide.as_ptr(), wait_ms);
                }
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(target_os = "windows")]
fn send_once(
    pipe_name: &str,
    req: &HelperRequest,
    on_pid: &mut dyn FnMut(u32),
    on_progress: &mut dyn FnMut(ProgressSnapshot),
) -> Result<HelperResponse> {
    send_once_timeout(
        pipe_name,
        req,
        std::time::Duration::from_secs(10),
        on_pid,
        on_progress,
    )
}

#[cfg(target_os = "windows")]
fn send_once_timeout(
    pipe_name: &str,
    req: &HelperRequest,
    timeout: std::time::Duration,
    on_pid: &mut dyn FnMut(u32),
    on_progress: &mut dyn FnMut(ProgressSnapshot),
) -> Result<HelperResponse> {
    let mut file = open_pipe_with_timeout(pipe_name, timeout)?;
    serde_json::to_writer(&mut file, req)?;
    file.write_all(b"\n")?;
    file.flush()?;

    let reader = BufReader::with_capacity(4096, file);
    let mut last_response = None;
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let resp: HelperResponse = serde_json::from_str(line.trim())?;
        match resp {
            HelperResponse::Started { pid } => {
                on_pid(pid);
            }
            HelperResponse::Progress { snapshot } => {
                on_progress(snapshot);
            }
            terminal => {
                last_response = Some(terminal);
                break;
            }
        }
    }

    last_response.ok_or_else(|| ParcelError::Helper("helper closed pipe without response".into()))
}
