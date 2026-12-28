//! Translate persisted settings to an isolated sing-box configuration.
//! Windows paths are validated lexically, including on non-Windows test hosts.
use serde_json::{json, Value as V};
use std::{collections::HashSet, net::TcpListener};

mod sites;
pub(crate) use sites::{site_host, youtube_host, YOUTUBE_DOMAINS};

/// OS traffic capture is independent from the per-application routing policy.
/// Existing installations keep TUN and do not silently take over Windows proxy settings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Connection<'a> {
    pub kind: &'a str,
    pub stack: &'a str,
    pub local_dns: bool,
}
impl<'a> Connection<'a> {
    pub fn read(cfg: &'a V) -> Result<Self, String> {
        let kind = cfg
            .get("connection")
            .map_or("tun", |v| v.as_str().unwrap_or(""));
        let stack = cfg
            .get("tunStack")
            .map_or("auto", |v| v.as_str().unwrap_or(""));
        if !matches!(kind, "tun" | "proxy" | "both")
            || !matches!(stack, "auto" | "system" | "gvisor" | "mixed")
        {
            return Err("Неизвестный режим подключения или стек TUN.".into());
        }
        let local_dns = cfg
            .get("localDns")
            .map_or(Some(false), V::as_bool)
            .ok_or("Проверьте настройку DNS.")?;
        Ok(Self {
            kind,
            stack,
            local_dns,
        })
    }
    pub fn tun(&self) -> bool {
        self.kind != "proxy"
    }
    pub fn proxy(&self) -> bool {
        self.kind != "tun"
    }
}

const PATH_ERROR: &str = "Укажите полный путь Windows без масок и относительных переходов.";
const RULE_ERROR: &str = "Проверьте тип правила, путь и направление трафика.";
const ROUTES: &[&str] = &["vpn", "direct"];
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
    if !ROUTES.contains(&action) {
        return Err(RULE_ERROR.into());
    }
    if kind == "site" {
        return sites::normalize(rule, action);
    }
    if !matches!(kind, "file" | "folder") {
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
            return Err(if rule["kind"] == "site" {
                "Для этого сайта уже есть правило."
            } else {
                "Для этого пути уже есть правило."
            }
            .into());
        }
        out.push(rule);
    }
    out.sort_by_key(|r| {
        (
            r["kind"] != "site",
            r["kind"] == "folder",
            std::cmp::Reverse(r["path"].as_str().unwrap().encode_utf16().count()),
        )
    });
    Ok(V::Array(out))
}

/// Only application routes determine the session indicator. DNS and health
/// checks can still use the selected exit even when no app traffic uses it.
pub(crate) fn direct_only(cfg: &V) -> bool {
    cfg["mode"] == "direct"
        || (cfg["mode"] == "mixed"
            && cfg["defaultRoute"] == "direct"
            && !crate::kill::has_vpn_route(cfg))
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

pub(crate) fn servers(cfg: &V) -> impl Iterator<Item = &V> {
    cfg["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|g| g["servers"].as_array().into_iter().flatten())
}

/// Keep the same capture and rule ordering during a deliberate disconnect.
/// No subscription credentials, real VPN outbounds or usable VPN exit are
/// present. Even a selector change can only select another block.
pub(crate) fn standby(cfg: &V, port: u16, secret: &str) -> Result<V, String> {
    if !crate::kill::split(cfg) || !crate::kill::compatible(cfg) {
        return Err(crate::kill::CONFLICT.into());
    }
    let mut policy = json!({"groups":[{"servers":[{"id":"guard","outbound":{"type":"block"}}]}]});
    for key in [
        "mode",
        "rules",
        "defaultRoute",
        "killSwitch",
        "connection",
        "localDns",
        "tunStack",
    ] {
        if let Some(value) = cfg.get(key) {
            policy[key] = value.clone();
        }
    }
    build(&policy, false, &["guard".to_owned()], port, secret)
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
    let locked = cfg["killSwitch"] == true;
    if locked && !crate::kill::compatible(cfg) {
        return Err(crate::kill::CONFLICT.into());
    }
    let capture = Connection::read(cfg)?;
    let mode = cfg["mode"].as_str().unwrap_or("mixed");
    let fallback = cfg["defaultRoute"].as_str().unwrap_or("vpn");
    let mixed = mode == "mixed";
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
    if capture.local_dns {
        dns["servers"][0] = json!({"type":"local","tag":"bootstrap"});
    }
    let mut inbounds = Vec::new();
    let mut rules = Vec::new();
    let mut find_process = false;
    if !probe_only {
        if mode != "direct" && !capture.local_dns {
            let mut protected = dns["servers"][0].clone();
            protected["tag"] = json!("protected");
            protected["detour"] = json!("VPN");
            dns["servers"].as_array_mut().unwrap().push(protected);
            dns["final"] = json!("protected");
        }
        if capture.tun() {
            // In strict mode our own WFP policy replaces sing-tun's blanket
            // high-priority permit for the sing-box executable.
            let mut tun = json!({"type":"tun","tag":"adapter","interface_name":"SimpleVPN","address":["172.29.254.1/30","fdac:76cb:a235::1/126"],"mtu":1400,"auto_route":true,"strict_route":!locked});
            if capture.stack != "auto" {
                tun["stack"] = json!(capture.stack);
            }
            inbounds.push(tun);
            rules.push(json!({"inbound":"adapter","port":53,"action":"hijack-dns"}));
        }
        if capture.proxy() {
            // The core runs as SYSTEM. Only the interactive user's companion
            // may change WinINET, after this listener has started successfully.
            let listener = TcpListener::bind(("127.0.0.1", 0))
                .map_err(|_| "Не удалось выделить порт для прокси.")?;
            let proxy_port = listener
                .local_addr()
                .map_err(|_| "Не удалось получить порт прокси.")?
                .port();
            if proxy_port == port {
                return Err("Конфликт локальных портов.".into());
            }
            inbounds.push(json!({"type":"http","tag":"browser-proxy","listen":"127.0.0.1","listen_port":proxy_port,"set_system_proxy":false}));
            if capture.local_dns {
                rules.push(json!({"inbound":"browser-proxy","action":"resolve","server":"bootstrap","strategy":"prefer_ipv4"}));
            }
        }
        if mixed && !cfg["rules"].is_null() {
            let sorted = sorted_rules(&cfg["rules"])?;
            let sorted = sorted.as_array().unwrap();
            let (sites, programs) =
                sorted.split_at(sorted.partition_point(|r| r["kind"] == "site"));
            // The service downloads trusted subscriptions itself, outside
            // WinINet. Its adapter traffic must not inherit a direct default
            // or a conflicting domain exception during a refresh.
            if crate::kill::split(cfg) {
                rules.push(json!({"inbound":"adapter","process_name":["SimpleVPN.exe"],
                    "action":"route","outbound":"VPN"}));
            }
            let start = rules.len();
            sites::routes(sites, capture.tun(), &mut rules);
            find_process = !programs.is_empty() || crate::kill::split(cfg);
            rules.extend(programs.iter().map(process_rule));
            if crate::kill::split(cfg) {
                sites::guard(&mut dns, &mut rules, start, fallback, programs);
                // After endpoint pinning bootstrap is hosts-only. Only the
                // explicit direct outbound may resolve ordinary public names.
                outbounds.last_mut().unwrap()["domain_resolver"] = json!("bypass-dns");
            }
        }
    }
    // A disconnected split Kill Switch keeps a separate TUN on WAIT. Bind
    // the probe core's outbound dials just like a connected TUN, without
    // creating a second adapter or a browser proxy. This includes the Xray
    // uplink, which makes its physical connections through sing-box.
    let detect_interface = capture.tun() && (!probe_only || crate::kill::split(cfg));
    let controller = format!("127.0.0.1:{port}");
    Ok(json!({
        "log":{"level":"warn"},"dns":dns,"inbounds":inbounds,"outbounds":outbounds,
        "route":{"auto_detect_interface":detect_interface,"default_domain_resolver":"bootstrap","find_process":find_process,"rules":rules,"final":tag(if mixed {fallback}else{mode})},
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
    fn selector_is_restricted_and_standalone_probes_never_route() {
        for mode in ["mixed", "direct", "vpn"] {
            let cfg = json!({"groups":[{"servers":[{"id":"a","outbound":{"type":"http"}},{"id":"b","outbound":{"type":"http"}}]}],"mode":mode,"defaultRoute":"direct","rules":[rule("folder","C:/Apps","vpn")]});
            for probe in [true, false] {
                let c = build(&cfg, probe, &["b".into()], 1234, "secret").unwrap();
                assert_eq!(c["outbounds"][0]["outbounds"], json!(["WAIT", "b"]));
                assert_eq!(c["outbounds"][0]["default"], "WAIT");
                assert_eq!(c["inbounds"].as_array().unwrap().is_empty(), probe);
                assert_eq!(
                    c["route"]["rules"].as_array().unwrap().len(),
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

#[cfg(test)]
#[path = "config/modes_test.rs"]
mod modes_test;
#[cfg(all(test, not(windows)))]
#[path = "config/proxy_test.rs"]
mod proxy_test;
