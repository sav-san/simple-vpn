//! Fail-closed policy. The machine-wide deny rules are independent of any
//! process. Only narrowly scoped permits belong to a live engine session.
use serde_json::{json, Value as V};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
#[cfg(any(windows, test))]
mod pins;
#[cfg(windows)]
mod wfp;

pub const UNCONFIRMED: &str =
    "Блокировка сети не подтверждена. Проверьте службу BFE и перезапустите SimpleVPN.";
pub const CONFLICT: &str =
    "Kill Switch требует TUN, защищённый DNS и маршрут всего трафика через VPN.";
pub type Result<T> = std::result::Result<T, String>;

#[derive(Default, Clone, Debug)]
pub struct Protection {
    pub enabled: bool,
    pub error: Option<String>,
}

impl Protection {
    pub fn ready(&self) -> bool {
        self.enabled && self.error.is_none()
    }
    pub fn check(&self) -> Result<()> {
        self.error.clone().map_or(Ok(()), Err)
    }
    // Never persist the override over the user's original split routes.
    pub fn apply(&self, cfg: &mut V) {
        cfg["killSwitch"] = json!(self.enabled);
        if self.enabled {
            cfg["mode"] = json!("vpn");
            cfg["defaultRoute"] = json!("vpn");
            cfg["localDns"] = json!(false);
            if cfg["connection"] == "proxy" {
                cfg["connection"] = json!("both");
            } else if cfg["connection"].is_null() {
                cfg["connection"] = json!("tun");
            }
        }
    }
}

// The marker is independent of settings.json, including a damaged or
// restored profile store. An existing WFP policy also implies strict mode
// if power was lost between the OS commit and writing the marker.
pub fn restore(marker: &Path) -> Protection {
    let desired = match std::fs::read(marker) {
        Ok(v) => v != b"false",
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    };
    match inspect() {
        Ok(false) if !desired => Protection::default(),
        Err(e) if !desired => Protection {
            enabled: false,
            error: Some(e),
        },
        existing => {
            let outcome = if matches!(existing, Ok(true)) && verify().is_ok() {
                Ok(())
            } else {
                activate()
            };
            Protection {
                enabled: true,
                error: outcome.err(),
            }
        }
    }
}

pub fn unlock(marker: &Path) -> Result<()> {
    // Deactivation is an explicit action. If removal fails the persistent
    // policy still exists and restore() will recognize it on next boot.
    if marker.try_exists().map_err(|_| UNCONFIRMED)? {
        crate::channel::atomic(marker, &json!(false))?;
    }
    deactivate()
}

pub fn compatible(cfg: &V) -> bool {
    cfg["mode"] == "vpn"
        && cfg["localDns"] == false
        && matches!(cfg["connection"].as_str(), Some("tun" | "both"))
}

// Keep the filter plan testable on hosts without the Windows SDK.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Layer {
    Connect,
    Receive,
    Transport,
}
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Action {
    Block,
    Loopback,
    Dhcp,
    Neighbor(u16),
    Endpoint(SocketAddr, u8),
    Tunnel(u64),
}
#[derive(Copy, Clone, Debug)]
struct Rule {
    layer: Layer,
    v6: bool,
    action: Action,
    boot: bool,
}

impl Rule {
    // Stable identifiers for our own rules, including after a binary update.
    fn key(&self) -> u128 {
        let kind = match self.action {
            Action::Block => 1,
            Action::Loopback => 2,
            Action::Dhcp => 3,
            Action::Neighbor(t) => t as u128,
            Action::Endpoint(..) | Action::Tunnel(..) => return 0, // dynamic, BFE assigns a GUID
        };
        let layer = match self.layer {
            Layer::Connect => 1,
            Layer::Receive => 2,
            Layer::Transport => 3,
        };
        0x931cde50_1467_4a33_97e1_d79398e0_0000u128
            | (layer << 12)
            | ((self.v6 as u128) << 10)
            | ((self.boot as u128) << 9)
            | kind
    }
}
const LAYERS: [Layer; 3] = [Layer::Connect, Layer::Receive, Layer::Transport];
fn baseline() -> Vec<Rule> {
    let mut plan = vec![];
    for layer in LAYERS {
        for v6 in [false, true] {
            for boot in [false, true] {
                let mut add = |action| {
                    plan.push(Rule {
                        layer,
                        v6,
                        boot,
                        action,
                    })
                };
                add(Action::Block);
                add(Action::Loopback);
                if boot {
                    continue;
                }
                add(Action::Dhcp);
                if v6 {
                    // Neighbor discovery is needed to reach an IPv6 VPN gateway.
                    if layer == Layer::Receive {
                        add(Action::Neighbor(134));
                    } else {
                        add(Action::Neighbor(133));
                    }
                    add(Action::Neighbor(135));
                    add(Action::Neighbor(136));
                }
            }
        }
    }
    plan
}

fn endpoints(sing: &V, targets: &std::collections::BTreeSet<SocketAddr>) -> Vec<Rule> {
    let mut plan = Vec::new();
    for &target in targets {
        let protocols = protocols_for(sing, target);
        for proto in protocols {
            // ALE checks the program + SYSTEM identity. Transport filters
            // independently cover existing sockets and every outgoing packet.
            for layer in [Layer::Connect, Layer::Transport] {
                plan.push(Rule {
                    layer,
                    v6: target.is_ipv6(),
                    boot: false,
                    action: Action::Endpoint(target, proto),
                });
            }
        }
    }
    plan
}

fn protocols_for(sing: &V, target: SocketAddr) -> std::collections::BTreeSet<u8> {
    sing["outbounds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|o| {
            let Some(name) = o["server"].as_str() else {
                return false;
            };
            o["server_port"] == target.port()
                && (name.parse::<IpAddr>().ok() == Some(target.ip())
                    || sing["dns"]["servers"][0]["predefined"]
                        [name.trim_end_matches('.').to_ascii_lowercase()]
                    .as_array()
                    .is_some_and(|ips| {
                        ips.iter().any(|ip| {
                            ip.as_str().and_then(|v| v.parse::<IpAddr>().ok()) == Some(target.ip())
                        })
                    }))
        })
        .flat_map(|o| match o["type"].as_str() {
            Some("hysteria2") => &[17u8][..],
            Some("shadowsocks") => &[6u8, 17][..],
            Some("vless" | "vmess" | "trojan") => &[6u8][..],
            _ => &[],
        })
        .copied()
        .collect()
}

fn tunnel_ip(v6: bool) -> IpAddr {
    if v6 {
        "fdac:76cb:a235::1".parse().unwrap()
    } else {
        [172, 29, 254, 1].into()
    }
}

#[cfg(windows)]
pub use wfp::{activate, deactivate, inspect, verify, Lease};

#[cfg(not(windows))]
pub struct Lease;
#[cfg(not(windows))]
pub fn activate() -> Result<()> {
    Err(UNCONFIRMED.into())
}
#[cfg(not(windows))]
pub fn deactivate() -> Result<()> {
    Err(UNCONFIRMED.into())
}
#[cfg(not(windows))]
pub fn inspect() -> Result<bool> {
    Ok(false)
}
#[cfg(not(windows))]
pub fn verify() -> Result<()> {
    Err(UNCONFIRMED.into())
}

impl Lease {
    pub fn start(binary: &Path, sing: &mut V, cancelled: &impl Fn() -> bool) -> Result<Self> {
        #[cfg(not(windows))]
        {
            let _ = (binary, sing, cancelled);
            Err(UNCONFIRMED.into())
        }
        #[cfg(windows)]
        {
            verify()?;
            let targets = {
                // Pin DNS before installing the TUN. Only this process, as
                // SYSTEM, can reach the fixed DoH address during bootstrap.
                let _dns = if sing["outbounds"].as_array().unwrap().iter().any(|o| {
                    o["server"]
                        .as_str()
                        .is_some_and(|s| s.parse::<IpAddr>().is_err())
                }) {
                    Some(Self::bootstrap()?)
                } else {
                    None
                };
                pins::prepare(sing, cancelled)?
            };
            let rules = endpoints(sing, &targets);
            if rules.is_empty() || cancelled() {
                return Err(
                    "Не удалось определить адреса VPN-серверов. Доступ без VPN заблокирован."
                        .into(),
                );
            }
            Self::permit(binary, &rules)
        }
    }
    #[cfg(not(windows))]
    pub fn tunnel(&self, _cancelled: &impl Fn() -> bool) -> Result<()> {
        Err(UNCONFIRMED.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_family_and_layer_is_closed_at_boot_and_runtime() {
        let plan = baseline();
        let unique: std::collections::HashSet<_> = plan.iter().map(Rule::key).collect();
        assert_eq!(unique.len(), plan.len());
        assert!(!unique.contains(&0));
        for v6 in [false, true] {
            for layer in LAYERS {
                for boot in [false, true] {
                    let rules: Vec<_> = plan
                        .iter()
                        .filter(|r| r.layer == layer && r.v6 == v6 && r.boot == boot)
                        .map(|r| r.action)
                        .collect();
                    assert!(rules.contains(&Action::Block));
                    assert!(rules.contains(&Action::Loopback));
                    if boot {
                        assert_eq!(rules.len(), 2);
                    }
                    assert!(!rules
                        .iter()
                        .any(|a| matches!(a, Action::Tunnel(_) | Action::Endpoint(..))));
                }
            }
        }
    }
    #[test]
    fn only_pinned_vpn_destinations_have_physical_egress() {
        let sing = json!({"outbounds":[{"type":"vless","server":"192.0.2.1","server_port":443},{"type":"hysteria2","server":"2001:db8::1","server_port":443}]});
        let tcp: SocketAddr = "192.0.2.1:443".parse().unwrap();
        let udp: SocketAddr = "[2001:db8::1]:443".parse().unwrap();
        let rules = endpoints(&sing, &[tcp, udp].into());
        assert_eq!(rules.len(), 4);
        for r in rules {
            assert_eq!(
                r.action,
                if r.v6 {
                    Action::Endpoint(udp, 17)
                } else {
                    Action::Endpoint(tcp, 6)
                }
            );
            assert_eq!(r.key(), 0);
            assert!(!r.boot);
        }
    }
    #[test]
    fn direct_routes_proxy_only_and_local_dns_cannot_survive_strict_mode() {
        let mut cfg = json!({"connection":"proxy","mode":"mixed","localDns":true,"defaultRoute":"direct",
            "rules":[{"kind":"folder","path":"C:/apps","action":"direct"},
                {"kind":"site","path":"https://example.org","action":"direct"}],
            "groups":[{"servers":[{"id":"one","outbound":{"type":"vless","server":"example.com","server_port":443}}]}]});
        cfg["killSwitch"] = json!(true);
        let build = |cfg: &V| crate::config::build(cfg, false, &["one".into()], 1234, "token");
        assert!(build(&cfg).is_err());
        let policy = Protection {
            enabled: true,
            error: None,
        };
        policy.apply(&mut cfg);
        let core = build(&cfg).unwrap();
        assert_eq!(core["route"]["final"], "VPN");
        assert_eq!(core["dns"]["final"], "protected");
        assert_eq!(core["dns"]["servers"][1]["detour"], "VPN");
        assert_eq!(core["inbounds"][0]["type"], "tun");
        assert_eq!(core["inbounds"][0]["strict_route"], false);
        assert_eq!(core["route"]["rules"].as_array().unwrap().len(), 1);
        assert_eq!(core["route"]["rules"][0]["action"], "hijack-dns");
        assert_eq!(cfg["rules"].as_array().unwrap().len(), 2);
        for (key, value) in [
            ("mode", json!("direct")),
            ("mode", json!("mixed")),
            ("connection", json!("proxy")),
            ("localDns", json!(true)),
        ] {
            let mut bad = cfg.clone();
            bad[key] = value;
            assert!(build(&bad).is_err());
        }
    }
}
