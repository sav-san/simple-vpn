//! Exercise the same RPC and transient two-core engine used before connecting.
use super::*;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};

struct Fixture(Child);

impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

#[test]
fn disconnected_ping_uses_each_vless_exit_without_connecting() {
    let (Some(sing), Some(_)) = (std::env::var_os("SING_BOX"), std::env::var_os("XRAY")) else {
        return;
    };
    let mut peers = Fixture(
        Command::new("python3")
            .arg("tests/manual_peers.py")
            .arg(sing)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut root = String::new();
    BufReader::new(peers.0.stdout.take().unwrap())
        .read_line(&mut root)
        .unwrap();
    assert!(!root.trim().is_empty(), "local VLESS fixture exited");
    let svc = Service::load(PathBuf::from(root.trim())).unwrap();
    let before = fs::read(&svc.file).unwrap();
    let mut state = svc.command("test", V::Null).unwrap();
    assert_eq!(state["test"]["total"], 3);
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut partial = false;
    loop {
        assert_eq!(state["phase"], "stopped");
        assert_eq!(state["wanted"], false);
        assert!(state["activeId"].is_null() && state["selectedId"].is_null());
        assert_eq!(state["proxyWanted"], false);
        assert!(state["test"]["error"].is_null(), "{}", state["test"]);
        if state["test"]["finished"].is_number() {
            break;
        }
        if !partial && state["pings"]["ok"].is_u64() {
            let inner = svc.inner.lock().unwrap();
            let probe = inner.test_engine.as_ref().unwrap();
            assert!(probe.uses_xray && probe.proxy_port.is_none());
            assert!(inner.live.is_none());
            partial = true;
            writeln!(peers.0.stdin.as_mut().unwrap(), "release").unwrap();
        }
        assert!(Instant::now() < deadline, "{}", state["test"]);
        thread::sleep(Duration::from_millis(10));
        state = svc.command("state", V::Null).unwrap();
    }
    assert!(partial, "expected ping before the slower exit finished");
    assert_eq!(state["test"]["done"], 3);
    let pings = &state["pings"];
    assert!(pings["ok"].is_u64(), "{pings}");
    assert!(pings["fallback"].is_u64(), "{pings}");
    assert_eq!(pings["down"], -1);
    assert!(svc.inner.lock().unwrap().test_engine.is_none());
    assert_eq!(svc.command("state", V::Null).unwrap()["pings"], *pings);
    assert_eq!(fs::read(&svc.file).unwrap(), before);
}
