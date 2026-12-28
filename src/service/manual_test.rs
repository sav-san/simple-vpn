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

fn local_vless() -> Option<(Fixture, Arc<Service>)> {
    let sing = std::env::var_os("SING_BOX")?;
    std::env::var_os("XRAY")?;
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
    Some((peers, svc))
}

#[test]
fn disconnected_ping_uses_each_vless_exit_without_connecting() {
    let Some((mut peers, svc)) = local_vless() else {
        return;
    };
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

fn connect_to_test_exit(svc: &Arc<Service>, id: &str) {
    svc.command("pick", json!(id)).unwrap();
    connect_and_expect(svc, id);
}

fn connect_and_expect(svc: &Arc<Service>, id: &str) {
    svc.command("connect", V::Null).unwrap();
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let state = svc.command("state", V::Null).unwrap();
        if state["phase"] == "online" {
            assert_eq!(state["activeId"], id);
            break;
        }
        assert!(
            state["phase"] != "offline" && Instant::now() < deadline,
            "{}",
            state["reason"]
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn stop_interrupts_a_live_pick_without_persisting_the_candidate() {
    let Some((mut peers, svc)) = local_vless() else {
        return;
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut cfg = svc.inner.lock().unwrap().cfg.clone();
    cfg["connection"] = json!("proxy");
    cfg["mode"] = json!("vpn");
    cfg["groups"][0]["servers"][1]["outbound"] = json!({
        "type":"http","server":"127.0.0.1","server_port": listener.local_addr().unwrap().port()
    });
    svc.commit(cfg, true, false).unwrap();
    writeln!(peers.0.stdin.as_mut().unwrap(), "release").unwrap();
    connect_to_test_exit(&svc, "ok");
    let before = fs::read(&svc.file).unwrap();
    let other = svc.clone();
    let switch = thread::spawn(move || other.command("pick", json!("fallback")));
    // Keep CONNECT pending until Stop returns. No timing assumption about
    // how long the switch takes to enter the network probe.
    let deadline = Instant::now() + Duration::from_secs(8);
    let (_pending, _) = loop {
        if let Ok(stream) = listener.accept() {
            break stream;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(svc.command("state", V::Null).unwrap()["phase"], "switching");
    let stopped = svc.command("stop", V::Null).unwrap();
    let late = switch.join().unwrap().unwrap();
    for state in [stopped, late, svc.command("state", V::Null).unwrap()] {
        assert_eq!(state["phase"], "stopped");
        assert_eq!(state["wanted"], false);
        assert!(state["activeId"].is_null());
        assert_eq!(state["selectedId"], "ok");
    }
    assert_eq!(fs::read(&svc.file).unwrap(), before);
    assert!(svc.inner.lock().unwrap().live.is_none());
    connect_to_test_exit(&svc, "ok");
    svc.shutdown();
}

#[test]
fn disconnected_secondary_ping_can_be_selected_and_connected_through_vless() {
    let Some((mut peers, svc)) = local_vless() else {
        return;
    };
    let mut cfg = svc.inner.lock().unwrap().cfg.clone();
    cfg["connection"] = json!("proxy");
    cfg["mode"] = json!("vpn");
    svc.commit(cfg, true, false).unwrap();
    writeln!(peers.0.stdin.as_mut().unwrap(), "release").unwrap();
    svc.command("test", V::Null).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let state = svc.command("state", V::Null).unwrap();
        if state["test"]["finished"].is_number() {
            assert!(state["pings"]["fallback"].is_u64());
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    connect_to_test_exit(&svc, "fallback");
    let primary = svc.command("pick", json!("ok")).unwrap();
    assert_eq!(primary["activeId"], "ok");
    let secondary = svc.command("pick", json!("fallback")).unwrap();
    assert_eq!(secondary["activeId"], "fallback");
    assert_eq!(secondary["phase"], "online");
    svc.shutdown();
}

#[test]
fn disconnected_manual_pick_survives_route_edits_for_one_real_connection() {
    let Some((mut peers, svc)) = local_vless() else {
        return;
    };
    let mut cfg = svc.inner.lock().unwrap().cfg.clone();
    cfg["auto"] = json!(true);
    cfg["connection"] = json!("proxy");
    cfg["mode"] = json!("vpn");
    svc.commit(cfg, true, false).unwrap();
    writeln!(peers.0.stdin.as_mut().unwrap(), "release").unwrap();

    // "fallback" is explicitly blocked from automatic selection.
    let mut options = svc.command("pick", json!("fallback")).unwrap();
    options["mode"] = json!("mixed");
    options["defaultRoute"] = json!("vpn");
    let mut state = svc.command("options", options).unwrap();
    assert_eq!(state["selectedId"], "fallback");
    state["rules"] = json!([{"kind":"site","path":"https://news.example","action":"direct"}]);
    let state = svc.command("options", state).unwrap();
    assert_eq!(state["selectedId"], "fallback");
    assert_eq!(state["wanted"], false);
    connect_and_expect(&svc, "fallback");

    svc.command("stop", V::Null).unwrap();
    connect_and_expect(&svc, "ok");
    svc.command("stop", V::Null).unwrap();
    svc.command("pick", json!("fallback")).unwrap();
    let after = svc.command("delete", json!("test")).unwrap();
    assert!(after["selectedId"].is_null());
    assert!(svc.inner.lock().unwrap().manual_next.is_none());
    svc.shutdown();
}
