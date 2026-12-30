//! Single owner of the persisted 0.1.2 profile store. Mutations are serialized,
//! but the UI can always poll a snapshot while a probe or import is running.
mod choices;
#[cfg(all(test, not(windows)))]
mod manual_test;
mod refresh;
use crate::{
    channel,
    config::{servers, sorted_rules, Connection},
    engine::Engine,
    kill::{self, Protection},
    monitor::Monitor,
    notices::{Inbox, Session},
    now,
    priority::{Priorities, Priority},
    profiles,
    traffic::Traffic,
};
use serde_json::{json, Value as V};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
pub(crate) const REFRESH_HOURS: [u64; 4] = [1, 2, 4, 6];
type R<T> = Result<T, String>;
fn text(v: &V) -> &str {
    v.as_str().unwrap_or_default()
}
fn list(v: &V) -> &[V] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn empty() -> V {
    json!({"groups":[],"rules":[],"auto":false,"defaultRoute":"vpn","mode":"mixed","selectedId":null})
}
fn priorities(cfg: &V) -> Priorities {
    servers(cfg)
        .map(|s| (text(&s["id"]).to_owned(), Priority::of(s)))
        .collect()
}
fn ids(cfg: &V) -> Vec<String> {
    servers(cfg).map(|s| text(&s["id"]).to_owned()).collect()
}
fn public_server(server: &V) -> V {
    let outbound = &server["outbound"];
    let core = match crate::xray_out::outbound(outbound) {
        Ok(Some(_)) => "Xray",
        Ok(None) => "sing-box",
        Err(_) => "",
    };
    let default_transport = if outbound["type"] == "hysteria2" {
        "quic"
    } else {
        "tcp"
    };
    let transport = outbound["transport"]["type"]
        .as_str()
        .unwrap_or(default_transport);
    let security = if !outbound["tls"]["reality"].is_null() {
        "Reality"
    } else if outbound["tls"].is_object() {
        "TLS"
    } else {
        ""
    };
    json!({
        "id": server["id"], "name": server["name"], "protocol": outbound["type"],
        "transport": transport, "security": security, "core": core, "priority": Priority::of(server).key()
    })
}
fn public(cfg: &V) -> V {
    let groups: Vec<_> = list(&cfg["groups"])
        .iter()
        .map(|g| {
            let items: Vec<_> = list(&g["servers"]).iter().map(public_server).collect();
            json!({
                "id":g["id"], "title":g["title"], "remote":!text(&g["url"]).is_empty(),
                "updated":g["updated"], "usage":g["usage"], "skipped":g["skipped"],
                "extracted":g["extracted"], "notes": g["notes"], "servers":items,
                "deviceLimitActive":g["deviceLimitActive"]==true, "received":g["received"],
                "deviceAvailable":profiles::device::supported(text(&g["url"])),
                "deviceEnabled":g["deviceEnabled"]==true, "deviceRequired":g["deviceRequired"]==true
            })
        })
        .collect();
    json!({
        "groups": groups, "rules": cfg["rules"], "defaultRoute": cfg["defaultRoute"],
        "connection":cfg.get("connection").and_then(V::as_str).unwrap_or("tun"),
        "tunStack":cfg.get("tunStack").and_then(V::as_str).unwrap_or("auto"),
        "localDns":cfg["localDns"]==true,
        "refreshHours":refresh::hours(&cfg["refreshHours"]).unwrap_or(1),
        "auto": cfg["auto"], "mode": cfg["mode"], "selectedId": cfg["selectedId"]
    })
}
fn routing_changed(old: &V, fresh: &V) -> bool {
    let a = list(&old["servers"]);
    let b = list(&fresh["servers"]);
    // A provider can reorder an otherwise unchanged list at each refresh.
    // The live selector and the monitor refer to exits by ID, not position.
    let by_id: HashMap<_, _> = a.iter().map(|s| (text(&s["id"]), s)).collect();
    a.len() != b.len()
        || b.iter().any(|s| {
            by_id
                .get(text(&s["id"]))
                .is_none_or(|prev| prev["outbound"] != s["outbound"])
        })
}
fn refreshed_selection(old: &V, fresh: &V, selected: &V) -> V {
    let servers = list(&fresh["servers"]);
    let Some(prev) = list(&old["servers"]).iter().find(|s| s["id"] == *selected) else {
        return selected.clone();
    };
    if servers.iter().any(|s| s["id"] == *selected) {
        return selected.clone();
    }
    // Two old UUID spellings can now share a single exit.
    if let Some(alias) = servers.iter().find(|s| s["outbound"] == prev["outbound"]) {
        return alias["id"].clone();
    }
    // Versions before 0.2.4 ignored non-default REALITY spider paths.
    // Keep that selection only when the new list has an unambiguous match.
    if !prev["outbound"]["tls"]["reality"].is_object()
        || !prev["outbound"]["tls"]["reality"]["spider_x"].is_null()
    {
        return selected.clone();
    }
    let mut matches = servers.iter().filter(|s| {
        let mut candidate = s["outbound"].clone();
        if let Some(reality) = candidate
            .pointer_mut("/tls/reality")
            .and_then(V::as_object_mut)
        {
            reality.remove("spider_x");
        }
        candidate == prev["outbound"]
    });
    match (matches.next(), matches.next()) {
        (Some(server), None) => server["id"].clone(),
        _ => selected.clone(),
    }
}

fn group(input: &str, old: &V) -> R<V> {
    let remote = input
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"));
    let mut g = if remote {
        profiles::fetch(input, old["deviceEnabled"] == true)?
    } else {
        profiles::parse(input)?
    };
    let gid = old["id"]
        .as_str()
        .map(String::from)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let mut seen = HashSet::new();
    // Match by normalized outbound to retain legacy IDs even if JSON key order changes.
    let mut items = Vec::new();
    for mut s in list(&g["servers"]).to_vec() {
        let hash = format!("{:x}", Sha256::digest(format!("{}{}", gid, s["outbound"])));
        if !seen.insert(hash.clone()) {
            continue;
        }
        // A legacy subscription may contain two spellings of one UUID.
        // When those aliases collapse, never discard an explicit block.
        let previous = list(&old["servers"])
            .iter()
            .filter(|prev| prev["outbound"] == s["outbound"])
            .min_by_key(|prev| match Priority::of(prev) {
                Priority::Blocked => 0,
                Priority::Favorite => 1,
                Priority::Normal => 2,
            });
        // Local priorities are merged at commit time, never from the provider.
        s["priority"] = json!(Priority::Normal.key());
        s["id"] = previous
            .map(|prev| prev["id"].clone())
            .unwrap_or_else(|| json!(&hash[..20]));
        items.push(s);
    }
    if items
        .iter()
        .any(|server| server["outbound"]["transport"]["type"] == "grpc")
    {
        // Old subscriptions did not distinguish gRPC authorities.
        g["grpcAuthorityParsed"] = json!(true);
    }
    g["servers"] = V::Array(items);
    g["id"] = json!(gid);
    g["updated"] = json!(now());
    if text(&g["title"]).is_empty() {
        g["title"] = json!(old["title"]
            .as_str()
            .map(String::from)
            .or_else(|| if remote {
                url::Url::parse(input).ok()?.host_str().map(String::from)
            } else {
                None
            })
            .unwrap_or("Мои серверы".into()));
    }
    g["url"] = json!(if remote { input } else { "" });
    if remote && old["deviceEnabled"] == true {
        g["deviceEnabled"] = json!(true);
    }
    Ok(g)
}
struct Live {
    engine: Arc<Engine>,
    monitor: Arc<Monitor>,
}
struct Inner {
    refresh: refresh::Schedule,
    protection: Protection,
    cfg: V,
    visible: V,
    serial: u64,
    wanted: bool,
    live: Option<Live>,
    standby: Option<Arc<Engine>>,
    guard_starting: bool,
    guard_retry: u64,
    guard_error: Option<String>,
    closing: bool,
    uninstall_until: u64,
    pending: V,
    pings: V,
    logs: Vec<V>,
    last: V,
    test: Option<Arc<Monitor>>,
    test_engine: Option<Arc<Engine>>,
    test_status: V,
    test_id: u64,
    retry: u64,
    backoff: u64,
    signal: &'static str,
    no_nodes: bool,
    manual_next: Option<String>,
    manual_switch: bool,
    inbox: Arc<Inbox>,
    notices: Option<Session>,
    proxy_report: Option<ProxyReport>,
}

// Only an interactive Windows process can actually set the user's proxy.
// The service never treats an open local listener as proof of that setting.
#[derive(Debug)]
struct ProxyReport {
    pid: u32,
    finished: bool,
    port: Option<u16>,
    error: Option<String>,
    updated: Instant,
}
impl ProxyReport {
    fn read(data: &V) -> Option<Self> {
        let pid = u32::try_from(data["pid"].as_u64()?)
            .ok()
            .filter(|p| *p != 0)?;
        let port = data["port"].as_u64().and_then(|v| u16::try_from(v).ok());
        let error = data["error"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(240).collect());
        Some(Self {
            pid,
            finished: data["finished"] == true,
            port,
            error,
            updated: Instant::now(),
        })
    }
}
impl Inner {
    fn effective(&self) -> V {
        let mut cfg = self.cfg.clone();
        self.protection.apply(&mut cfg);
        cfg
    }
    fn direct(&self) -> bool {
        !self.protection.enabled && crate::config::direct_only(&self.cfg)
    }
    fn proxy_wanted(&self) -> bool {
        if self.closing || self.uninstall_until > now() {
            return false;
        }
        let sites =
            self.protection.ready() && !self.protection.legacy && kill::needs_proxy(&self.cfg);
        (self.wanted
            || self.standby.is_some()
            || self.guard_starting
            || (sites && kill::has_direct_route(&self.cfg)))
            && (sites || matches!(text(&self.cfg["connection"]), "proxy" | "both"))
    }
    fn proxy_port(&self) -> Option<u16> {
        self.live
            .as_ref()
            .map(|l| &l.engine)
            .or(self.standby.as_ref())
            .and_then(|e| e.proxy_port)
    }
    fn proxy_report(&self) -> Option<&ProxyReport> {
        self.proxy_report
            .as_ref()
            .filter(|r| r.updated.elapsed() < Duration::from_secs(5))
    }
    fn proxy(&mut self, data: &V) -> V {
        if let Some(report) = ProxyReport::read(data) {
            self.proxy_report = Some(report);
        }
        let worker = self.proxy_report().filter(|r| !r.finished).map(|r| r.pid);
        let wanted = self.proxy_wanted();
        let keep = wanted
            && self.protection.ready()
            && !self.protection.legacy
            && kill::needs_proxy(&self.cfg);
        json!({"wanted":wanted,"keepProxy":keep,"port":self.proxy_port(),"worker":worker})
    }
    fn log(&mut self, s: &str) {
        self.logs.insert(0, json!({"time":now(),"text":s}));
        self.logs.truncate(100)
    }
    fn cancel_test(&mut self) {
        self.test_id += 1;
        if let Some(t) = self.test.take() {
            t.stop()
        }
        if let Some(e) = self.test_engine.take() {
            e.stop()
        }
        self.test_status = V::Null;
    }
    fn halt(&mut self) {
        self.inbox.reset();
        self.notices = None;
        self.stop_engine()
    }
    fn stop_manually(&mut self) {
        self.manual_next = None;
        self.halt();
        self.log("Отключено вручную")
    }
    fn stop_standby(&mut self) {
        self.guard_starting = false;
        self.guard_retry = 0;
        self.guard_error = None;
        if let Some(engine) = self.standby.take() {
            engine.stop();
        }
    }
    fn stop_engine(&mut self) {
        self.stop_standby();
        self.serial += 1;
        self.retry = 0;
        self.wanted = false;
        self.signal = "";
        self.no_nodes = false;
        if let Some(l) = self.live.take() {
            let snap = l.monitor.snapshot();
            merge(&mut self.pings, &snap["pings"]);
            l.monitor.stop();
            l.engine.stop();
        }
        self.pending = json!({"phase":"stopped","reason":"Отключено","started":0,"activeId":null});
    }
    fn state(&self) -> V {
        let mut v = self.visible.clone();
        self.protection.apply(&mut v);
        v["killReady"] = json!(self.protection.ready());
        v["killError"] = json!(self.protection.error.as_ref().or(self.guard_error.as_ref()));
        v["killRoutingPending"] =
            json!(kill::split(&v) && self.live.is_none() && self.standby.is_none());
        v["proxyWanted"] = json!(self.proxy_wanted());
        let snap = self
            .live
            .as_ref()
            .map(|l| l.monitor.snapshot())
            .unwrap_or_else(|| self.pending.clone());
        merge(&mut v, &snap);
        let mut pings = self.pings.clone();
        merge(&mut pings, &snap["pings"]);
        v["pings"] = pings;
        v["test"] = self.test_status.clone();
        if let Some(t) = &self.test {
            // The test monitor is independent of the connected session. Expose
            // completed rows immediately, even when there is no live monitor.
            let progress = t.snapshot();
            v["test"]["done"] = progress["check"]["done"].clone();
            merge(&mut v["pings"], &progress["pings"]);
        }
        v["wanted"] = json!(self.wanted);
        let worker = self.proxy_report();
        let port = self.proxy_port();
        let applied = worker.filter(|r| r.port == port);
        v["proxyWorker"] = json!(worker.is_some_and(|r| !r.finished));
        v["proxyPending"] = json!(port.is_some() && applied.is_none());
        if let Some(error) = applied.and_then(|r| r.error.as_ref()) {
            v["proxyError"] = json!(error);
        }
        v["logs"] = json!(self.logs);
        if v["auto"] == true && v["activeId"].is_null() && self.manual_next.is_none() {
            v["selectedId"] = V::Null
        }
        v
    }
}
fn merge(to: &mut V, from: &V) {
    if let Some(map) = from.as_object() {
        for (k, v) in map {
            to[k] = v.clone()
        }
    }
}

pub struct Service {
    file: PathBuf,
    binary: PathBuf,
    inner: Mutex<Inner>,
    commands: Mutex<()>,
    launch: Mutex<()>,
    traffic: Mutex<Traffic>,
}
impl Service {
    pub fn load(root: PathBuf) -> R<Arc<Self>> {
        let file = root.join("private/settings.json");
        let mut cfg = match fs::read(&file) {
            Ok(bytes) => serde_json::from_slice::<V>(&bytes)
                .map_err(|_| "Повреждены настройки. Файл сохранён без изменений.")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => empty(),
            _ => return Err("Нет доступа к настройкам.".into()),
        };
        if !cfg["groups"].is_array() || !cfg["rules"].is_array() || !cfg["auto"].is_boolean() {
            return Err("Неизвестный формат настроек.".into());
        }
        Connection::read(&cfg)?;
        let groups = cfg["groups"].as_array_mut().unwrap();
        profiles::normalize_saved_uuids(groups);
        profiles::remove_saved_notices(groups);
        if cfg["selectedId"].is_string() && !servers(&cfg).any(|s| s["id"] == cfg["selectedId"]) {
            let first = servers(&cfg)
                .next()
                .map(|s| s["id"].clone())
                .unwrap_or_default();
            cfg["selectedId"] = first;
        }
        // Keep the least frequent schedule on upgrade. Persist it with the
        // next ordinary settings change, never during installer validation.
        if cfg["refreshHours"] == 24 {
            cfg["refreshHours"] = json!(6);
        }
        // Drop the abandoned 0.2.2 site list on the next settings write.
        if let Some(obj) = cfg.as_object_mut() {
            obj.remove("httpsHosts");
            obj.remove("killSwitch");
        }
        let mut i = Inner {
            refresh: refresh::Schedule::default(),
            protection: Protection::default(),
            visible: public(&cfg),
            cfg,
            serial: 0,
            wanted: false,
            live: None,
            standby: None,
            guard_starting: false,
            guard_retry: 0,
            guard_error: None,
            closing: false,
            uninstall_until: 0,
            pending: V::Null,
            pings: json!({}),
            logs: vec![],
            last: V::Null,
            test: None,
            test_engine: None,
            test_status: V::Null,
            test_id: 0,
            retry: 0,
            backoff: 2000,
            signal: "",
            no_nodes: false,
            manual_next: None,
            manual_switch: false,
            inbox: Arc::default(),
            notices: None,
            proxy_report: None,
        };
        i.halt();
        i.log("Фоновая служба запущена");
        Ok(Arc::new(Self {
            file,
            binary: root.join("core/sing-box.exe"),
            inner: Mutex::new(i),
            commands: Mutex::new(()),
            launch: Mutex::new(()),
            traffic: Mutex::new(Traffic::default()),
        }))
    }
    fn marker(&self) -> PathBuf {
        self.file.with_file_name("kill-switch.json")
    }

    // Only the SCM service initializes WFP. The installer also validates
    // stored profiles with load(), which must never touch a running policy.
    pub fn restore_protection(&self) {
        self.inner.lock().unwrap().protection = kill::restore(&self.marker());
    }

    fn set_protection(self: &Arc<Self>, enabled: bool) -> R<V> {
        // Acquire locks in launch -> inner order. A previous launcher cannot
        // race this transition or leave temporary WFP permits behind.
        let _launch = self.launch.lock().unwrap();
        let mut i = self.inner.lock().unwrap();
        if enabled && i.protection.ready() && kill::verify().is_ok() {
            return Ok(i.state());
        }
        let legacy = enabled && i.protection.enabled && i.protection.legacy;
        if enabled {
            let mut cfg = i.cfg.clone();
            Protection {
                enabled,
                legacy,
                error: None,
            }
            .apply(&mut cfg);
            self.validate_policy(&cfg)?;
        }
        let resume = i.wanted;
        let marker = self.marker();
        // Install the complete deny policy *before* touching any live route.
        // On failed activation never report that the machine is protected.
        if enabled {
            if let Err(e) = kill::activate() {
                if i.protection.enabled || kill::inspect().unwrap_or(true) {
                    i.cancel_test();
                    i.halt();
                    i.protection = Protection {
                        enabled: true,
                        legacy: true,
                        error: Some(e.clone()),
                    };
                } else {
                    // A rolled back first attempt did not change Windows.
                    // Keep the ordinary controls available for another try.
                    i.protection = Protection::default();
                }
                i.log(&e);
                return Err(e);
            }
        }
        i.cancel_test();
        i.halt();
        let result = if enabled {
            channel::atomic(&marker, &if legacy { json!(true) } else { json!("routes") })
        } else {
            kill::unlock(&marker)
        };
        if let Err(e) = result {
            i.protection = Protection {
                enabled: true,
                legacy: true,
                error: Some(e.clone()),
            };
            return Err(e);
        }
        i.protection = Protection {
            enabled,
            legacy,
            error: None,
        };
        i.log(if enabled {
            "Kill Switch включён для маршрутов «Через VPN»."
        } else {
            "Kill Switch выключен."
        });
        if resume {
            self.run(&mut i);
        }
        Ok(i.state())
    }

    fn audit_protection(self: &Arc<Self>) {
        let Ok(_gate) = self.commands.try_lock() else {
            return;
        };
        let mut i = self.inner.lock().unwrap();
        if !i.protection.enabled {
            if i.protection.error.is_some() {
                i.protection = kill::restore(&self.marker());
                if i.protection.error.is_none() && i.wanted {
                    self.run(&mut i);
                }
            }
            return;
        }
        if kill::verify().is_ok() && i.protection.error.is_none() {
            return;
        }
        // Reinstall atomically if BFE was reset. Never resume the unprotected
        // configuration as a response to a policy error.
        let repair = kill::activate();
        let resume = i.wanted;
        i.cancel_test();
        i.halt();
        i.protection.error = repair.err();
        if i.protection.ready() {
            i.log("Фильтры Kill Switch восстановлены.");
            if resume {
                self.run(&mut i);
            }
        } else {
            i.wanted = resume;
            i.pending = json!({"phase":"offline","reason":kill::UNCONFIRMED});
            i.log(kill::UNCONFIRMED);
        }
    }

    pub fn shutdown(&self) {
        let mut i = self.inner.lock().unwrap();
        i.closing = true;
        i.cancel_test();
        i.halt()
    }
    fn fail(&self, serial: u64, reason: &str) {
        let mut i = self.inner.lock().unwrap();
        if i.serial != serial {
            return;
        }
        i.stop_engine();
        if let Some(notices) = &i.notices {
            notices.failed()
        }
        i.log(reason);
        i.wanted = i.cfg["auto"] == true;
        i.pending = json!({"phase":"offline","reason":reason,"activeId":null,"started":0});
        if i.wanted {
            i.retry = now() + i.backoff;
            i.backoff = (i.backoff * 2).min(60000);
            i.pending["check"] = json!({"kind":"retry","nextAt":i.retry});
        }
    }
    fn run(self: &Arc<Self>, i: &mut Inner) {
        if i.protection.check().is_err() {
            i.wanted = true;
            i.pending = json!({"phase":"offline","reason":kill::UNCONFIRMED});
            return;
        }
        let cfg = i.effective();
        let auto = cfg["auto"] == true;
        let manual = i.manual_next.take();
        // Keep every exit in the selector, including manual-only servers.
        let allowed = ids(&cfg);
        if allowed.is_empty() {
            i.wanted = false;
            i.retry = 0;
            i.no_nodes = true;
            i.pending = json!({"phase":"offline","reason":"Сначала добавьте сервер."});
            return;
        }
        i.notices = if auto && !crate::config::direct_only(&cfg) {
            Some(i.inbox.begin(
                servers(&cfg).map(|s| (text(&s["id"]).to_owned(), text(&s["name"]).to_owned())),
            ))
        } else {
            None
        };
        let notices = i.notices.clone();
        i.serial += 1;
        i.stop_standby();
        i.uninstall_until = 0;
        i.wanted = true;
        i.no_nodes = false;
        i.retry = 0;
        i.pending = json!({"phase":"starting","reason":"Запускаем VPN"});
        let serial = i.serial;
        let svc = self.clone();
        thread::spawn(move || {
            let launch = svc.launch.lock().unwrap();
            if svc.inner.lock().unwrap().serial != serial {
                return;
            }
            let engine = match Engine::start(&svc.binary, &cfg, false, &allowed, || {
                svc.inner.lock().unwrap().serial != serial
            }) {
                Ok(v) => v,
                Err(e) => return svc.fail(serial, &e),
            };
            let selected = allowed
                .iter()
                .find(|id| cfg["selectedId"] == id.as_str())
                .unwrap_or(&allowed[0])
                .clone();
            let m = {
                let mut i = svc.inner.lock().unwrap();
                if i.serial != serial {
                    engine.stop();
                    return;
                }
                // A priority may have changed while the engine was starting.
                let m = Monitor::new(engine.clone(), allowed, auto, notices, priorities(&i.cfg));
                i.live = Some(Live {
                    engine,
                    monitor: m.clone(),
                });
                m
            };
            drop(launch);
            let result = if !auto {
                m.manual(&selected)
            } else if let Some(id) = manual {
                m.manual(&id).or_else(|_| m.start())
            } else {
                m.start()
            };
            if let Err(e) = result {
                svc.fail(serial, &e)
            }
        });
    }
    fn test(self: &Arc<Self>, i: &mut Inner) {
        if i.test.is_some()
            || i.test_status["started"].is_number() && i.test_status["finished"].is_null()
        {
            return;
        }
        let cfg = i.effective();
        let all = ids(&cfg);
        let shared = i.live.as_ref().map(|l| l.engine.clone());
        i.test_id += 1;
        let id = i.test_id;
        i.test_status = json!({"started":now(),"total":all.len(),"done":0});
        let svc = self.clone();
        thread::spawn(move || {
            let launch = svc.launch.lock().unwrap();
            if svc.inner.lock().unwrap().test_id != id {
                return;
            }
            let own = shared.is_none();
            let engine = match shared.map(Ok).unwrap_or_else(|| {
                Engine::start(&svc.binary, &cfg, true, &all, || {
                    svc.inner.lock().unwrap().test_id != id
                })
            }) {
                Ok(v) => v,
                Err(reason) => {
                    let mut i = svc.inner.lock().unwrap();
                    if id == i.test_id {
                        i.test_status["finished"] = json!(now());
                        i.test_status["error"] = json!("Тест не запустился");
                        i.log(&format!("Тест пинга · {reason}"));
                    }
                    return;
                }
            };
            let m = Monitor::new(engine.clone(), all, false, None, Priorities::new());
            {
                let mut i = svc.inner.lock().unwrap();
                if i.test_id != id {
                    return;
                }
                i.test = Some(m.clone());
                if own {
                    i.test_engine = Some(engine.clone())
                }
            }
            drop(launch);
            let results = m.test_all();
            let mut i = svc.inner.lock().unwrap();
            if id != i.test_id {
                return;
            }
            if engine.alive() {
                if results.as_object().is_some_and(|pings| {
                    !pings.is_empty() && pings.values().all(|ms| ms.as_i64().is_some_and(|v| v < 0))
                }) {
                    i.test_status["error"] = json!("Нет ответа от серверов");
                    i.log("Тест пинга · Ни один сервер не ответил на проверку HTTPS.");
                }
                merge(&mut i.pings, &results);
                if let Some(l) = &i.live {
                    l.monitor.use_measurements(&results)
                }
            } else {
                i.test_status["error"] = json!("Проверка прервана")
            }
            i.test = None;
            i.test_engine = None;
            i.test_status["finished"] = json!(now());
            i.test_status["done"] = i.test_status["total"].clone();
            if own {
                engine.stop()
            }
        });
    }
    fn validate_policy(&self, cfg: &V) -> R<()> {
        if cfg["killSwitch"] == true && !kill::compatible(cfg) {
            return Err(kill::CONFLICT.into());
        }
        if kill::split(cfg) {
            Engine::validate_standby(&self.binary, cfg)?;
        }
        if servers(cfg).next().is_some() {
            Engine::validate(&self.binary, cfg)?;
        }
        Ok(())
    }
    fn commit(self: &Arc<Self>, next: V, reload: bool, connect: bool) -> R<()> {
        self.commit_policy(next, reload, connect, false)
    }
    fn commit_policy(
        self: &Arc<Self>,
        mut next: V,
        reload: bool,
        connect: bool,
        migrate: bool,
    ) -> R<()> {
        let all = ids(&next);
        if all.len() > 256 || list(&next["groups"]).len() > 50 {
            return Err("Лимит клиента — 256 серверов и 50 групп.".into());
        }
        if !all.iter().any(|id| next["selectedId"] == id.as_str()) {
            next["selectedId"] = json!(all.first())
        }
        if reload {
            let mut effective = next.clone();
            let mut protection = self.inner.lock().unwrap().protection.clone();
            if migrate {
                protection.legacy = false;
            }
            protection.apply(&mut effective);
            self.validate_policy(&effective)?;
        }
        // The old marker keeps all routes protected if the second write fails.
        channel::atomic(&self.file, &next)?;
        if migrate {
            channel::atomic(&self.marker(), &json!("routes"))?;
        }
        let mut i = self.inner.lock().unwrap();
        if migrate {
            i.protection.legacy = false;
        }
        let resume = i.no_nodes && next["auto"] == true;
        // A pending click belongs to the next connection, not the current
        // engine. Never transfer it to a replacement when its server vanishes.
        if next["auto"] != true || next["selectedId"].as_str() != i.manual_next.as_deref() {
            i.manual_next = None;
        }
        if reload {
            i.cancel_test();
            i.halt();
            i.pings
                .as_object_mut()
                .unwrap()
                .retain(|id, _| all.contains(id));
        }
        i.visible = public(&next);
        i.cfg = next;
        if reload && (resume || connect) && !all.is_empty() {
            self.run(&mut i)
        }
        Ok(())
    }
    pub fn command(self: &Arc<Self>, cmd: &str, data: V) -> R<V> {
        if cmd == "appStarted" {
            self.inner.lock().unwrap().queue_startup();
            return Ok(V::Null);
        }
        if cmd == "proxy" {
            return Ok(self.inner.lock().unwrap().proxy(&data));
        }
        if cmd == "notices" {
            // Never hold the service lock while waiting for the next event.
            let inbox = self.inner.lock().unwrap().inbox.clone();
            return Ok(inbox.next(&data, Duration::from_secs(30)));
        }
        if cmd == "state" {
            return Ok(self.inner.lock().unwrap().state());
        }
        if cmd == "analytics" {
            return Ok(self.traffic.lock().unwrap().snapshot());
        }
        let Ok(_gate) = self.commands.try_lock() else {
            // A live manual switch owns the command gate while testing the
            // candidate. Stop may cancel that probe, never a policy write.
            if cmd == "stop" {
                let mut i = self.inner.lock().unwrap();
                if i.manual_switch {
                    i.stop_manually();
                    return Ok(i.state());
                }
            }
            return Err("Дождитесь завершения операции.".into());
        };
        if cmd == "killSwitch" {
            return self.set_protection(data.as_bool().ok_or("Неверное состояние Kill Switch.")?);
        }
        // Unwrap before duplicate detection AND the Kill Switch network gate.
        let (data, register) = if cmd == "import" && data.is_object() {
            let input = text(&data["url"]).trim();
            if data["deviceEnabled"] != true || !profiles::device::supported(input) {
                return Err("Неверные параметры импорта.".into());
            }
            (json!(input), true)
        } else {
            (data, false)
        };
        let (mut cfg, wanted, active, strict) = {
            let i = self.inner.lock().unwrap();
            if !matches!(cmd, "stop" | "prepareUninstall") {
                i.protection.check()?;
            }
            // Reopening an existing subscription is a local read, even while
            // offline. Return its public ID only, never the saved URL.
            if cmd == "import" {
                let input = text(&data).trim();
                if let Some(existing) = list(&i.cfg["groups"])
                    .iter()
                    .find(|g| !input.is_empty() && g["url"] == input)
                {
                    let mut state = i.state();
                    state["existingGroupId"] = existing["id"].clone();
                    return Ok(state);
                }
            }
            // A subscription is a website. Do not fetch it using the physical
            // interface when strict mode has no confirmed live VPN.
            let state = i.state();
            if i.protection.enabled
                && (cmd == "refresh"
                    || cmd == "import"
                        && text(&data)
                            .trim()
                            .get(..8)
                            .is_some_and(|s| s.eq_ignore_ascii_case("https://")))
                && (state["phase"] != "online" || !state["activeId"].is_string())
            {
                return Err("Для загрузки подписки нужен активный VPN. Можно вставить список серверов вручную.".into());
            }
            (
                i.cfg.clone(),
                i.wanted,
                state["activeId"].clone(),
                i.protection.enabled,
            )
        };
        let id = text(&data);
        let auto = cfg["auto"] == true;
        let first = servers(&cfg).next().is_none();
        if first && matches!(cmd, "test" | "connect") {
            return Err("Сначала добавьте сервер.".into());
        }
        match cmd {
            "connect" => {
                if !wanted {
                    let mut i = self.inner.lock().unwrap();
                    self.run(&mut i)
                }
            }
            "stop" | "prepareUninstall" => {
                let mut i = self.inner.lock().unwrap();
                if cmd == "prepareUninstall" {
                    // Temporarily keep the entire policy closed while the
                    // user's proxy is restored. Resume if uninstall failed.
                    i.uninstall_until = now() + 12000;
                }
                i.stop_manually()
            }
            "test" => self.test(&mut self.inner.lock().unwrap()),
            "priority" => {
                let key = data["id"]
                    .as_str()
                    .filter(|v| !v.is_empty())
                    .ok_or("Сервер не найден.")?;
                let priority = Priority::parse(&data["priority"])?;
                let server = cfg["groups"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .filter_map(|g| g["servers"].as_array_mut())
                    .flatten()
                    .find(|s| s["id"] == key)
                    .ok_or("Сервер не найден.")?;
                server["priority"] = json!(priority.key());
                let mut i = self.inner.lock().unwrap();
                let save = || channel::atomic(&self.file, &cfg);
                if let Some(live) = &i.live {
                    live.monitor.update_priorities(priorities(&cfg), save)?;
                } else {
                    save()?;
                }
                i.visible = public(&cfg);
                i.cfg = cfg;
            }
            "pick" => {
                if !servers(&cfg).any(|s| s["id"] == id) {
                    return Err("Сервер не найден.".into());
                }
                if wanted {
                    let (monitor, serial) = {
                        let mut i = self.inner.lock().unwrap();
                        let monitor = i
                            .live
                            .as_ref()
                            .map(|l| l.monitor.clone())
                            .ok_or("Идёт выбор сервера.")?;
                        if matches!(
                            text(&monitor.snapshot()["phase"]),
                            "stopped" | "testing" | "switching"
                        ) {
                            return Err("Идёт выбор сервера.".into());
                        }
                        i.manual_switch = true;
                        (monitor, i.serial)
                    };
                    let result = monitor.manual(id);
                    let mut i = self.inner.lock().unwrap();
                    i.manual_switch = false;
                    // Stop invalidates the session. A late success must not
                    // save the candidate or replace the stopped UI snapshot.
                    if i.serial != serial {
                        return Ok(i.state());
                    }
                    result?;
                }
                cfg["selectedId"] = data.clone();
                self.commit(cfg, false, wanted)?;
                if auto && !wanted {
                    // A click while disconnected overrides the next connection only.
                    self.inner.lock().unwrap().manual_next = Some(id.to_owned());
                }
            }
            "refreshHours" => {
                let hours = refresh::hours(&data).ok_or("Недопустимый интервал обновления.")?;
                cfg["refreshHours"] = json!(hours);
                self.commit(cfg, false, wanted)?;
            }
            "options" => {
                if !matches!(text(&data["mode"]), "mixed" | "vpn" | "direct")
                    || !matches!(text(&data["defaultRoute"]), "vpn" | "direct")
                    || !data["auto"].is_boolean()
                {
                    return Err("Неверные параметры подключения.".into());
                }
                let legacy = strict && self.inner.lock().unwrap().protection.legacy;
                let migrate = legacy && data["mode"] == "mixed";
                let had_site_proxy = strict && !legacy && kill::needs_proxy(&cfg);
                if strict && !kill::compatible(&data) {
                    return Err(kill::CONFLICT.into());
                }
                if legacy && !migrate {
                    if data["rules"] != cfg["rules"] || data["defaultRoute"] != cfg["defaultRoute"]
                    {
                        return Err(kill::CONFLICT.into());
                    }
                } else {
                    cfg["rules"] = sorted_rules(&data["rules"])?;
                    for key in ["mode", "defaultRoute"] {
                        cfg[key] = data[key].clone();
                    }
                }
                // Forced settings belong to the running policy only.
                if !strict {
                    if let Some(dns) = data.get("localDns") {
                        cfg["localDns"] = dns.clone();
                    }
                }
                if let Some(connection) = data.get("connection") {
                    // Older clients send the effective mode even when removing
                    // the last site. A queued edit can echo that override too.
                    let forced = strict
                        && connection == "both"
                        && (cfg["connection"] == "proxy"
                            || had_site_proxy
                            || kill::needs_proxy(&data)
                            || data["connectionEdited"] == false);
                    if !forced {
                        cfg["connection"] = connection.clone();
                    }
                }
                cfg["auto"] = data["auto"].clone();
                if let Some(stack) = data.get("tunStack") {
                    cfg["tunStack"] = stack.clone();
                }
                Connection::read(&cfg)?;
                if cfg["auto"] == false && active.is_string() {
                    cfg["selectedId"] = active
                }
                self.commit_policy(cfg, true, wanted || !auto && data["auto"] == true, migrate)?;
                self.inner.lock().unwrap().log("Настройки сохранены");
            }
            "import" => {
                let input = id.trim();
                let g = group(input, &json!({"deviceEnabled":register}))?;
                let n = list(&g["servers"]).len();
                cfg["groups"].as_array_mut().unwrap().push(g);
                self.commit(cfg, true, wanted || first && auto)?;
                self.inner
                    .lock()
                    .unwrap()
                    .log(&format!("Добавлено серверов · {n}"));
            }
            "subscriptionDevice" => {
                let gid = data["id"].as_str().ok_or("Нет группы.")?;
                let enabled = data["enabled"].as_bool().ok_or("Неверные параметры.")?;
                let group = cfg["groups"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|g| g["id"] == gid)
                    .ok_or("Группа не найдена.")?;
                if !profiles::device::supported(text(&group["url"])) {
                    return Err("Провайдер не поддерживается.".into());
                }
                group["deviceEnabled"] = json!(enabled);
                self.commit(cfg, false, false)?;
                self.inner.lock().unwrap().refresh.clear(gid);
            }
            "delete" | "refresh" => {
                let gs = cfg["groups"].as_array_mut().unwrap();
                let pos = gs
                    .iter()
                    .position(|g| g["id"] == id)
                    .ok_or("Группа не найдена.")?;
                if cmd == "delete" {
                    gs.remove(pos);
                    self.commit(cfg, true, wanted)?;
                    let mut i = self.inner.lock().unwrap();
                    i.refresh.clear(id);
                    i.log("Группа удалена")
                } else {
                    let old = &gs[pos];
                    let url = text(&old["url"]);
                    if url.is_empty() {
                        return Err("У группы нет ссылки подписки.".into());
                    }
                    let fresh = group(url, old)?;
                    self.apply_refresh(cfg, pos, fresh, wanted)?;
                }
            }
            _ => return Err("Неизвестная команда.".into()),
        }
        Ok(self.inner.lock().unwrap().state())
    }
    pub fn boot(self: &Arc<Self>) {
        let guard = self.clone();
        thread::spawn(move || loop {
            thread::sleep(Duration::from_secs(5));
            guard.audit_protection();
        });
        {
            let mut i = self.inner.lock().unwrap();
            i.queue_startup();
            if i.cfg["auto"] == true && !list(&i.cfg["groups"]).is_empty() {
                self.run(&mut i)
            }
        }
        let svc = self.clone();
        thread::spawn(move || loop {
            svc.observe();
            thread::sleep(Duration::from_millis(250));
        });
        let svc = self.clone();
        thread::spawn(move || loop {
            svc.sample();
            thread::sleep(Duration::from_secs(2));
        });
        let svc = self.clone();
        thread::spawn(move || svc.run_refresh_worker());
    }
    // The standby router has no functional exit or subscription secrets.
    // It owns its own temporary WFP lease, never shared with a live session.
    fn ensure_standby(self: &Arc<Self>, i: &mut Inner) {
        if i.closing
            || !i.protection.ready()
            || i.live.is_some()
            || i.guard_starting
            || (i.wanted && i.retry == 0)
            || i.uninstall_until > now()
            || i.guard_retry > now()
        {
            return;
        }
        if let Some(router) = &i.standby {
            if router.alive() {
                return;
            }
            i.stop_standby();
        }
        if i.protection.legacy || !kill::has_direct_route(&i.cfg) {
            return;
        }
        let cfg = i.effective();
        let svc = self.clone();
        let serial = i.serial;
        i.guard_starting = true;
        thread::spawn(move || {
            let _launch = svc.launch.lock().unwrap();
            let cancelled = || svc.inner.lock().unwrap().serial != serial;
            if cancelled() {
                return;
            }
            let result = Engine::standby(&svc.binary, &cfg, cancelled);
            let mut i = svc.inner.lock().unwrap();
            if i.serial != serial {
                if let Ok(router) = result {
                    router.stop();
                }
                return;
            }
            i.guard_starting = false;
            match result {
                Ok(router) => {
                    i.standby = Some(router);
                    i.guard_error = None;
                    i.guard_retry = 0;
                }
                Err(reason) => {
                    i.guard_retry = now() + 4000;
                    if i.guard_error.is_none() {
                        i.log("Не удалось запустить прямые маршруты. Повторяем попытку.");
                    }
                    i.guard_error = Some(reason);
                }
            }
        });
    }
    fn observe(self: &Arc<Self>) {
        let mut i = self.inner.lock().unwrap();
        if i.retry > 0 && now() >= i.retry && i.wanted {
            self.run(&mut i)
        }
        self.ensure_standby(&mut i);
        let direct = i.direct();
        let marker = i.live.as_ref().and_then(|l| {
            let s = l.monitor.snapshot();
            if direct || s["phase"] == "offline" {
                None
            } else {
                s["activeId"].as_str().map(String::from)
            }
        });
        let prev = i.last.clone();
        if json!(marker) != prev {
            let name = marker
                .as_ref()
                .and_then(|id| servers(&i.cfg).find(|s| s["id"] == id.as_str()))
                .map(|s| text(&s["name"]).to_string());
            if let Some(n) = &name {
                i.log(&format!("Подключено · {n}"));
                i.backoff = 2000
            } else if i.wanted {
                i.log(if direct {
                    "Трафик приложений идёт напрямую"
                } else {
                    "Соединение прервано"
                })
            }
            i.last = json!(marker);
            self.traffic.lock().unwrap().mark(name);
        }
        let serial = i.serial;
        let mut source = std::mem::take(&mut i.signal);
        if let Some(l) = &i.live {
            let monitor = l.monitor.clone();
            let engine = l.engine.clone();
            if source.is_empty() && engine.take_incident() && !direct {
                source = "dial"
            }
            drop(i);
            if !engine.alive() {
                self.fail(serial, "Ядро неожиданно остановилось.");
                return;
            }
            monitor.tick(source);
        }
    }
    fn sample(&self) {
        let (cfg, engine, serial, active) = {
            let i = self.inner.lock().unwrap();
            (
                {
                    let mut policy = json!({"mode":i.cfg["mode"],"defaultRoute":i.cfg["defaultRoute"],"rules":i.cfg["rules"],"bridge":i.live.as_ref().is_some_and(|l| l.engine.uses_xray)});
                    i.protection.apply(&mut policy);
                    policy
                },
                i.live.as_ref().map(|l| l.engine.clone()),
                i.serial,
                i.last.clone(),
            )
        };
        let info = engine
            .as_ref()
            .filter(|_| !crate::config::direct_only(&cfg))
            .and_then(|e| e.connections().ok());
        let session = if engine.is_some() { serial } else { 0 };
        let signal =
            self.traffic
                .lock()
                .unwrap()
                .sample(&cfg, info.as_ref(), session, active.as_str());
        if let Some(source) = signal {
            let mut i = self.inner.lock().unwrap();
            if i.serial == serial {
                i.signal = source
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(windows))]
    #[test]
    fn failed_first_activation_keeps_ui_usable_and_cannot_claim_protection() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir_all(root.join("private")).unwrap();
        let svc = Service::load(root.clone()).unwrap();
        svc.restore_protection();
        assert!(svc.command("killSwitch", json!("yes")).is_err());
        assert!(svc.command("killSwitch", json!(true)).is_err());
        let v = svc
            .command(
                "options",
                json!({"mode":"mixed","auto":false,"defaultRoute":"vpn","rules":[]}),
            )
            .unwrap();
        assert_eq!(v["killSwitch"], false);
        assert_eq!(v["killReady"], false);
        assert!(!svc.marker().exists());
        channel::atomic(&svc.marker(), &json!(true)).unwrap();
        svc.restore_protection();
        let v = svc.command("state", V::Null).unwrap();
        assert_eq!(v["killSwitch"], true);
        assert_eq!(v["killReady"], false);
        assert!(v["killError"].is_string());
        assert!(svc
            .command("import", json!("https://example.invalid/test"))
            .is_err());
        assert_eq!(svc.command("stop", V::Null).unwrap()["killSwitch"], true);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn protection_suspends_routes_without_overwriting_them_or_allowing_rpc_bypasses() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir_all(root.join("private")).unwrap();
        let mut saved = empty();
        saved["mode"] = json!("direct");
        saved["defaultRoute"] = json!("direct");
        saved["connection"] = json!("proxy");
        saved["localDns"] = json!(true);
        saved["rules"] = json!([{"kind":"folder","path":"C:/Apps","action":"direct"}]);
        channel::atomic(&root.join("private/settings.json"), &saved).unwrap();
        let svc = Service::load(root.clone()).unwrap();
        svc.inner.lock().unwrap().protection = Protection {
            enabled: true,
            legacy: true,
            error: None,
        };
        let active = svc.command("stop", V::Null).unwrap();
        assert_eq!(active["killReady"], true);
        assert_eq!(active["connection"], "both");
        assert_eq!(active["mode"], "vpn");
        assert_eq!(active["localDns"], false);
        assert!(svc
            .command("import", json!("https://example.invalid/profile"))
            .unwrap_err()
            .contains("активный VPN"));
        assert!(svc.command("options", saved.clone()).is_err());
        for (k, v) in [
            ("mode", json!("mixed")),
            ("connection", json!("proxy")),
            ("localDns", json!(true)),
            ("defaultRoute", json!("vpn")),
            ("rules", json!([])),
        ] {
            let mut candidate = active.clone();
            candidate[k] = v;
            assert_eq!(
                svc.command("options", candidate).unwrap_err(),
                kill::CONFLICT
            );
        }
        let mut valid = active.clone();
        valid["killSwitch"] = json!(false);
        valid["tunStack"] = json!("gvisor");
        assert_eq!(svc.command("options", valid).unwrap()["killReady"], true);
        let persisted: V = serde_json::from_slice(&fs::read(&svc.file).unwrap()).unwrap();
        for k in ["rules", "mode", "localDns", "connection", "defaultRoute"] {
            assert_eq!(persisted[k], saved[k]);
        }
        assert!(persisted.get("killSwitch").is_none());
        svc.shutdown();
        assert_eq!(svc.command("state", V::Null).unwrap()["killReady"], true);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_to_selective_requires_valid_rules_and_keeps_site_proxy_on_stop() {
        let Some(core) = std::env::var_os("SING_BOX") else {
            return;
        };
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir_all(root.join("private")).unwrap();
        fs::create_dir(root.join("core")).unwrap();
        let exe = root.join("core/sing-box.exe");
        fs::hard_link(&core, &exe)
            .or_else(|_| fs::copy(&core, &exe).map(|_| ()))
            .unwrap();
        let mut saved = empty();
        saved["defaultRoute"] = json!("direct");
        saved["connection"] = json!("tun");
        saved["localDns"] = json!(true);
        saved["rules"] =
            json!([{"kind":"site","action":"vpn","path":"https://youtube.com","youtube":true}]);
        channel::atomic(&root.join("private/settings.json"), &saved).unwrap();
        let svc = Service::load(root.clone()).unwrap();
        channel::atomic(&svc.marker(), &json!(true)).unwrap();
        svc.inner.lock().unwrap().protection = Protection {
            enabled: true,
            legacy: true,
            error: None,
        };
        let mut next = svc.command("state", V::Null).unwrap();
        assert_eq!(next["mode"], "vpn");
        assert_eq!(next["killMigration"], true);
        next["mode"] = json!("mixed");
        assert!(svc.command("options", next.clone()).is_err());
        assert_eq!(fs::read(svc.marker()).unwrap(), b"true");
        next["connection"] = json!("both");
        let applied = svc.command("options", next).unwrap();
        assert_eq!(applied["mode"], "mixed");
        assert_eq!(applied["killMigration"], false);
        assert_eq!(applied["killRoutingPending"], true);
        assert_eq!(applied["defaultRoute"], "direct");
        assert_eq!(applied["connection"], "both");
        assert_eq!(applied["localDns"], false);
        assert_eq!(fs::read(svc.marker()).unwrap(), br#""routes""#);
        let persisted: V = serde_json::from_slice(&fs::read(&svc.file).unwrap()).unwrap();
        assert_eq!(persisted["connection"], "tun");
        assert_eq!(persisted["localDns"], true);
        let mut state = svc.command("stop", V::Null).unwrap();
        assert_eq!(state["wanted"], false);
        assert_eq!(state["proxyWanted"], true);
        assert_eq!(svc.command("proxy", V::Null).unwrap()["keepProxy"], true);
        state["rules"] = json!([]);
        assert_eq!(
            svc.command("options", state.clone()).unwrap_err(),
            kill::CONFLICT
        );
        state["rules"] = json!([{"kind":"folder","path":"C:/apps","action":"vpn"}]);
        state["connection"] = json!("tun");
        let applied = svc.command("options", state).unwrap();
        assert_eq!(applied["proxyWanted"], false);
        assert_eq!(applied["killReady"], true);
        assert_eq!(applied["rules"][0]["kind"], "folder");
        svc.shutdown();
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn temporary_site_proxy_preserves_the_chosen_capture_mode() {
        for preferred in ["tun", "both", "proxy"] {
            let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
            fs::create_dir_all(root.join("private")).unwrap();
            let file = root.join("private/settings.json");
            let mut cfg = empty();
            cfg["connection"] = json!(preferred);
            channel::atomic(&file, &cfg).unwrap();
            let svc = Service::load(root.clone()).unwrap();
            svc.inner.lock().unwrap().protection.enabled = true;
            let mut state = svc.command("state", V::Null).unwrap();
            let initial = state["connection"].clone();
            state["rules"] = json!([{"kind":"site","action":"vpn","path":"https://news.example"}]);
            state["connection"] = json!("both");
            let mut with_site = svc.command("options", state).unwrap();
            assert_eq!(with_site["connection"], "both");
            assert_eq!(svc.inner.lock().unwrap().cfg["connection"], preferred);
            with_site["rules"] = json!([]);
            let restored = svc.command("options", with_site.clone()).unwrap();
            assert_eq!(restored["connection"], initial);
            // A second queued edit might still echo the previous effective mode.
            with_site["tunStack"] = json!("gvisor");
            with_site["connectionEdited"] = json!(false);
            let restored = svc.command("options", with_site).unwrap();
            assert_eq!(restored["connection"], initial);
            assert_eq!(restored["tunStack"], "gvisor");
            let reloaded = Service::load(root.clone()).unwrap();
            assert_eq!(
                reloaded.command("state", V::Null).unwrap()["connection"],
                preferred
            );
            if preferred == "tun" {
                let mut explicit = restored;
                explicit["connection"] = json!("both");
                explicit["connectionEdited"] = json!(true);
                svc.command("options", explicit).unwrap();
                assert_eq!(svc.inner.lock().unwrap().cfg["connection"], "both");
            }
            fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn desktop_receives_automatic_events_over_local_ipc() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let svc = Service::load(root.clone()).unwrap();
        let endpoint = root.join("endpoint.json");
        let control = svc.clone();
        channel::serve(&endpoint, move |cmd, data| control.command(cmd, data)).unwrap();
        let session = svc
            .inner
            .lock()
            .unwrap()
            .inbox
            .begin([("one".into(), "Latvia".into())].into_iter());
        let client = endpoint.clone();
        let waiting = thread::spawn(move || channel::request(&client, "notices", V::Null).unwrap());
        assert_eq!(
            channel::request(&endpoint, "state", V::Null).unwrap()["phase"],
            "stopped"
        );
        session.connected("one", 21);
        let first = waiting.join().unwrap();
        assert_eq!(first["detail"], "Latvia  ·  Пинг 21 мс");
        session.failed();
        session.connected("one", 42);
        let loss = channel::request(&endpoint, "notices", first["id"].clone()).unwrap();
        let restored = channel::request(&endpoint, "notices", loss["id"].clone()).unwrap();
        assert!(loss["title"].as_str().unwrap().contains("потеряно"));
        assert_eq!(restored["detail"], "Latvia  ·  Пинг 42 мс");
        svc.command("stop", V::Null).unwrap();
        session.failed();
        assert!(svc
            .inner
            .lock()
            .unwrap()
            .inbox
            .next(&V::Null, Duration::ZERO)
            .is_null());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn read_actual_v012_store_and_refresh_without_losing_selection() {
        // Generated offline by the v0.1.2 service with two synthetic Trojan links.
        let saved = include_bytes!("../tests/fixtures/settings-012.json");
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir_all(dir.join("private")).unwrap();
        let file = dir.join("private/settings.json");
        fs::write(&file, saved).unwrap();
        let svc = Service::load(dir.clone()).unwrap();
        let cfg: V = serde_json::from_slice(saved).unwrap();
        let state = svc.command("state", V::Null).unwrap();
        for key in ["rules", "selectedId", "mode", "auto", "defaultRoute"] {
            assert_eq!(cfg[key], state[key])
        }
        let old = &cfg["groups"][0];
        let fresh = group(
            "trojan://fake@proxy.example:443#Latvia\ntrojan://test@example.invalid:443#Kazakhstan",
            old,
        )
        .unwrap();
        assert_eq!(fresh["servers"][1]["id"], cfg["selectedId"]);
        assert!(!routing_changed(old, &fresh));
        assert_eq!(ids(&cfg).len(), 2);
        if let (Some(binary), Some(_)) = (std::env::var_os("SING_BOX"), std::env::var_os("XRAY")) {
            Engine::validate(std::path::Path::new(&binary), &cfg).unwrap();
        }
        assert_eq!(fs::read(&file).unwrap(), saved);
        fs::write(&file, b"{").unwrap();
        assert!(Service::load(dir.clone()).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"{");
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn legacy_migration_and_credential_redaction() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir_all(dir.join("private")).unwrap();
        let file = dir.join("private/settings.json");
        let mut old = empty();
        old["httpsHosts"] = json!(["retired.example"]);
        old["rules"] = json!([{"kind":"folder","path":"C:\\Apps","action":"direct"}]);
        old["groups"] = json!([{"title":"Test","id":"one","url":"https://provider.invalid/key","servers":[{"name":"Germany","id":"node","outbound":{"type":"trojan","password":"hidden","server":"node.invalid","server_port":443}}]}]);
        old["selectedId"] = json!("node");
        channel::atomic(&file, &old).unwrap();
        let svc = Service::load(dir.clone()).unwrap();
        let v = svc.command("state", V::Null).unwrap();
        assert!(v.get("httpsHosts").is_none());
        assert_eq!(v["connection"], "tun");
        assert_eq!(v["localDns"], false);
        assert_eq!(v["tunStack"], "auto");
        for key in ["rules", "selectedId", "mode", "auto", "defaultRoute"] {
            assert_eq!(old[key], v[key])
        }
        assert!(!v.to_string().contains("hidden"));
        assert!(!v.to_string().contains("invalid"));
        assert_eq!(v["groups"][0]["servers"][0]["priority"], "normal");
        assert!(svc.command("pick", json!("absent")).is_err());
        assert_eq!(
            serde_json::from_slice::<V>(&fs::read(&file).unwrap()).unwrap(),
            old
        );
        svc.command("delete", json!("one")).unwrap();
        assert!(serde_json::from_slice::<V>(&fs::read(&file).unwrap())
            .unwrap()
            .get("httpsHosts")
            .is_none());
        assert!(list(
            &Service::load(dir.clone())
                .unwrap()
                .command("state", V::Null)
                .unwrap()["groups"]
        )
        .is_empty());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn first_refresh_keeps_the_selected_reality_server() {
        let uri = "vless://bf000d23-0752-40b4-affe-68f7707a9661@example.org:443?security=reality&sni=example.net&pbk=jNXHt1yRo0vDuchQlIP6Z0ZvjT3KtzVI-T4E7RoLJS0";
        let old = group(uri, &V::Null).unwrap();
        let id = &old["servers"][0]["id"];
        let fresh = group(&format!("{uri}&spx=%2Fpath"), &old).unwrap();
        assert_eq!(public_server(&fresh["servers"][0])["core"], "Xray");
        assert_eq!(
            refreshed_selection(&old, &fresh, id),
            fresh["servers"][0]["id"]
        );
        assert!(routing_changed(&old, &fresh));
        let variants = group(&format!("{uri}&spx=%2Fa\n{uri}&spx=%2Fb"), &old).unwrap();
        assert_eq!(refreshed_selection(&old, &variants, id), *id);
    }

    #[test]
    fn subscription_reordering_does_not_restart_the_tunnel() {
        let old = group(
            "trojan://fake@proxy.example:443#Latvia\ntrojan://fake@other.example:443#Germany",
            &V::Null,
        )
        .unwrap();
        let mut new = old.clone();
        let rows = new["servers"].as_array_mut().unwrap();
        assert_eq!(rows.len(), 2);
        rows.reverse();
        assert!(!routing_changed(&old, &new));
        new["servers"][0]["outbound"]["server_port"] = json!(444);
        assert!(routing_changed(&old, &new));
    }
    #[test]
    fn refreshing_labels_does_not_restart_the_tunnel() {
        let old = group("trojan://fake@proxy.example:443#Latvia", &V::Null).unwrap();
        let new = group("trojan://fake@proxy.example:443#Germany", &old).unwrap();
        assert!(!routing_changed(&old, &new));
        let renamed = group("trojan://fake@proxy.example:443#Kazakhstan", &old).unwrap();
        assert!(!routing_changed(&old, &renamed));
        let moved = group("trojan://fake@other.example:443#Germany", &old).unwrap();
        assert!(routing_changed(&old, &moved));
    }
    #[test]
    fn real_core_validates_import_and_saved_rules() {
        let (Some(binary), Some(_)) = (std::env::var_os("SING_BOX"), std::env::var_os("XRAY"))
        else {
            return;
        };
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir_all(root.join("private")).unwrap();
        fs::create_dir(root.join("core")).unwrap();
        let exe = root.join("core/sing-box.exe");
        fs::hard_link(&binary, &exe)
            .or_else(|_| fs::copy(&binary, &exe).map(|_| ()))
            .unwrap();
        let svc = Service::load(root.clone()).unwrap();
        let state = svc
            .command("import", json!("trojan://fake@proxy.example:443#Latvia"))
            .unwrap();
        assert_eq!(state["phase"], "stopped");
        assert_eq!(state["selectedId"], state["groups"][0]["servers"][0]["id"]);
        let rules = json!([{"kind":"folder","path":"C:/Apps","action":"direct"},
            {"kind":"site","path":"https://www.youtube.com/watch?v=private-id","action":"vpn","youtube":true}]);
        let mut options = json!({"mode":"mixed","auto":false,"defaultRoute":"vpn","rules":rules,
            "connection":"both","tunStack":"gvisor","localDns":true});
        let saved = svc.command("options", options.clone()).unwrap();
        assert_eq!(saved["connection"], "both");
        assert_eq!(
            saved["rules"][0],
            json!({"kind":"site","path":"https://youtube.com","action":"vpn","youtube":true})
        );
        assert!(!fs::read_to_string(&svc.file)
            .unwrap()
            .contains("private-id"));
        assert_eq!(saved["tunStack"], "gvisor");
        assert_eq!(saved["localDns"], true);
        options["connection"] = json!("unsupported");
        assert!(svc.command("options", options).is_err());
        let state = svc
            .command(
                "options",
                json!({"mode":"mixed","auto":false,"defaultRoute":"vpn","rules":rules}),
            )
            .unwrap();
        assert!(svc.command("import", json!("invalid")).is_err());
        let after = Service::load(root.clone())
            .unwrap()
            .command("state", V::Null)
            .unwrap();
        assert_eq!(after["connection"], "both");
        for key in [
            "groups",
            "rules",
            "selectedId",
            "connection",
            "tunStack",
            "localDns",
        ] {
            assert_eq!(state[key], after[key])
        }
        assert!(!after.to_string().contains("fake"));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn proxy_readiness_tracks_live_core_and_current_port_only() {
        let Some(binary) = std::env::var_os("SING_BOX") else {
            return;
        };
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir_all(root.join("private")).unwrap();
        let mut cfg = empty();
        cfg["connection"] = json!("proxy");
        cfg["groups"] = json!([{"servers":[{"id":"test","outbound":{"type":"http","server":"127.0.0.1","server_port":1}}]}]);
        channel::atomic(&root.join("private/settings.json"), &cfg).unwrap();
        let svc = Service::load(root.clone()).unwrap();
        let server_ids = vec!["test".to_owned()];
        let engine = Engine::start(
            std::path::Path::new(&binary),
            &cfg,
            false,
            &server_ids,
            || false,
        )
        .unwrap();
        let port = engine.proxy_port.unwrap();
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
        {
            let mut i = svc.inner.lock().unwrap();
            i.wanted = true;
            i.live = Some(Live {
                monitor: Monitor::new(engine.clone(), server_ids, false, None, Priorities::new()),
                engine,
            });
        }
        let poll = |data| svc.command("proxy", data).unwrap();
        let state = || svc.command("state", V::Null).unwrap();
        assert_eq!(poll(V::Null)["port"], port);
        assert_eq!(state()["proxyPending"], true);
        poll(json!({"pid":42,"port":1111}));
        assert_eq!(state()["proxyPending"], true);
        poll(json!({"pid":42,"port":port,"error":"test"}));
        assert_eq!(state()["proxyError"], "test");
        poll(json!({"pid":42,"port":port}));
        assert!(state()["proxyError"].is_null());
        assert_eq!(state()["proxyPending"], false);
        svc.command("stop", V::Null).unwrap();
        assert!(poll(V::Null)["port"].is_null());
        assert!(poll(json!({"pid":42,"finished":true}))["worker"].is_null());
        assert_eq!(state()["proxyWorker"], false);
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn no_implicit_exclusions_by_name_country_address_or_lte() {
        let g=group("trojan://fake@a.ru:443#Russia\ntrojan://fake@b.kz:443#Kazakhstan\ntrojan://fake@c.example:443#[Обход LTE] Europe\ntrojan://fake@d.invalid:443#Unknown", &V::Null).unwrap();
        let cfg = json!({"groups":[g],"auto":true});
        assert_eq!(ids(&cfg).len(), 4);
        assert!(priorities(&cfg).values().all(|p| *p == Priority::Normal));
        assert!(servers(&public(&cfg)).all(|s| s["priority"] == "normal"));
    }

    #[test]
    fn device_consent_is_local_and_cannot_bypass_offline_protection() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir_all(root.join("private")).unwrap();
        let mut cfg = empty();
        let mut g = group("trojan://fake@node.example:443#Node", &V::Null).unwrap();
        let url = "https://sub.ascella.agency/";
        g["url"] = json!(url);
        g["servers"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"Приложение не поддерживается","id":"info",
           "outbound":{"type":"vless","server":"127.0.0.1","server_port":443}}));
        cfg["selectedId"] = json!("info");
        cfg["groups"] = json!([g]);
        channel::atomic(&root.join("private/settings.json"), &cfg).unwrap();
        let svc = Service::load(root.clone()).unwrap();
        let initial = svc.command("state", V::Null).unwrap();
        assert_eq!(initial["groups"][0]["notes"], 1);
        assert_eq!(initial["groups"][0]["servers"].as_array().unwrap().len(), 1);
        assert_eq!(initial["groups"][0]["deviceEnabled"], false);
        assert_eq!(initial["selectedId"], g["servers"][0]["id"]);
        let state = svc
            .command("subscriptionDevice", json!({"id":g["id"],"enabled":true}))
            .unwrap();
        assert_eq!(state["groups"][0]["deviceEnabled"], true);
        assert!(!state.to_string().contains("ascella.agency"));
        svc.inner.lock().unwrap().protection.enabled = true;
        let err = svc
            .command(
                "import",
                json!({"url":format!("{url}example"),"deviceEnabled":true}),
            )
            .unwrap_err();
        assert!(err.contains("активный VPN"));
        assert!(svc
            .command(
                "import",
                json!({"url":"https://example.org","deviceEnabled":true})
            )
            .is_err());
        let saved = Service::load(root.clone()).unwrap();
        assert_eq!(
            saved.command("state", V::Null).unwrap()["groups"][0]["deviceEnabled"],
            true
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn import_retains_ids() {
        let s = "trojan://fake@proxy.example:443#Latvia";
        let mut old = group(s, &V::Null).unwrap();
        old["servers"][0]["id"] = json!("legacy");
        assert_eq!(group(s, &old).unwrap()["servers"][0]["id"], "legacy");
    }
}
