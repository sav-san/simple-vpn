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
    run_cases(core, cases);
}

#[test]
fn sites_match_connect_and_sniffed_tls_before_application_rules() {
    let Some(core) = std::env::var_os("SING_BOX") else {
        return;
    };
    let mut cases = vec![];
    // Test the fallback in both directions. In the last case an explicit
    // browser rule disagrees with the fallback and must lose to site rules.
    for (fallback, app, action, matched, other) in [
        ("direct", None, "vpn", "fixture", "direct"),
        ("vpn", None, "direct", "direct", "fixture"),
        ("vpn", Some("direct"), "vpn", "fixture", "direct"),
    ] {
        let mut rules = vec![];
        if let Some(app) = app {
            rules.push(json!({"kind":"file","path":"C:/Apps/browser.exe","action":app}));
        }
        rules.push(
            json!({"kind":"site","path":"https://portal.example/watch?id=42","action":action}),
        );
        rules.push(
            json!({"kind":"site","path":"https://youtube.com","youtube":true,"action":action}),
        );
        rules.push(
            json!({"kind":"site","path":"https://private.portal.example",
            "action":if action == "vpn" {"direct"} else {"vpn"}}),
        );
        let cfg = json!({
            "connection":"both", "mode":"mixed", "defaultRoute":fallback, "rules":rules,
            "groups":[{"servers":[{"id":"fixture",
                "outbound":{"type":"http","server":"127.0.0.1","server_port":1}
            }]}]
        });
        let config = build(&cfg, false, &["fixture".into()], 34021, "test").unwrap();
        cases.push(json!({"config":config, "sites":{
            "portal.example":matched, "cdn.portal.example":matched,
            "private.portal.example":other, "notportal.example":other,
            "portal.example.invalid":other, "alternate.example":other,
            "www.youtube.com":matched, "r1.googlevideo.com":matched,
            "i.ytimg.com":matched, "notyoutube.com":other, "www.google.com":other
        }}));
    }
    run_cases(core, cases);
}

fn run_cases(core: std::ffi::OsString, cases: Vec<serde_json::Value>) {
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
