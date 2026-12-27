//! Network core lifecycle and authenticated, loopback-only controller.
mod bridge;
mod selection;
#[cfg(all(test, not(windows)))]
mod switch_test;
use crate::{config, kill::Lease};
use rand::{rngs::OsRng, RngCore};
use reqwest::{
    blocking::{Client, RequestBuilder, Response},
    redirect,
};
use serde_json::Value as V;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, LazyLock, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

const START_ERR: &str = "Ядро не запустилось. Проверьте профили, сеть и другие VPN.";
const API_ERR: &str = "Нет ответа от сетевого ядра.";
const VALIDATION_ERR: &str = "Ядро не приняло конфигурацию. Предыдущие настройки сохранены.";

#[cfg(windows)]
fn attach_job(child: &Child) -> std::io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    // The job is anonymous and not inherited. Even a crash of the service
    // releases its last handle, terminating the TUN process.
    unsafe {
        let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if raw.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let handle = OwnedHandle::from_raw_handle(raw);
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&info) as u32,
        ) == 0
            || AssignProcessToJobObject(raw, child.as_raw_handle()) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(handle)
    }
}

struct Process {
    child: Child,
    #[cfg(windows)]
    _job: std::os::windows::io::OwnedHandle,
}
impl Process {
    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn launch(binary: &Path, args: &[&str], cfg: &V) -> Result<Self, String> {
        let mut command = Command::new(binary);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let mut child = command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(if args == ["run", "-c", "stdin"] {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .spawn()
            .map_err(|_| "Не удалось запустить сетевое ядро. Проверьте установку приложения.")?;
        #[cfg(windows)]
        let job = attach_job(&child).map_err(|_| {
            let _ = child.kill();
            let _ = child.wait();
            "Не удалось привязать ядро к службе."
        })?;
        let stdin = child.stdin.take().ok_or(START_ERR)?;
        let process = Self {
            child,
            #[cfg(windows)]
            _job: job,
        };
        let data = cfg.to_string();
        // Keep the timeout effective even if a hung child stops draining stdin.
        thread::spawn(move || {
            let mut stdin = stdin;
            let _ = stdin.write_all(data.as_bytes());
        });
        Ok(process)
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct Diagnostics {
    selected: Mutex<String>,
    incident: AtomicBool,
    denied: AtomicBool,
}
impl Diagnostics {
    fn observe(&self, line: &str) {
        static ANSI: LazyLock<regex::Regex> =
            LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap());
        if line.contains("denied") {
            self.denied.store(true, Ordering::Relaxed);
        }
        if !(line.contains("open connection to ")
            || line.contains("open packet connection to ")
            || line.contains("listen packet connection using "))
        {
            return;
        }
        let clean = ANSI.replace_all(line, "");
        let Some((_, tail)) = clean.split_once("using outbound/") else {
            return;
        };
        let Some((_, tag)) = tail.split_once('[') else {
            return;
        };
        let Some((tag, _)) = tag.split_once(']') else {
            return;
        };
        let selected = self.selected.lock().unwrap();
        if !selected.is_empty() && (tag == "VPN" || tag == selected.as_str()) {
            self.incident.store(true, Ordering::Release);
        }
    }
}

struct Running {
    // Drop the BFE session (all temporary permits) before the adapter.
    lease: Option<Lease>,
    xray: Option<Process>,
    sing: Process,
}

#[cfg(not(test))]
const PRIMARY: &str = "https://www.gstatic.com/generate_204";
#[cfg(not(test))]
const SECONDARY: &str = "https://cp.cloudflare.com/generate_204";

// The loopback VLESS fixture terminates both HTTPS origins locally.
#[cfg(test)]
const PRIMARY: &str = "https://primary.test/generate_204";
#[cfg(test)]
const SECONDARY: &str = "https://alternate.test/generate_204";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Probe {
    Reached(i64),
    Failed,
    Unknown,
}

pub struct Engine {
    process: Mutex<Option<Running>>,
    selection: Mutex<()>,
    preserve_dns: bool,
    pub(crate) uses_xray: bool,
    pub(crate) proxy_port: Option<u16>,
    client: Client,
    controller: String,
    secret: String,
    diagnostics: Arc<Diagnostics>,
}

impl Engine {
    pub fn validate(binary: &Path, cfg: &V) -> Result<(), String> {
        let ids: Vec<_> = config::servers(cfg)
            .filter_map(|s| s["id"].as_str().map(str::to_owned))
            .collect();
        let mut config = config::build(cfg, false, &ids, 33421, "check-only")?;
        if let Some(bridge) = bridge::Bridge::prepare(&mut config)? {
            Self::check(
                &bridge::binary(binary),
                &["run", "-test", "-config", "stdin:"],
                &bridge.config,
            )?;
        }
        Self::check(binary, &["check", "-c", "stdin"], &config)
    }

    pub fn validate_standby(binary: &Path, cfg: &V) -> Result<(), String> {
        Self::check(
            binary,
            &["check", "-c", "stdin"],
            &config::standby(cfg, 33421, "check-only")?,
        )
    }
    fn check(binary: &Path, args: &[&str], cfg: &V) -> Result<(), String> {
        let mut process = Process::launch(binary, args, cfg)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match process.child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(None) => thread::sleep(Duration::from_millis(20)),
                _ => break,
            }
        }
        Err(VALIDATION_ERR.into())
    }

    pub fn start(
        binary: &Path,
        cfg: &V,
        probe_only: bool,
        allowed: &[String],
        cancelled: impl Fn() -> bool,
    ) -> Result<Arc<Self>, String> {
        Self::launch(binary, cfg, probe_only, allowed, false, cancelled)
    }
    pub fn standby(
        binary: &Path,
        cfg: &V,
        cancelled: impl Fn() -> bool,
    ) -> Result<Arc<Self>, String> {
        Self::launch(binary, cfg, false, &["guard".into()], true, cancelled)
    }
    fn launch(
        binary: &Path,
        cfg: &V,
        probe_only: bool,
        allowed: &[String],
        standby: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<Arc<Self>, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|_| START_ERR)?;
        let port = listener.local_addr().map_err(|_| START_ERR)?.port();
        let mut bytes = [0u8; 32];
        OsRng.try_fill_bytes(&mut bytes).map_err(|_| START_ERR)?;
        let secret: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let mut config = if standby {
            config::standby(cfg, port, &secret)?
        } else {
            config::build(cfg, probe_only, allowed, port, &secret)?
        };
        let proxy_port = config["inbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|inbound| inbound["tag"] == "browser-proxy")
            .and_then(|inbound| inbound["listen_port"].as_u64())
            .and_then(|port| u16::try_from(port).ok());
        let client = Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .build()
            .map_err(|_| START_ERR)?;
        if cancelled() {
            return Err(START_ERR.into());
        }
        let split = !probe_only && crate::kill::split(cfg);
        let lease = if standby {
            None
        } else if cfg["killSwitch"] == true {
            Some(Lease::start(binary, &mut config, &cancelled)?)
        } else {
            None
        };
        let xray = bridge::Bridge::prepare(&mut config)?
            .map(|bridge| bridge.start(binary, &cancelled))
            .transpose()?;
        if cancelled() {
            return Err(START_ERR.into());
        }
        drop(listener);
        let mut process = Process::launch(binary, &["run", "-c", "stdin"], &config)?;
        let diagnostics = Arc::new(Diagnostics::default());
        let observer = Arc::clone(&diagnostics);
        let stderr = process.child.stderr.take().ok_or(START_ERR)?;
        thread::spawn(move || {
            // Raw lines can contain private endpoints. Only retain boolean
            // failure signals and never send the log contents to the desktop.
            for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                observer.observe(&String::from_utf8_lossy(&line));
            }
        });
        let engine = Arc::new(Self {
            uses_xray: xray.is_some(),
            selection: Mutex::new(()),
            preserve_dns: crate::kill::has_direct_route(cfg) || cfg["mode"] == "direct",
            process: Mutex::new(Some(Running {
                lease: None,
                xray,
                sing: process,
            })),
            proxy_port,
            client,
            controller: format!("http://127.0.0.1:{port}"),
            secret,
            diagnostics,
        });
        let deadline = Instant::now() + Duration::from_secs(18);
        while !cancelled() && engine.alive() && Instant::now() < deadline {
            if let Ok(data) = engine.get("/proxies/VPN", 1000) {
                if data["all"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|id| id == allowed[0].as_str()))
                    && engine.alive()
                    && !cancelled()
                    && proxy_port.is_none_or(|p| {
                        std::net::TcpStream::connect_timeout(
                            &(std::net::Ipv4Addr::LOCALHOST, p).into(),
                            Duration::from_millis(400),
                        )
                        .is_ok()
                    })
                {
                    // Do not open the router's direct egress until its
                    // authenticated controller and capture listeners exist.
                    let lease = if split {
                        Some(Lease::routed(binary)?)
                    } else {
                        lease
                    };
                    if let Some(lease) = lease {
                        if !probe_only {
                            lease.tunnel(&cancelled)?;
                        }
                        if cancelled() || !engine.alive() {
                            return Err(START_ERR.into());
                        }
                        engine
                            .process
                            .lock()
                            .unwrap()
                            .as_mut()
                            .ok_or(START_ERR)?
                            .lease = Some(lease);
                    }
                    return Ok(engine);
                }
            }
            thread::sleep(Duration::from_millis(120));
        }
        engine.stop();
        if engine.diagnostics.denied.load(Ordering::Relaxed) {
            return Err("Нет прав для запуска сетевого адаптера.".into());
        }
        Err(START_ERR.into())
    }

    pub fn stop(&self) {
        drop(self.process.lock().unwrap().take());
    }
    pub fn alive(&self) -> bool {
        self.process
            .lock()
            .unwrap()
            .as_mut()
            .is_some_and(|p| p.sing.alive() && p.xray.as_mut().is_none_or(Process::alive))
    }
    pub fn take_incident(&self) -> bool {
        self.diagnostics.incident.swap(false, Ordering::AcqRel)
    }
    fn send(&self, req: RequestBuilder, ms: u64) -> Result<Response, String> {
        if !self.alive() {
            return Err("Ядро остановлено.".into());
        }
        req.bearer_auth(&self.secret)
            .timeout(Duration::from_millis(ms))
            .send()
            .map_err(|_| API_ERR.to_owned())
    }
    fn request(&self, req: RequestBuilder, ms: u64) -> Result<Response, String> {
        let response = self.send(req, ms)?;
        if response.status().is_success() {
            Ok(response)
        } else {
            Err(API_ERR.to_owned())
        }
    }
    fn get(&self, route: &str, ms: u64) -> Result<V, String> {
        self.request(self.client.get(format!("{}{route}", self.controller)), ms)?
            .json()
            .map_err(|_| API_ERR.to_owned())
    }
    pub fn connections(&self) -> Result<V, String> {
        self.get("/connections", 1400)
    }
    pub fn probe(&self, id: &str) -> i64 {
        self.probe_url(id, PRIMARY)
    }
    pub(crate) fn probe_url(&self, id: &str, url: &str) -> i64 {
        match self.check_url(id, url, 4200) {
            Probe::Reached(delay) => delay,
            _ => -1,
        }
    }
    pub(crate) fn health(&self, id: &str, alternate: bool) -> Probe {
        if alternate {
            // Give a congested but working route the full normal timeout
            // on its last chance before failover.
            self.check_url(id, SECONDARY, 4200)
        } else {
            self.check_url(id, PRIMARY, 1600)
        }
    }
    pub(crate) fn check_url(&self, id: &str, url: &str, timeout: u64) -> Probe {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("timeout", &timeout.to_string())
            .append_pair("url", url)
            .finish();
        let req = self
            .client
            .get(format!("{}/proxies/{id}/delay?{query}", self.controller));
        let Ok(response) = self.send(req, timeout + 800) else {
            return Probe::Unknown;
        };
        // A busy local API or malformed response says nothing about the
        // remote route. sing-box returns 503/504 for a failed URL test.
        match response.status().as_u16() {
            503 | 504 => Probe::Failed,
            200 => response
                .json::<V>()
                .ok()
                .and_then(|v| v["delay"].as_i64())
                .filter(|d| *d >= 0)
                .map(Probe::Reached)
                .unwrap_or(Probe::Unknown),
            _ => Probe::Unknown,
        }
    }
    fn flush_dns(&self) -> Result<(), String> {
        // This API flushes the entire cache, including direct routes.
        if self.preserve_dns {
            return Ok(());
        }
        self.request(
            self.client
                .post(format!("{}/cache/dns/flush", self.controller)),
            1000,
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn diagnostics_are_filtered() {
        let d = Diagnostics::default();
        *d.selected.lock().unwrap() = "active".into();
        for tag in ["direct", "backup", "active", "VPN"] {
            d.observe(&format!(
                "ERROR open connection to example.invalid using outbound/test[{tag}]: failed"
            ));
            assert_eq!(
                d.incident.swap(false, Ordering::AcqRel),
                matches!(tag, "active" | "VPN")
            );
        }
    }
    #[test]
    fn real_sing_box_selector_waits_and_only_accepts_allowed_ids() {
        let Some(path) = std::env::var_os("SING_BOX") else {
            return;
        };
        let binary = Path::new(&path);
        let server = |id: &str| json!({"id":id,"outbound":{"type":"http","server":"127.0.0.1","server_port":1}});
        let mut cfg = json!({"groups":[{"servers":[server("unavailable"),server("allowed")]}],"rules":[{"kind":"folder","path":"C:/Apps (x86)/Program [1]+","action":"direct"}]});
        for mode in ["mixed", "direct", "vpn"] {
            cfg["mode"] = json!(mode);
            Engine::validate(binary, &cfg).unwrap();
        }
        let engine = Engine::start(binary, &cfg, true, &["allowed".into()], || false).unwrap();
        assert_eq!(engine.get("/proxies/VPN", 1000).unwrap()["now"], "WAIT");
        assert!(engine.select("unavailable", || unreachable!()).is_err());
        engine.select("allowed", || unreachable!()).unwrap();
        engine.flush_dns().unwrap();
        assert_eq!(engine.get("/proxies/VPN", 1000).unwrap()["now"], "allowed");
        assert_eq!(engine.connections().unwrap()["downloadTotal"], 0);
        assert_eq!(engine.probe_url("allowed", "https://127.0.0.1:1/"), -1);
        engine.stop();
        assert!(!engine.alive());
        assert!(engine.connections().is_err());
    }
}
