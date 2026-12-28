//! Automatic connection events live in the service. They are delivered over
//! authenticated local IPC, independently of window rendering and ping tests.
use serde_json::{json, Value as V};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

// The event type travels with its display text. A lost connection and a
// failed startup, for example, require different artwork in the desktop UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Connected,
    Lost,
    Switched,
    Restored,
    Retrying,
    Offline,
    Excluded,
    Proxy,
}

impl Kind {
    pub(crate) const ALL: [Self; 8] = [
        Self::Connected,
        Self::Lost,
        Self::Switched,
        Self::Restored,
        Self::Retrying,
        Self::Offline,
        Self::Excluded,
        Self::Proxy,
    ];

    fn key(self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::Lost => "lost",
            Self::Switched => "switched",
            Self::Restored => "restored",
            Self::Retrying => "retrying",
            Self::Offline => "offline",
            Self::Excluded => "excluded",
            Self::Proxy => "proxy",
        }
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Connected => "VPN подключён",
            Self::Lost => "Соединение потеряно",
            Self::Switched | Self::Restored => "Соединение восстановлено",
            Self::Retrying | Self::Offline => "VPN не подключён",
            Self::Excluded => "Автовыбор недоступен",
            Self::Proxy => "Ошибка прокси",
        }
    }

    pub(crate) fn detail(self) -> &'static str {
        match self {
            Self::Connected | Self::Switched | Self::Restored => "",
            Self::Lost => "Идёт восстановление…",
            Self::Retrying => "Повторим попытку автоматически",
            Self::Offline => "Нет сети или доступных серверов",
            Self::Excluded => "Все серверы исключены из автовыбора",
            Self::Proxy => "Проверьте настройки прокси Windows",
        }
    }

    fn notice(self) -> (Self, String) {
        (self, self.detail().into())
    }
}

#[derive(Default)]
pub struct Inbox {
    state: Mutex<State>,
    ready: Condvar,
}
#[derive(Default)]
struct State {
    generation: u64,
    phase: Phase,
    last_exit: Option<String>,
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
        state.last_exit = None;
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
    fn update(&self, f: impl FnOnce(&mut State) -> Option<(Kind, String)>) {
        let mut state = self.inbox.state.lock().unwrap();
        if state.generation != self.generation {
            return;
        }
        if let Some((kind, detail)) = f(&mut state) {
            if state.events.len() >= 4 {
                state.events.pop_front();
            }
            let connected = state.phase == Phase::Online;
            let mut event = json!({
                "id": Uuid::new_v4().to_string(), "kind": kind.key(),
                "title": kind.title(), "detail": detail, "connected": connected
            });
            if connected {
                event["serverId"] = json!(state.last_exit);
            }
            state.events.push_back((Instant::now(), event));
            self.inbox.ready.notify_all();
        }
    }
    pub fn failed(&self) {
        self.update(|state| match state.phase {
            Phase::Online => {
                state.phase = Phase::Recovering;
                Some(Kind::Lost.notice())
            }
            Phase::Starting => {
                state.phase = Phase::Waiting;
                Some(Kind::Retrying.notice())
            }
            _ => None,
        })
    }
    /// Report a completed, unsuccessful search once, even across core restarts.
    /// A user changing the last available server's status changes the reason.
    pub fn unavailable(&self, all_blocked: bool) {
        self.update(|state| {
            let recovering = match state.phase {
                Phase::Online | Phase::Recovering => true,
                Phase::Starting | Phase::Waiting => false,
                Phase::Unavailable {
                    recovering,
                    all_blocked: previous,
                } if previous != all_blocked => recovering,
                _ => return None,
            };
            state.phase = Phase::Unavailable {
                recovering,
                all_blocked,
            };
            Some(if all_blocked {
                Kind::Excluded.notice()
            } else {
                Kind::Offline.notice()
            })
        })
    }
    pub fn connected(&self, id: &str, ping: impl Into<Option<i64>>) {
        let ping = ping.into();
        self.update(|state| {
            let kind = match state.phase {
                Phase::Recovering
                | Phase::Unavailable {
                    recovering: true, ..
                } => {
                    // A successful repeat probe can yield a fresh ping even
                    // when the original exit recovered without a switch.
                    if state.last_exit.as_deref() == Some(id) {
                        Kind::Restored
                    } else {
                        Kind::Switched
                    }
                }
                Phase::Starting
                | Phase::Waiting
                | Phase::Unavailable {
                    recovering: false, ..
                } => Kind::Connected,
                _ => return None,
            };
            state.phase = Phase::Online;
            state.last_exit = Some(id.to_owned());
            let name = self
                .names
                .get(id)
                .map(|name| pretty_name(name))
                .unwrap_or_else(|| "Сервер".into());
            let detail = match ping {
                Some(ms) => format!("{name}  ·  Пинг {ms} мс"),
                None if kind == Kind::Restored => format!("{name}  ·  Сервер не менялся"),
                None => name,
            };
            Some((kind, detail))
        })
    }
    pub fn manual(&self, id: &str) {
        self.update(|state| {
            state.phase = Phase::Online;
            state.last_exit = Some(id.to_owned());
            None
        });
    }
}

// By the time the desktop can display a successful connection the tunnel
// may have stopped or changed exits. Never label the wrong server as active.
fn popup_data<'a>(event: &'a V, state: Option<&V>) -> Option<(Kind, &'a str)> {
    let kind = Kind::ALL.into_iter().find(|k| event["kind"] == k.key())?;
    if event["connected"] == true {
        let v = state?;
        if v["activeId"].is_null() || v["activeId"] != event["serverId"] || v["phase"] == "offline"
        {
            return None;
        }
        if v["proxyError"].is_string() {
            return Some((Kind::Proxy, Kind::Proxy.detail()));
        }
    }
    Some((kind, event["detail"].as_str()?))
}

#[cfg(windows)]
pub fn listen() {
    let mut ack = V::Null;
    let endpoint = crate::windows::endpoint();
    loop {
        match crate::channel::request(&endpoint, "notices", ack.clone()) {
            Ok(event) if event.is_null() => {}
            Ok(event) => {
                // The service can select an exit before the interactive
                // worker has applied and verified the Windows proxy.
                let state = if event["connected"] == true {
                    match crate::channel::request(&endpoint, "state", V::Null) {
                        Ok(v) if v["proxyPending"] != true => Some(v),
                        _ => {
                            std::thread::sleep(Duration::from_millis(400));
                            continue;
                        }
                    }
                } else {
                    None
                };
                if let Some(id) = event["id"].as_str() {
                    if ack != id {
                        if let Some((kind, detail)) = popup_data(&event, state.as_ref()) {
                            crate::popup::show(kind, detail);
                        }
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
    fn notice_kinds_match_real_exits_and_survive_restarts() {
        let inbox = Arc::new(Inbox::default());
        let start = || {
            inbox.begin(
                [
                    ("a".into(), "🇸🇪 Sweden".into()),
                    ("b".into(), "🇱🇻 Latvia".into()),
                ]
                .into_iter(),
            )
        };
        let first = start();
        first.connected("a", 167);
        let connected = inbox.next(&V::Null, Duration::ZERO);
        assert_eq!(connected["kind"], "connected");
        assert_eq!(connected["detail"], "Sweden  ·  Пинг 167 мс");
        assert!(inbox.next(&connected["id"], Duration::ZERO).is_null());
        first.failed();
        let loss = inbox.next(&V::Null, Duration::ZERO);
        assert_eq!(
            popup_data(&loss, None),
            Some((Kind::Lost, "Идёт восстановление…"))
        );
        let restarted = start();
        restarted.connected("b", 35);
        let switched = inbox.next(&loss["id"], Duration::ZERO);
        assert_eq!(switched["kind"], "switched");
        assert_eq!(switched["detail"], "Latvia  ·  Пинг 35 мс");
        assert!(inbox.next(&switched["id"], Duration::ZERO).is_null());
        restarted.manual("a");
        for (ping, detail) in [
            (None, "Sweden  ·  Сервер не менялся"),
            (Some(12), "Sweden  ·  Пинг 12 мс"),
        ] {
            restarted.failed();
            let loss = inbox.next(&V::Null, Duration::ZERO);
            restarted.connected("a", ping);
            let restored = inbox.next(&loss["id"], Duration::ZERO);
            assert_eq!(restored["kind"], "restored");
            assert_eq!(restored["detail"], detail);
            assert_eq!(restored["title"], switched["title"]);
            assert!(inbox.next(&restored["id"], Duration::ZERO).is_null());
        }
    }

    #[test]
    fn validate_success_against_current_server_and_proxy() {
        let inbox = Arc::new(Inbox::default());
        let s = inbox.begin([("a".into(), "Sweden".into())].into_iter());
        s.connected("a", 167);
        let event = inbox.next(&V::Null, Duration::ZERO);
        let mut state = json!({"activeId":"a","phase":"online"});
        assert_eq!(
            popup_data(&event, Some(&state)),
            Some((Kind::Connected, "Sweden  ·  Пинг 167 мс"))
        );
        state["proxyError"] = json!("long error message");
        assert_eq!(
            popup_data(&event, Some(&state)),
            Some((Kind::Proxy, "Проверьте настройки прокси Windows"))
        );
        state["activeId"] = json!("b");
        assert!(popup_data(&event, Some(&state)).is_none());
        state["activeId"] = json!("a");
        state["phase"] = json!("offline");
        assert!(popup_data(&event, Some(&state)).is_none());
        assert!(popup_data(&event, None).is_none());
    }

    #[test]
    fn non_connection_events_have_distinct_kinds() {
        let inbox = Arc::new(Inbox::default());
        let s = inbox.begin(std::iter::empty());
        s.failed();
        s.unavailable(false);
        s.unavailable(true);
        let mut ack = V::Null;
        for (kind, detail) in [
            (Kind::Retrying, "Повторим попытку автоматически"),
            (Kind::Offline, "Нет сети или доступных серверов"),
            (Kind::Excluded, "Все серверы исключены из автовыбора"),
        ] {
            let event = inbox.next(&ack, Duration::ZERO);
            assert_eq!(event["title"], kind.title());
            assert_eq!(popup_data(&event, None), Some((kind, detail)));
            ack = event["id"].clone();
        }
        assert!(inbox.next(&ack, Duration::ZERO).is_null());
    }

    #[test]
    fn exhausted_search_alerts_once_and_preserves_startup_or_recovery() {
        for recovering in [false, true] {
            let inbox = Arc::new(Inbox::default());
            let s = inbox.begin(std::iter::empty());
            if recovering {
                s.manual("n");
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
            assert_eq!(none["kind"], "offline");
            assert!(inbox.next(&none["id"], Duration::ZERO).is_null());
            retry.connected("a", 19);
            let ok = inbox.next(&V::Null, Duration::ZERO);
            assert_eq!(ok["connected"], true);
            assert_eq!(
                ok["title"],
                if recovering {
                    "Соединение восстановлено"
                } else {
                    "VPN подключён"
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
        assert_eq!(none["kind"], "offline");
        inbox.reset();
        s.unavailable(true);
        assert!(inbox.next(&V::Null, Duration::ZERO).is_null());
    }

    #[test]
    fn one_pair_across_multiple_core_restarts_and_dropped_requests() {
        let inbox = Arc::new(Inbox::default());
        let start = || inbox.begin([("n".into(), "🇱🇻 Latvia".into())].into_iter());
        let s = start();
        s.manual("n");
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
