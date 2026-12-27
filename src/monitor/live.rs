//! Exercise the real selector and probes, without installing a TUN or accessing the internet.
use super::*;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

const URL: &str = "https://127.0.0.1:44543/generate_204";
const ALTERNATE: &str = "https://127.0.0.1:44544/generate_204";

struct Loopback(Arc<Engine>);
impl Backend for Loopback {
    fn probe(&self, id: &str, alternate: bool, timeout: u64) -> Probe {
        self.0
            .check_url(id, if alternate { ALTERNATE } else { URL }, timeout)
    }
    fn park(&self) {
        self.0.park()
    }
    fn downloads(&self, id: &str) -> Option<Downloads> {
        self.0.downloads(id)
    }
    fn select(&self, id: &str, confirm: &mut dyn FnMut() -> bool) -> Result<(), String> {
        self.0.select(id, confirm)
    }
}

struct Peers(Child, BufReader<ChildStdout>);
impl Peers {
    fn read(&mut self) -> V {
        let mut line = String::new();
        self.1.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("loopback fixture exited")
    }
    fn online(&mut self, names: &str) -> V {
        writeln!(self.0.stdin.as_mut().unwrap(), "{names}").unwrap();
        self.read()
    }
}
impl Drop for Peers {
    fn drop(&mut self) {
        // EOF asks Python to release the ports and temporary certificate.
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

fn local_peers() -> Option<(Peers, Arc<Engine>, Vec<String>)> {
    let core = std::env::var_os("SING_BOX")?;
    let mut child = Command::new("python3")
        .arg("tests/local_peers.py")
        .arg(core)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let mut peers = Peers(child, stdout);
    let fixture = peers.read();
    let ids = ["slow", "backup", "fast"].map(String::from).to_vec();
    let servers: Vec<_> = ids
        .iter()
        .map(|id| {
            json!({"id":id,"outbound":{
                "type":"http","server":"127.0.0.1","server_port":fixture["ports"][id]
            }})
        })
        .collect();
    let cfg = json!({"groups":[{"servers":servers}]});
    let engine = Engine::start(
        Path::new(fixture["core"].as_str().unwrap()),
        &cfg,
        true,
        &ids,
        || false,
    )
    .unwrap();
    Some((peers, engine, ids))
}

fn check_due(monitor: &Arc<Monitor>) {
    monitor.tick_at(
        "",
        monitor.snapshot()["check"]["nextAt"].as_u64().unwrap(),
        Instant::now() + Duration::from_secs(2),
    );
}

#[test]
fn sing_box_failover_and_recovery() {
    let Some((mut peers, engine, ids)) = local_peers() else {
        return;
    };
    let inbox = Arc::new(crate::notices::Inbox::default());
    let session = inbox.begin(ids.iter().map(|id| (id.clone(), format!("Node {id}"))));
    let monitor =
        Monitor::with_backend(Arc::new(Loopback(engine.clone())), ids, true, Some(session));
    let next = |ack: &V| inbox.next(ack, std::time::Duration::ZERO);
    let due = || check_due(&monitor);

    monitor.start().unwrap();
    assert_eq!(monitor.snapshot()["activeId"], "fast");
    let initial = next(&V::Null);
    assert!(initial["detail"].as_str().unwrap().contains("Node fast"));
    let hits = peers.online("backup slow");
    for id in ["fast", "backup", "slow"] {
        assert_eq!(hits[id], 3);
    }
    assert_eq!(engine.probe_url("VPN", URL), -1);
    monitor.tick("dial");
    assert_eq!(monitor.snapshot()["phase"], "degraded");
    assert!(next(&initial["id"]).is_null());
    assert_eq!(monitor.snapshot()["activeId"], "fast");
    // Only the second HTTPS endpoint is working on the current exit.
    peers.online("backup slow fast-alt");
    due();
    assert_eq!(monitor.snapshot()["activeId"], "fast");
    assert_eq!(monitor.snapshot()["phase"], "online");
    assert!(next(&V::Null).is_null());
    // With both endpoints down, fail over after confirmation.
    peers.online("backup slow");
    due();
    assert_eq!(monitor.snapshot()["phase"], "degraded");
    due();
    assert_eq!(monitor.snapshot()["activeId"], "backup");
    assert!(engine.probe_url("VPN", URL) >= 0);
    let loss = next(&V::Null);
    let restored = next(&loss["id"]);
    assert!(loss["title"].as_str().unwrap().contains("потеряно"));
    assert!(restored["title"]
        .as_str()
        .unwrap()
        .contains("восстановлено"));
    let ping = monitor.snapshot()["pings"]["backup"].as_i64().unwrap();
    assert_eq!(
        restored["detail"],
        format!("Node backup  ·  Пинг {ping} мс")
    );
    assert!(next(&restored["id"]).is_null());
    let hits = peers.online("");
    assert_eq!(hits["backup"], 6);
    assert_eq!(hits["slow"], 4);

    due();
    due();
    assert_eq!(monitor.snapshot()["phase"], "offline");
    assert!(monitor.snapshot()["activeId"].is_null());
    peers.online("backup slow");
    // A formerly active server coming back online must not silently reopen
    // the tunnel before an eligible exit is selected.
    assert_eq!(engine.probe_url("VPN", URL), -1);
    peers.online("slow");
    due();
    assert_eq!(monitor.snapshot()["activeId"], "slow");
    assert!(engine.probe_url("VPN", URL) >= 0);
    let loss = next(&V::Null);
    let unavailable = next(&loss["id"]);
    assert!(unavailable["detail"]
        .as_str()
        .unwrap()
        .contains("Нет интернета"));
    let restored = next(&unavailable["id"]);
    assert!(loss["title"].as_str().unwrap().contains("потеряно"));
    assert!(restored["detail"].as_str().unwrap().contains("Node slow"));
    assert!(next(&restored["id"]).is_null());
    let priorities = |a, b| {
        monitor
            .update_priorities(
                Priorities::from([("backup".into(), a), ("fast".into(), b)]),
                || Ok(()),
            )
            .unwrap()
    };
    // The first listed favorite works, so keep it even though another is faster.
    priorities(Priority::Favorite, Priority::Favorite);
    peers.online("backup fast");
    due();
    due();
    assert_eq!(monitor.snapshot()["activeId"], "backup");
    assert!(engine.probe_url("VPN", URL) >= 0);
    // The new favorite fails. A fresh ordinary exit takes over via the same core.
    peers.online("slow");
    due();
    due();
    assert_eq!(monitor.snapshot()["activeId"], "slow");
    assert!(engine.probe_url("VPN", URL) >= 0);
    // A manual-only exit is reachable by click, never as an automatic fallback.
    priorities(Priority::Blocked, Priority::Blocked);
    peers.online("backup fast slow");
    monitor.manual("fast").unwrap();
    assert_eq!(monitor.snapshot()["activeId"], "fast");
    peers.online("backup slow");
    due();
    due();
    assert_eq!(monitor.snapshot()["activeId"], "slow");
    assert!(engine.probe_url("VPN", URL) >= 0);
    monitor.stop();
    engine.stop();
}

#[test]
fn secondary_origin_allows_manual_connect_switch_and_pinned_recovery() {
    let Some((mut peers, engine, ids)) = local_peers() else {
        return;
    };
    let backend = Arc::new(Loopback(engine.clone()));
    let monitor = Monitor::with_backend(backend.clone(), ids.clone(), false, None);
    let list = Monitor::with_backend(backend, ids, false, None);
    peers.online("fast-alt backup-alt");
    assert!(list.test_all()["fast"].is_u64());
    monitor.manual("fast").unwrap();
    assert_eq!(monitor.snapshot()["activeId"], "fast");
    assert_eq!(engine.probe_url("VPN", URL), -1);
    assert!(engine.probe_url("VPN", ALTERNATE) >= 0);
    monitor.manual("backup").unwrap();
    assert_eq!(monitor.snapshot()["activeId"], "backup");
    assert!(engine.probe_url("VPN", ALTERNATE) >= 0);

    // Reproduce a complete loss on a route using the primary origin, then
    // restore only the alternate. The pinned route stays usable thereafter.
    peers.online("slow");
    monitor.manual("slow").unwrap();
    peers.online("");
    check_due(&monitor);
    assert_eq!(monitor.snapshot()["phase"], "degraded");
    check_due(&monitor);
    assert_eq!(monitor.snapshot()["phase"], "offline");
    peers.online("slow-alt");
    for _ in 0..3 {
        check_due(&monitor);
        let state = monitor.snapshot();
        assert_eq!(state["phase"], "online");
        assert_eq!(state["activeId"], "slow");
        assert!(state["pings"]["slow"].is_u64());
    }
    assert!(engine.probe_url("VPN", ALTERNATE) >= 0);
    monitor.stop();
    engine.stop();
}

#[test]
fn secondary_origin_works_at_startup_on_quick_switch_and_in_backup_scan() {
    let Some((mut peers, engine, ids)) = local_peers() else {
        return;
    };
    let monitor = Monitor::with_backend(Arc::new(Loopback(engine.clone())), ids, true, None);
    monitor
        .update_priorities(
            Priorities::from([("slow".into(), Priority::Favorite)]),
            || Ok(()),
        )
        .unwrap();
    peers.online("slow-alt fast");
    monitor.start().unwrap();
    assert_eq!(monitor.snapshot()["activeId"], "slow");
    assert_eq!(peers.online("backup-alt fast")["slow"], 2);
    monitor
        .update_priorities(
            Priorities::from([
                ("backup".into(), Priority::Favorite),
                ("fast".into(), Priority::Favorite),
            ]),
            || Ok(()),
        )
        .unwrap();
    check_due(&monitor);
    check_due(&monitor);
    assert_eq!(monitor.snapshot()["activeId"], "backup");
    assert!(engine.probe_url("VPN", ALTERNATE) >= 0);

    // First favorite unavailable, second responds only to the alternate.
    peers.online("slow");
    monitor.manual("slow").unwrap();
    peers.online("fast-alt");
    check_due(&monitor);
    check_due(&monitor);
    assert_eq!(monitor.snapshot()["activeId"], "fast");
    assert!(engine.probe_url("VPN", ALTERNATE) >= 0);

    peers.online("");
    check_due(&monitor);
    check_due(&monitor);
    assert_eq!(monitor.snapshot()["phase"], "offline");
    peers.online("backup-alt");
    check_due(&monitor);
    assert_eq!(monitor.snapshot()["activeId"], "backup");
    assert!(engine.probe_url("VPN", ALTERNATE) >= 0);
    monitor.stop();
    engine.stop();
}
