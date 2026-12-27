//! Resolve only the VPN endpoints, once per engine launch. Use the same
//! addresses for sing-box bootstrap and the temporary WFP exceptions. The
//! protected and direct DNS transports remain separate from endpoint pins.
use crate::profiles;
use reqwest::{blocking::Client, redirect::Policy};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc, OnceLock,
};
use std::time::{Duration, Instant};

const A: u64 = 1;
const AAAA: u64 = 28;
const LIMIT: usize = 256;
const TIMEOUT: Duration = Duration::from_secs(8);
const REQUEST: Duration = Duration::from_secs(2);
const MAX_RESPONSE: usize = 64 * 1024;
const INVALID: &str = "Не удалось подготовить безопасную маршрутизацию VPN.";
const CANCELLED: &str = "Подготовка VPN отменена.";
const UNAVAILABLE: &str =
    "Нет доступных публичных адресов серверов VPN. Проверьте подключение и подписку.";

type Pins = BTreeMap<String, BTreeSet<IpAddr>>;

fn domain(raw: &str) -> Option<String> {
    let name = profiles::host(raw)?;
    // Only canonical DNS names from the importer, never Windows search
    // suffixes, local names or alternative encodings of numeric addresses.
    if !name.eq_ignore_ascii_case(raw.strip_suffix('.').unwrap_or(raw))
        || name.parse::<IpAddr>().is_ok()
        || !name.contains('.')
        || [
            ".local",
            ".localhost",
            ".localdomain",
            ".home.arpa",
            ".internal",
            ".onion",
            ".invalid",
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix))
        || name == "home.arpa"
    {
        return None;
    }
    Some(name)
}

// Follow only aliases in this answer. Do not query arbitrary additional
// names or grant access to unrelated addresses in the answer set.
fn answer(reply: &Value, name: &str, kind: u64) -> Option<IpAddr> {
    let questions = reply["Question"].as_array()?;
    if reply["Status"] != 0
        || reply["TC"] != false
        || questions.len() != 1
        || questions[0]["type"] != kind
        || domain(questions[0]["name"].as_str()?)? != name
    {
        return None;
    }
    let records = reply["Answer"].as_array()?;
    if records.len() > 128 {
        return None;
    }
    let mut owner = name.to_owned();
    for _ in 0..=8 {
        let mut alias = None;
        for record in records {
            let raw = record["name"].as_str()?;
            if !owner.eq_ignore_ascii_case(raw.strip_suffix('.').unwrap_or(raw)) {
                continue;
            }
            if record["type"] == 5 {
                alias = domain(record["data"].as_str()?);
            } else if record["type"] == kind {
                let ip: IpAddr = record["data"].as_str()?.parse().ok()?;
                if ip.is_ipv4() == (kind == A) && profiles::public(ip) {
                    return Some(ip);
                }
            }
        }
        owner = alias?;
    }
    None
}

fn client() -> Option<Client> {
    let builder = Client::builder();
    // Only the pinned resolver needs this binding. In particular, never
    // attach it to the subscription, website or latency-test HTTP clients.
    #[cfg(windows)]
    let builder = builder.local_address(super::wfp::bootstrap_source());
    builder
        .https_only(true)
        .no_proxy()
        .redirect(Policy::none())
        .resolve("cloudflare-dns.com", SocketAddr::from(([1, 1, 1, 1], 443)))
        .timeout(REQUEST)
        .build()
        .ok()
}

fn query(client: &Client, name: &str, kind: u64, remaining: Duration) -> Option<IpAddr> {
    let deadline = Instant::now() + remaining.min(REQUEST);
    let mut response = client
        .get("https://cloudflare-dns.com/dns-query")
        .query(&[
            ("name", name),
            ("type", if kind == A { "A" } else { "AAAA" }),
        ])
        .header("Accept", "application/dns-json")
        .header("Accept-Encoding", "identity")
        .timeout(remaining.min(REQUEST))
        .send()
        .ok()?;
    if response.status() != 200
        || response
            .content_length()
            .is_some_and(|n| n > MAX_RESPONSE as u64)
    {
        return None;
    }
    // reqwest's blocking Read timeout applies separately to each read.
    // Reject a response that trickles bytes past the request's deadline.
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let n = response.read(&mut chunk).ok()?;
        if bytes.len() + n > MAX_RESPONSE || Instant::now() >= deadline {
            return None;
        }
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    answer(&serde_json::from_slice(&bytes).ok()?, name, kind)
}

fn resolve(
    names: &[String],
    cancelled: &impl Fn() -> bool,
    lookup: &(impl Fn(&str, u64, Duration) -> Option<IpAddr> + Sync),
) -> Result<Pins, String> {
    let deadline = Instant::now() + TIMEOUT;
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    // Keep cancellation on the caller's thread. The WFP bootstrap permission
    // must not be released until every in-flight HTTPS request has ended.
    std::thread::scope(|scope| {
        let (send, receive) = mpsc::channel();
        for _ in 0..(names.len() * 2).min(6) {
            let (send, stop, next) = (send.clone(), &stop, &next);
            let worker = move || {
                while !stop.load(Ordering::Acquire) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(name) = names.get(i / 2) else { break };
                    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                        break;
                    };
                    let kind = [A, AAAA][i % 2];
                    if let Some(ip) = lookup(name, kind, remaining) {
                        if profiles::public(ip) && ip.is_ipv4() == (kind == A) {
                            let _ = send.send((name, ip));
                        }
                    }
                }
            };
            // Fewer workers still drain the same queue. Even if none can
            // start, literal-address endpoints can continue to work.
            if std::thread::Builder::new()
                .spawn_scoped(scope, worker)
                .is_err()
            {
                break;
            }
        }
        drop(send);
        let mut pins = Pins::new();
        loop {
            if cancelled() {
                stop.store(true, Ordering::Release);
                return Err(CANCELLED.into());
            }
            match receive.recv_timeout(Duration::from_millis(100)) {
                Ok((name, ip)) => {
                    pins.entry(name.clone()).or_default().insert(ip);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(pins),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        }
    })
}

pub(super) fn prepare(
    sing: &mut Value,
    cancelled: &impl Fn() -> bool,
) -> Result<BTreeSet<SocketAddr>, String> {
    let dns = OnceLock::new();
    prepare_with(sing, cancelled, &|name, kind, remaining| {
        query(dns.get_or_init(client).as_ref()?, name, kind, remaining)
    })
}

fn prepare_with(
    sing: &mut Value,
    cancelled: &impl Fn() -> bool,
    lookup: &(impl Fn(&str, u64, Duration) -> Option<IpAddr> + Sync),
) -> Result<BTreeSet<SocketAddr>, String> {
    if cancelled() {
        return Err(CANCELLED.into());
    }
    let servers = sing["dns"]["servers"].as_array().ok_or(INVALID)?;
    let probe = sing["inbounds"].as_array().ok_or(INVALID)?.is_empty();
    let split_dns = matches!(servers.len(), 3 | 4)
        && servers[2]["tag"] == "bypass-dns"
        && servers[2]["type"] == "https"
        && servers[2]["server"] == "1.1.1.1"
        && (servers.len() == 3
            || (servers[3]["tag"] == "site-ip" && servers[3]["type"] == "fakeip"))
        && sing["outbounds"].as_array().is_some_and(|outs| {
            outs.iter()
                .any(|out| out["tag"] == "direct" && out["domain_resolver"] == "bypass-dns")
        });
    if sing["route"]["default_domain_resolver"] != "bootstrap"
        || !servers.first().is_some_and(|s| s["tag"] == "bootstrap")
        || (probe && (servers.len() != 1 || sing["dns"]["final"] != "bootstrap"))
        || (!probe
            && ((servers.len() != 2 && !split_dns)
                || (sing["dns"]["final"] != "protected"
                    && !(split_dns && sing["dns"]["final"] == "bypass-dns"))
                || servers[1]["tag"] != "protected"
                || servers[1]["detour"] != "VPN"))
    {
        return Err(INVALID.into());
    }

    let outbounds = sing["outbounds"].as_array_mut().ok_or(INVALID)?;
    if outbounds.len() > LIMIT + 3 {
        return Err(INVALID.into());
    }
    let node = |v: &Value| !matches!(v["tag"].as_str(), Some("VPN" | "WAIT" | "direct"));
    let names = outbounds
        .iter()
        .filter(|v| node(v))
        .filter_map(|v| domain(v["server"].as_str()?))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let pins = resolve(&names, cancelled, lookup)?;
    let mut endpoints = BTreeSet::new();
    for outbound in outbounds.iter_mut().filter(|v| node(v)) {
        let host = outbound["server"].as_str().unwrap_or_default();
        let port = outbound["server_port"]
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .unwrap_or_default();
        let mut valid = false;
        if port != 0 {
            if let Ok(ip) = host.parse::<IpAddr>() {
                if profiles::public(ip) {
                    endpoints.insert(SocketAddr::new(ip, port));
                    valid = true;
                }
            } else if let Some(ips) = domain(host).and_then(|name| pins.get(&name)) {
                endpoints.extend(ips.iter().map(|ip| SocketAddr::new(*ip, port)));
                valid = true;
            }
        }
        if !valid {
            // Keep selector and ping references valid. No resolver fallback.
            *outbound = json!({"type":"block","tag":outbound["tag"]});
        }
    }
    if endpoints.is_empty() {
        return Err(UNAVAILABLE.into());
    }
    // A non-empty path disables sing-box's default OS hosts file fallback.
    let empty = if cfg!(windows) { "NUL" } else { "/dev/null" };
    sing["dns"]["servers"][0] = json!({
        "type":"hosts","tag":"bootstrap","path":[empty],"predefined":pins
    });
    Ok(endpoints)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    fn fixture(hosts: &[&str], probe: bool) -> Value {
        let ids = (0..hosts.len())
            .map(|i| format!("node{i}"))
            .collect::<Vec<_>>();
        let servers = hosts
            .iter()
            .zip(&ids)
            .map(|(host, id)| {
                json!({
                    "id":id, "outbound":{"type":"http","server":host,"server_port":444,
                        "tls":{"enabled":true,"server_name":"tls.example.org"}}
                })
            })
            .collect::<Vec<_>>();
        let cfg = json!({"killSwitch":true,"mode":"vpn","defaultRoute":"vpn","connection":"tun","localDns":false,"groups":[{"servers":servers}]});
        crate::config::build(&cfg, probe, &ids, 33422, "check-only").unwrap()
    }

    fn check(sing: &Value) {
        let Some(core) = std::env::var_os("SING_BOX") else {
            return;
        };
        let mut process = Command::new(core)
            .args(["check", "-c", "stdin"])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        process
            .stdin
            .take()
            .unwrap()
            .write_all(sing.to_string().as_bytes())
            .unwrap();
        let output = process.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn split_site_rules_survive_endpoint_pinning() {
        let cfg = json!({"killSwitch":true,"mode":"mixed","defaultRoute":"direct","connection":"both","localDns":false,
            "rules":[{"kind":"site","action":"vpn","path":"https://example.org"}],
            "groups":[{"servers":[{"id":"one","outbound":{"type":"http","server":"node.example.org","server_port":444}}]}]});
        let mut core = crate::config::build(&cfg, false, &["one".into()], 33422, "test").unwrap();
        let routes = core["route"].clone();
        let dns = core["dns"]["rules"].clone();
        let endpoints = prepare_with(&mut core, &|| false, &|host, kind, _| {
            assert_eq!(host, "node.example.org");
            (kind == A).then(|| "1.0.0.1".parse().unwrap())
        })
        .unwrap();
        assert_eq!(endpoints, ["1.0.0.1:444".parse().unwrap()].into());
        assert_eq!(core["route"], routes);
        assert_eq!(core["dns"]["rules"], dns);
        assert_eq!(core["dns"]["servers"][0]["type"], "hosts");
        assert_eq!(core["dns"]["servers"][1]["detour"], "VPN");
        check(&core);
    }

    #[test]
    fn pins_public_answers_and_preserves_tls_and_user_dns() {
        let calls = AtomicUsize::new(0);
        let mut sing = fixture(
            &[
                "node.example.org",
                "NODE.example.org",
                "1.0.0.1",
                "127.0.0.1",
                "unavailable.example.org",
                "::1",
                "router.local",
                "private.example.org",
            ],
            false,
        );
        let original = sing.clone();
        let endpoints = prepare_with(&mut sing, &|| false, &|name, kind, _| {
            calls.fetch_add(1, Ordering::Relaxed);
            match (name, kind) {
                ("node.example.org", A) => "1.0.0.1".parse().ok(),
                ("node.example.org", AAAA) => "2606:4700:4700::1111".parse().ok(),
                ("private.example.org", A) => "10.0.1.1".parse().ok(),
                ("private.example.org", AAAA) => "fd12::20".parse().ok(),
                _ => None,
            }
        })
        .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 6);
        assert_eq!(
            endpoints,
            BTreeSet::from([
                "1.0.0.1:444".parse().unwrap(),
                "[2606:4700:4700::1111]:444".parse().unwrap()
            ])
        );
        assert_eq!(sing["dns"]["final"], "protected");
        assert_eq!(sing["dns"]["servers"][1], original["dns"]["servers"][1]);
        assert_eq!(
            sing["dns"]["servers"][0]["predefined"],
            json!({"node.example.org":["1.0.0.1","2606:4700:4700::1111"]})
        );
        for i in 0..5 {
            assert_eq!(sing["outbounds"][i], original["outbounds"][i]);
        }
        for i in 5..10 {
            assert_eq!(
                sing["outbounds"][i],
                json!({"type":"block","tag":original["outbounds"][i]["tag"]})
            );
        }
        check(&sing);
    }

    #[test]
    fn literal_probe_never_needs_a_resolver() {
        let mut sing = fixture(
            &[
                "9.9.9.9",
                "::ffff:9.9.9.9",
                "fe80::a",
                "192.0.2.1",
                "127.0.0.1",
            ],
            true,
        );
        let endpoints = prepare_with(&mut sing, &|| false, &|_, _, _| unreachable!()).unwrap();
        assert_eq!(endpoints, BTreeSet::from(["9.9.9.9:444".parse().unwrap()]));
        assert_eq!(
            sing["dns"]["servers"],
            json!([{"type":"hosts","tag":"bootstrap",
            "path":[if cfg!(windows) { "NUL" } else { "/dev/null" }],"predefined":{}}])
        );
        check(&sing);
    }

    #[test]
    fn cancellation_and_missing_pins_fail_closed() {
        let mut sing = fixture(&["missing.example.org", "192.168.1.1"], false);
        assert_eq!(
            prepare_with(&mut sing, &|| true, &|_, _, _| unreachable!()),
            Err(CANCELLED.into())
        );
        assert_eq!(
            prepare_with(&mut sing, &|| false, &|_, _, _| None),
            Err(UNAVAILABLE.into())
        );
        let mut unprotected = fixture(&["9.9.9.9"], false);
        unprotected["dns"]["servers"][1]["detour"] = json!("direct");
        assert_eq!(
            prepare_with(&mut unprotected, &|| false, &|_, _, _| unreachable!()),
            Err(INVALID.into())
        );
    }

    #[test]
    fn dns_answers_must_match_the_question_owner_and_address_family() {
        let name = "vpn.example.org";
        let mut body = json!({"Status":0,"TC":false,"Question":[{"name":"VPN.example.org.","type":1}],
            "Answer":[{"name":"other.example.org","type":1,"data":"9.9.9.9"},
                {"name":"vpn.example.org.","type":5,"data":"alias.example.org."},
                {"name":"alias.example.org","type":1,"data":"8.8.8.8"}]});
        assert_eq!(answer(&body, name, A), "8.8.8.8".parse().ok());
        assert_eq!(answer(&body, name, AAAA), None);
        assert_eq!(answer(&body, "other.example.org", A), None);
        for bad in [
            "192.168.0.2",
            "::ffff:9.9.9.9",
            "2606:4700:4700::1111",
            "not-an-ip",
        ] {
            body["Answer"][2]["data"] = json!(bad);
            assert_eq!(answer(&body, name, A), None);
        }
        body["Answer"][2]["data"] = json!("8.8.8.8");
        body["TC"] = json!(true);
        assert_eq!(answer(&body, name, A), None);
    }
}
