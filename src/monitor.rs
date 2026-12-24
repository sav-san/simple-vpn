//! Synchronous monitor driven by the network worker. Only the operation gate is
//! held during blocking I/O, so snapshots and cancellation remain responsive.
use crate::{engine::Engine, notices::Session};
use serde_json::{json, Value as V};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::{SystemTime, UNIX_EPOCH};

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
    fn select(&self, id: &str) -> Result<(), String>;
}
impl Backend for Engine {
    fn probe(&self, id: &str) -> i64 {
        Engine::probe(self, id)
    }
    fn select(&self, id: &str) -> Result<(), String> {
        Engine::select(self, id, || self.probe("VPN") >= 0)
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
                "degraded" => CONFIRM_MS,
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
    fn should_check(&mut self, source: &str, at: u64) -> Option<&'static str> {
        if self.cancelled || !self.running {
            return None;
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
            let old = (s.phase, s.reason);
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
            for _ in 0..ids.len().min(8) {
                scope.spawn(|| {
                    while let Some(&id) = ids.get(index.fetch_add(1, Ordering::Relaxed)) {
                        let mut values = Vec::with_capacity(attempts);
                        for n in 0..attempts {
                            if self.cancelled() {
                                return;
                            }
                            let ms = self.backend.probe(id);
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

    fn choose(&self, failed: Option<&str>, attempts: usize) {
        let reason = {
            let mut s = self.state.lock().unwrap();
            if s.cancelled {
                return;
            }
            if failed.is_some() {
                // Notify before measuring the alternatives, even if switching
                // completes between two desktop refreshes.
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
            .filter(|id| Some(*id) != failed)
            .collect::<Vec<_>>();
        let results = self.measure(&candidates, attempts);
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

    /// Pass an empty string on a clock tick. Signals are hints only. Require a
    /// second failed check after one second before changing a live selection.
    pub fn tick(&self, source: &str) {
        self.tick_at(source, now());
    }

    fn tick_at(&self, source: &str, at: u64) {
        let (_guard, active) = {
            let mut s = self.state.lock().unwrap();
            let Ok(guard) = self.operation.try_lock() else {
                return;
            };
            let Some(kind) = s.should_check(source, at) else {
                return;
            };
            s.begin(kind);
            (guard, s.active.clone())
        };
        if let Some(id) = active {
            let delay = self.backend.probe(&id);
            let mut s = self.state.lock().unwrap();
            if s.cancelled {
                return;
            }
            s.pings.insert(id.clone(), delay);
            if delay >= 0 {
                s.update("online", "Подключено");
            } else if !matches!(s.phase, "degraded" | "offline") {
                s.update("degraded", "Сервер не отвечает. Проверим ещё раз");
            } else if self.auto {
                drop(s);
                self.choose(Some(&id), 1);
            } else {
                s.update("offline", "Сервер недоступен.");
            }
        } else {
            self.choose(None, 1);
        }
        self.state.lock().unwrap().finish();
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
        m.tick_at("", deadline(m));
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
        m.tick_at("", deadline(&m) - 1);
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
        m.tick_at("", deadline(&m) - 1);
        assert_eq!(*f.selected.lock().unwrap(), vec!["a"]);
        due(&m);
        assert_eq!(*f.selected.lock().unwrap(), vec!["a", "c"]);
        let mut calls = f.calls.lock().unwrap().clone();
        calls.sort();
        assert_eq!(calls, vec!["a", "a", "b", "c"]);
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
