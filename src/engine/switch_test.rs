//! An API response alone cannot prove that a browser switched exits. Keep
//! multiple CONNECT tunnels open, then inspect the wire after each change.
use super::Engine;
use serde_json::{json, Value as V};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Peers(Child);

impl Drop for Peers {
    fn drop(&mut self) {
        // EOF asks the fixture to terminate its own VLESS process.
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

fn line(stream: &mut impl BufRead) -> String {
    let mut line = String::new();
    assert_ne!(stream.read_line(&mut line).unwrap(), 0, "unexpected EOF");
    line.trim_end().to_owned()
}

fn check_exit(tunnel: &mut BufReader<TcpStream>, expected: &str) {
    tunnel.get_mut().write_all(b"exit?\n").unwrap();
    assert_eq!(line(tunnel), expected);
}

fn connect(port: u16, expected: &str) -> BufReader<TcpStream> {
    let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    // The target stays identical. Only the VLESS listener determines the reply.
    socket
        .write_all(b"CONNECT 127.0.0.1:1 HTTP/1.1\r\nHost: 127.0.0.1:1\r\n\r\n")
        .unwrap();
    let mut tunnel = BufReader::new(socket);
    assert!(line(&mut tunnel).starts_with("HTTP/1.1 200"));
    while !line(&mut tunnel).is_empty() {}
    check_exit(&mut tunnel, expected);
    tunnel
}

fn assert_closed(mut tunnel: BufReader<TcpStream>) {
    // Timeouts are failures. The peers stay open until the client disconnects.
    match tunnel.read(&mut [0]) {
        Ok(0) => (),
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
            ) =>
        {
            ()
        }
        other => panic!("a stale CONNECT tunnel survived the switch: {other:?}"),
    }
}

#[test]
fn live_vless_switch_retires_old_browser_tunnels_and_reuses_the_listener() {
    let (Some(binary), Some(_)) = (std::env::var_os("SING_BOX"), std::env::var_os("XRAY")) else {
        return;
    };
    let mut peers = Peers(
        Command::new("python3")
            .arg("tests/switch_peers.py")
            .arg(&binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let fixture: V =
        serde_json::from_str(&line(&mut BufReader::new(peers.0.stdout.take().unwrap()))).unwrap();
    let server = |id: &str, peer: &str| {
        json!({"id":id,"outbound":{
            "type":"vless", "uuid":fixture["uuid"], "server":"127.0.0.1","server_port":fixture[peer]
        }})
    };
    let cfg = json!({
        "connection":"proxy", "mode":"vpn",
        "groups":[{"servers":[server("one","one"), server("two","two"), server("excluded","two")]}]
    });
    let allowed = ["one".to_owned(), "two".to_owned()];
    let engine = Engine::start(Path::new(&binary), &cfg, false, &allowed, || false).unwrap();
    let port = engine.proxy_port.unwrap();
    for id in &allowed {
        // A direct sing-box VLESS connection must not satisfy this test.
        let node = engine.get(&format!("/proxies/{id}"), 1000).unwrap();
        assert_eq!(node["type"], "SOCKS");
    }
    engine.select("one", || true).unwrap();
    let mut first = connect(port, "one");
    let parallel = connect(port, "one");
    assert!(engine.select("excluded", || unreachable!()).is_err());
    check_exit(&mut first, "one");
    let mut tentative = None;
    assert!(engine
        .select("two", || {
            tentative = Some(connect(port, "two"));
            false
        })
        .is_err());
    assert_closed(tentative.unwrap());
    check_exit(&mut first, "one");
    assert_eq!(engine.get("/proxies/VPN", 1000).unwrap()["now"], "one");
    let mut fresh = None;
    engine
        .select("two", || {
            fresh = Some(connect(port, "two"));
            true
        })
        .unwrap();
    let mut second = fresh.unwrap();
    check_exit(&mut second, "two");
    let _next = connect(port, "two");
    assert_closed(first);
    assert_closed(parallel);
    engine.select("one", || true).unwrap();
    let _third = connect(port, "one");
    assert_closed(second);
    engine.stop();
}

#[test]
fn live_switch_and_rollback_preserve_the_same_direct_udp_game_flow() {
    use std::net::{SocketAddr, TcpListener, UdpSocket};
    use std::time::Instant;

    let Some(binary) = std::env::var_os("SING_BOX") else {
        return;
    };
    let bind = ("127.0.0.1", 0);
    let echo = UdpSocket::bind(bind).unwrap();
    let client = UdpSocket::bind(bind).unwrap();
    for socket in [&echo, &client] {
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
    }
    let control = TcpListener::bind(bind).unwrap();
    let port = control.local_addr().unwrap().port();
    let secret = uuid::Uuid::new_v4().simple().to_string();

    // Real selector and flow retirement, with two loopback-only exits.
    // Replace privileged TUN and Windows EXE attribution with fixed UDP
    // listeners. One feeds the direct game rule, the other uses the VPN.
    let cfg = json!({
        "connection":"tun","mode":"mixed","defaultRoute":"vpn",
        "rules":[{"kind":"file","path":"C:/Apps/game.exe","action":"direct"}],
        "groups":[{"servers":[{"id":"one","outbound":{"type":"direct"}},
                              {"id":"two","outbound":{"type":"direct"}}]}]
    });
    let mut sing =
        crate::config::build(&cfg, false, &["one".into(), "two".into()], port, &secret).unwrap();
    let game = UdpSocket::bind(bind).unwrap();
    let other = UdpSocket::bind(bind).unwrap();
    let direct = game.local_addr().unwrap();
    let vpn = other.local_addr().unwrap();
    let inbound = |tag: &str, addr: SocketAddr| {
        json!({
            "type":"direct","tag":tag,"network":"udp","listen":"127.0.0.1",
            "listen_port":addr.port(),"override_address":"127.0.0.1",
            "override_port":echo.local_addr().unwrap().port()
        })
    };
    sing["inbounds"] = json!([inbound("adapter", direct), inbound("other", vpn)]);
    sing["route"]["auto_detect_interface"] = json!(false);
    sing["route"]["find_process"] = json!(false);
    let rule = sing["route"]["rules"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["process_path_regex"].is_array())
        .unwrap();
    rule.as_object_mut().unwrap().remove("process_path_regex");
    rule["inbound"] = json!("adapter");

    drop((game, other, control));
    let process =
        super::Process::launch(Path::new(&binary), &["run", "-c", "stdin"], &sing).unwrap();
    let engine = Engine {
        process: std::sync::Mutex::new(Some(super::Running {
            lease: None,
            xray: None,
            sing: process,
        })),
        selection: Default::default(),
        preserve_dns: true,
        uses_xray: false,
        proxy_port: None,
        client: super::Client::builder().no_proxy().build().unwrap(),
        controller: format!("http://127.0.0.1:{port}"),
        secret,
        diagnostics: Default::default(),
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine.get("/proxies/VPN", 300).is_err() {
        assert!(
            engine.alive() && Instant::now() < deadline,
            "controller not ready"
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    let packet = |target, seq: u8| {
        let mut buf = [0; 16];
        client.send_to(&[seq], target).unwrap();
        let (size, from) = echo.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..size], &[seq]);
        echo.send_to(&buf[..size], from).unwrap();
        let (size, reply) = client.recv_from(&mut buf).unwrap();
        assert_eq!(reply, target);
        assert_eq!(&buf[..size], &[seq]);
        from
    };
    let flow = |chain: V| {
        let snapshot = engine.connections().unwrap();
        let row = snapshot["connections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["chains"] == chain && c["metadata"]["network"] == "udp")
            .unwrap();
        row["id"].as_str().unwrap().to_owned()
    };
    engine.select("one", || true).unwrap();
    let source = packet(direct, 1);
    let game_id = flow(json!(["direct"]));
    packet(vpn, 2);
    let old_id = flow(json!(["one", "VPN"]));
    let check_game = |seq| {
        assert_eq!(packet(direct, seq), source, "game UDP port changed");
        assert_eq!(flow(json!(["direct"])), game_id, "game flow recreated");
    };
    assert!(engine
        .select("two", || {
            check_game(3);
            false
        })
        .is_err());
    check_game(4);
    engine
        .select("two", || {
            check_game(5);
            true
        })
        .unwrap();
    check_game(6);
    assert!(!engine.connections().unwrap()["connections"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["id"] == old_id));
    engine.select("one", || true).unwrap();
    check_game(7);
    engine.park();
    assert_eq!(engine.get("/proxies/VPN", 1000).unwrap()["now"], "WAIT");
    check_game(8);
    engine.select("two", || true).unwrap();
    check_game(9);
    engine.stop();
}
