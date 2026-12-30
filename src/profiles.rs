//! Import the 0.1.2 subscription formats. Construct only known outbound fields.
//! No external config, raw credentials or parser diagnostics reach the UI.
use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
    Engine as _,
};
use percent_encoding::percent_decode_str;
use reqwest::{blocking::Client, header::HeaderMap, redirect::Policy};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::time::{Duration, Instant};
use url::{form_urlencoded, Host, Url};

pub(crate) mod device;
mod notices;
mod xhttp_extra;

pub(crate) fn remove_saved_notices(groups: &mut [Value]) {
    for group in groups {
        let remote = group["url"].as_str().is_some_and(|s| !s.is_empty());
        if let Some(items) = group.get_mut("servers").and_then(Value::as_array_mut) {
            let before = items.len();
            items.retain(|s| !notices::saved(s, remote));
            let removed = before - items.len();
            if removed > 0 {
                group["notes"] = json!(group["notes"]
                    .as_u64()
                    .unwrap_or_default()
                    .saturating_add(removed as u64));
            }
        }
    }
}

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_LINK: usize = 16384;
const MAX_SERVERS: usize = 256;

fn b64(input: &str) -> Option<String> {
    let normalized = input.replace('-', "+").replace('_', "/");
    let bytes = STANDARD
        .decode(&normalized)
        .or_else(|_| STANDARD_NO_PAD.decode(&normalized))
        .ok()?;
    String::from_utf8(bytes).ok()
}

fn decode(input: &str) -> Option<String> {
    for (i, c) in input.bytes().enumerate() {
        if c == b'%'
            && !input
                .as_bytes()
                .get(i + 1..i + 3)?
                .iter()
                .all(u8::is_ascii_hexdigit)
        {
            return None;
        }
    }
    Some(percent_decode_str(input).decode_utf8().ok()?.into_owned())
}

fn label(input: &str) -> String {
    input
        .chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .collect::<String>()
        .trim()
        .chars()
        .take(120)
        .collect()
}

pub(crate) fn field(text: &str) -> Option<&str> {
    (!text.chars().any(|c| c.is_control() || c == '\u{fffd}')).then_some(text)
}

pub(crate) fn host(input: &str) -> Option<String> {
    let name = field(input)?;
    let name = name
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(name);
    if name.parse::<IpAddr>().is_ok() {
        return Some(name.to_string());
    }
    if name
        .chars()
        .any(|c| c.is_whitespace() || "/\\@?#:".contains(c))
    {
        return None;
    }
    let ascii = Host::parse(name).ok()?.to_string();
    let result = ascii.strip_suffix('.').unwrap_or(&ascii);
    (result.len() <= 253
        && result.split('.').all(|part| {
            (1..=63).contains(&part.len())
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        }))
    .then(|| result.to_owned())
}

fn number(text: &str) -> Option<u16> {
    if !text.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn as_number(v: &Value) -> Option<u16> {
    if let Some(s) = v.as_str() {
        number(s)
    } else {
        u16::try_from(v.as_u64()?).ok()
    }
}

fn endpoint(protocol: &str, address: &str, port: u16) -> Option<Value> {
    if port == 0 {
        return None;
    }
    Some(json!({"type":protocol,"server":host(address)?,"server_port":port}))
}

fn server(name: &str, out: Value) -> Value {
    let mut name = label(name);
    if name.is_empty() {
        name = out["server"].as_str().unwrap_or_default().into();
    }
    json!({"name":name,"outbound":out})
}

type Params = HashMap<String, String>;

fn param<'a>(q: &'a Params, keys: &[&str], default: &'a str) -> &'a str {
    keys.iter()
        .find_map(|k| q.get(*k).map(String::as_str).filter(|s| !s.is_empty()))
        .unwrap_or(default)
}

// These fields represent URL paths within the selected origin. They must
// never supply another authority, a local file or additional headers.
fn origin_path(input: &str) -> Option<&str> {
    let path = field(input)?;
    field(&decode(path)?)?;
    (path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains(['\\', '#'])
        && path.len() <= MAX_LINK)
        .then_some(path)
}

pub(crate) fn spider_path(input: &str) -> Option<&str> {
    // Xray interprets these query keys as tuning knobs, not as URL data.
    if let Some((_, query)) = input.split_once('?') {
        if form_urlencoded::parse(query.as_bytes())
            .any(|(key, _)| matches!(key.as_ref(), "p" | "c" | "t" | "i" | "r"))
        {
            return None;
        }
    }
    origin_path(input)
}

fn check_authority(authority: &str) -> Option<&str> {
    let u = Url::parse(&format!("https://{}/", field(authority)?)).ok()?;
    if authority.contains(['/', '\\', '?', '#', '@'])
        || authority.chars().any(char::is_whitespace)
        || u.port() == Some(0)
    {
        return None;
    }
    host(u.host_str()?)?;
    Some(authority)
}

pub(crate) fn grpc_authority(value: &str) -> Option<&str> {
    // gRPC sends this value verbatim as the HTTP/2 :authority header.
    if !value.is_ascii() || value.contains('%') || value.ends_with(':') {
        return None;
    }
    check_authority(value)
}

pub(crate) fn xhttp(
    path: &str,
    authority: &str,
    mode: &str,
    extra: Option<&Value>,
) -> Option<Value> {
    if !matches!(mode, "auto" | "packet-up" | "stream-up" | "stream-one") {
        return None;
    }
    if !authority.is_empty() {
        check_authority(authority)?;
    }
    let mut settings = json!({"path":origin_path(path)?,"host":authority,"mode":mode});
    if let Some(extra) = extra {
        let safe = xhttp_extra::validate(extra, mode)?;
        if !safe.as_object()?.is_empty() {
            settings["extra"] = safe;
        }
    }
    Some(settings)
}

pub(crate) fn fingerprint(fp: &str) -> Option<&str> {
    matches!(
        fp,
        "chrome"
            | "firefox"
            | "edge"
            | "safari"
            | "360"
            | "qq"
            | "ios"
            | "android"
            | "random"
            | "randomized"
    )
    .then_some(fp)
}

pub(crate) fn valid_reality(key: &str, sid: &str) -> bool {
    key.len() == 43
        && key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        && sid.len() <= 16
        && sid.len() % 2 == 0
        && sid.bytes().all(|c| c.is_ascii_hexdigit())
}

fn tls_options(mode: &str, q: &Params, protocol: &str) -> Option<Value> {
    if !matches!(mode, "tls" | "reality") {
        return None;
    }
    let mut tls = json!({"enabled":true});
    let sni = param(q, &["sni", "peer", "serverName"], "");
    if sni.eq_ignore_ascii_case("frommitm") {
        return None;
    }
    if !sni.is_empty() {
        tls["server_name"] = json!(host(sni)?);
    }
    let alpn = param(q, &["alpn"], "");
    if !alpn.is_empty() {
        let protocols: Vec<_> = field(alpn)?.split(',').map(str::trim).collect();
        if protocols
            .iter()
            .any(|s| s.is_empty() || s.len() > 255 || s.eq_ignore_ascii_case("frommitm"))
        {
            return None;
        }
        tls["alpn"] = json!(protocols);
    }
    if mode == "reality" {
        let key = param(q, &["pbk", "publicKey"], "");
        let key = key.strip_suffix('=').unwrap_or(key);
        let sid = param(q, &["sid", "shortId"], "");
        if protocol != "vless" || sni.is_empty() || !valid_reality(key, sid) {
            return None;
        }
        tls["reality"] = json!({"enabled":true,"public_key":key,"short_id":sid});
        let spider = param(q, &["spx", "spiderX"], "/");
        if spider != "/"
            && matches!(
                param(q, &["type"], "tcp"),
                "tcp" | "raw" | "grpc" | "xhttp" | "splithttp"
            )
        {
            tls["reality"]["spider_x"] = json!(spider_path(spider)?);
        }
    }
    let fp = param(
        q,
        &["fp"],
        if mode == "reality" { "chrome" } else { "none" },
    );
    if fp != "none" || mode == "reality" {
        if protocol == "hysteria2" {
            return None;
        }
        tls["utls"] = json!({"enabled":true,"fingerprint":fingerprint(fp)?});
    }
    Some(tls)
}

fn configure(out: &mut Value, q: &Params, mode: &str) -> Option<()> {
    for k in ["insecure", "allowInsecure", "skipCertVerify"] {
        let flag = param(q, &[k], "0");
        if flag != "0" && !flag.eq_ignore_ascii_case("false") {
            return None;
        }
    }
    if !param(
        q,
        &[
            "pinSHA256",
            "pcs",
            "pinnedPeerCertificateChainSha256",
            "ech",
        ],
        "",
    )
    .is_empty()
    {
        return None;
    }
    let hy2 = out["type"] == "hysteria2";
    if mode != "none" && !mode.is_empty() {
        out["tls"] = tls_options(mode, q, out["type"].as_str()?)?;
    } else if hy2 || out["type"] == "trojan" || !param(q, &["pbk", "publicKey"], "").is_empty() {
        return None;
    }
    if hy2 {
        match param(q, &["obfs"], "") {
            "" => {}
            "salamander" => {
                let password = field(q.get("obfs-password")?)?;
                if password.is_empty() {
                    return None;
                }
                out["obfs"] = json!({"type":"salamander","password":password});
            }
            _ => return None,
        }
        return Some(());
    }
    let kind = param(q, &["type"], "tcp");
    if matches!(kind, "tcp" | "raw") {
        return (param(q, &["headerType"], "none") == "none").then_some(());
    }
    if !out["flow"].is_null() {
        return None;
    }
    let path = field(param(q, &["path"], "/"))?;
    let authority = field(param(q, &["host"], ""))?;
    out["transport"] = match kind {
        "xhttp" | "splithttp" if out["type"] == "vless" && matches!(mode, "reality" | "tls") => {
            if q.contains_key("downloadSettings") {
                return None;
            }
            let extra: Option<Value> = match param(q, &["extra"], "") {
                "" => None,
                raw if raw.len() <= MAX_LINK => Some(serde_json::from_str(raw).ok()?),
                _ => return None,
            };
            let mut t = xhttp(path, authority, param(q, &["mode"], "auto"), extra.as_ref())?;
            t["type"] = json!("xhttp");
            t
        }
        "ws" => {
            let mut t = json!({"type":"ws","path":path});
            if !authority.is_empty() {
                t["headers"] = json!({"Host":authority});
            }
            if let Some((prefix, ed)) = path.rsplit_once("?ed=") {
                if !ed.is_empty() && ed.bytes().all(|c| c.is_ascii_digit()) {
                    t["path"] = json!(if prefix.is_empty() { "/" } else { prefix });
                    t["max_early_data"] = json!(number(ed)?);
                    t["early_data_header_name"] = json!("Sec-WebSocket-Protocol");
                }
            }
            t
        }
        "grpc" if param(q, &["mode"], "gun") == "gun" => {
            let mut t = json!({"type":kind,"service_name":field(param(q,&["serviceName"],""))?});
            let name = param(q, &["authority"], "");
            if !name.is_empty() {
                t["authority"] = json!(grpc_authority(name)?);
            }
            t
        }
        "httpupgrade" => json!({"type":kind,"path":path,"host":authority}),
        "http" | "h2" => {
            let mut t = json!({"type":"http","path":path});
            if !authority.is_empty() {
                let hosts: Option<Vec<_>> = authority.split(',').map(|s| host(s.trim())).collect();
                t["host"] = json!(hosts?);
            }
            t
        }
        _ => return None,
    };
    Some(())
}

fn id(text: &str) -> Option<String> {
    if !matches!(text.len(), 32 | 36) {
        return None;
    }
    Some(uuid::Uuid::parse_str(text).ok()?.to_string())
}

// Older versions stored the provider's original UUID spelling. Match the
// parser's representation without changing local IDs or case-sensitive secrets.
pub(crate) fn normalize_saved_uuids(groups: &mut [Value]) {
    for out in groups
        .iter_mut()
        .filter_map(|g| g.get_mut("servers")?.as_array_mut())
        .flatten()
        .filter_map(|s| s.get_mut("outbound"))
    {
        if matches!(out["type"].as_str(), Some("vless" | "vmess")) {
            if let Some(uuid) = out["uuid"].as_str().and_then(id) {
                out["uuid"] = Value::String(uuid);
            }
        }
    }
}

fn vless(out: &mut Value, user: &str, q: &Params, mode: &str) -> Option<()> {
    if param(q, &["encryption"], "none") != "none" {
        return None;
    }
    out["uuid"] = json!(id(user)?);
    let flow = param(q, &["flow"], "");
    if !flow.is_empty() {
        if flow != "xtls-rprx-vision" || !matches!(mode, "tls" | "reality") {
            return None;
        }
        out["flow"] = json!(flow);
    }
    Some(())
}

// Copy selected scalar parameters only, rejecting unexpected object types.
fn copy_params(v: &Value, keys: &[(&str, &str)]) -> Option<Params> {
    let mut q = Params::new();
    for &(src, dst) in keys {
        let text = match &v[src] {
            Value::Null => continue,
            Value::String(s) => s.clone(),
            Value::Bool(_) | Value::Number(_)
                if matches!(dst, "insecure" | "allowInsecure" | "skipCertVerify") =>
            {
                v[src].to_string()
            }
            _ => return None,
        };
        q.insert(dst.to_owned(), text);
    }
    Some(q)
}

fn vmess(payload: &str) -> Option<Value> {
    let p: Value = serde_json::from_str(&b64(payload)?).ok()?;
    let mut out = endpoint("vmess", p["add"].as_str()?, as_number(&p["port"])?)?;
    out["uuid"] = json!(id(p["id"].as_str()?)?);
    let security = p["scy"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("auto");
    if !matches!(
        security,
        "auto" | "none" | "zero" | "aes-128-gcm" | "chacha20-poly1305"
    ) {
        return None;
    }
    out["security"] = json!(security);
    let aid = if p["aid"].is_null() || p["aid"] == "" {
        0
    } else {
        as_number(&p["aid"])?
    };
    out["alter_id"] = json!(aid);
    let mut q = copy_params(
        &p,
        &[
            ("net", "type"),
            ("type", "headerType"),
            ("host", "host"),
            ("path", "path"),
            ("path", "serviceName"),
            ("sni", "sni"),
            ("alpn", "alpn"),
            ("fp", "fp"),
            ("allowInsecure", "allowInsecure"),
            ("insecure", "insecure"),
            ("skipCertVerify", "skipCertVerify"),
        ],
    )?;
    if param(&q, &["sni"], "").is_empty() {
        let first = param(&q, &["host"], "").split(',').next()?;
        q.insert("sni".into(), first.into());
    }
    configure(&mut out, &q, p["tls"].as_str().unwrap_or(""))?;
    Some(server(p["ps"].as_str().unwrap_or(""), out))
}

fn shadowsocks(payload: &str) -> Option<Value> {
    let (part, params) = payload.split_once('?').unwrap_or((payload, ""));
    if form_urlencoded::parse(params.as_bytes()).any(|(k, _)| k == "plugin") {
        return None;
    }
    let modern = part.contains('@');
    let decoded = if modern { part.to_owned() } else { b64(part)? };
    let (auth, location) = decoded.rsplit_once('@')?;
    let url = Url::parse(&format!("ss://{location}")).ok()?;
    if !matches!(url.path(), "" | "/") {
        return None;
    }
    let mut out = endpoint("shadowsocks", &decode(url.host_str()?)?, url.port()?)?;
    let mut auth = if modern {
        decode(auth)?
    } else {
        auth.to_owned()
    };
    if modern && !auth.contains(':') {
        auth = b64(&auth)?;
    }
    let (method, password) = auth.split_once(':')?;
    if password.is_empty()
        || !matches!(
            method,
            "aes-128-gcm"
                | "aes-192-gcm"
                | "aes-256-gcm"
                | "chacha20-ietf-poly1305"
                | "xchacha20-ietf-poly1305"
                | "2022-blake3-aes-128-gcm"
                | "2022-blake3-aes-256-gcm"
                | "2022-blake3-chacha20-poly1305"
        )
    {
        return None;
    }
    if method.starts_with("2022-") {
        let size = if method.contains("128") { 16 } else { 32 };
        for key in password.split(':') {
            let bytes = STANDARD.decode(key).ok()?;
            if bytes.len() != size || STANDARD.encode(&bytes) != key {
                return None;
            }
        }
        if method.contains("chacha20") && password.contains(':') {
            return None;
        }
    }
    out["method"] = json!(method);
    out["password"] = json!(field(password)?);
    Some(out)
}

fn link(line: &str) -> Option<Value> {
    if line.len() > MAX_LINK {
        return None;
    }
    let (uri, name) = line.split_once('#').unwrap_or((line, ""));
    let name = decode(name)?;
    let (protocol, payload) = uri.split_once("://")?;
    let scheme = protocol.to_ascii_lowercase();
    let kind = match scheme.as_str() {
        "vmess" => return vmess(payload),
        "ss" => return Some(server(&name, shadowsocks(payload)?)),
        "hy2" | "hysteria2" => "hysteria2",
        "vless" | "trojan" => scheme.as_str(),
        _ => return None,
    };
    let url = Url::parse(uri).ok()?;
    if url.username().is_empty() || !matches!(url.path(), "" | "/") {
        return None;
    }
    let mut q = Params::new();
    for (key, value) in url.query_pairs().into_owned() {
        if q.insert(key, value).is_some() {
            return None;
        }
    }
    let port = url
        .port()
        .unwrap_or(if kind == "hysteria2" { 443 } else { 0 });
    let mut out = endpoint(kind, &decode(url.host_str()?)?, port)?;
    let mut user = decode(url.username())?;
    let mode = param(
        &q,
        &["security"],
        if kind == "vless" { "none" } else { "tls" },
    );
    if kind == "vless" {
        if url.password().is_some() {
            return None;
        }
        vless(&mut out, &user, &q, mode)?;
    } else {
        if let Some(password) = url.password() {
            user.push(':');
            user.push_str(&decode(password)?);
        }
        out["password"] = json!(field(&user)?);
    }
    configure(&mut out, &q, mode)?;
    if out["transport"].get("authority").is_some() {
        // Only Xray supports this field. Skip an incompatible record rather
        // than passing an unknown field to sing-box and losing the whole list.
        crate::xray_out::outbound(&out).ok()??;
    }
    Some(server(&name, out))
}

fn only(v: &Value, fields: &[&str]) -> Option<()> {
    v.as_object()?
        .keys()
        .all(|k| fields.contains(&k.as_str()))
        .then_some(())
}

fn one(array: &Value) -> Option<&Value> {
    let [single] = array.as_array()?.as_slice() else {
        return None;
    };
    Some(single)
}

// Xray's Hysteria 2 client syntax has two version fields. Translate only
// equivalent sing-box options. Never import masquerade, files or extra peers.
fn hysteria_json(p: &Value) -> Option<Value> {
    let dst = &p["settings"];
    only(dst, &["version", "address", "port"])?;
    let stream = &p["streamSettings"];
    only(
        stream,
        &[
            "network",
            "security",
            "tlsSettings",
            "hysteriaSettings",
            "finalmask",
        ],
    )?;
    // sing-box manages its own QUIC timings and congestion. Recognize only
    // performance hints, never packet transforms or additional transports.
    if let Some(mask) = stream.get("finalmask") {
        only(mask, &["quicParams"])?;
        for (k, v) in mask["quicParams"].as_object()? {
            match k.as_str() {
                "debug" if v == false => (),
                "congestion" if matches!(v.as_str()?, "bbr" | "reno" | "brutal") => (),
                "bbrProfile"
                    if matches!(v.as_str()?, "conservative" | "standard" | "aggressive") =>
                {
                    ()
                }
                "maxIdleTimeout" if (4..=120).contains(&v.as_u64()?) => (),
                "keepAlivePeriod" if (2..=60).contains(&v.as_u64()?) => (),
                _ => return None,
            }
        }
    }
    let hy = &stream["hysteriaSettings"];
    only(hy, &["version", "auth"])?;
    if dst["version"] != 2
        || hy["version"] != 2
        || stream["network"] != "hysteria"
        || stream["security"] != "tls"
    {
        return None;
    }
    let auth = field(hy["auth"].as_str()?)?;
    if auth.is_empty() || auth.len() > MAX_LINK {
        return None;
    }
    let mut out = endpoint(
        "hysteria2",
        dst["address"].as_str()?,
        as_number(&dst["port"])?,
    )?;
    out["password"] = json!(auth);
    let mut q = Params::new();
    if let Some(tls) = stream.get("tlsSettings") {
        only(
            tls,
            &[
                "serverName",
                "allowInsecure",
                "alpn",
                "enableSessionResumption",
                "fingerprint",
            ],
        )?;
        if tls
            .get("enableSessionResumption")
            .is_some_and(|v| v != false)
        {
            return None;
        }
        // Browser ClientHello fingerprints are TCP hints, not QUIC options.
        if let Some(fp) = tls.get("fingerprint") {
            fingerprint(fp.as_str()?)?;
        }
        q = copy_params(
            tls,
            &[("serverName", "sni"), ("allowInsecure", "allowInsecure")],
        )?;
        if let Some(alpn) = tls.get("alpn") {
            if alpn != &json!([]) && alpn != &json!(["h3"]) {
                return None;
            }
            if alpn == &json!(["h3"]) {
                q.insert("alpn".into(), "h3".into());
            }
        }
    }
    configure(&mut out, &q, "tls")?;
    Some(out)
}

// A provider may ship several alternatives behind a balancer. Only the
// default outbound can be used, and only if a referenced balancer explicitly
// includes it via the first selector. Never follow a dialerProxy or a fallback
// to a direct route. Ordinary ambiguous multi-proxy profiles remain invalid.
fn balanced_default(profile: &Value) -> Option<&Value> {
    let outbounds = profile["outbounds"].as_array()?;
    let primary = outbounds.first()?;
    let tag = primary["tag"].as_str()?;
    if tag.is_empty() || outbounds.iter().filter(|o| o["tag"] == tag).count() != 1 {
        return None;
    }
    let routing = &profile["routing"];
    let mut matched = None;
    let used: std::collections::HashSet<_> = routing["rules"]
        .as_array()?
        .iter()
        .filter_map(|r| r["balancerTag"].as_str())
        .collect();
    if used.len() != 1 || used.contains("") {
        return None;
    }
    for b in routing["balancers"].as_array()? {
        if !used.contains(b["tag"].as_str()?) {
            continue;
        }
        let selector = b["selector"].as_array()?.first()?.as_str()?;
        if matched.is_some() || selector.is_empty() || !tag.starts_with(selector) {
            return None;
        }
        matched = Some(primary);
    }
    matched
}

// Extract just one unchained target. Discard external routes, DNS, listeners,
// logging paths and global settings. Unsupported chaining or TLS options reject
// the entire record so its security policy cannot silently change.
fn xray(profile: &Value) -> Option<Value> {
    let p = if profile["protocol"].is_string() {
        profile
    } else {
        let mut candidates = profile["outbounds"].as_array()?.iter().filter(|o| {
            !matches!(
                o["protocol"].as_str(),
                Some("freedom" | "blackhole" | "dns")
            )
        });
        let proxy = candidates.next()?;
        if candidates.next().is_some() {
            balanced_default(profile)?
        } else {
            proxy
        }
    };
    only(
        p,
        &[
            "protocol",
            "tag",
            "remarks",
            "settings",
            "streamSettings",
            "mux",
        ],
    )?;
    if !p["mux"].is_null() && p["mux"]["enabled"] != false {
        return None;
    }
    let title = profile["remarks"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| p["remarks"].as_str())
        .unwrap_or("");
    if p["protocol"] == "hysteria" {
        return Some(server(title, hysteria_json(p)?));
    }
    if p["protocol"] != "vless" {
        return None;
    }
    // Accept the old vnext form in subscriptions and the current flat
    // form. In both cases require one destination and one user.
    let settings = &p["settings"];
    let (target, user) = if settings.get("vnext").is_some() {
        only(settings, &["vnext"])?;
        let target = one(&settings["vnext"])?;
        only(target, &["address", "port", "users"])?;
        let user = one(&target["users"])?;
        only(
            user,
            &["id", "encryption", "flow", "email", "level", "security"],
        )?;
        (target, user)
    } else {
        only(
            settings,
            &[
                "address",
                "port",
                "id",
                "encryption",
                "flow",
                "email",
                "level",
                "security",
            ],
        )?;
        (settings, settings)
    };
    if !user["security"].is_null()
        && !matches!(user["security"].as_str(), Some("auto" | "none" | ""))
    {
        return None;
    }
    let stream = &p["streamSettings"];
    let mode = stream["security"].as_str()?;
    let transport = match (stream.get("network"), stream.get("method")) {
        (Some(t), None) | (None, Some(t)) => t.as_str()?,
        (None, None) => "tcp",
        _ => return None,
    };
    if !matches!(mode, "reality" | "tls") {
        return None;
    }
    let tls_key = format!("{mode}Settings");
    let mut q = copy_params(user, &[("encryption", "encryption"), ("flow", "flow")])?;
    match transport {
        "tcp" | "raw" => {
            only(
                stream,
                &[
                    "network",
                    "method",
                    "security",
                    &tls_key,
                    "tcpSettings",
                    "rawSettings",
                ],
            )?;
            for tcp in [&stream["tcpSettings"], &stream["rawSettings"]] {
                if tcp.is_null() {
                    continue;
                }
                only(tcp, &["header", "acceptProxyProtocol"])?;
                if !matches!(tcp["acceptProxyProtocol"], Value::Null | Value::Bool(false))
                    || (!tcp["header"].is_null() && tcp["header"]["type"] != "none")
                {
                    return None;
                }
            }
        }
        "xhttp" | "splithttp" => {
            let key = format!("{transport}Settings");
            only(stream, &["network", "method", "security", &tls_key, &key])?;
            if let Some(settings) = stream.get(&key) {
                // Xray accepts both flattened options and an "extra" object.
                // Do not mix them: the core would silently drop the outer options.
                let mut options = settings.as_object()?.clone();
                for k in ["path", "host", "mode"] {
                    options.remove(k);
                }
                let extra = match options.remove("extra") {
                    Some(_) if !options.is_empty() => return None,
                    Some(Value::String(raw)) => serde_json::from_str(&raw).ok()?,
                    Some(v) => v,
                    None => Value::Object(options),
                };
                if !extra.as_object()?.is_empty() {
                    q.insert("extra".into(), extra.to_string());
                }
                q.extend(copy_params(
                    settings,
                    &[("path", "path"), ("host", "host"), ("mode", "mode")],
                )?);
            }
        }
        _ => return None,
    }
    let tls = &stream[tls_key.as_str()];
    let mut keys = vec!["serverName", "fingerprint", "alpn", "allowInsecure"];
    if mode == "tls" && tls["enableSessionResumption"] == false {
        keys.push("enableSessionResumption");
    }
    if mode == "reality" {
        keys.extend(["publicKey", "password", "shortId", "spiderX", "show"]);
        if !tls["publicKey"].is_null()
            && !tls["password"].is_null()
            && tls["password"] != tls["publicKey"]
        {
            return None;
        }
    }
    // Xray defaults an omitted tlsSettings to an empty object. An explicit
    // value still has to be a valid object, as does required realitySettings.
    if mode == "reality" || stream.get(&tls_key).is_some() {
        only(tls, &keys)?;
    }
    q.extend(copy_params(
        tls,
        &[
            ("serverName", "sni"),
            ("fingerprint", "fp"),
            ("allowInsecure", "allowInsecure"),
            ("publicKey", "pbk"),
            ("password", "publicKey"),
            ("shortId", "sid"),
            ("spiderX", "spx"),
        ],
    )?);
    if !tls["alpn"].is_null() {
        let items: Option<Vec<_>> = tls["alpn"]
            .as_array()?
            .iter()
            .map(|v| field(v.as_str()?))
            .collect();
        q.insert("alpn".into(), items?.join(","));
    }
    q.insert("type".into(), transport.into());
    let mut out = endpoint(
        "vless",
        target["address"].as_str()?,
        as_number(&target["port"])?,
    )?;
    vless(&mut out, user["id"].as_str()?, &q, mode)?;
    configure(&mut out, &q, mode)?;
    crate::xray_out::outbound(&out).ok()??;
    Some(server(title, out))
}

pub fn parse(text: &str) -> Result<Value, String> {
    parse_body(text, false)
}
fn parse_body(text: &str, remote: bool) -> Result<Value, String> {
    if text.len() > MAX_BYTES {
        return Err("Ожидается текстовая подписка размером до 2 МБ.".into());
    }
    let clean = |s: &str| {
        s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
            .to_owned()
    };
    let mut body = clean(text);
    if !body.contains("://") && !body.starts_with(['{', '[']) {
        body.retain(|c| !c.is_whitespace());
        body = b64(&body).map(|s| clean(&s)).unwrap_or_default();
    }
    let mut servers = Vec::new();
    let mut skipped = 0usize;
    let mut notes = 0usize;
    let json_format = body.starts_with(['{', '[']);
    if json_format {
        let data: Value =
            serde_json::from_str(&body).map_err(|_| "Не удалось прочитать JSON подписки.")?;
        let items = match &data {
            Value::Array(v) => v.as_slice(),
            _ => std::slice::from_ref(&data),
        };
        if items.len() > 4096 {
            return Err("В подписке слишком много записей.".into());
        }
        for item in items {
            if notices::json(item, remote) {
                notes += 1;
                continue;
            }
            if servers.len() < MAX_SERVERS {
                if let Some(server) = xray(item) {
                    if notices::saved(&server, remote) {
                        notes += 1;
                    } else {
                        servers.push(server);
                    }
                    continue;
                }
            }
            skipped += 1;
        }
    } else {
        for line in body.split(['\r', '\n']).map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if notices::uri(line, remote) {
                notes += 1;
                continue;
            }
            if servers.len() < MAX_SERVERS {
                if let Some(server) = link(line) {
                    if notices::saved(&server, remote) {
                        notes += 1;
                    } else {
                        servers.push(server);
                    }
                    continue;
                }
            }
            skipped += 1;
        }
    }
    if servers.is_empty() {
        if notes > 0 {
            return Err("Провайдер прислал служебные сообщения без доступных серверов. Проверьте поддержку клиента и лимит устройств.".into());
        }
        if json_format {
            return Err("Нет совместимых профилей Xray. Поддерживаются VLESS TCP и XHTTP с REALITY или TLS, а также Hysteria 2.".into());
        }
        return Err("Поддерживаемых серверов нет. Нужны ссылки VLESS, VMess, Trojan, Shadowsocks или Hysteria 2, по одной в строке, либо список Base64.".into());
    }
    let mut group = json!({"servers":servers,"skipped":skipped});
    if notes > 0 {
        group["notes"] = json!(notes);
    }
    if json_format {
        group["extracted"] = json!(servers.len());
    }
    Ok(group)
}

// Only permit global unicast addresses, excluding reserved, testing and
// documentation ranges. In particular reject IPv4-mapped IPv6 literals.
pub(crate) fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a)
                && !(a == 0x2001 && (b <= 0x01ff || b == 0xdb8))
                && a != 0x2002
                && !(a == 0x3fff && b < 0x1000)
        }
    }
}

fn addresses(url: &Url, deadline: Instant) -> Option<Vec<SocketAddr>> {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.as_str().len() > MAX_LINK
    {
        return None;
    }
    let port = url.port_or_known_default()?;
    let addresses = match url.host()? {
        Host::Ipv4(ip) => vec![SocketAddr::new(ip.into(), port)],
        Host::Ipv6(ip) => vec![SocketAddr::new(ip.into(), port)],
        Host::Domain(name) => {
            let host = name.to_owned();
            let (send, recv) = std::sync::mpsc::channel();
            // The OS resolver can block beyond the HTTP deadline.
            std::thread::Builder::new()
                .spawn(move || {
                    let addrs = (host.as_str(), port)
                        .to_socket_addrs()
                        .ok()
                        .map(|v| v.collect::<Vec<_>>());
                    let _ = send.send(addrs);
                })
                .ok()?;
            recv.recv_timeout(deadline.checked_duration_since(Instant::now())?)
                .ok()??
        }
    };
    (!addresses.is_empty() && addresses.iter().all(|addr| public(addr.ip()))).then_some(addresses)
}

fn metadata(headers: &HeaderMap) -> (String, Value) {
    let raw = headers
        .get("profile-title")
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
        .unwrap_or("");
    let title = if raw
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("base64:"))
    {
        b64(&raw[7..]).unwrap_or_default()
    } else {
        raw.to_owned()
    };
    let mut usage = json!({"upload":0,"download":0,"total":0,"expire":0});
    let raw = headers
        .get("subscription-userinfo")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    for field in raw.split(';') {
        let Some((key, value)) = field.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        if usage.get(&key).is_none() || !value.bytes().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if let Ok(n) = value.parse::<u64>() {
            if n <= 9_007_199_254_740_991 && (key != "expire" || n <= 8_640_000_000_000) {
                usage[key.as_str()] = json!(n);
            }
        }
    }
    (label(&title), usage)
}

fn download(
    input: &str,
    deadline: Instant,
    device_headers: &HeaderMap,
) -> Option<(String, HeaderMap)> {
    if input.len() > MAX_LINK {
        return None;
    }
    let mut url = Url::parse(input).ok()?;
    let origin = url.origin();
    for _ in 0..=3 {
        // Registration is confined to the original HTTPS origin. Reject a
        // cross-origin redirect before DNS, even if it would redirect back.
        if !device_headers.is_empty() && url.origin() != origin {
            return None;
        }
        let checked = addresses(&url, deadline)?;
        // Pin precisely the addresses we validated without replacing the hostname
        // used for TLS and SNI. Re-validate every redirect under the same deadline.
        let client = Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(Policy::none())
            .resolve_to_addrs(url.host_str()?, &checked)
            .timeout(deadline.checked_duration_since(Instant::now())?)
            .build()
            .ok()?;
        let response = client
            .get(url.clone())
            .headers(device_headers.clone())
            .header(
                "User-Agent",
                concat!("SimpleVPN/", env!("CARGO_PKG_VERSION")),
            )
            .header("Accept-Encoding", "identity")
            .send()
            .ok()?;
        if device::limit(response.headers())
            || (response.status() != 200
                && device::enabled(response.headers(), "x-hwid-not-supported"))
        {
            return Some((String::new(), response.headers().clone()));
        }
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            url = url
                .join(response.headers().get("location")?.to_str().ok()?)
                .ok()?;
            continue;
        }
        if response.status() != 200
            || response
                .content_length()
                .is_some_and(|n| n > MAX_BYTES as u64)
        {
            return None;
        }
        let headers = response.headers().clone();
        let mut data = Vec::new();
        let mut body = response.take((MAX_BYTES + 1) as u64);
        let mut chunk = [0; 8192];
        loop {
            let n = body.read(&mut chunk).ok()?;
            if data.len() + n > MAX_BYTES || Instant::now() >= deadline {
                return None;
            }
            if n == 0 {
                break;
            }
            data.extend_from_slice(&chunk[..n]);
        }
        return Some((String::from_utf8(data).ok()?, headers));
    }
    None
}

pub fn fetch(url: &str, register: bool) -> Result<Value, String> {
    if url.len() > MAX_LINK {
        return Err("Слишком длинная ссылка.".into());
    }
    let parsed = Url::parse(url).map_err(|_| "Проверьте ссылку подписки.")?;
    let request_headers = device::headers(&parsed, register)
        .ok_or("Не удалось получить ID этого ПК для провайдера.")?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let (body, headers) = download(url, deadline, &request_headers).ok_or_else(|| {
        if Instant::now() >= deadline {
            "Время ожидания подписки истекло."
        } else {
            "Не удалось получить подписку. Проверьте публичную HTTPS-ссылку и доступ к сети. Допустимый размер файла до 2 МБ."
        }
    })?;
    parse_response(&body, &headers)
}

fn parse_response(body: &str, headers: &HeaderMap) -> Result<Value, String> {
    if device::limit(headers) {
        return Err(
            "Достигнут лимит устройств. Управление устройствами доступно у провайдера.".into(),
        );
    }
    let missing = device::enabled(headers, "x-hwid-not-supported");
    let mut group = match parse_body(body, true) {
        Err(_) if missing => {
            return Err(
                "Провайдер требует идентификатор устройства. Проверьте настройки подписки.".into(),
            )
        }
        result => result?,
    };
    group["deviceRequired"] = json!(missing);
    group["deviceLimitActive"] = json!(device::enabled(headers, "x-hwid-active"));
    group["received"] = json!(group["servers"].as_array().unwrap().len());
    let (name, usage) = metadata(headers);
    group["title"] = json!(name);
    group["usage"] = usage;
    Ok(group)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xray_out::outbound;
    const ID: &str = "bf000d23-0752-40b4-affe-68f7707a9661";
    const KEY: &str = "jNXHt1yRo0vDuchQlIP6Z0ZvjT3KtzVI-T4E7RoLJS0";
    fn vless_link() -> String {
        format!("vless://{ID}@example.org:443")
    }
    fn reality() -> String {
        format!("{}?security=reality&flow=xtls-rprx-vision&sni=example.net&pbk={KEY}&sid=0123#%F0%9F%87%B1%F0%9F%87%BB%20Latvia",vless_link())
    }
    fn vmess_link() -> String {
        let record = json!({"id":ID,"ps":"Стокгольм","add":"example.org","port":"443","net":"ws",
            "type":"none","tls":"tls","host":"example.net","path":"/app?ed=2048","aid":"0",
            "detour":"direct","tag":"vpn","certificate_path":"secret"});
        format!("vmess://{}", STANDARD_NO_PAD.encode(record.to_string()))
    }

    #[test]
    fn normalize_only_recognized_uuid_fields() {
        let upper = ID.to_ascii_uppercase();
        let compact = upper.replace('-', "");
        assert_eq!(id(&compact).as_deref(), Some(ID));
        let mut saved = json!([{"servers":[
            {"outbound":{"type":"vmess","uuid":compact}},
            {"outbound":{"type":"vless","uuid":"Custom-Id"}},
            {"outbound":{"type":"trojan","password":upper}},
            {"outbound":{"type":"other","uuid":upper}}
        ]}]);
        let mut expected = saved.clone();
        expected[0]["servers"][0]["outbound"]["uuid"] = json!(ID);
        normalize_saved_uuids(saved.as_array_mut().unwrap());
        assert_eq!(saved, expected);
    }

    #[test]
    fn vless_reality_converts_to_sing_box() {
        assert_eq!(
            parse(&reality()).unwrap(),
            json!({
                "servers":[{"name":"🇱🇻 Latvia","outbound":{
                    "type":"vless","server":"example.org","server_port":443,"uuid":ID,"flow":"xtls-rprx-vision",
                    "tls":{"enabled":true,"server_name":"example.net",
                        "reality":{"enabled":true,"public_key":KEY,"short_id":"0123"},
                        "utls":{"enabled":true,"fingerprint":"chrome"}}
                }}],"skipped":0
            })
        );
    }

    #[test]
    fn xray_accepts_saved_profiles_and_preserves_protocol_settings() {
        let out = link(&reality()).unwrap()["outbound"].take();
        assert_eq!(
            out,
            link(&reality().replace("&sid=", "&spx=%2F&sid=")).unwrap()["outbound"]
        );
        assert_eq!(
            outbound(&out).unwrap().unwrap(),
            json!({
                "protocol":"vless",
                "settings":{"address":"example.org","port":443,"id":ID,"encryption":"none","flow":"xtls-rprx-vision"},
                "streamSettings":{"network":"tcp","security":"reality","realitySettings":{
                    "serverName":"example.net","password":KEY,"shortId":"0123","fingerprint":"chrome","spiderX":"/"}}
            })
        );
        let mut vmess = link(&vmess_link()).unwrap()["outbound"].take();
        let v = outbound(&vmess).unwrap().unwrap();
        assert_eq!(
            v["streamSettings"]["wsSettings"],
            json!({"host":"example.net","path":"/app?ed=2048"})
        );
        assert_eq!(v["settings"]["security"], "auto");
        vmess["alter_id"] = json!(12);
        assert_eq!(outbound(&vmess).unwrap(), None);
        for uri in [
            format!("{}?type=h2&security=tls", vless_link()),
            vless_link(),
            "ss://aes-128-gcm:password@example.org:443".to_owned(),
            "hy2://password@example.org".to_owned(),
        ] {
            assert_eq!(outbound(&link(&uri).unwrap()["outbound"]).unwrap(), None);
        }
    }

    #[test]
    fn xhttp_uri_legacy_and_flat_json_are_equivalent() {
        let uri=format!("{}?type=xhttp&mode=stream-up&security=reality&sni=example.net&pbk={KEY}&sid=0123&spx=%2Findex&path=%2Fapp&host=example.net",vless_link());
        let out = link(&uri).unwrap()["outbound"].take();
        let expected = json!({"host":"example.net","mode":"stream-up","path":"/app"});
        assert_eq!(out["transport"]["type"], "xhttp");
        let mut v = outbound(&out).unwrap().unwrap();
        assert_eq!(v["streamSettings"]["xhttpSettings"], expected);
        assert_eq!(v["streamSettings"]["realitySettings"]["spiderX"], "/index");
        assert_eq!(xray(&v).unwrap()["outbound"], out);
        v["settings"] = json!({"vnext":[{"address":"example.org","port":443,
              "users":[{"id":ID,"encryption":"none"}]}]});
        assert_eq!(xray(&v).unwrap()["outbound"], out);
        for change in [
            "&extra=%7B%22headers%22%3A%5B%5D%7D",
            "&host=user@host",
            "&allowInsecure=true",
            "&spx=%2F%3Fc%3D999",
            "&path=file%3A%2F%2Fprivate",
            "&path=%2Fbad%25",
            "&path=%2F%2Fother.net",
            "&mode=wrong",
            "&flow=xtls-rprx-vision",
            "&spx=%2Fhello%0D%0A",
            "&downloadSettings=bad",
        ] {
            assert!(link(&format!("{uri}{change}")).is_none(), "{change}");
        }
        for key in ["downloadSettings", "extra", "sockopt", "headers"] {
            let mut profile = v.clone();
            profile["streamSettings"]["xhttpSettings"][key] = json!({"server":"external.example"});
            assert!(xray(&profile).is_none());
        }
        let mut modified = out;
        modified["transport"]["extra"] = json!({"downloadSettings":{}});
        assert!(outbound(&modified).is_err());
        modified["transport"]
            .as_object_mut()
            .unwrap()
            .remove("extra");
        modified["tls"]["certificate_path"] = json!("foreign");
        modified["detour"] = json!("direct");
        let safe = outbound(&modified).unwrap().unwrap();
        assert_eq!(safe["streamSettings"], v["streamSettings"]);
        assert!(safe.get("detour").is_none());
        modified["tls"]["insecure"] = json!(true);
        assert!(outbound(&modified).is_err());
    }

    #[test]
    fn grpc_authority_survives_import_and_remains_distinct_from_sni() {
        let link = format!(
            "{}?type=grpc&security=tls&sni=front.example&serviceName=api",
            vless_link()
        );
        for (encoded, expected) in [
            ("backend.example", "backend.example"),
            ("backend.example%3A8443", "backend.example:8443"),
            ("%5B2001%3Adb8%3A%3A1%5D%3A443", "[2001:db8::1]:443"),
        ] {
            let group = parse(&format!("{link}&authority={encoded}")).unwrap();
            assert_eq!(group["skipped"], 0);
            let saved = &group["servers"][0]["outbound"];
            assert_eq!(saved["transport"]["authority"], expected);
            let x = outbound(saved).unwrap().unwrap();
            assert_eq!(x["settings"]["address"], "example.org");
            let stream = &x["streamSettings"];
            assert_eq!(stream["tlsSettings"]["serverName"], "front.example");
            assert_eq!(
                stream["grpcSettings"],
                json!({"authority":expected, "serviceName":"api"})
            );
        }
        let mut plain = parse(&link).unwrap()["servers"][0]["outbound"].take();
        let x = outbound(&plain).unwrap().unwrap();
        assert_eq!(
            x["streamSettings"]["grpcSettings"],
            json!({"serviceName":"api"})
        );
        for invalid in [
            "user@host",
            "bad%0d%0aheader",
            "bad%20host",
            "host%2Fpath",
            "host:0",
            "host:65536",
            "host:",
            "host%3Fquery",
        ] {
            assert!(parse(&format!("{link}&authority={invalid}")).is_err());
            plain["transport"]["authority"] = json!(decode(invalid).unwrap());
            assert!(outbound(&plain).is_err());
        }
        let unsupported = format!("{}?type=grpc&authority=backend.example", vless_link());
        let group = parse(&format!("{unsupported}\n{link}")).unwrap();
        assert_eq!(group["skipped"], 1);
        assert_eq!(group["servers"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn xray_omitted_tls_settings_use_defaults_without_weakening_validation() {
        let mut p = json!({"protocol":"vless",
            "settings":{"address":"example.org","port":443,"id":ID,"encryption":"none"},
            "streamSettings":{"security":"tls","network":"tcp"}});
        let omitted = parse(&p.to_string()).unwrap();
        let normalized = &omitted["servers"][0]["outbound"];
        assert_eq!(normalized["tls"], json!({"enabled":true}));
        let x = outbound(normalized).unwrap().unwrap();
        assert_eq!(x["streamSettings"]["security"], "tls");
        assert_eq!(
            x["streamSettings"]["tlsSettings"],
            json!({"serverName":"example.org"})
        );
        p["streamSettings"]["tlsSettings"] = json!({});
        assert_eq!(omitted, parse(&p.to_string()).unwrap());
        for invalid in [
            Value::Null,
            json!(false),
            json!([]),
            json!({"allowInsecure":true}),
            json!({"certificates":[]}),
        ] {
            p["streamSettings"]["tlsSettings"] = invalid;
            assert!(parse(&p.to_string()).is_err());
        }
        p["streamSettings"] = json!({"network":"tcp","security":"reality"});
        assert!(parse(&p.to_string()).is_err());
    }

    fn packet_uri() -> String {
        let options = json!({
            "xmux":{"maxConnections":"8-8","hKeepAlivePeriod":30,"hMaxRequestTimes":"300-600","hMaxReusableSecs":"900-1800"},
            "headers":{"Pragma":"no-cache","Cache-Control":"no-cache"},
            "noGRPCHeader":true,"sessionIDPlacement":"query","sessionIDKey":"session",
            "seqPlacement":"query","seqKey":"sequence","uplinkChunkSize":2048,
            "uplinkDataPlacement":"header","uplinkDataKey":"X-Payload","uplinkHTTPMethod":"GET",
            "scMaxEachPostBytes":2048,"scMaxBufferedPosts":200,"scMinPostsIntervalMs":"1-2","serverMaxHeaderBytes":65536});
        let mut u=Url::parse(&format!("{}?security=tls&type=xhttp&mode=packet-up&path=%2Fapp&host=edge.example&sni=example.org&fp=firefox&alpn=h2,http%2F1.1",vless_link())).unwrap();
        u.query_pairs_mut()
            .append_pair("extra", &options.to_string());
        u.to_string()
    }

    fn hy_json() -> Value {
        json!({"tag":"secondary","protocol":"hysteria","settings":{"version":2,"address":"hy.example","port":443},
          "streamSettings":{"network":"hysteria","security":"tls","hysteriaSettings":{"version":2,"auth":"test"},
            "tlsSettings":{"serverName":"hy.example","enableSessionResumption":false,"fingerprint":"firefox","alpn":["h3"]},
            "finalmask":{"quicParams":{"debug":false,"congestion":"brutal","keepAlivePeriod":60}}}})
    }

    #[test]
    fn twenty_nodes_from_base64_and_xray_including_balanced_profiles() {
        let mut links = vec![];
        let mut profiles = vec![];
        for i in 0..17 {
            let uri = reality().replace("example.org", &format!("node{i}.example.org"));
            let mut primary = outbound(&link(&uri).unwrap()["outbound"]).unwrap().unwrap();
            primary["tag"] = json!("first");
            let mut chain = primary.clone();
            chain["tag"] = json!("chained");
            chain["streamSettings"]["sockopt"] = json!({"dialerProxy":"secondary"});
            profiles.push(if i==16 {primary} else {json!({
                "outbounds":[primary,hy_json(),chain,{"protocol":"freedom"}],
                "routing":{"rules":[{"balancerTag":"bal"}],"balancers":[{"tag":"bal","selector":["first","secondary","chained"]}]}
            })});
            links.push(uri);
        }
        for i in 0..2 {
            links.push(format!(
                "hy2://test@hy{i}.example:443?sni=hy.example&alpn=h3"
            ));
            let mut h = hy_json();
            h["settings"]["address"] = json!(format!("hy{i}.example"));
            profiles.push(h);
        }
        links.push(packet_uri());
        let mut packet = outbound(&link(&packet_uri()).unwrap()["outbound"])
            .unwrap()
            .unwrap();
        packet["streamSettings"]["tlsSettings"]["enableSessionResumption"] = json!(false);
        profiles.push(packet.clone());
        let a = parse_response(&STANDARD.encode(links.join("\n")), &HeaderMap::new()).unwrap();
        let b = parse_response(&json!(profiles).to_string(), &HeaderMap::new()).unwrap();
        assert_eq!(a["servers"].as_array().unwrap().len(), 20);
        assert_eq!(b["extracted"], 20);
        for i in 0..20 {
            assert_eq!(a["servers"][i]["outbound"], b["servers"][i]["outbound"]);
        }
        let extra = packet["streamSettings"]["xhttpSettings"]["extra"].clone();
        assert_eq!(extra["uplinkHTTPMethod"], "GET");
        assert_eq!(extra["xmux"]["maxConnections"], "8-8");
        let mut flat = packet.clone();
        let settings = flat["streamSettings"]["xhttpSettings"]
            .as_object_mut()
            .unwrap();
        settings.remove("extra");
        settings.extend(extra.as_object().unwrap().clone());
        assert_eq!(xray(&flat), xray(&packet));
        for change in [
            json!({"sockopt":{}}),
            json!({"downloadSettings":{"address":"other.example"}}),
            json!({"headers":{"Host":"other.example"}}),
        ] {
            packet["streamSettings"]["xhttpSettings"]["extra"] = change;
            assert!(xray(&packet).is_none());
        }
        let mut chain = profiles[0].clone();
        chain["outbounds"][0]["streamSettings"]["sockopt"] = json!({"dialerProxy":"secondary"});
        assert!(xray(&chain).is_none());
        let mut ambiguous = profiles[0].clone();
        ambiguous["routing"]["balancers"][0]["selector"] = json!(["secondary"]);
        assert!(xray(&ambiguous).is_none());
        let mut bad = hy_json();
        bad["streamSettings"]["tlsSettings"]["allowInsecure"] = json!(true);
        assert!(xray(&bad).is_none());
        let mut bad = hy_json();
        bad["streamSettings"]["hysteriaSettings"]["masquerade"] = json!({"type":"file"});
        assert!(xray(&bad).is_none());
    }

    #[test]
    fn notices_never_reach_the_server_list_or_replace_it_with_empty_data() {
        let real = [
            "trojan://fake@a.example:443",
            "trojan://fake@b.example:443",
            "trojan://fake@c.example:443",
        ];
        let info = [
            "trojan://fake@a.example:443#Скачайте%20актуальный%20клиент",
            "trojan://fake@b.example:443#Приложение%20не%20поддерживается",
            "trojan://fake@127.0.0.1:443#Help",
        ];
        let mut headers = HeaderMap::new();
        let body = STANDARD.encode([real.join("\n"), info.join("\n")].join("\n"));
        let g = parse_response(&body, &headers).unwrap();
        assert_eq!(g["servers"].as_array().unwrap().len(), 3);
        assert_eq!(g["notes"], 3);
        assert_eq!(g["skipped"], 0);
        let err = parse_response(&info.join("\n"), &headers).unwrap_err();
        assert!(!err.contains("fake"));
        let mut h = hy_json();
        h["remarks"] = json!("Приложение не поддерживается");
        let g = parse_response(&json!([h, hy_json()]).to_string(), &headers).unwrap();
        assert_eq!(g["notes"], 1);
        assert_eq!(g["extracted"], 1);
        headers.insert("x-hwid-not-supported", "true".parse().unwrap());
        assert_eq!(
            parse_response(&body, &headers).unwrap()["deviceRequired"],
            true
        );
        headers.insert("x-hwid-limit", "true".parse().unwrap());
        assert!(parse_response(&body, &headers)
            .unwrap_err()
            .contains("лимит"));
    }

    #[test]
    fn xray_validates_generated_outbounds() {
        let Some(binary) = std::env::var_os("XRAY") else {
            return;
        };
        let links = [
            reality(),
            packet_uri(),
            vmess_link(),
            "trojan://password@example.org:443".to_owned(),
            "trojan://password@example.org:443?type=grpc&serviceName=tunnel&sni=example.net"
                .to_owned(),
            format!("{}?type=grpc&security=tls&sni=front.example&serviceName=api&authority=backend.example%3A8443", vless_link()),
            format!("{}?security=tls", vless_link()),
            format!("{}?type=httpupgrade&security=tls", vless_link()),
            format!("{}?type=ws&security=tls&fp=firefox", vless_link()),
            format!(
                "{}?type=xhttp&security=tls&mode=packet-up&alpn=h2",
                vless_link()
            ),
            format!(
                "{}?type=xhttp&security=reality&pbk={KEY}&sni=example.net&spx=%2Findex",
                vless_link()
            ),
            format!("vless://{ID}@127.0.0.1:1234"),
        ];
        let outbounds: Vec<_> = links
            .iter()
            .enumerate()
            .map(|(i, link)| {
                let mut out = outbound(&parse(link).unwrap()["servers"][0]["outbound"])
                    .unwrap()
                    .unwrap();
                out["tag"] = json!(format!("test-{i}"));
                out
            })
            .collect();
        let mut child = std::process::Command::new(binary)
            .args(["run", "-test", "-config", "stdin:"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        serde_json::to_writer(child.stdin.take().unwrap(), &json!({"outbounds":outbounds}))
            .unwrap();
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn mixed_base64_list_and_allowed_fields() {
        let text=[
            "# title",
            &vmess_link(),
            &format!("{}?type=xhttp",vless_link()),
            "malformed",
            "trojan://p%40ss%3Aword@[2001:db8::1]:443?type=grpc&serviceName=tunnel&sni=example.com#Test",
            "hy2://user:pass@example.com?obfs=salamander&obfs-password=secret",
        ].join("\r\n");
        let wrapped = STANDARD
            .encode(text)
            .as_bytes()
            .chunks(76)
            .map(|p| std::str::from_utf8(p).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        let result = parse(&wrapped).unwrap();
        assert_eq!(result["skipped"], 2);
        let servers = result["servers"].as_array().unwrap();
        assert_eq!(servers.len(), 3);
        assert_eq!(
            servers[0],
            json!({"name":"Стокгольм","outbound":{
                "type":"vmess","server":"example.org","server_port":443,"uuid":ID,"security":"auto","alter_id":0,
                "tls":{"enabled":true,"server_name":"example.net"},
                "transport":{"type":"ws","path":"/app","headers":{"Host":"example.net"},
                    "max_early_data":2048,"early_data_header_name":"Sec-WebSocket-Protocol"}
            }})
        );
        assert_eq!(servers[1]["outbound"]["password"], "p@ss:word");
        assert_eq!(servers[1]["outbound"]["server"], "2001:db8::1");
        assert_eq!(
            servers[1]["outbound"]["transport"],
            json!({"type":"grpc","service_name":"tunnel"})
        );
        assert_eq!(servers[2]["outbound"]["password"], "user:pass");
        assert_eq!(servers[2]["outbound"]["server_port"], 443);
        assert_eq!(servers[2]["outbound"]["obfs"]["type"], "salamander");
    }

    #[test]
    fn shadowsocks_preserves_sip002_and_legacy_passwords() {
        let modern = format!(
            "ss://{}@example.com:8388#Test",
            STANDARD.encode("aes-128-gcm:x:y")
        );
        let legacy = format!(
            "ss://{}#Test",
            STANDARD.encode("aes-128-gcm:x:y@example.com:8388")
        );
        let result = parse(&modern).unwrap();
        assert_eq!(result, parse(&legacy).unwrap());
        assert_eq!(result["servers"][0]["outbound"]["password"], "x:y");
        assert!(parse(&modern.replace("#Test", "/?plugin=command")).is_err());
        let password = STANDARD.encode([1; 16]);
        assert!(parse(&format!(
            "ss://2022-blake3-aes-128-gcm:{password}@example.org:9999"
        ))
        .is_ok());
        assert!(parse("ss://2022-blake3-aes-128-gcm:short@example.org:9999").is_err());
    }

    #[test]
    fn xray_rejects_chains_and_external_settings() {
        let profile = json!({
            "remarks":"🇱🇻 Latvia","log":{"access":"some-path"},"dns":{"servers":["malicious.example"]},
            "inbounds":[{"listen":"0.0.0.0","protocol":"socks"}],
            "outbounds":[{"protocol":"vless","tag":"proxy","mux":{"enabled":false},
                "settings":{"vnext":[{"address":"example.org","port":443,
                  "users":[{"id":ID,"flow":"xtls-rprx-vision","encryption":"none"}]}]},
                "streamSettings":{"network":"tcp","security":"reality","tcpSettings":{"header":{"type":"none"}},
                    "realitySettings":{"fingerprint":"chrome","publicKey":KEY,"serverName":"example.net","shortId":"0123"}}
            },{"tag":"direct","protocol":"freedom"}]
        });
        let mut tls = profile.clone();
        tls["outbounds"][0]["streamSettings"] = json!({"network":"raw","security":"tls","tlsSettings":{
            "serverName":"example.net","alpn":["h2","http/1.1"]}});
        let mut items = vec![profile.clone(), tls];
        for (ptr, value) in [
            ("/mux/enabled", json!(true)),
            ("/streamSettings/network", json!("xhttp")),
            (
                "/streamSettings/realitySettings",
                json!({"allowInsecure":true}),
            ),
            ("/settings/vnext/0/users/0/encryption", json!("unknown")),
            ("/settings/vnext/0/users/0/flow", json!("unknown")),
        ] {
            let mut item = profile.clone();
            *item["outbounds"][0].pointer_mut(ptr).unwrap() = value;
            items.push(item);
        }
        let mut chained = profile.clone();
        chained["outbounds"][0]["proxySettings"] = json!({"tag":"other"});
        items.push(chained);
        let mut mixed = profile.clone();
        mixed["outbounds"][1] = profile["outbounds"][0].clone();
        items.push(mixed);
        let output = parse(&STANDARD.encode(serde_json::to_string(&items).unwrap())).unwrap();
        assert_eq!(output["extracted"], 2);
        assert_eq!(output["skipped"], items.len() - 2);
        assert_eq!(
            output["servers"][0],
            parse(&reality()).unwrap()["servers"][0]
        );
        assert_eq!(
            output["servers"][1]["outbound"]["tls"],
            json!({"enabled":true,"server_name":"example.net","alpn":["h2","http/1.1"]})
        );
    }

    #[test]
    fn limits_and_invalid_profiles_redact_sensitive_data() {
        let base = vless_link();
        for bad in [
            "vmess://wrong".to_owned(),
            "vless://secret@example.com:0".to_owned(),
            format!("{base}?type=kcp"),
            format!("{base}?security=tls&allowInsecure=true"),
            format!("{base}?type=ws&host=%0D%0A"),
            reality().replace(KEY, "invalid"),
            reality().replace("0123", "123"),
            format!("{base}?security=unknown"),
            "trojan://xx@bad%2Fhost:33".to_owned(),
            "x".repeat(MAX_BYTES + 1),
        ] {
            let err = parse(&bad).unwrap_err();
            assert!(!err.contains("secret") && !err.contains('@') && !err.contains(":33"));
        }
        let result = parse(&vec![base; 257].join("\n")).unwrap();
        assert_eq!(result["servers"].as_array().unwrap().len(), 256);
        assert_eq!(result["skipped"], 1);
    }

    #[test]
    fn subscription_metadata() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "profile-title",
            format!("base64:{}", STANDARD.encode("Серверы"))
                .parse()
                .unwrap(),
        );
        headers.insert(
            "subscription-userinfo",
            "upload=8; download=22; total=1000; expire=1795000000; bogus=1"
                .parse()
                .unwrap(),
        );
        assert_eq!(
            metadata(&headers),
            (
                "Серверы".to_owned(),
                json!({"upload":8,"download":22,"total":1000,"expire":1795000000})
            )
        );
    }

    #[test]
    fn subscriptions_avoid_private_and_reserved_destinations() {
        for location in [
            "http://example.org",
            "https://user:pass@example.org",
            "https://[::1]",
            "https://0x7f000001",
            "https://192.168.3.5",
            "https://[::ffff:127.0.0.1]",
            "https://169.254.169.254",
        ] {
            let err = fetch(&format!("{location}/secret"), false).unwrap_err();
            assert!(!err.contains("secret") && !err.contains("pass"));
        }
        for address in [
            "100.127.255.255",
            "198.18.0.0",
            "203.0.113.1",
            "ff02::1",
            "2002::1",
            "2001:db8::1",
            "3fff:123::",
        ] {
            assert!(!public(address.parse().unwrap()), "{address}");
        }
        for address in ["1.1.1.1", "2001:4860:4860::8888", "2606:4700:4700::1111"] {
            assert!(public(address.parse().unwrap()), "{address}");
        }
    }

    #[test]
    fn sing_box_validates_every_supported_outbound() {
        let Some(binary) = std::env::var_os("SING_BOX") else {
            return;
        };
        let links = [
            reality(),
            vmess_link(),
            "ss://aes-128-gcm:password@example.org:443".to_owned(),
            "hy2://password@example.org".to_owned(),
            "trojan://password@example.org:443".to_owned(),
            format!("{}?type=httpupgrade&security=tls", vless_link()),
            format!("{}?type=h2&host=example.com&path=%2F", vless_link()),
            format!("{}?type=ws&security=tls", vless_link()),
        ];
        let outbounds: Vec<_> = links
            .iter()
            .enumerate()
            .map(|(i, link)| {
                let mut out = parse(link).unwrap()["servers"][0]["outbound"].take();
                out["tag"] = json!(format!("test-{i}"));
                out
            })
            .collect();
        let mut child = std::process::Command::new(binary)
            .args(["check", "-c", "stdin"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        serde_json::to_writer(child.stdin.take().unwrap(), &json!({"outbounds":outbounds}))
            .unwrap();
        assert!(child.wait().unwrap().success());
    }
}
