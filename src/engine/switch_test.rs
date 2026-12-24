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
