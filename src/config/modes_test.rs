//! Validate generated configurations without starting a TUN or changing Windows settings.
use super::*;
use std::io::Write;
use std::process::{Command, Stdio};

fn profile() -> V {
    json!({
        "groups":[{"servers":[{"id":"fixture",
            "outbound":{"type":"http","server":"127.0.0.1","server_port":1}
        }]}],
        "mode":"mixed","defaultRoute":"direct",
        "rules":[
            {"kind":"folder","path":"C:/Apps","action":"vpn"},
            {"kind":"file","path":"C:/Apps/Browser.exe","action":"direct"}
        ]
    })
}

fn generated(cfg: &V, probe: bool) -> V {
    build(cfg, probe, &["fixture".into()], 1234, "test").unwrap()
}

fn check_core(config: &V, context: &str) {
    let Some(binary) = std::env::var_os("SING_BOX") else {
        return;
    };
    let mut child = Command::new(binary)
        .args(["check", "-c", "stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(config.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{context} — {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn legacy_profiles_keep_tun_without_any_site_overrides() {
    let mut cfg = profile();
    let original = generated(&cfg, false);
    assert_eq!(original["inbounds"].as_array().unwrap().len(), 1);
    assert_eq!(original["inbounds"][0]["type"], "tun");
    assert_eq!(original["dns"]["final"], "protected");
    for hosts in [json!([]), json!(["portal.example"]), json!("obsolete")] {
        cfg["httpsHosts"] = hosts;
        assert_eq!(generated(&cfg, false), original);
    }
    cfg["connection"] = json!("tun");
    cfg["tunStack"] = json!("auto");
    cfg["localDns"] = json!(false);
    assert_eq!(generated(&cfg, false), original);
}

#[test]
fn invalid_options_never_fall_back_to_a_different_capture_method() {
    for (key, value) in [
        ("connection", json!("mixed")),
        ("connection", json!(false)),
        ("connection", V::Null),
        ("tunStack", json!("unknown")),
        ("tunStack", json!(1)),
        ("tunStack", V::Null),
        ("localDns", json!("false")),
        ("localDns", json!(1)),
        ("localDns", V::Null),
    ] {
        let mut cfg = profile();
        cfg[key] = value;
        assert!(
            build(&cfg, false, &["fixture".into()], 1234, "test").is_err(),
            "{key}"
        );
    }
}

#[test]
fn every_capture_stack_and_dns_combination_preserves_application_policy() {
    let mut cfg = profile();
    for local in [false, true] {
        cfg["localDns"] = json!(local);
        let probe = generated(&cfg, true);
        assert_eq!(probe["inbounds"], json!([]));
        assert_eq!(probe["route"]["rules"], json!([]));
        assert_eq!(probe["dns"]["servers"].as_array().unwrap().len(), 1);
        check_core(&probe, "probe");
        for connection in ["tun", "proxy", "both"] {
            cfg["connection"] = json!(connection);
            for stack in ["auto", "system", "gvisor", "mixed"] {
                cfg["tunStack"] = json!(stack);
                let context = format!("{connection} / {stack} / local DNS {local}");
                assert_eq!(generated(&cfg, true), probe, "{context}");
                let c = generated(&cfg, false);
                check_core(&c, &context);
                let inbounds = c["inbounds"].as_array().unwrap();
                let tun = inbounds.iter().find(|i| i["type"] == "tun");
                let proxy = inbounds.iter().find(|i| i["type"] == "http");
                assert_eq!(inbounds.len(), if connection == "both" { 2 } else { 1 });
                assert_eq!(tun.is_some(), connection != "proxy");
                assert_eq!(proxy.is_some(), connection != "tun");
                if let Some(tun) = tun {
                    if stack == "auto" {
                        assert!(tun.get("stack").is_none());
                    } else {
                        assert_eq!(tun["stack"], stack);
                    }
                    assert_eq!(tun["strict_route"], true);
                }
                if let Some(proxy) = proxy {
                    assert_eq!(proxy["listen"], "127.0.0.1");
                    assert_ne!(proxy["set_system_proxy"], true);
                    let port = proxy["listen_port"].as_u64().unwrap();
                    assert!((1024..=65535).contains(&port) && port != 1234);
                }

                let dns = c["dns"]["servers"].as_array().unwrap();
                if local {
                    assert_eq!(dns.len(), 1);
                    assert_eq!(dns[0]["type"], "local");
                    assert_eq!(c["dns"]["final"], dns[0]["tag"]);
                } else {
                    assert_eq!(c["dns"]["final"], "protected");
                    assert!(dns
                        .iter()
                        .any(|d| d["tag"] == "protected" && d["detour"] == "VPN"));
                }
                let rules = c["route"]["rules"].as_array().unwrap();
                assert_eq!(
                    rules.iter().any(|r| r["action"] == "hijack-dns"),
                    tun.is_some()
                );
                assert_eq!(
                    rules.iter().any(|r| r["action"] == "resolve"),
                    local && proxy.is_some()
                );
                assert!(rules
                    .iter()
                    .all(|r| r["action"] != "sniff" && r.get("override_address").is_none()));
                let apps: Vec<_> = rules
                    .iter()
                    .filter(|r| r["process_path_regex"].is_array())
                    .collect();
                assert_eq!(apps.len(), 2);
                assert_eq!(apps[0]["outbound"], "direct");
                assert_eq!(apps[1]["outbound"], "VPN");
                assert_eq!(c["route"]["final"], "direct");
                assert_eq!(c["route"]["find_process"], true);
            }
        }
    }
}

#[test]
fn site_detection_is_limited_to_active_split_routing_and_the_adapter() {
    let mut cfg = profile();
    cfg["rules"] = json!([{"kind":"site","path":"https://www.youtube.com/watch?v=secret","action":"vpn","youtube":true}]);
    for connection in ["proxy", "tun", "both"] {
        cfg["connection"] = json!(connection);
        for local in [false, true] {
            cfg["localDns"] = json!(local);
            for mode in ["mixed", "vpn", "direct"] {
                cfg["mode"] = json!(mode);
                let c = generated(&cfg, false);
                check_core(
                    &c,
                    &format!("site rules {connection} local DNS {local} mode {mode}"),
                );
                assert_eq!(c["route"]["find_process"], false);
                let rules = c["route"]["rules"].as_array().unwrap();
                let sniff = rules
                    .iter()
                    .filter(|r| r["action"] == "sniff")
                    .collect::<Vec<_>>();
                assert_eq!(
                    sniff.len(),
                    usize::from(mode == "mixed" && connection != "proxy")
                );
                if let Some(first) = sniff.first() {
                    assert_eq!(first["inbound"], "adapter");
                    assert_eq!(first["sniffer"], json!(["tls", "http", "quic"]));
                    assert_eq!(rules[0]["action"], "hijack-dns");
                }
                let count = rules
                    .iter()
                    .filter(|r| r.get("domain_suffix").is_some())
                    .count();
                assert_eq!(
                    count,
                    if mode == "mixed" {
                        YOUTUBE_DOMAINS.len()
                    } else {
                        0
                    }
                );
                assert!(!c.to_string().contains("watch?v=secret"));
                assert_eq!(generated(&cfg, true)["route"]["rules"], json!([]));
            }
        }
    }
}

#[test]
fn selective_dns_and_standby_keep_site_rules_without_real_exits() {
    let mut cfg = profile();
    cfg["connection"] = json!("both");
    cfg["killSwitch"] = json!(true);
    cfg["localDns"] = json!(false);
    cfg["rules"] = json!([
        {"kind":"site","action":"vpn","path":"https://youtube.com","youtube":true},
        {"kind":"site","action":"direct","path":"https://music.youtube.com"}
    ]);
    let active = generated(&cfg, false);
    check_core(&active, "active, selective");
    let idle = standby(&cfg, 1234, "test").unwrap();
    check_core(&idle, "standby, selective");
    assert_eq!(active["dns"], idle["dns"]);
    assert_eq!(active["route"], idle["route"]);
    assert_eq!(idle["outbounds"][0]["outbounds"], json!(["WAIT", "guard"]));
    assert!(!idle.to_string().contains("fixture"));
    assert_eq!(idle["outbounds"][2]["type"], "block");
    assert_eq!(idle["dns"]["final"], "bypass-dns");
    assert_eq!(idle["dns"]["servers"][1]["detour"], "VPN");
    assert_eq!(idle["dns"]["servers"][3]["type"], "fakeip");
    assert_eq!(idle["outbounds"][3]["domain_resolver"], "bypass-dns");
    let Some(core) = std::env::var_os("SING_BOX") else {
        return;
    };
    let mut child = Command::new("python3")
        .args(["-B", "tests/site_dns.py"])
        .arg(core)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&idle).unwrap())
        .unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
fn disconnected_probes_do_not_reenter_the_standby_tun() {
    let mut cfg = profile();
    cfg["localDns"] = json!(false);
    cfg["killSwitch"] = json!(true);
    for mode in ["tun", "both"] {
        cfg["connection"] = json!(mode);
        for fallback in ["direct", "vpn"] {
            cfg["defaultRoute"] = json!(fallback);
            let standby = standby(&cfg, 1235, "test").unwrap();
            let probe = generated(&cfg, true);
            assert!(standby["inbounds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["type"] == "tun"));
            assert_eq!(standby["outbounds"][0]["default"], "WAIT");
            assert_eq!(probe["route"]["auto_detect_interface"], true);
            assert_eq!(probe["inbounds"], json!([]));
            assert_eq!(probe["route"]["rules"], json!([]));
            assert_eq!(probe["outbounds"][0]["default"], "WAIT");
            assert_eq!(probe["dns"]["final"], "bootstrap");
            check_core(&probe, "disconnected split KS probe");
        }
    }
}
