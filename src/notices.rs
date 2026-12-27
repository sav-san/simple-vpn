//! Automatic connection events live in the service. They are delivered over
//! authenticated local IPC, independently of window rendering and ping tests.
use serde_json::{json, Value as V};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Default)]
pub struct Inbox {
    state: Mutex<State>,
    ready: Condvar,
}
#[derive(Default)]
struct State {
    generation: u64,
    phase: Phase,
    events: VecDeque<(Instant, V)>,
}
#[derive(Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Starting,
    Waiting,
    Online,
    Recovering,
    Unavailable {
        recovering: bool,
        all_blocked: bool,
    },
}

// Old monitor threads may finish after a user has stopped or reconfigured the
// tunnel. A session is scoped to the current connection generation.
#[derive(Clone)]
pub struct Session {
    inbox: Arc<Inbox>,
    generation: u64,
    names: HashMap<String, String>,
}

fn pretty_name(raw: &str) -> String {
    // Don't print provider links, bidirectional controls or provider emoji.
    if raw.contains("://") || raw.contains('@') {
        return "Сервер".into();
    }
    let clean: String = raw
        .chars()
        .filter(|c| c.is_alphanumeric() || " .-_()[]/".contains(*c))
        .collect();
    let name = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return "Сервер".into();
    }
    if name.chars().count() > 24 {
        format!("{}…", name.chars().take(23).collect::<String>())
    } else {
        name
    }
}

impl Inbox {
    pub fn reset(&self) {
        let mut state = self.state.lock().unwrap();
        state.generation += 1;
        state.phase = Phase::Idle;
        state.events.clear();
    }
    pub fn begin(self: &Arc<Self>, names: impl Iterator<Item = (String, String)>) -> Session {
        let mut state = self.state.lock().unwrap();
        // Keep the original incident across core restart attempts.
        if state.phase == Phase::Idle {
            state.phase = Phase::Starting
        }
        state.generation += 1;
        Session {
            inbox: self.clone(),
            generation: state.generation,
            names: names.collect(),
        }
    }
    // Acknowledge only after a response made it to the desktop. A dropped
    // request (e.g. when closing the tray icon) cannot steal the next event.
    pub fn next(&self, ack: &V, wait: Duration) -> V {
        let mut state = self.state.lock().unwrap();
        if ack.is_string() && state.events.front().is_some_and(|(_, v)| v["id"] == *ack) {
            state.events.pop_front();
        }
        state
            .events
            .retain(|(at, _)| at.elapsed() < Duration::from_secs(60));
        let (state, _) = self
            .ready
            .wait_timeout_while(state, wait, |s| s.events.is_empty())
            .unwrap();
        state
            .events
            .front()
            .map(|(_, v)| v.clone())
            .unwrap_or(V::Null)
    }
}
impl Session {
    fn update(&self, f: impl FnOnce(&mut Phase) -> Option<(&'static str, String)>) {
        let mut state = self.inbox.state.lock().unwrap();
        if state.generation != self.generation {
            return;
        }
        if let Some((title, detail)) = f(&mut state.phase) {
            if state.events.len() >= 4 {
                state.events.pop_front();
            }
            let connected = state.phase == Phase::Online;
            state.events.push_back((
                Instant::now(),
                json!({
                    "id":Uuid::new_v4().to_string(), "title":title, "detail":detail, "connected":connected
                }),
            ));
            self.inbox.ready.notify_all();
        }
    }
    pub fn failed(&self) {
        self.update(|phase| match *phase {
            Phase::Online => {
                *phase = Phase::Recovering;
                Some(("⚠️ Соединение потеряно", "Идёт восстановление…".into()))
            }
            Phase::Starting => {
                *phase = Phase::Waiting;
                Some((
                    "⚠️ VPN не подключён",
                    "Повторим попытку автоматически.".into(),
                ))
            }
            _ => None,
        })
    }
    /// Report a completed, unsuccessful search once, even across core restarts.
    /// A user changing the last available server's status changes the reason.
    pub fn unavailable(&self, all_blocked: bool) {
        self.update(|phase| {
            let recovering = match *phase {
                Phase::Online | Phase::Recovering => true,
                Phase::Starting | Phase::Waiting => false,
                Phase::Unavailable {
                    recovering,
                    all_blocked: previous,
                } if previous != all_blocked => recovering,
                _ => return None,
            };
            *phase = Phase::Unavailable {
                recovering,
                all_blocked,
            };
            Some(if all_blocked {
                (
                    "⚠️ Автовыбор недоступен",
                    "Все серверы исключены из автовыбора.".into(),
                )
            } else {
                (
                    "⚠️ VPN не подключён",
                    "Нет интернета или доступных VPN-серверов.".into(),
                )
            })
        })
    }
    pub fn connected(&self, id: &str, ping: impl Into<Option<i64>>) {
        let ping = ping.into();
        self.update(|phase| {
            let title = match *phase {
                Phase::Recovering
                | Phase::Unavailable {
                    recovering: true, ..
                } => "✅ Соединение восстановлено",
                Phase::Starting
                | Phase::Waiting
                | Phase::Unavailable {
                    recovering: false, ..
                } => "✅ VPN подключён",
                _ => return None,
            };
            *phase = Phase::Online;
            let name = self
                .names
                .get(id)
                .map(|name| pretty_name(name))
                .unwrap_or_else(|| "Сервер".into());
            let detail = match ping {
                Some(ms) => format!("{name}  ·  Пинг {ms} мс"),
                None => format!("{name}  ·  Сервер не менялся"),
            };
            Some((title, detail))
        })
    }
    pub fn manual(&self) {
        self.update(|phase| {
            *phase = Phase::Online;
            None
        });
    }
}

#[cfg(windows)]
pub fn listen() {
    let mut ack = V::Null;
    let endpoint = crate::windows::endpoint();
    loop {
        match crate::channel::request(&endpoint, "notices", ack.clone()) {
            Ok(event) if event.is_null() => {}
            Ok(mut event) => {
                // The service can select an exit before the interactive
                // worker has applied and verified the Windows proxy.
                if event["connected"] == true {
                    match crate::channel::request(&endpoint, "state", V::Null) {
                        Ok(v) if v["proxyPending"] != true => {
                            if let Some(message) = v["proxyError"].as_str() {
                                event["title"] = json!("⚠️ Ошибка прокси");
                                event["detail"] = json!(message);
                            } else if v["activeId"].is_null() || v["phase"] == "offline" {
                                ack = event["id"].clone();
                                continue;
                            }
                        }
                        _ => {
                            std::thread::sleep(Duration::from_millis(400));
                            continue;
                        }
                    }
                }
                if let (Some(id), Some(title), Some(detail)) = (
                    event["id"].as_str(),
                    event["title"].as_str(),
                    event["detail"].as_str(),
                ) {
                    if ack != id {
                        crate::popup::show(title, detail);
                    }
                    ack = json!(id);
                }
            }
            Err(_) => std::thread::sleep(Duration::from_secs(3)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exhausted_search_alerts_once_and_preserves_startup_or_recovery() {
        for recovering in [false, true] {
            let inbox = Arc::new(Inbox::default());
            let s = inbox.begin(std::iter::empty());
            if recovering {
                s.manual();
                s.failed();
                let lost = inbox.next(&V::Null, Duration::ZERO);
                assert!(lost["title"].as_str().unwrap().contains("потеряно"));
                assert!(inbox.next(&lost["id"], Duration::ZERO).is_null());
            }
            s.unavailable(false);
            s.unavailable(false);
            let retry = inbox.begin(std::iter::empty());
            retry.failed();
            retry.unavailable(false);
            let none = inbox.next(&V::Null, Duration::ZERO);
            assert_eq!(none["connected"], false);
            assert!(none["detail"].as_str().unwrap().contains("Нет интернета"));
            assert!(inbox.next(&none["id"], Duration::ZERO).is_null());
            retry.connected("a", 19);
            let ok = inbox.next(&V::Null, Duration::ZERO);
            assert_eq!(ok["connected"], true);
            assert_eq!(
                ok["title"],
                if recovering {
                    "✅ Соединение восстановлено"
                } else {
                    "✅ VPN подключён"
                }
            );
            assert!(inbox.next(&ok["id"], Duration::ZERO).is_null());
        }
    }

    #[test]
    fn all_blocked_is_distinct_from_an_outage() {
        let inbox = Arc::new(Inbox::default());
        let s = inbox.begin(std::iter::empty());
        s.unavailable(true);
        s.unavailable(true);
        let blocked = inbox.next(&V::Null, Duration::ZERO);
        assert_eq!(blocked["connected"], false);
        assert!(blocked["detail"].as_str().unwrap().contains("исключены"));
        assert!(inbox.next(&blocked["id"], Duration::ZERO).is_null());
        s.unavailable(false);
        let none = inbox.next(&V::Null, Duration::ZERO);
        assert!(none["detail"].as_str().unwrap().contains("Нет интернета"));
        inbox.reset();
        s.unavailable(true);
        assert!(inbox.next(&V::Null, Duration::ZERO).is_null());
    }

    #[test]
    fn one_pair_across_multiple_core_restarts_and_dropped_requests() {
        let inbox = Arc::new(Inbox::default());
        let start = || inbox.begin([("n".into(), "🇱🇻 Latvia".into())].into_iter());
        let s = start();
        s.manual();
        assert_eq!(inbox.next(&V::Null, Duration::ZERO), V::Null);
        s.failed();
        let event = inbox.next(&V::Null, Duration::ZERO);
        assert_eq!(event["connected"], false);
        assert!(event["title"].as_str().unwrap().contains("потеряно"));
        let next = start();
        next.failed();
        s.connected("n", 999);
        next.connected("n", 35);
        assert_eq!(event, inbox.next(&V::Null, Duration::ZERO));
        let recovery = inbox.next(&event["id"], Duration::ZERO);
        assert_eq!(recovery["connected"], true);
        assert!(recovery["title"]
            .as_str()
            .unwrap()
            .contains("восстановлено"));
        assert_eq!(recovery["detail"], "Latvia  ·  Пинг 35 мс");
        assert!(inbox.next(&recovery["id"], Duration::ZERO).is_null());
        inbox.reset();
        next.failed();
        assert!(inbox.next(&V::Null, Duration::ZERO).is_null());
    }
    #[test]
    fn private_and_long_labels_are_not_exposed_in_full() {
        assert_eq!(pretty_name("https://example.invalid/secret"), "Сервер");
        assert_eq!(pretty_name("🇩🇪  Germany\n  1 🔥"), "Germany 1");
        assert_eq!(pretty_name(&"й".repeat(90)).chars().count(), 24);
    }
    #[test]
    fn initial_failures_are_distinct_from_an_outage() {
        let inbox = Arc::new(Inbox::default());
        let s = inbox.begin(std::iter::empty());
        s.failed();
        s.failed();
        let msg = inbox.next(&V::Null, Duration::ZERO);
        assert!(msg["title"].as_str().unwrap().contains("не подключён"));
        assert!(inbox.next(&msg["id"], Duration::ZERO).is_null());
        s.connected("n", 111);
        inbox.reset();
        assert!(inbox.next(&V::Null, Duration::ZERO).is_null());
    }
}
