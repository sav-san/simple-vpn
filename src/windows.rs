use crate::{channel, service::Service as Network};
use serde_json::{json, Value};
use std::{
    ffi::{OsStr, OsString},
    fs,
    os::windows::{ffi::OsStringExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use windows_service::{
    define_windows_service,
    service::*,
    service_control_handler::{self, ServiceControlHandlerResult as Reply},
    service_dispatcher,
    service_manager::{ServiceManager, ServiceManagerAccess},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{Diagnostics::ToolHelp::*, Threading::*},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const NAME: &str = "SimpleVPNNetwork";
pub fn agent() -> PathBuf {
    std::env::current_exe().unwrap().with_file_name("agent")
}
pub fn endpoint() -> PathBuf {
    agent().join("control/session-v2.json")
}
pub fn dispatch() -> Result<()> {
    match std::env::args_os()
        .nth(1)
        .and_then(|a| a.into_string().ok())
        .as_deref()
    {
        Some("--service") => service_dispatcher::start(NAME, ffi_main)?,
        Some("--proxy-watch") => crate::proxy_watch::run()?,
        Some("--install-service") => install()?,
        Some("--recover-network") => emergency_unlock()?,
        Some("--unlock-network") => {
            if unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() } == 0 {
                return Err("Administrator privileges required".into());
            }
            crate::kill::unlock(&agent().join("private/kill-switch.json"))?;
        }
        Some("--prepare-upgrade") => prepare_upgrade()?,
        Some("--remove-service") => remove()?,
        Some("--uninstall") => {
            if crate::sysproxy::has_backup() {
                // Give the non-elevated owner a chance to restore WinINet.
                // Keep the installed recovery program in place on failure.
                let _ = channel::request(&endpoint(), "prepareUninstall", Value::Null);
                let deadline = Instant::now() + Duration::from_secs(6);
                while crate::sysproxy::has_backup() {
                    if Instant::now() >= deadline {
                        std::process::exit(2);
                    }
                    thread::sleep(Duration::from_millis(150));
                }
            }
            remove()?;
            stop_owned(false)?
        }
        Some("--stop-legacy") => stop_owned(true)?,
        _ => {
            if let Err(error) = crate::desktop::run() {
                rfd::MessageDialog::new()
                .set_title("SimpleVPN")
                .set_level(rfd::MessageLevel::Error)
                .set_description("Не удалось открыть окно SimpleVPN. Проверьте драйвер видеокарты и доступ к папке профиля Windows. Состояние VPN проверьте отдельно, служба работает независимо от окна.")
                .show();
                return Err(error);
            }
        }
    }
    Ok(())
}
define_windows_service!(ffi_main, service_main);
fn service_main(_: Vec<OsString>) {
    let (tx, rx) = mpsc::channel();
    let Ok(handle) = service_control_handler::register(NAME, move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = tx.send(());
            Reply::NoError
        }
        ServiceControl::Interrogate => Reply::NoError,
        _ => Reply::NotImplemented,
    }) else {
        return;
    };
    let status = |state, code| {
        let _ = handle.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: if state == ServiceState::Running {
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
            } else {
                ServiceControlAccept::empty()
            },
            exit_code: ServiceExitCode::Win32(code),
            checkpoint: 0,
            wait_hint: Duration::from_secs(8),
            process_id: None,
        });
    };
    status(ServiceState::StartPending, 0);
    let Ok(svc) = Network::load(agent()) else {
        status(ServiceState::Stopped, 13);
        return;
    };
    svc.restore_protection();
    let control = svc.clone();
    if channel::serve(&endpoint(), move |cmd, data| control.command(cmd, data)).is_err() {
        status(ServiceState::Stopped, 5);
        return;
    }
    status(ServiceState::Running, 0);
    svc.boot();
    let _ = rx.recv();
    status(ServiceState::StopPending, 0);
    svc.shutdown();
    status(ServiceState::Stopped, 0);
}
fn system(name: &str) -> Command {
    let mut c = Command::new(
        PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join(name),
    );
    c.creation_flags(0x08000000);
    c
}
fn prepare() -> Result<()> {
    let raw = system("whoami.exe")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()?;
    let line = String::from_utf8_lossy(&raw.stdout);
    let sid = regex::Regex::new(r#"S-1-\d+(?:-\d+)+"$"#)?
        .find(line.trim())
        .ok_or("Missing SID")?
        .as_str()
        .trim_end_matches('"');
    for dir in ["private", "control"] {
        let path = agent().join(dir);
        if path.exists() {
            if !path.is_dir() || path.is_symlink() {
                return Err("Invalid settings path".into());
            }
            continue; // 0.1.x already restricted these folders to the original owner.
        }
        fs::create_dir(&path)?;
        let mut cmd = system("icacls.exe");
        cmd.arg(&path).args([
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)F",
            "*S-1-5-32-544:(OI)(CI)F",
        ]);
        if dir == "control" {
            cmd.arg(format!("*{sid}:(OI)(CI)RX"));
        }
        if !cmd.status()?.success() {
            let _ = fs::remove_dir(&path);
            return Err("ACL".into());
        }
    }
    let settings = agent().join("private/settings.json");
    if settings.exists() && !settings.with_extension("pre-rust.json").exists() {
        fs::copy(&settings, settings.with_extension("pre-rust.json"))?;
    }
    Network::load(agent())?;
    Ok(())
}
fn install() -> Result<()> {
    prepare()?;
    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )?;
    let info = ServiceInfo {
        name: NAME.into(),
        display_name: "SimpleVPN Network".into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: std::env::current_exe()?,
        launch_arguments: vec!["--service".into()],
        dependencies: vec![ServiceDependency::Service(OsString::from("BFE"))],
        account_name: None,
        account_password: None,
    };
    let service = manager.create_service(
        &info,
        ServiceAccess::CHANGE_CONFIG
            | ServiceAccess::START
            | ServiceAccess::STOP
            | ServiceAccess::QUERY_STATUS
            | ServiceAccess::DELETE,
    )?;
    let start = || -> Result<()> {
        service.update_failure_actions(ServiceFailureActions {
            reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(86400)),
            reboot_msg: None,
            command: None,
            actions: Some(vec![ServiceAction {
                action_type: ServiceActionType::Restart,
                delay: Duration::from_secs(5),
            }]),
        })?;
        service.start(&[] as &[&OsStr])?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            match service.query_status()?.current_state {
                ServiceState::Running => return Ok(()),
                ServiceState::Stopped => break,
                _ => thread::sleep(Duration::from_millis(150)),
            }
        }
        Err("Service did not start".into())
    };
    if let Err(e) = start() {
        let _ = service.stop();
        let _ = service.delete();
        return Err(e);
    }
    Ok(())
}
fn emergency_unlock() -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::{
        core::w,
        Win32::UI::{
            Shell::{IsUserAnAdmin, ShellExecuteW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    };
    if unsafe { IsUserAnAdmin() } == 0 {
        let path: Vec<u16> = std::env::current_exe()?
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let launch = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                w!("runas"),
                path.as_ptr(),
                w!("--recover-network"),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if launch as usize <= 32 {
            return Err("Elevation failed".into());
        }
        return Ok(());
    }
    let ask=rfd::MessageDialog::new()
        .set_title("SimpleVPN · Восстановление сети")
        .set_level(rfd::MessageLevel::Warning)
        .set_buttons(rfd::MessageButtons::YesNo)
        .set_description("Отключить Kill Switch для всех пользователей компьютера? Если служба не отвечает, она будет остановлена. Приложения смогут выходить в интернет напрямую, и сайты увидят ваш настоящий IP.")
        .show();
    if ask != rfd::MessageDialogResult::Yes {
        return Ok(());
    }
    let result = (|| -> Result<&str> {
        if channel::request(&endpoint(), "killSwitch", json!(false))
            .is_ok_and(|v| v["killSwitch"] == false && v["killError"].is_null())
            && !crate::kill::inspect()?
        {
            return Ok("Kill Switch выключен. Прямой доступ в интернет разрешён.");
        }
        stop_registered(false)?;
        crate::kill::unlock(&agent().join("private/kill-switch.json"))?;
        Ok("Фильтры SimpleVPN удалены. Для запуска службы перезагрузите компьютер.")
    })();
    rfd::MessageDialog::new().set_title("SimpleVPN")
        .set_description(*result.as_ref().unwrap_or(&"Не удалось подтвердить снятие блокировки. Проверьте службу BFE и повторите восстановление с правами администратора."))
        .show();
    result.map(|_| ())
}

fn remove() -> Result<()> {
    stop_registered(true)
}

fn stop_registered(delete: bool) -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let access = ServiceAccess::STOP
        | ServiceAccess::QUERY_CONFIG
        | ServiceAccess::QUERY_STATUS
        | ServiceAccess::DELETE;
    let service = match manager.open_service(NAME, access) {
        Ok(v) => v,
        Err(windows_service::Error::Winapi(e))
            if e.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) =>
        {
            return Ok(())
        }
        Err(e) => return Err(e.into()),
    };
    let exe = std::env::current_exe()?;
    let command = service
        .query_config()?
        .executable_path
        .to_string_lossy()
        .to_lowercase();
    let path = exe.to_string_lossy().to_lowercase();
    if command != format!("\"{path}\" --service") && command != format!("{path} --service") {
        return Err("Wrong service path".into());
    }
    // SCM can report Stopped while the executable and its job are still
    // being torn down. Keep a handle to wait for the real process exit.
    let state = service.query_status()?;
    let proxy = crate::proxy_watch::worker_pid().and_then(|pid| {
        let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if h.is_null() {
            None
        } else {
            Some(Handle(h))
        }
    });
    let process = state.process_id.and_then(|pid| {
        let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if raw.is_null() {
            None
        } else {
            Some(Handle(raw))
        }
    });
    if !matches!(
        state.current_state,
        ServiceState::Stopped | ServiceState::StopPending
    ) {
        service.stop()?;
    }
    let begin = Instant::now();
    while service.query_status()?.current_state != ServiceState::Stopped {
        if begin.elapsed() > Duration::from_secs(12) {
            return Err("Stop timeout".into());
        }
        thread::sleep(Duration::from_millis(150))
    }
    if let Some(process) = process {
        if unsafe { WaitForSingleObject(process.0, 5000) } != WAIT_OBJECT_0 {
            return Err("Service exit timeout".into());
        }
    }
    // Let the interactive worker see the service disappear and put the
    // previous proxy back before the installer replaces this executable.
    if let Some(worker) = proxy {
        if unsafe { WaitForSingleObject(worker.0, 14000) } != WAIT_OBJECT_0 {
            return Err("Proxy restoration timeout".into());
        }
    }
    if delete {
        service.delete()?;
    }
    Ok(())
}
struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
fn enumerate(mut visit: impl FnMut(u32, &Path, HANDLE), kill: bool) -> Result<()> {
    // Query and, for the elevated uninstall path, act on the same handle. PIDs
    // may be reused while the system snapshot is being walked.
    unsafe {
        let raw = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if raw == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error().into());
        }
        let snapshot = Handle(raw);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of_val(&entry) as u32;
        let mut next = Process32FirstW(snapshot.0, &mut entry);
        let mut buffer = vec![0u16; 32768];
        while next != 0 {
            let pid = entry.th32ProcessID;
            next = Process32NextW(snapshot.0, &mut entry);
            if pid == std::process::id() && kill {
                continue;
            }
            let raw = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION
                    | if kill {
                        PROCESS_TERMINATE | PROCESS_SYNCHRONIZE
                    } else {
                        0
                    },
                0,
                pid,
            );
            if raw.is_null() {
                continue;
            }
            let handle = Handle(raw);
            let mut len = buffer.len() as u32;
            if QueryFullProcessImageNameW(handle.0, 0, buffer.as_mut_ptr(), &mut len) != 0 {
                let path = PathBuf::from(OsString::from_wide(&buffer[..len as usize]));
                visit(pid, &path, handle.0)
            }
        }
    }
    Ok(())
}
pub fn processes() -> Result<Value> {
    let mut files = std::collections::BTreeMap::<_, Value>::new();
    enumerate(
        |pid, path, _| {
            let Some(text) = path.to_str() else { return };
            let source = if text
                .get(..8)
                .is_some_and(|s| s.eq_ignore_ascii_case(r"\\?\UNC\"))
            {
                format!(r"\\{}", &text[8..])
            } else {
                text.strip_prefix(r"\\?\").unwrap_or(text).to_owned()
            };
            // Only offer paths the actual rule editor and service will accept.
            let Ok(rules) =
                crate::config::sorted_rules(&json!([{"kind":"file","action":"vpn","path":source}]))
            else {
                return;
            };
            let Some(p) = rules[0]["path"].as_str() else {
                return;
            };
            let Some(name) = Path::new(p).file_name().and_then(OsStr::to_str) else {
                return;
            };
            let key = (name.to_lowercase(), p.to_lowercase());
            files
                .entry(key)
                .and_modify(|existing| {
                    if existing["pid"].as_u64().unwrap_or(u64::MAX) > pid as u64 {
                        *existing = json!({"pid":pid,"name":name,"path":p});
                    }
                })
                .or_insert_with(|| json!({"pid":pid,"name":name,"path":p}));
        },
        false,
    )?;
    Ok(Value::Array(files.into_values().collect()))
}
#[link(name = "kernel32")]
extern "system" {
    fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32;
}
fn interactive(pid: u32) -> Option<bool> {
    let mut session = 0u32;
    (unsafe { ProcessIdToSessionId(pid, &mut session) } != 0).then_some(session != 0)
}
fn prepare_upgrade() -> Result<()> {
    // SimpleVPN.exe is shared by the SCM service (session 0) and desktop.
    // Ask the user to close any interactive copies before stopping the VPN.
    let paths = [
        agent().with_file_name("SimpleVPN.exe"),
        agent().with_file_name("VPN Tester.exe"),
    ];
    let worker = crate::proxy_watch::worker_pid();
    let mut busy = false;
    enumerate(
        |pid, path, _| {
            if pid != std::process::id()
                && Some(pid) != worker
                && paths
                    .iter()
                    .any(|allowed| allowed.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
                && interactive(pid) != Some(false)
            {
                busy = true
            }
        },
        false,
    )?;
    if busy {
        return Err("Close the desktop client before updating".into());
    }
    Ok(())
}
fn stop_owned(legacy: bool) -> Result<()> {
    let dir = agent();
    let paths = if legacy {
        vec![dir.join("node.exe"), dir.join("core").join("sing-box.exe")]
    } else {
        vec![dir.with_file_name("SimpleVPN.exe")]
    };
    let mut failed = false;
    enumerate(
        |pid, path, h| {
            if paths
                .iter()
                .any(|allowed| allowed.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
            {
                // Never terminate a service process during desktop cleanup. The SCM
                // handles that separately. Legacy tasks may have just exited on their own.
                if !legacy && interactive(pid) != Some(true) {
                    return;
                }
                unsafe {
                    if WaitForSingleObject(h, 0) != WAIT_OBJECT_0 {
                        TerminateProcess(h, 0);
                        if WaitForSingleObject(h, 5000) != WAIT_OBJECT_0 {
                            failed = true
                        }
                    }
                }
            }
        },
        true,
    )?;
    if failed {
        return Err("Stop failed".into());
    }
    Ok(())
}
