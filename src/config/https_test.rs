//! Check the actual route configuration with a numeric SOCKS destination in
//! place of TUN. All sockets, including the two simulated egresses, are local.
use super::build;
use serde_json::json;
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn https_name_forwarding_preserves_direct_and_nonmatching_destinations() {
    let Some(core) = std::env::var_os("SING_BOX") else {
        return;
    };
    let config = |mode: &str, fallback: &str, file: &str, folder: &str| {
        let cfg = json!({
            "mode":mode, "defaultRoute":fallback,
            "rules":[
                {"kind":"folder", "path":"C:/Apps", "action":folder},
                {"kind":"file", "path":"C:/Apps/browser.exe", "action":file}
            ],
            "groups":[{"servers":[{"id":"fixture",
                "outbound":{"type":"http","server":"127.0.0.1","server_port":1}
            }]}]
        });
        build(&cfg, false, &["fixture".into()], 8000, "test").unwrap()
    };
    let mut configs = json!({
        "vpn": config("vpn","vpn","direct","direct"),
        "direct": config("direct","direct","vpn","vpn"),
        "mixed_direct": config("mixed","vpn","direct","vpn"),
        "mixed_vpn": config("mixed","direct","vpn","direct")
    });
    for (name, hosts) in [("cleared", json!([])), ("custom", json!(["OTHER.example"]))] {
        let cfg = json!({"mode":"vpn","httpsHosts":hosts,
            "groups":[{"servers":[{"id":"fixture",
                "outbound":{"type":"http","server":"127.0.0.1","server_port":1}
            }]}]
        });
        configs[name] = build(&cfg, false, &["fixture".into()], 8000, "test").unwrap();
    }
    let mut child = Command::new("python3")
        .arg("tests/https_routes.py")
        .arg(core)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let result = child
        .stdin
        .take()
        .unwrap()
        .write_all(configs.to_string().as_bytes());
    let status = child.wait().unwrap();
    result.unwrap();
    assert!(status.success(), "local HTTPS route test failed");
}
