//! Exercise the real selector and probes, without installing a TUN or accessing the internet.
use super::*;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

const URL: &str = "https://127.0.0.1:44543/generate_204";

struct Loopback(Arc<Engine>);
impl Backend for Loopback {
    fn probe(&self, id: &str) -> i64 {
        self.0.probe_url(id, URL)
    }
    fn check(&self, id: &str, alternate: bool) -> Probe {
        let url = if alternate {
            "https://127.0.0.1:44544/generate_204"
        } else {
            URL
        };
        self.0.check_url(id, url, 1600)
    }
    fn downloads(&self, id: &str) -> Option<Downloads> {
        self.0.downloads(id)
    }
    fn select(&self, id: &str) -> Result<(), String> {
        self.0.select(id, || self.probe("VPN") >= 0)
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

#[test]
fn sing_box_failover_and_recovery() {
    let Some(core) = std::env::var_os("SING_BOX") else {
        return;
    };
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
    let inbox = Arc::new(crate::notices::Inbox::default());
    let session = inbox.begin(ids.iter().map(|id| (id.clone(), format!("Node {id}"))));
    let monitor =
        Monitor::with_backend(Arc::new(Loopback(engine.clone())), ids, true, Some(session));
    let next = |ack: &V| inbox.next(ack, std::time::Duration::ZERO);
    let due = || {
        monitor.tick_at(
            "",
            monitor.snapshot()["check"]["nextAt"].as_u64().unwrap(),
            Instant::now() + Duration::from_secs(2),
        )
    };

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
    peers.online("slow");
    due();
    assert_eq!(monitor.snapshot()["activeId"], "slow");
    assert!(engine.probe_url("VPN", URL) >= 0);
    let loss = next(&V::Null);
    let restored = next(&loss["id"]);
    assert!(loss["title"].as_str().unwrap().contains("потеряно"));
    assert!(restored["detail"].as_str().unwrap().contains("Node slow"));
    assert!(next(&restored["id"]).is_null());
    monitor.stop();
    engine.stop();
}
