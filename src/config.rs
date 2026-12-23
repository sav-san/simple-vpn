//! Translate persisted settings to an isolated sing-box configuration.
//! Windows paths are validated lexically, including on non-Windows test hosts.
use serde_json::{json, Value as V};
use std::collections::HashSet;

const PATH_ERROR: &str = "Укажите полный путь Windows без масок и относительных переходов.";
const RULE_ERROR: &str = "Проверьте тип правила, путь и направление трафика.";
const ROUTES: &[&str] = &["vpn", "direct"];
const DEFAULT_HTTPS_HOSTS: &[&str] = &["online-edu.mirea.ru", "go.microsoft.com"];
const HOST_ERROR: &str = "Укажите точные имена сайтов без https://, пути, порта и масок.";

/// Missing in older profiles. An explicit empty list turns off TLS inspection.
pub(crate) fn https_hosts(cfg: &V) -> Result<Vec<String>, String> {
    let Some(value) = cfg.get("httpsHosts") else {
        return Ok(DEFAULT_HTTPS_HOSTS.iter().map(|s| s.to_string()).collect());
    };
    let raw = value.as_array().ok_or(HOST_ERROR)?;
    if raw.len() > 16 {
        return Err("Можно указать до 16 сайтов.".into());
    }
    let mut hosts = Vec::new();
    for entry in raw {
        let name = entry.as_str().ok_or(HOST_ERROR)?.trim();
        let name = name.strip_suffix('.').unwrap_or(name);
        if name.len() > 1024 || name.contains('%') {
            return Err(HOST_ERROR.into());
        }
        let Ok(url::Host::Domain(host)) = url::Host::parse(name) else {
            return Err(HOST_ERROR.into());
        };
        if host.len() > 253
            || !host.contains('.')
            || host.ends_with(".localhost")
            || host.ends_with(".local")
            || host.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            })
        {
            return Err(HOST_ERROR.into());
        }
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    Ok(hosts)
}
const ENV_DIRS: &[&str] = &[
    "LOCALAPPDATA",
    "APPDATA",
    "USERPROFILE",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PROGRAMW6432",
    "PROGRAMDATA",
    "PUBLIC",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "WINDIR",
];

fn expand(path: &str) -> Result<String, String> {
    let path = path.trim();
    let path = path
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(path)
        .replace('/', "\\");
    if let Some((key, tail)) = path.strip_prefix('%').and_then(|v| v.split_once('%')) {
        let key = key.to_ascii_uppercase();
        if ENV_DIRS.contains(&key.as_str()) && (tail.is_empty() || tail.starts_with('\\')) {
            if let Ok(dir) = std::env::var(key) {
                if !dir.is_empty() {
                    return Ok(dir + tail);
                }
            }
        }
        return Err("Не удалось определить системную папку. Выберите её вручную.".into());
    }
    Ok(path)
}

fn normalize(rule: &V) -> Result<V, String> {
    let kind = rule["kind"].as_str().ok_or(RULE_ERROR)?;
    let action = rule["action"].as_str().ok_or(RULE_ERROR)?;
    if !matches!(kind, "file" | "folder") || !ROUTES.contains(&action) {
        return Err(RULE_ERROR.into());
    }
    let path = expand(rule["path"].as_str().ok_or(RULE_ERROR)?)?;
    if path.encode_utf16().count() > 32767 {
        return Err(PATH_ERROR.into());
    }
    let unc = path.starts_with(r"\\");
    let (root, tail) = if unc {
        path.split_at(2)
    } else if path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && path.get(1..3) == Some(r":\")
    {
        path.split_at(3)
    } else {
        return Err(PATH_ERROR.into());
    };
    let parts: Vec<_> = tail.split('\\').filter(|s| !s.is_empty()).collect();
    if (unc && parts.len() < 2)
        || parts.iter().any(|p| {
            p.ends_with(['.', ' ']) || p.chars().any(|c| c < ' ' || r#"<>:"|?*"#.contains(c))
        })
    {
        return Err(PATH_ERROR.into());
    }
    let is_root = parts.len() == if unc { 2 } else { 0 };
    if kind == "file"
        && (is_root
            || !parts
                .last()
                .is_some_and(|p| p.len() > 4 && p.to_ascii_lowercase().ends_with(".exe")))
    {
        return Err("Укажите путь к файлу .exe.".into());
    }
    let mut path = root.to_owned() + &parts.join("\\");
    if unc && is_root {
        path.push('\\');
    }
    Ok(json!({"kind":kind,"action":action,"path":path}))
}

/// Expand variables in the desktop user's environment before submitting rules
/// to the service. The service validates the already expanded paths again.
pub fn sorted_rules(rules: &V) -> Result<V, String> {
    let rules = rules.as_array().ok_or(RULE_ERROR)?;
    if rules.len() > 300 {
        return Err("Допускается не более 300 правил.".into());
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(rules.len());
    for r in rules {
        let rule = normalize(r)?;
        if !seen.insert(rule["path"].as_str().unwrap().to_lowercase()) {
            return Err("Для этого пути уже есть правило.".into());
        }
        out.push(rule);
    }
    out.sort_by_key(|r| {
        (
            r["kind"] == "folder",
            std::cmp::Reverse(r["path"].as_str().unwrap().encode_utf16().count()),
        )
    });
    Ok(V::Array(out))
}

fn tag(route: &str) -> &'static str {
    if route == "vpn" {
        "VPN"
    } else {
        "direct"
    }
}

fn process_rule(r: &V) -> V {
    let mut prefix = r["path"].as_str().unwrap().to_owned();
    let folder = r["kind"] == "folder";
    if folder && !prefix.ends_with('\\') {
        prefix.push('\\');
    }
    let pattern = format!(
        "(?i)^{}{}$",
        regex::escape(&prefix),
        if folder { ".+" } else { "" }
    );
    json!({"process_path_regex":[pattern],"action":"route","outbound":tag(r["action"].as_str().unwrap())})
}

/// TUN gets an IP, while an HTTP CONNECT proxy normally gets a host name.
/// Only inspect the TLS ClientHello on the VPN branch of the ordered policy.
/// Keep the process matcher on the terminal routes as well, so an earlier
/// direct rule always wins and no other app inherits a VPN override.
fn https_rules(rules: &mut Vec<V>, process: Option<&V>, hosts: &[String]) {
    if hosts.is_empty() {
        return;
    }
    let mut scope = json!({"network":"tcp","port":443});
    if let Some(rule) = process {
        scope["process_path_regex"] = rule["process_path_regex"].clone();
    }
    rules.push(json!({
        "type":"logical", "mode":"and", "rules":[scope, {"ip_is_private":true,"invert":true}],
        "action":"sniff", "sniffer":"tls", "timeout":"300ms"
    }));
    for host in hosts {
        let mut route = scope.clone();
        route["protocol"] = json!("tls");
        route["domain"] = json!(host);
        route["action"] = json!("route");
        route["outbound"] = json!("VPN");
        route["override_address"] = json!(host);
        rules.push(route);
    }
}

pub(crate) fn servers(cfg: &V) -> impl Iterator<Item = &V> {
    cfg["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|g| g["servers"].as_array().into_iter().flatten())
}

/// During bootstrap only WAIT is selected. Probes can address a server directly
/// without granting the selector permission to route traffic through it.
pub(crate) fn build(
    cfg: &V,
    probe_only: bool,
    allowed: &[String],
    port: u16,
    secret: &str,
) -> Result<V, String> {
    let mode = cfg["mode"].as_str().unwrap_or("mixed");
    let fallback = cfg["defaultRoute"].as_str().unwrap_or("vpn");
    let mixed = mode == "mixed";
    let final_route = tag(if mixed { fallback } else { mode });
    if (!mixed && !ROUTES.contains(&mode)) || !ROUTES.contains(&fallback) {
        return Err("Неизвестный режим подключения.".into());
    }
    if port == 0 || secret.is_empty() || !secret.bytes().all(|c| c.is_ascii_graphic()) {
        return Err("Проверьте параметры локального управления.".into());
    }
    let mut ids = HashSet::new();
    let mut outbounds = vec![V::Null, json!({"type":"block","tag":"WAIT"})];
    for server in servers(cfg) {
        let id = server["id"].as_str().unwrap_or_default();
        let mut outbound = server["outbound"].clone();
        if !outbound.is_object()
            || id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || matches!(id, "direct" | "VPN" | "GLOBAL" | "WAIT")
            || !ids.insert(id)
        {
            return Err("Проверьте список серверов и выбранный сервер.".into());
        }
        outbound["tag"] = json!(id);
        outbounds.push(outbound);
    }
    if ids.is_empty() {
        return Err("Сначала добавьте сервер.".into());
    }
    if allowed.is_empty()
        || allowed.iter().any(|id| !ids.contains(id.as_str()))
        || allowed.iter().collect::<HashSet<_>>().len() != allowed.len()
    {
        return Err("Сервер недоступен для подключения.".into());
    }
    let mut selector = vec!["WAIT"];
    selector.extend(allowed.iter().map(String::as_str));
    outbounds[0] = json!({"type":"selector","tag":"VPN","outbounds":selector,"default":"WAIT","interrupt_exist_connections":true});
    outbounds.push(json!({"type":"direct","tag":"direct"}));
    let mut dns = json!({
        "servers":[{"type":"https","server":"1.1.1.1","tls":{"server_name":"cloudflare-dns.com"},"tag":"bootstrap"}],
        "final":"bootstrap","strategy":"prefer_ipv4","independent_cache":true
    });
    let mut inbounds = Vec::new();
    let mut rules = Vec::new();
    if !probe_only {
        if mode != "direct" {
            let mut protected = dns["servers"][0].clone();
            protected["tag"] = json!("protected");
            protected["detour"] = json!("VPN");
            dns["servers"].as_array_mut().unwrap().push(protected);
            dns["final"] = json!("protected");
        }
        inbounds.push(json!({"type":"tun","interface_name":"SimpleVPN","address":["172.29.254.1/30","fdac:76cb:a235::1/126"],"mtu":1400,"auto_route":true,"strict_route":true}));
        rules.push(json!({"port":53,"action":"hijack-dns"}));
        let hosts = https_hosts(cfg)?;
        if mixed && !cfg["rules"].is_null() {
            for entry in sorted_rules(&cfg["rules"])?.as_array().unwrap() {
                let rule = process_rule(entry);
                if rule["outbound"] == "VPN" {
                    https_rules(&mut rules, Some(&rule), &hosts);
                }
                rules.push(rule);
            }
        }
        if final_route == "VPN" {
            https_rules(&mut rules, None, &hosts);
        }
    }
    let controller = format!("127.0.0.1:{port}");
    Ok(json!({
        "log":{"level":"warn"},"dns":dns,"inbounds":inbounds,"outbounds":outbounds,
        "route":{"auto_detect_interface":!probe_only,"default_domain_resolver":"bootstrap","find_process":mixed&&!probe_only,"rules":rules,"final":final_route},
        "experimental":{"clash_api":{"external_controller":controller,"secret":secret,"access_control_allow_origin":[format!("http://{controller}")]}}
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rule(kind: &str, path: &str, action: &str) -> V {
        json!({"kind":kind,"path":path,"action":action})
    }
    #[test]
    fn matching_is_literal_and_precedence_is_stable() {
        let rules = sorted_rules(&json!([
            rule("folder", "C:/Apps/", "vpn"),
            rule("folder", "C:/Apps/Chat", "direct"),
            rule("file", "C:/Apps/Chat/update.exe", "vpn"),
            rule("folder", "//host/диск/Прог (x86) [1]+.$", "direct"),
            rule("folder", "D:/", "direct")
        ]))
        .unwrap();
        let check = |p: &str| {
            rules
                .as_array()
                .unwrap()
                .iter()
                .map(process_rule)
                .find(|r| {
                    regex::Regex::new(r["process_path_regex"][0].as_str().unwrap())
                        .unwrap()
                        .is_match(p)
                })
                .map(|r| r["outbound"].clone())
                .unwrap_or(V::Null)
        };
        assert_eq!(check(r"c:\Apps\CHAT\ver-2\chat.exe"), "direct");
        assert_eq!(check(r"C:\Apps\Chat\Update.EXE"), "VPN");
        assert_eq!(check(r"C:\Apps\ChatCanary\Chat.exe"), "VPN");
        assert_eq!(check(r"\\host\ДИСК\Прог (x86) [1]+.$\app.exe"), "direct");
        assert_eq!(check(r"\\host\ДИСК\Прог (x86) [1]+x$\app.exe"), V::Null);
        assert_eq!(check(r"d:\file.exe"), "direct");
    }
    #[test]
    fn invalid_rules_are_rejected() {
        for p in [
            "a",
            "C:/a/../b",
            "c:app",
            "C:/a*",
            "C:/a:exe",
            "%PATH%/app",
            r"\\host",
        ] {
            assert!(normalize(&rule("folder", p, "vpn")).is_err());
        }
        assert!(normalize(&rule("file", "C:/app.cmd", "vpn")).is_err());
        assert!(sorted_rules(&json!([
            rule("folder", "C:/Apps/", "vpn"),
            rule("folder", "c:/apps", "direct")
        ]))
        .is_err());
    }
    #[test]
    fn https_list_accepts_exact_hosts_and_can_be_cleared() {
        assert_eq!(
            https_hosts(&json!({"httpsHosts":["Portal.Example.", "portal.example", "пример.рф"]}))
                .unwrap(),
            ["portal.example", "xn--e1afmkfd.xn--p1ai"]
        );
        for invalid in [
            "*.example.org",
            "localhost",
            "portal.local",
            "portal.localhost",
            "http://example.org",
            "user@example.org",
            "example.org:443",
            "example.org/path",
            "a..example",
            "-bad.org",
            "bad-.org",
            "192.168.10.1",
            "127.1",
            "[::1]",
            "%61.com",
            "",
        ] {
            assert!(
                https_hosts(&json!({"httpsHosts":[invalid]})).is_err(),
                "{invalid}"
            );
        }
        assert!(https_hosts(&json!({"httpsHosts":vec!["site.example";17]})).is_err());
        assert!(https_hosts(&json!({"httpsHosts":null})).is_err());
        let cfg =
            json!({"groups":[{"servers":[{"id":"a","outbound":{"type":"http"}}]}],"httpsHosts":[]});
        let config = build(&cfg, false, &["a".into()], 8000, "test").unwrap();
        assert_eq!(
            config["route"]["rules"],
            json!([{"port":53,"action":"hijack-dns"}])
        );
    }

    #[test]
    fn selector_is_restricted_and_standalone_probes_never_route() {
        for mode in ["mixed", "direct", "vpn"] {
            let cfg = json!({"groups":[{"servers":[{"id":"a","outbound":{"type":"http"}},{"id":"b","outbound":{"type":"http"}}]}],"mode":mode,"defaultRoute":"direct","rules":[rule("folder","C:/Apps","vpn")]});
            for probe in [true, false] {
                let c = build(&cfg, probe, &["b".into()], 1234, "secret").unwrap();
                assert_eq!(c["outbounds"][0]["outbounds"], json!(["WAIT", "b"]));
                assert_eq!(c["outbounds"][0]["default"], "WAIT");
                assert_eq!(c["inbounds"].as_array().unwrap().is_empty(), probe);
                let rules = c["route"]["rules"].as_array().unwrap();
                let enabled = !probe && mode != "direct";
                assert_eq!(
                    rules.iter().filter(|r| r["action"] == "sniff").count(),
                    usize::from(enabled)
                );
                let names: Vec<_> = rules
                    .iter()
                    .filter_map(|r| r["override_address"].as_str())
                    .collect();
                assert_eq!(names, if enabled { DEFAULT_HTTPS_HOSTS } else { &[] });
                assert_eq!(
                    rules
                        .iter()
                        .filter(|r| r["action"] != "sniff" && r["override_address"].is_null())
                        .count(),
                    if probe {
                        0
                    } else if mode == "mixed" {
                        2
                    } else {
                        1
                    }
                );
                assert_eq!(
                    c["dns"]["final"],
                    if probe || mode == "direct" {
                        "bootstrap"
                    } else {
                        "protected"
                    }
                );
                assert_eq!(
                    c["experimental"]["clash_api"]["external_controller"],
                    "127.0.0.1:1234"
                );
            }
        }
    }
}

#[cfg(all(test, not(windows)))]
#[path = "config/https_test.rs"]
mod https_test;
