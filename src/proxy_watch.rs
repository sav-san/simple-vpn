//! Per-user proxy lifecycle. The Windows service runs as SYSTEM, so using
//! set_system_proxy there would change the wrong account. The watcher can
//! outlive the tray, follows core restarts, and exits after restoration.
use crate::{channel, startup, sysproxy, windows};
use serde_json::{json, Value as V};
use std::{
    fs, io,
    path::PathBuf,
    process::Command,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

pub fn ensure() -> io::Result<()> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    if last.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
        return Ok(());
    }
    Command::new(std::env::current_exe()?)
        .arg("--proxy-watch")
        .spawn()?;
    *last = Some(Instant::now());
    Ok(())
}

pub fn worker_pid() -> Option<u32> {
    let v = channel::request(&windows::endpoint(), "proxy", V::Null).ok()?;
    u32::try_from(v["worker"].as_u64()?).ok()
}

pub fn run() -> io::Result<()> {
    let folder = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(io::ErrorKind::NotFound)?)
        .join("SimpleVPN");
    fs::create_dir_all(&folder)?;
    let guard = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(folder.join("proxy.lock"))?;
    match guard.try_lock() {
        Ok(()) => (),
        Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
        Err(std::fs::TryLockError::Error(e)) => return Err(e),
    }
    let endpoint = windows::endpoint();
    let mut manager = sysproxy::Manager::new();
    let mut report = json!({"pid":std::process::id()});
    let mut recovery = false;
    let mut misses = 0;
    let mut since_stopped = None;
    let mut handoff = None;
    loop {
        let status = match channel::request(&endpoint, "proxy", report.take()) {
            Ok(v) => {
                misses = 0;
                v
            }
            Err(_) => {
                misses += 1;
                // A failed request need not mean the service went away.
                if misses == 1 {
                    thread::sleep(Duration::from_millis(300));
                    continue;
                }
                V::Null
            }
        };
        let wanted = status["wanted"] == true;
        let port = status["port"]
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .filter(|_| wanted);
        // Avoid switching back to the user's previous PAC/proxy in the
        // short gap between a live router and its standby replacement.
        if wanted && status["keepProxy"] == true && port.is_none() && recovery {
            if handoff.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(8) {
                report = json!({"pid":std::process::id()});
                thread::sleep(Duration::from_millis(150));
                continue;
            }
        } else {
            handoff = None;
        }
        let result = if port.is_some() && !recovery && startup::recovery(true).is_err() {
            Err("Не удалось включить восстановление прокси при входе в Windows.".to_owned())
        } else {
            recovery |= port.is_some();
            manager.sync(port)
        };
        report = json!({"pid": std::process::id(), "port":port, "error":result.as_ref().err()});
        if !wanted {
            if !sysproxy::has_backup() {
                let _ = startup::recovery(false);
                if !status.is_null() {
                    report["finished"] = json!(true);
                    let _ = channel::request(&endpoint, "proxy", report);
                }
                break;
            }
            // If Windows refuses restoration, keep the protected snapshot
            // and the RunOnce recovery entry. Never block an upgrade forever.
            if since_stopped.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(4) {
                break;
            }
        } else {
            since_stopped = None;
        }
        thread::sleep(Duration::from_millis(if port.is_some() {
            750
        } else {
            300
        }));
    }
    Ok(())
}
