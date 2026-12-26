//! Synchronous monitor driven by the network worker. Only the operation gate is
//! held during blocking I/O, so snapshots and cancellation remain responsive.
use crate::{
    engine::{Engine, Probe},
    notices::Session,
};
use serde_json::{json, Value as V};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CONTROL_MS: u64 = 300_000;
const CONFIRM_MS: u64 = 1000;
const INITIAL_RETRY: u64 = 5000;
const CANCELLED: &str = "Проверка прервана.";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

trait Backend: Send + Sync {
    fn probe(&self, id: &str) -> i64;
    fn check(&self, id: &str, _alternate: bool) -> Probe {
        match self.probe(id) {
            delay if delay >= 0 => Probe::Reached(delay),
            _ => Probe::Failed,
        }
    }
    fn downloads(&self, _id: &str) -> Option<Downloads> {
        None
    }
    fn select(&self, id: &str) -> Result<(), String>;
}
impl Backend for Engine {
    fn probe(&self, id: &str) -> i64 {
        Engine::probe(self, id)
    }
    fn check(&self, id: &str, alternate: bool) -> Probe {
        self.health(id, alternate)
    }
    fn downloads(&self, id: &str) -> Option<Downloads> {
        vpn_downloads(&self.connections().ok()?, id)
    }
    fn select(&self, id: &str) -> Result<(), String> {
        Engine::select(self, id, || self.probe("VPN") >= 0)
    }
}

type Downloads = HashMap<String, u64>;

// Only inbound bytes on application flows through the current selector count.
// Do not retain destinations or confuse a direct game, a latency probe, a
// different exit or an Xray transport socket with proof of recovery.
fn vpn_downloads(snapshot: &V, id: &str) -> Option<Downloads> {
    let rows = match snapshot.get("connections")? {
        V::Null => return Some(Downloads::new()),
        V::Array(rows) => rows,
        _ => return None,
    };
    let mut result = Downloads::new();
    for row in rows {
        let path = row["chains"].as_array()?;
        if path.iter().any(|tag| tag == "VPN") && path.iter().any(|tag| tag == id) {
            result.insert(row["id"].as_str()?.to_owned(), row["download"].as_u64()?);
        }
    }
    Some(result)
}

struct Grace {
    due: Instant,
    downloads: Option<Downloads>,
}
impl Grace {
    fn recovered(&self, backend: &dyn Backend, id: &str) -> bool {
        let Some(before) = &self.downloads else {
            return false;
        };
        backend.downloads(id).is_some_and(|after| {
            after
                .iter()
                .any(|(key, bytes)| *bytes > before.get(key).copied().unwrap_or_default())
        })
    }
}

struct State {
    cancelled: bool,
    running: bool,
    active: Option<String>,
    phase: &'static str,
    reason: &'static str,
    started: u64,
    pings: HashMap<String, i64>,
    check: V,
    next_at: u64,
    retry: u64,
    quiet_until: u64,
    network_quiet_until: u64,
    grace: Option<Grace>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            cancelled: false,
            running: false,
            active: None,
            phase: "stopped",
            reason: "",
            started: 0,
            pings: HashMap::new(),
            check: V::Null,
            next_at: 0,
            retry: INITIAL_RETRY,
            quiet_until: 0,
            network_quiet_until: 0,
            grace: None,
        }
    }
}

impl State {
    fn update(&mut self, phase: &'static str, reason: &'static str) {
        // The timer belongs to the VPN session, not the current exit.
        // Switching or confirming a transient failure keeps the session alive.
        match phase {
            "online" if self.started == 0 => self.started = now(),
            "offline" | "stopped" => self.started = 0,
            _ => {}
        }
        if phase != "degraded" {
            self.grace = None;
        }
        self.phase = phase;
        self.reason = reason;
    }
    fn begin(&mut self, kind: &str) {
        self.check = json!({"kind":kind,"started":now(),"total":0,"done":0});
    }
    fn finish(&mut self) {
        let finished = now();
        if self.cancelled {
            return;
        }
        let delay = if !self.running {
            0
        } else {
            match self.phase {
                "degraded" if self.grace.is_some() => CONFIRM_MS,
                "degraded" => INITIAL_RETRY,
                "offline" => {
                    let d = self.retry;
                    self.retry = (d * 2).min(CONTROL_MS);
                    d
                }
                _ => {
                    self.retry = INITIAL_RETRY;
                    CONTROL_MS
                }
            }
        };
        self.next_at = if delay == 0 { 0 } else { finished + delay };
        self.check["finished"] = json!(finished);
        self.check["nextAt"] = json!(self.next_at);
    }
    fn should_check(&mut self, source: &str, at: u64, instant: Instant) -> Option<&'static str> {
        if self.cancelled || !self.running {
            return None;
        }
        // The wall clock and additional network hints must never shorten the grace period.
        if let Some(grace) = &self.grace {
            return (instant >= grace.due).then_some("health");
        }
        if self.next_at > 0 && at >= self.next_at {
            return Some("health");
        }
        if source.is_empty() || self.phase == "degraded" {
            return None;
        }
        if source == "network" {
            if at < self.network_quiet_until {
                return None;
            }
            self.network_quiet_until = at + 3000;
        } else if self.phase != "online" || at < self.quiet_until {
            return None;
        }
        self.quiet_until = at + 30000;
        Some("incident")
    }
}

pub struct Monitor {
    backend: Arc<dyn Backend>,
    ids: Vec<String>,
    auto: bool,
    state: Mutex<State>,
    operation: Mutex<()>,
    notices: Option<Session>,
}
impl Monitor {
    pub fn new(
        engine: Arc<Engine>,
        ids: Vec<String>,
        auto: bool,
        notices: Option<Session>,
    ) -> Arc<Self> {
        Self::with_backend(engine, ids, auto, notices)
    }
    fn with_backend(
        backend: Arc<dyn Backend>,
        ids: Vec<String>,
        auto: bool,
        notices: Option<Session>,
    ) -> Arc<Self> {
        Arc::new(Self {
            backend,
            ids,
            auto,
            state: Mutex::new(State::default()),
            operation: Mutex::new(()),
            notices: if auto { notices } else { None },
        })
    }
    pub fn snapshot(&self) -> V {
        let s = self.state.lock().unwrap();
        json!({"activeId":s.active,"phase":s.phase,"reason":s.reason,"started":s.started,"pings":s.pings,"check":s.check})
    }
    pub fn stop(&self) {
        let mut s = self.state.lock().unwrap();
        s.cancelled = true;
        s.running = false;
        s.next_at = 0;
        s.check = V::Null;
        s.active = None;
        s.update("stopped", "Отключено");
    }
    fn cancelled(&self) -> bool {
        self.state.lock().unwrap().cancelled
    }
    pub fn use_measurements(&self, pings: &V) {
        let mut s = self.state.lock().unwrap();
        if s.cancelled {
            return;
        }
        for id in &self.ids {
            if let Some(v) = pings[id.as_str()].as_i64() {
                s.pings.insert(id.clone(), v);
            }
        }
    }
    pub fn start(&self) -> Result<(), String> {
        let _guard = self.operation.lock().unwrap();
        {
            let mut s = self.state.lock().unwrap();
            if s.cancelled {
                return Err(CANCELLED.into());
            }
            if s.running {
                return Ok(());
            }
            if self.ids.is_empty() {
                return Err("Нужен список серверов.".into());
            }
            s.running = true;
            s.begin("startup");
        }
        self.choose(None, 3);
        self.state.lock().unwrap().finish();
        Ok(())
    }

    pub fn manual(&self, id: &str) -> Result<(), String> {
        if !self.ids.iter().any(|key| key == id) {
            return Err("Сервер не найден.".into());
        }
        let (_guard, old) = {
            let mut s = self.state.lock().unwrap();
            if s.cancelled {
                return Err(CANCELLED.into());
            }
            // Don't queue a stale click behind a full round of automatic
            // probes while the service's command gate is occupied.
            let guard = self.operation.try_lock().map_err(|_| {
                "Идёт проверка или выбор сервера. Повторите выбор после завершения."
            })?;
            let old = (s.phase, s.reason, s.grace.take());
            s.update("switching", "Проверяем выбранный сервер");
            s.begin("manual");
            (guard, old)
        };
        let delay = self.backend.probe(id);
        let ok = delay >= 0 && self.activate(id, "Сервер выбран вручную", None);
        let mut s = self.state.lock().unwrap();
        if s.cancelled {
            return Err(CANCELLED.into());
        }
        s.pings.insert(id.to_owned(), delay);
        let error = if delay < 0 {
            "Выбранный сервер недоступен."
        } else {
            "Не удалось переключить сервер."
        };
        if !ok {
            if s.active.is_some() {
                s.grace = old.2;
                s.update(old.0, old.1);
            } else {
                s.update("offline", error);
            }
        }
        s.finish();
        if ok {
            Ok(())
        } else {
            Err(error.to_owned())
        }
    }

    /// The caller creates a dedicated monitor for a list test, even when
    /// borrowing a running engine. This cannot move that engine's deadline.
    pub fn test_all(&self) -> V {
        let _guard = self.operation.lock().unwrap();
        {
            let mut s = self.state.lock().unwrap();
            if s.cancelled {
                return V::Null;
            }
            s.begin("all");
        }
        let ids = self.ids.iter().map(String::as_str).collect::<Vec<_>>();
        let results = self.measure(&ids, 3);
        let mut s = self.state.lock().unwrap();
        if s.cancelled {
            return V::Null;
        }
        s.finish();
        json!(results)
    }

    fn measure(&self, ids: &[&str], attempts: usize) -> HashMap<String, i64> {
        {
            let mut s = self.state.lock().unwrap();
            if s.cancelled {
                return HashMap::new();
            }
            s.check["total"] = json!(ids.len());
        }
        let index = AtomicUsize::new(0);
        let measured = Mutex::new(HashMap::new());
        std::thread::scope(|scope| {
            // Limit the burst of handshakes on the shared uplink during recovery.
            let parallel = if attempts == 1 { 4 } else { 8 };
            for _ in 0..ids.len().min(parallel) {
                scope.spawn(|| {
                    while let Some(&id) = ids.get(index.fetch_add(1, Ordering::Relaxed)) {
                        let mut values = Vec::with_capacity(attempts);
                        for n in 0..attempts {
                            if self.cancelled() {
                                return;
                            }
                            let ms = if attempts == 1 {
                                match self.backend.check(id, false) {
                                    Probe::Reached(delay) => delay,
                                    _ => -1,
                                }
                            } else {
                                self.backend.probe(id)
                            };
                            if ms >= 0 {
                                values.push(ms);
                            }
                            if n == 1 && values.is_empty() {
                                break;
                            }
                        }
                        values.sort_unstable();
                        // Two successes out of three are required at startup.
                        // A single fresh observation is sufficient for failover.
                        let delay = values.get(attempts / 2).copied().unwrap_or(-1);
                        let mut s = self.state.lock().unwrap();
                        if s.cancelled {
                            return;
                        }
                        let mut results = measured.lock().unwrap();
                        results.insert(id.to_owned(), delay);
                        s.pings.insert(id.to_owned(), delay);
                        s.check["done"] = json!(results.len());
                    }
                });
            }
        });
        measured.into_inner().unwrap()
    }

    fn activate(&self, id: &str, reason: &'static str, auto_ping: Option<i64>) -> bool {
        if self.cancelled() || self.backend.select(id).is_err() {
            return false;
        }
        let mut s = self.state.lock().unwrap();
        if s.cancelled {
            return false;
        }
        s.active = Some(id.to_owned());
        s.running = true;
        s.quiet_until = 0;
        s.update("online", reason);
        if let Some(notices) = &self.notices {
            if let Some(delay) = auto_ping {
                notices.connected(id, delay);
            } else {
                notices.manual();
            }
        }
        true
    }

    fn choose(&self, failed: Option<(&str, &Grace)>, attempts: usize) {
        let reason = {
            let mut s = self.state.lock().unwrap();
            if s.cancelled {
                return;
            }
            if failed.is_some() {
                // Both checks and the full grace period have elapsed. Do not
                // hold a confirmed loss notice behind a long subscription.
                if let Some(notices) = &self.notices {
                    notices.failed();
                }
                s.update("switching", "Выбираем резервный сервер");
                "Подключён резервный сервер"
            } else {
                s.update("testing", "Выбираем самый быстрый сервер");
                "Сервер выбран автоматически"
            }
        };
        let mut candidates = self
            .ids
            .iter()
            .map(String::as_str)
            .filter(|id| Some(*id) != failed.map(|(key, _)| key))
            .collect::<Vec<_>>();
        let scan = Instant::now();
        let results = self.measure(&candidates, attempts);
        if let Some((id, grace)) = failed {
            if self.cancelled() {
                return;
            }
            // On a slow scan retry the current exit even if all apps are idle.
            let traffic = grace.recovered(&*self.backend, id);
            let delay = if !traffic && scan.elapsed() >= Duration::from_secs(1) && !self.cancelled()
            {
                match self.backend.check(id, false) {
                    Probe::Reached(ms) => Some(ms),
                    _ => None,
                }
            } else {
                None
            };
            let mut s = self.state.lock().unwrap();
            if s.cancelled {
                return;
            }
            if traffic || delay.is_some() {
                if let Some(ms) = delay {
                    s.pings.insert(id.to_owned(), ms);
                }
                s.update("online", "Подключено");
                if let Some(notices) = &self.notices {
                    notices.connected(id, delay);
                }
                return;
            }
            s.pings.insert(id.to_owned(), -1);
        }
        // Keep ranking independent of manual list tests that might complete
        // while the controller is measuring alternatives.
        candidates.retain(|id| results.get(*id).is_some_and(|ms| *ms >= 0));
        candidates.sort_by_key(|id| results[*id]);
        for id in candidates {
            if self.activate(id, reason, Some(results[id])) {
                return;
            }
        }
        let mut s = self.state.lock().unwrap();
        if !s.cancelled {
            s.active = None;
            s.update("offline", "Нет доступных серверов.");
            if let Some(notices) = &self.notices {
                notices.failed();
            }
        }
    }

    pub fn tick(&self, source: &str) {
        self.tick_at(source, now(), Instant::now());
    }

    fn tick_at(&self, source: &str, at: u64, instant: Instant) {
        let (_guard, active, grace) = {
            let mut s = self.state.lock().unwrap();
            let Ok(guard) = self.operation.try_lock() else {
                return;
            };
            let Some(kind) = s.should_check(source, at, instant) else {
                return;
            };
            s.begin(kind);
            (guard, s.active.clone(), s.grace.take())
        };
        if let Some(id) = active {
            self.check_active(&id, grace.as_ref());
        } else {
            self.choose(None, 1);
        }
        self.state.lock().unwrap().finish();
    }

    fn check_active(&self, id: &str, grace: Option<&Grace>) {
        let recovered = || grace.is_some_and(|g| g.recovered(&*self.backend, id));
        let online = || {
            let mut s = self.state.lock().unwrap();
            if !s.cancelled {
                s.update("online", "Подключено");
            }
        };
        if recovered() {
            return online();
        }
        let mut result = self.backend.check(id, false);
        if result == Probe::Failed && grace.is_some() && !self.cancelled() {
            // A single unreachable website must not rotate a working VPN.
            result = self.backend.check(id, true);
        }
        if !matches!(result, Probe::Reached(_)) && !self.cancelled() && recovered() {
            return online();
        }
        let mut s = self.state.lock().unwrap();
        if s.cancelled {
            return;
        }
        match result {
            Probe::Reached(delay) => {
                s.pings.insert(id.to_owned(), delay);
                s.update("online", "Подключено");
            }
            Probe::Unknown => {
                s.update("degraded", "Повторим проверку связи с ядром");
            }
            Probe::Failed => {
                if let Some(grace) = grace {
                    if self.auto {
                        drop(s);
                        self.choose(Some((id, grace)), 1);
                        return;
                    }
                } else if s.phase != "offline" {
                    drop(s);
                    let downloads = self.backend.downloads(id);
                    let mut s = self.state.lock().unwrap();
                    if !s.cancelled {
                        s.grace = Some(Grace {
                            downloads,
                            due: Instant::now() + Duration::from_millis(CONFIRM_MS),
                        });
                        s.update("degraded", "Сервер не отвечает. Проверим ещё раз");
                    }
                    return;
                }
                s.pings.insert(id.to_owned(), -1);
                s.update("offline", "Сервер недоступен.");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Fake {
        samples: Mutex<HashMap<String, Vec<i64>>>,
        calls: Mutex<Vec<String>>,
        selected: Mutex<Vec<String>>,
        reject: Mutex<Option<String>>,
        traffic: Mutex<Vec<Downloads>>,
    }
    impl Fake {
        fn set(&self, id: &str, values: &[i64]) {
            self.samples
                .lock()
                .unwrap()
                .insert(id.into(), values.iter().rev().copied().collect());
        }
    }
    impl Backend for Fake {
        fn probe(&self, id: &str) -> i64 {
            self.calls.lock().unwrap().push(id.into());
            let mut samples = self.samples.lock().unwrap();
            let values = samples.get_mut(id).unwrap();
            if values.len() == 1 {
                values[0]
            } else {
                values.pop().unwrap()
            }
        }
        fn check(&self, id: &str, _: bool) -> Probe {
            match self.probe(id) {
                -2 => Probe::Unknown,
                -1 => Probe::Failed,
                d => Probe::Reached(d),
            }
        }
        fn downloads(&self, _: &str) -> Option<Downloads> {
            self.traffic.lock().unwrap().pop()
        }
        fn select(&self, id: &str) -> Result<(), String> {
            if self.reject.lock().unwrap().as_deref() == Some(id) {
                return Err("unavailable".into());
            }
            self.selected.lock().unwrap().push(id.into());
            Ok(())
        }
    }
    fn fixture(auto: bool) -> (Arc<Fake>, Arc<Monitor>) {
        let f = Arc::new(Fake::default());
        f.set("a", &[10]);
        f.set("b", &[30]);
        f.set("c", &[50]);
        let m = Monitor::with_backend(
            f.clone(),
            vec!["a".into(), "b".into(), "c".into()],
            auto,
            None,
        );
        (f, m)
    }
    fn deadline(m: &Monitor) -> u64 {
        m.state.lock().unwrap().next_at
    }
    fn due(m: &Monitor) {
        m.tick_at("", deadline(m), Instant::now() + Duration::from_secs(2));
    }
    #[test]
    fn timer_survives_manual_and_automatic_exit_changes() {
        let (f, m) = fixture(true);
        m.start().unwrap();
        assert!(m.snapshot()["started"].as_u64().unwrap() > 0);
        // A sentinel avoids relying on two calls to now() landing on different ticks.
        m.state.lock().unwrap().started = 123;
        m.manual("b").unwrap();
        assert_eq!(m.snapshot()["activeId"], "b");
        assert_eq!(m.snapshot()["started"], 123);
        *f.reject.lock().unwrap() = Some("c".into());
        assert!(m.manual("c").is_err());
        assert_eq!(m.snapshot()["activeId"], "b");
        assert_eq!(m.snapshot()["started"], 123);
        assert_eq!(m.snapshot()["phase"], "online");
        f.set("b", &[-1]);
        due(&m);
        due(&m);
        assert_eq!(m.snapshot()["activeId"], "a");
        assert_eq!(m.snapshot()["started"], 123);
        m.stop();
        assert_eq!(m.snapshot()["started"], 0);
    }

    #[test]
    fn switching_publishes_only_confirmed_exits_and_stop_wins() {
        use std::{sync::mpsc, time::Duration};
        struct Paused {
            entered: mpsc::Sender<()>,
            resume: Mutex<mpsc::Receiver<()>>,
        }
        impl Backend for Paused {
            fn probe(&self, _: &str) -> i64 {
                10
            }
            fn select(&self, id: &str) -> Result<(), String> {
                if id == "b" {
                    self.entered.send(()).unwrap();
                    self.resume
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap();
                }
                Ok(())
            }
        }
        for cancel in [false, true] {
            let (entered, waiting) = mpsc::channel();
            let (resume, gate) = mpsc::channel();
            let m = Monitor::with_backend(
                Arc::new(Paused {
                    entered,
                    resume: Mutex::new(gate),
                }),
                vec!["a".into(), "b".into()],
                true,
                None,
            );
            m.manual("a").unwrap();
            let before = m.snapshot();
            let other = m.clone();
            let worker = std::thread::spawn(move || other.manual("b"));
            waiting.recv_timeout(Duration::from_secs(5)).unwrap();
            m.tick("network");
            assert!(m.manual("a").is_err());
            let pending = m.snapshot();
            assert_eq!(pending["phase"], "switching");
            assert_eq!(pending["activeId"], "a");
            assert_eq!(pending["started"], before["started"]);
            if cancel {
                m.stop();
            }
            resume.send(()).unwrap();
            assert_eq!(worker.join().unwrap().is_err(), cancel);
            let after = m.snapshot();
            if cancel {
                assert_eq!(after["phase"], "stopped");
                assert!(after["activeId"].is_null());
                assert_eq!(after["started"], 0);
            } else {
                assert_eq!(after["phase"], "online");
                assert_eq!(after["activeId"], "b");
                assert_eq!(after["started"], before["started"]);
            }
        }
    }

    #[test]
    fn no_popup_for_user_actions_or_routine_health_checks() {
        let (backend, _) = fixture(true);
        let inbox = Arc::new(crate::notices::Inbox::default());
        let session = inbox.begin(std::iter::empty());
        let m = Monitor::with_backend(
            backend.clone(),
            vec!["a".into(), "b".into()],
            true,
            Some(session),
        );
        m.manual("a").unwrap();
        due(&m);
        m.manual("b").unwrap();
        m.stop();
        assert!(inbox.next(&V::Null, std::time::Duration::ZERO).is_null());
        let s = inbox.begin(std::iter::empty());
        let manual = Monitor::with_backend(backend.clone(), vec!["a".into()], false, Some(s));
        manual.manual("a").unwrap();
        backend.set("a", &[-1]);
        due(&manual);
        due(&manual);
        assert!(inbox.next(&V::Null, std::time::Duration::ZERO).is_null());
    }
    #[test]
    fn median_ties_and_unstable_nodes() {
        let (f, m) = fixture(true);
        f.set("a", &[1, -1, -1]);
        f.set("b", &[5, 15, 400]);
        f.set("c", &[-1, 12, 15]);
        m.start().unwrap();
        let s = m.snapshot();
        assert_eq!(s["pings"], json!({"a":-1,"b":15,"c":15}));
        assert_eq!(s["activeId"], "b");
        assert_eq!(s["check"]["done"], 3);
    }
    #[test]
    fn five_minutes_idle_then_just_one_health_check() {
        let (f, m) = fixture(true);
        m.start().unwrap();
        let s = m.snapshot();
        assert_eq!(
            deadline(&m) - s["check"]["finished"].as_u64().unwrap(),
            300000
        );
        f.calls.lock().unwrap().clear();
        m.tick_at("", deadline(&m) - 1, Instant::now());
        assert!(f.calls.lock().unwrap().is_empty());
        due(&m);
        assert_eq!(*f.calls.lock().unwrap(), vec!["a"]);
        m.tick("dial");
        m.tick("stall");
        assert_eq!(*f.calls.lock().unwrap(), vec!["a", "a"]);
        m.stop();
        m.tick("network");
        assert_eq!(m.snapshot()["activeId"], V::Null);
    }
    #[test]
    fn hybrid_signals_require_confirmation_and_measure_fresh_backups() {
        let (f, m) = fixture(true);
        m.start().unwrap();
        f.calls.lock().unwrap().clear();
        f.set("a", &[-1]);
        f.set("b", &[98]);
        f.set("c", &[8]);
        m.tick("stall");
        let s = m.snapshot();
        assert_eq!(s["phase"], "degraded");
        assert_eq!(
            deadline(&m) - s["check"]["finished"].as_u64().unwrap(),
            1000
        );
        m.tick("network");
        m.tick_at("", deadline(&m) - 1, Instant::now());
        assert_eq!(*f.selected.lock().unwrap(), vec!["a"]);
        due(&m);
        assert_eq!(*f.selected.lock().unwrap(), vec!["a", "c"]);
        let mut calls = f.calls.lock().unwrap().clone();
        calls.sort();
        assert_eq!(calls, vec!["a", "a", "a", "b", "c"]);
    }
    #[test]
    fn grace_cannot_be_shortened_by_network_hints_or_clock_changes() {
        let (f, m) = fixture(true);
        m.manual("a").unwrap();
        f.calls.lock().unwrap().clear();
        f.set("a", &[-1, 21]);
        let before = Instant::now();
        m.tick("dial");
        let until = m.state.lock().unwrap().grace.as_ref().unwrap().due;
        assert!(until >= before + Duration::from_secs(1));
        for hint in ["network", "dial", "stall", ""] {
            m.tick_at(hint, u64::MAX, until - Duration::from_millis(1));
        }
        assert_eq!(*f.calls.lock().unwrap(), vec!["a"]);
        assert_eq!(m.snapshot()["pings"]["a"], 10);
        m.tick_at("", 0, until);
        assert_eq!(*f.calls.lock().unwrap(), vec!["a", "a"]);
        assert_eq!(m.snapshot()["pings"]["a"], 21);
        assert_eq!(m.snapshot()["phase"], "online");
        assert_eq!(*f.selected.lock().unwrap(), vec!["a"]);
    }
    #[test]
    fn controller_error_never_proves_a_remote_failure() {
        let (f, m) = fixture(true);
        m.manual("a").unwrap();
        f.set("a", &[-1, -2, -2, -1, -1, -2, -2, 35]);
        for _ in 0..6 {
            due(&m);
            assert_eq!(m.snapshot()["phase"], "degraded");
            assert_eq!(m.snapshot()["pings"]["a"], 10);
        }
        due(&m);
        assert_eq!(m.snapshot()["phase"], "online");
        assert_eq!(*f.selected.lock().unwrap(), vec!["a"]);
    }
    #[test]
    fn only_received_application_data_on_the_selected_vpn_exit_counts() {
        let rows = json!({"connections":[
            {"id":"game","chains":["direct"],"download":8000},
            {"id":"probe","chains":["a"],"download":99},
            {"id":"uplink","chains":["xray-uplink"],"download":999},
            {"id":"previous","chains":["b","VPN"],"download":500},
            {"id":"app","chains":["a","VPN"],"upload":1000,"download":0}
        ]});
        let data = vpn_downloads(&rows, "a").unwrap();
        assert_eq!(data, Downloads::from([("app".into(), 0)]));
        assert!(vpn_downloads(&V::Null, "a").is_none());
        let (f, m) = fixture(true);
        m.manual("a").unwrap();
        f.set("a", &[-1]);
        *f.traffic.lock().unwrap() = vec![data; 4];
        due(&m);
        due(&m);
        assert_eq!(m.snapshot()["activeId"], "b");
    }
    #[test]
    fn incoming_vpn_data_cancels_failover_even_during_backup_tests() {
        for samples in [2, 3, 4] {
            let (f, _) = fixture(true);
            let inbox = Arc::new(crate::notices::Inbox::default());
            let m = Monitor::with_backend(
                f.clone(),
                vec!["a".into(), "b".into()],
                true,
                Some(inbox.begin(std::iter::empty())),
            );
            m.manual("a").unwrap();
            let start = m.snapshot()["started"].clone();
            f.calls.lock().unwrap().clear();
            f.set("a", &[-1]);
            let mut snapshots = vec![Downloads::from([("flow".into(), 50)]); samples];
            snapshots[0].insert("flow".into(), 51);
            *f.traffic.lock().unwrap() = snapshots;
            m.tick("stall");
            due(&m);
            assert_eq!(m.snapshot()["phase"], "online");
            assert_eq!(m.snapshot()["started"], start);
            assert_eq!(*f.selected.lock().unwrap(), vec!["a"]);
            if samples == 2 {
                assert_eq!(*f.calls.lock().unwrap(), vec!["a"]);
            }
            if samples == 4 {
                // Recovery after a confirmed incident must close the alert.
                let loss = inbox.next(&V::Null, Duration::ZERO);
                assert_eq!(loss["connected"], false);
                let back = inbox.next(&loss["id"], Duration::ZERO);
                assert_eq!(back["connected"], true);
                assert!(back["detail"]
                    .as_str()
                    .unwrap()
                    .contains("Сервер не менялся"));
                assert!(inbox.next(&back["id"], Duration::ZERO).is_null());
            } else {
                assert!(inbox.next(&V::Null, Duration::ZERO).is_null());
            }
        }
    }

    #[test]
    fn slow_backup_scan_rechecks_an_idle_original_server() {
        struct SlowScan(Arc<Fake>);
        impl Backend for SlowScan {
            fn probe(&self, id: &str) -> i64 {
                if id == "b" {
                    std::thread::sleep(Duration::from_secs(1));
                }
                self.0.probe(id)
            }
            fn select(&self, id: &str) -> Result<(), String> {
                self.0.select(id)
            }
        }
        let (f, _) = fixture(true);
        let m = Monitor::with_backend(
            Arc::new(SlowScan(f.clone())),
            vec!["a".into(), "b".into()],
            true,
            None,
        );
        m.manual("a").unwrap();
        f.set("a", &[-1, -1, -1, 25]);
        due(&m);
        due(&m);
        assert_eq!(m.snapshot()["pings"]["a"], 25);
        assert_eq!(m.snapshot()["phase"], "online");
        assert_eq!(*f.selected.lock().unwrap(), vec!["a"]);
    }

    #[test]
    fn recovery_backoff_and_single_transient_miss() {
        let (f, m) = fixture(true);
        m.start().unwrap();
        f.set("a", &[-1, 20]);
        m.tick("dial");
        due(&m);
        assert_eq!(m.snapshot()["phase"], "online");
        for id in ["a", "b", "c"] {
            f.set(id, &[-1]);
        }
        due(&m);
        due(&m);
        for expected in [5000, 10000, 20000] {
            let s = m.snapshot();
            assert_eq!(s["activeId"], V::Null);
            assert_eq!(s["phase"], "offline");
            assert_eq!(s["started"], 0);
            assert_eq!(
                deadline(&m) - s["check"]["finished"].as_u64().unwrap(),
                expected
            );
            due(&m);
        }
        f.set("a", &[20]);
        f.set("b", &[15]);
        *f.reject.lock().unwrap() = Some("b".into());
        m.tick("network");
        assert_eq!(m.snapshot()["activeId"], "a");
        assert!(m.snapshot()["started"].as_u64().unwrap() > 0);
    }
    #[test]
    fn manual_connection_stays_pinned() {
        let (f, m) = fixture(false);
        m.manual("a").unwrap();
        assert!(m.manual("unknown").is_err());
        f.set("b", &[-1]);
        assert!(m.manual("b").is_err());
        f.set("a", &[-1]);
        due(&m);
        due(&m);
        assert_eq!(m.snapshot()["phase"], "offline");
        assert_eq!(m.snapshot()["started"], 0);
        f.set("a", &[8]);
        due(&m);
        assert_eq!(*f.selected.lock().unwrap(), vec!["a"]);
        assert_eq!(m.snapshot()["phase"], "online");
        assert!(m.snapshot()["started"].as_u64().unwrap() > 0);
    }
    #[test]
    fn separate_list_test_keeps_active_deadline_and_selection() {
        let (f, m) = fixture(true);
        m.start().unwrap();
        let current = deadline(&m);
        f.set("b", &[1]);
        let tester = Monitor::with_backend(f.clone(), m.ids.clone(), false, None);
        m.use_measurements(&tester.test_all());
        assert_eq!(deadline(&m), current);
        assert_eq!(m.snapshot()["activeId"], "a");
        assert_eq!(m.snapshot()["pings"]["b"], 1);
        assert_eq!(*f.selected.lock().unwrap(), vec!["a"]);
    }
}

#[cfg(all(test, not(windows)))]
mod live;
