//! Count provider instructions separately. Do not retain arbitrary messages,
//! links or credentials as server names or echo them to the UI.
use super::*;

fn instruction(name: &str) -> bool {
    let name = label(name)
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    [
        "скачайте актуальный",
        "скачайте новый клиент",
        "скачайте приложение",
        "обновите приложение",
        "обновите клиент",
        "приложение не поддерживается",
        "клиент не поддерживается",
        "неподдерживаемый клиент",
        "неподдерживаемое приложение",
        "лимит устройств",
        "превышен лимит",
        "unsupported client",
        "unsupported app",
        "client not supported",
        "app not supported",
        "device limit reached",
        "update your client",
        "update your app",
        "download the latest",
    ]
    .iter()
    .any(|phrase| name.contains(phrase))
}

fn dummy_endpoint(address: &str, port: Option<u16>, remote: bool) -> bool {
    let host = address.trim_matches(['[', ']']).trim_end_matches('.');
    let local = host.eq_ignore_ascii_case("localhost")
        || host.to_ascii_lowercase().ends_with(".localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback() || ip.to_canonical().is_unspecified());
    local && (remote || matches!(port, Some(0 | 1)))
}

pub(super) fn uri(line: &str, remote: bool) -> bool {
    if line.len() > MAX_LINK {
        return false;
    }
    let (link, name) = line.split_once('#').unwrap_or((line, ""));
    let Some((scheme, _)) = link.split_once("://") else {
        return false;
    };
    if !matches!(
        scheme.to_ascii_lowercase().as_str(),
        "vless" | "trojan" | "ss" | "vmess" | "hy2" | "hysteria2"
    ) {
        return false;
    }
    if decode(name).is_some_and(|s| instruction(&s)) {
        return true;
    }
    Url::parse(link)
        .is_ok_and(|u| dummy_endpoint(u.host_str().unwrap_or_default(), u.port(), remote))
}

pub(super) fn json(profile: &Value, remote: bool) -> bool {
    let p = profile.pointer("/outbounds/0").unwrap_or(profile);
    let dst = p.pointer("/settings/vnext/0").unwrap_or(&p["settings"]);
    [profile, p]
        .iter()
        .any(|record| record["remarks"].as_str().is_some_and(instruction))
        || dummy_endpoint(
            dst["address"].as_str().unwrap_or_default(),
            as_number(&dst["port"]),
            remote,
        )
}

pub(super) fn saved(record: &Value, remote: bool) -> bool {
    let out = &record["outbound"];
    instruction(record["name"].as_str().unwrap_or_default())
        || dummy_endpoint(
            out["server"].as_str().unwrap_or_default(),
            as_number(&out["server_port"]),
            remote,
        )
}
