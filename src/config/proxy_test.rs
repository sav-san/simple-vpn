//! Exercise the real HTTP listener and selector without installing TUN.
use super::build;
use serde_json::json;
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn http_connect_keeps_browser_destinations_and_obeys_app_rules() {
    let Some(core) = std::env::var_os("SING_BOX") else {
        return;
    };
    let mut cases = vec![];
    for connection in ["proxy", "both"] {
        for (mode, fallback, file, expected) in [
            ("vpn", "direct", "direct", "WAIT"),
            ("vpn", "direct", "direct", "fixture"),
            ("direct", "vpn", "vpn", "direct"),
            ("mixed", "vpn", "direct", "direct"),
            ("mixed", "direct", "vpn", "fixture"),
            ("mixed", "vpn", "", "fixture"),
            ("mixed", "direct", "", "direct"),
        ] {
            let rules = if file.is_empty() {
                json!([])
            } else {
                json!([
                    {"kind":"folder", "path":"C:/Apps", "action":fallback},
                    {"kind":"file", "path":"C:/Apps/browser.exe", "action":file}
                ])
            };
            let cfg = json!({
                "connection":connection, "tunStack":"auto", "localDns":false,
                "mode":mode, "defaultRoute":fallback, "rules":rules,
                "groups":[{"servers":[{"id":"fixture",
                    "outbound":{"type":"http","server":"127.0.0.1","server_port":1}
                }]}]
            });
            let config = build(&cfg, false, &["fixture".into()], 34021, "test").unwrap();
            let inbounds = config["inbounds"].as_array().unwrap();
            assert_eq!(
                inbounds.iter().any(|v| v["type"] == "tun"),
                connection == "both"
            );
            assert!(config["route"]["rules"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["action"] != "sniff" && r["override_address"].is_null()));
            cases.push(json!({"connection":connection,"expected":expected,"config":config}));
        }
    }
    let mut child = Command::new("python3")
        .arg("tests/proxy_routes.py")
        .arg(core)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let result = child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&cases).unwrap());
    let status = child.wait().unwrap();
    result.unwrap();
    assert!(status.success(), "local HTTP proxy test failed");
}
