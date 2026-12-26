//! Site rules match a DNS host, never an encrypted URL path. Keep only the
//! canonical origin in settings so pasted links cannot persist query tokens.
use super::{tag, V};
use serde_json::json;
use std::collections::BTreeMap;
use url::{Host, Url};

const INVALID: &str = "Вставьте HTTPS-ссылку с доменным именем, например https://example.com.";
const PREFIX: &str = "https://";

// Explicit, optional set. Avoid catch-all Google domains shared with other apps.
pub(crate) const YOUTUBE_DOMAINS: &[&str] = &[
    "youtube.com",
    "youtu.be",
    "youtube-nocookie.com",
    "googlevideo.com",
    "ytimg.com",
    "youtubei.googleapis.com",
    "youtube.googleapis.com",
    "yt3.ggpht.com",
];

pub(crate) fn youtube_host(host: &str) -> bool {
    ["youtube.com", "youtu.be", "youtube-nocookie.com"]
        .iter()
        .any(|base| host == *base || host.strip_suffix(base).is_some_and(|s| s.ends_with('.')))
}

pub(crate) fn site_host(input: &str) -> Result<String, String> {
    let input = input.trim();
    // Reject ambiguous input before the URL parser repairs missing slashes,
    // drops control characters, or normalizes a backslash into a separator.
    if input.len() > 32768
        || !input
            .get(..PREFIX.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(PREFIX))
        || input.contains('\\')
        || input.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(INVALID.into());
    }
    let authority = input[PREFIX.len()..]
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || authority.ends_with(':') {
        return Err(INVALID.into());
    }
    let url = Url::parse(input).map_err(|_| INVALID)?;
    let Some(Host::Domain(domain)) = url.host() else {
        return Err(INVALID.into());
    };
    let domain = domain.strip_suffix('.').unwrap_or(domain);
    if domain.len() > 253
        || !domain.contains('.')
        || domain.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return Err(INVALID.into());
    }
    Ok(domain.to_owned())
}

pub(super) fn normalize(rule: &V, action: &str) -> Result<V, String> {
    let mut host = site_host(rule["path"].as_str().ok_or(INVALID)?)?;
    let group = rule
        .get("youtube")
        .map_or(Some(false), V::as_bool)
        .ok_or("Проверьте настройку доменов YouTube.")?;
    if group {
        if !youtube_host(&host) {
            return Err("Группу YouTube можно выбрать только для ссылки на YouTube.".into());
        }
        host = "youtube.com".to_owned();
    }
    let mut site = json!({"kind":"site","action":action,"path":format!("{PREFIX}{host}")});
    if group {
        site["youtube"] = json!(true);
    }
    Ok(site)
}

/// Expand groups only at configuration time. An explicit host overrides a
/// group entry, and each child domain must precede its parent in sing-box.
pub(super) fn routes(sites: &[V], tun: bool, rules: &mut Vec<V>) {
    if sites.is_empty() {
        return;
    }
    if tun {
        // CONNECT carries the destination already. Only look at initial
        // packets on the adapter and never overwrite the requested IP.
        rules.push(json!({"inbound":"adapter","action":"sniff",
            "sniffer":["tls","http","quic"],"timeout":"300ms"}));
    }
    let mut hosts = BTreeMap::new();
    for site in sites {
        let outbound = tag(site["action"].as_str().unwrap());
        if site["youtube"] == true {
            for &domain in YOUTUBE_DOMAINS {
                hosts.entry(domain).or_insert(outbound);
            }
        }
        let host = site["path"].as_str().unwrap().strip_prefix(PREFIX).unwrap();
        hosts.insert(host, outbound);
    }
    let mut hosts: Vec<_> = hosts.into_iter().collect();
    hosts.sort_by_key(|(host, _)| std::cmp::Reverse(host.len()));
    for (host, outbound) in hosts {
        rules.push(json!({"domain_suffix":[host,format!("{host}.")],
            "action":"route","outbound":outbound}));
    }
}

/// Split routing must keep the direct side functional without an exit. Match
/// DNS in the same suffix order as the data path. A/AAAA for protected sites
/// are virtual addresses known only to this router. Route their recovered
/// hostname before sniffing, so a hidden/other SNI cannot downgrade it.
pub(super) fn guard(dns: &mut V, rules: &mut Vec<V>, start: usize, fallback: &str, programs: &[V]) {
    let mut bypass = dns["servers"][0].clone();
    bypass["tag"] = json!("bypass-dns");
    dns["servers"].as_array_mut().unwrap().push(bypass);
    // Windows DNS often runs in a shared process. A direct app must still
    // be able to resolve names while the server is down.
    if fallback == "direct" || programs.iter().any(|r| r["action"] == "direct") {
        dns["final"] = json!("bypass-dns");
    }
    let mut dns_rules = Vec::new();
    let mut virtual_ips = false;
    for site in rules[start..]
        .iter()
        .filter(|r| r["domain_suffix"].is_array())
    {
        let suffix = &site["domain_suffix"];
        if site["outbound"] == "VPN" {
            virtual_ips = true;
            dns_rules.push(json!({"domain_suffix":suffix,"query_type":["A","AAAA"],"action":"route","server":"site-ip","rewrite_ttl":1}));
            dns_rules.push(json!({"domain_suffix":suffix,"action":"route","server":"protected"}));
        } else {
            dns_rules.push(json!({"domain_suffix":suffix,"action":"route","server":"bypass-dns"}));
        }
    }
    if virtual_ips {
        dns["servers"].as_array_mut().unwrap().push(json!({
            "type":"fakeip","tag":"site-ip","inet4_range":"198.18.0.0/15","inet6_range":"fc00::/18"
        }));
        // TUN normally contains IP destinations. A name already present on
        // entry comes from FakeIP. Unknown synthetic addresses are rejected
        // by sing-box before matching. Never reinterpret them as direct.
        rules.insert(
            start,
            json!({"inbound":"adapter","domain_regex":[".+"],"action":"route","outbound":"VPN"}),
        );
    }
    dns["rules"] = json!(dns_rules);
    if fallback == "direct" && programs.iter().any(|r| r["action"] == "vpn") {
        // With protected programs, failed process attribution must not
        // silently select the direct default. Site rules still come first.
        rules.push(
            json!({"process_path_regex":[".+"],"invert":true,"action":"route","outbound":"VPN"}),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::sorted_rules;

    #[test]
    fn only_a_valid_canonical_https_host_is_retained() {
        let sites = json!([{"kind":"site","path":"  HTTPS://Пример.РФ.:8443/watch?v=secret#clip  ",
            "action":"vpn","extra":"untrusted"}]);
        let normalized = sorted_rules(&sites).unwrap();
        assert_eq!(
            normalized,
            json!([{"kind":"site","path":"https://xn--e1afmkfd.xn--p1ai","action":"vpn"}])
        );
        assert_eq!(sorted_rules(&normalized).unwrap(), normalized);
        let mut duplicate = normalized;
        duplicate.as_array_mut().unwrap().push(sites[0].clone());
        assert!(sorted_rules(&duplicate).is_err());
        assert_eq!(
            site_host("https://www.example.org/x@z").unwrap(),
            "www.example.org"
        );
    }

    #[test]
    fn malformed_or_ambiguous_urls_never_become_routes() {
        for input in [
            "",
            "http://example.org",
            "example.org",
            "https:example.org",
            "https:///example.org",
            "https://a/b",
            "https://127.0.0.1",
            "https://[::1]",
            "https://0x7f000001",
            "https://*.example.org",
            "https://ex ample.org",
            "https://a.\nb.org",
            "https://a..example.org",
            "https://-a.example.org",
            "https://a-.org",
            "https://example.org:",
            "https://example.org:90000",
            "https://login:pw@example.org",
            "https://@example.org",
            r"https://example.org\@other.org",
            "https://example.org/ https://other.org",
            "https://example.org..",
        ] {
            assert!(site_host(input).is_err(), "{input}");
        }
        assert!(site_host(&format!("https://{}.org", "x".repeat(64))).is_err());
        for (path, group, action) in [
            ("https://notyoutube.com", json!(true), "vpn"),
            ("https://youtube.com.invalid", json!(true), "vpn"),
            ("https://youtube.com", json!("yes"), "direct"),
            ("https://example.org", json!(false), "unknown"),
        ] {
            assert!(sorted_rules(
                &json!([{"kind":"site","path":path,"youtube":group,"action":action}])
            )
            .is_err());
        }
    }

    #[test]
    fn related_domains_are_opt_in_and_explicit_exceptions_take_priority() {
        let group = json!({"kind":"site","path":"https://youtu.be/watch?t=3","action":"vpn","youtube":true});
        let explicit = json!({"kind":"site","path":"https://googlevideo.com","action":"direct"});
        let child = json!({"kind":"site","path":"https://video.googlevideo.com","action":"vpn"});
        let normalized = sorted_rules(&json!([group, explicit, child])).unwrap();
        let mut plan = vec![];
        routes(normalized.as_array().unwrap(), false, &mut plan);
        assert_eq!(plan.len(), YOUTUBE_DOMAINS.len() + 1);
        let index = |name| {
            plan.iter()
                .position(|v| v["domain_suffix"][0] == name)
                .unwrap()
        };
        let parent = index("googlevideo.com");
        assert_eq!(plan[parent]["outbound"], "direct");
        assert!(index("video.googlevideo.com") < parent);
        assert_eq!(plan[index("youtube.com")]["outbound"], "VPN");
        assert!(sorted_rules(
            &json!([group, {"kind":"site","path":"https://youtube.com","action":"direct"}])
        )
        .is_err());
        let ordinary = sorted_rules(
            &json!([{"kind":"site","path":"https://m.youtube.com/","action":"direct"}]),
        )
        .unwrap();
        let mut single = vec![];
        routes(ordinary.as_array().unwrap(), false, &mut single);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0]["domain_suffix"][0], "m.youtube.com");
    }
}
