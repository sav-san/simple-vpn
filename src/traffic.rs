//! One hour of byte deltas in memory. Keep the system counters isolated from
//! the platform-independent logic, and never publish connection or NIC IDs.
use serde_json::{json, Value as V};
use std::collections::{BTreeMap, VecDeque};

const HOUR: u64 = 3_600_000;
const PERIOD: u64 = 2_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Bytes {
    down: u64,
    up: u64,
}

type Counters<K> = BTreeMap<K, Bytes>;

#[cfg(not(windows))]
fn adapters() -> Option<Counters<u64>> {
    None
}

#[cfg(windows)]
fn adapters() -> Option<Counters<u64>> {
    use windows_sys::Win32::{
        Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, NO_ERROR},
        NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
        Networking::WinSock::AF_UNSPEC,
    };
    fn text(raw: &[u16]) -> String {
        let n = raw.iter().position(|&x| x == 0).unwrap_or(raw.len());
        String::from_utf16_lossy(&raw[..n])
    }
    let flags = GAA_FLAG_INCLUDE_GATEWAYS
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER
        | GAA_FLAG_SKIP_FRIENDLY_NAME
        | GAA_FLAG_SKIP_UNICAST;
    let mut size = 15 * 1024u32;
    let mut counters = Counters::new();
    for _ in 0..3 {
        if size == 0 || size > 16 * 1024 * 1024 {
            return None;
        }
        // GetAdaptersAddresses requires aligned caller-owned storage. On success
        // all linked records are valid until the immutable backing allocation drops.
        let mut storage = vec![0u64; (size as usize).div_ceil(8)];
        let mut current = storage.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let result = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC as u32,
                flags,
                std::ptr::null(),
                current,
                &mut size,
            )
        };
        match result {
            ERROR_BUFFER_OVERFLOW => continue,
            ERROR_NO_DATA => return Some(counters),
            NO_ERROR => {}
            _ => return None,
        }
        // SAFETY: records were supplied by a successful Windows enumeration.
        // The row is a plain C struct. Zero the index and set only its LUID as
        // required by GetIfEntry2; inspect counters only on success.
        while let Some(nic) = unsafe { current.as_ref() } {
            current = nic.Next;
            if nic.OperStatus != IfOperStatusUp
                || nic.FirstGatewayAddress.is_null()
                || matches!(nic.IfType, IF_TYPE_SOFTWARE_LOOPBACK | IF_TYPE_TUNNEL)
            {
                continue;
            }
            let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
            row.InterfaceLuid = nic.Luid;
            if unsafe { GetIfEntry2(&mut row) } != NO_ERROR {
                return None;
            }
            if text(&row.Alias).eq_ignore_ascii_case("SimpleVPN")
                || text(&row.Description)
                    .to_ascii_lowercase()
                    .contains("wintun")
            {
                continue;
            }
            counters.insert(
                unsafe { nic.Luid.Value },
                Bytes {
                    down: row.InOctets,
                    up: row.OutOctets,
                },
            );
        }
        return Some(counters);
    }
    None
}

#[derive(Default, Copy, Clone, PartialEq, Eq)]
enum Strategy {
    #[default]
    Off,
    All,
    Split,
}

fn strategy(cfg: &V, session: u64) -> Strategy {
    if session == 0 || cfg["mode"] == "direct" {
        return Strategy::Off;
    }
    // With Xray, global totals include both the original flow and its
    // encrypted uplink. Only count the original VPN selector chain.
    let all = if cfg["bridge"] == true {
        Strategy::Split
    } else {
        Strategy::All
    };
    if cfg["mode"] == "vpn" {
        return all;
    }
    let fallback = cfg["defaultRoute"].as_str().unwrap_or("vpn");
    if cfg["rules"]
        .as_array()
        .is_some_and(|rules| rules.iter().any(|rule| rule["action"] != fallback))
    {
        Strategy::Split
    } else if fallback == "vpn" {
        all
    } else {
        Strategy::Off
    }
}

// Whole-tunnel totals include short-lived connections. With split routes the
// total includes direct bytes too, so count only the active VPN selector chains.
fn vpn_counters(data: &V, how: Strategy) -> Option<Counters<String>> {
    let mut counters = Counters::new();
    match how {
        Strategy::Off => return None,
        Strategy::All => {
            counters.insert(
                "total".into(),
                Bytes {
                    down: data["downloadTotal"].as_u64()?,
                    up: data["uploadTotal"].as_u64()?,
                },
            );
        }
        Strategy::Split => {
            if data["connections"].is_null() {
                return Some(counters);
            }
            for item in data["connections"].as_array()? {
                let Some(chain) = item["chains"].as_array() else {
                    continue;
                };
                if !chain.iter().any(|s| s == "VPN") || chain.iter().any(|s| s == "WAIT") {
                    continue;
                }
                let id = item["id"].as_str().filter(|s| !s.is_empty())?;
                counters.insert(
                    id.into(),
                    Bytes {
                        down: item["download"].as_u64()?,
                        up: item["upload"].as_u64()?,
                    },
                );
            }
        }
    }
    Some(counters)
}

fn difference<K: Ord>(
    current: &Counters<K>,
    last: &Counters<K>,
    include_new: bool,
) -> Option<Bytes> {
    let mut sum = Bytes::default();
    for (id, new) in current {
        let old = last
            .get(id)
            .copied()
            .or_else(|| include_new.then(Bytes::default))?;
        sum.down = sum.down.checked_add(new.down.checked_sub(old.down)?)?;
        sum.up = sum.up.checked_add(new.up.checked_sub(old.up)?)?;
    }
    Some(sum)
}

struct Previous {
    time: u64,
    session: u64,
    active: Option<String>,
    strategy: Strategy,
    pc: Option<Counters<u64>>,
    vpn: Option<Counters<String>>,
    unanswered: u8,
}

struct Sample {
    time: u64,
    pc: Option<Bytes>,
    vpn: Option<Bytes>,
}

#[derive(Default)]
pub struct Traffic {
    previous: Option<Previous>,
    samples: VecDeque<Sample>,
    events: VecDeque<(u64, Option<String>)>,
}

impl Traffic {
    pub fn mark(&mut self, name: Option<String>) {
        let now = crate::now();
        self.events
            .push_back((now, name.map(|s| s.chars().take(120).collect())));
        self.trim(now);
    }

    pub fn sample(
        &mut self,
        cfg: &V,
        connections: Option<&V>,
        session: u64,
        active: Option<&str>,
    ) -> Option<&'static str> {
        self.record(
            crate::now(),
            adapters(),
            strategy(cfg, session),
            connections,
            session,
            active,
        )
    }

    fn record(
        &mut self,
        now: u64,
        pc: Option<Counters<u64>>,
        how: Strategy,
        data: Option<&V>,
        session: u64,
        active: Option<&str>,
    ) -> Option<&'static str> {
        let vpn = data.and_then(|v| vpn_counters(v, how));
        let mut sample = Sample {
            time: now,
            pc: None,
            vpn: (how == Strategy::Off).then(Bytes::default),
        };
        let mut signal = None;
        let mut unanswered = 0;
        if let Some(last) = &self.previous {
            let elapsed = now.saturating_sub(last.time);
            let continuous = elapsed > 0 && elapsed < PERIOD * 3;
            let current_pc = pc.as_ref().zip(last.pc.as_ref());
            if let Some((new, old)) = current_pc {
                if continuous && !new.is_empty() {
                    sample.pc = difference(new, old, false);
                }
            }
            if how != Strategy::Off
                && how == last.strategy
                && session == last.session
                && active == last.active.as_deref()
            {
                if continuous {
                    if let (Some(new), Some(old)) = (&vpn, &last.vpn) {
                        sample.vpn = difference(new, old, how == Strategy::Split);
                    }
                }
                if sample.vpn.is_some_and(|x| x.up > 0 && x.down == 0) {
                    unanswered = last.unanswered.saturating_add(1);
                }
                if elapsed > 10_000
                    || current_pc.is_some_and(|(new, old)| new.keys().ne(old.keys()))
                {
                    signal = Some("network");
                } else if unanswered == 3 {
                    signal = Some("stall");
                }
            }
        }
        self.previous = Some(Previous {
            time: now,
            session,
            active: active.map(str::to_owned),
            strategy: how,
            pc,
            vpn,
            unanswered,
        });
        self.samples.push_back(sample);
        self.trim(now);
        signal
    }

    fn trim(&mut self, now: u64) {
        let cutoff = now.saturating_sub(HOUR);
        while self.samples.len() > (HOUR / PERIOD + 1) as usize
            || self.samples.front().is_some_and(|s| s.time < cutoff)
        {
            self.samples.pop_front();
        }
        while self.events.len() > 1024 || self.events.front().is_some_and(|e| e.0 < cutoff) {
            self.events.pop_front();
        }
    }

    pub fn snapshot(&self) -> V {
        let cutoff = crate::now().saturating_sub(HOUR);
        let samples: Vec<_> = self
            .samples
            .iter()
            .filter(|s| s.time >= cutoff)
            .map(|s| {
                json!({
                    "time":s.time,"down":s.pc.map(|b|b.down),"up":s.pc.map(|b|b.up),
                    "vpnDown":s.vpn.map(|b|b.down),"vpnUp":s.vpn.map(|b|b.up)
                })
            })
            .collect();
        let events: Vec<_> = self
            .events
            .iter()
            .filter(|e| e.0 >= cutoff)
            .map(|(time, name)| json!({"time":time,"name":name}))
            .collect();
        V::Object(
            [
                ("samples".into(), V::Array(samples)),
                ("events".into(), V::Array(events)),
            ]
            .into_iter()
            .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn nic(id: u64, down: u64, up: u64) -> Option<Counters<u64>> {
        Some(BTreeMap::from([(id, Bytes { down, up })]))
    }
    fn totals(down: u64, up: u64) -> V {
        json!({"downloadTotal":down,"uploadTotal":up})
    }

    #[test]
    fn new_adapters_and_resets_never_generate_spikes() {
        let mut history = Traffic::default();
        for (i, pc) in [
            nic(1, 500, 50),
            nic(1, 550, 60),
            nic(1, 5, 0),
            nic(2, 9999999, 500),
            None,
        ]
        .into_iter()
        .enumerate()
        {
            history.record(1000 + i as u64 * PERIOD, pc, Strategy::Off, None, 0, None);
        }
        let results: Vec<_> = history.samples.iter().map(|s| s.pc).collect();
        assert_eq!(
            results,
            [None, Some(Bytes { down: 50, up: 10 }), None, None, None]
        );
        assert!(history
            .samples
            .iter()
            .all(|s| s.vpn == Some(Bytes::default())));
    }

    #[test]
    fn mixed_routes_count_only_active_vpn_chains_and_hide_private_details() {
        let cfg = json!({"mode":"mixed","defaultRoute":"direct","rules":[{"action":"vpn"}]});
        assert!(strategy(&cfg, 1) == Strategy::Split);
        assert!(strategy(&cfg, 0) == Strategy::Off);
        assert!(strategy(&json!({"bridge":true,"mode":"vpn"}), 1) == Strategy::Split);
        assert!(strategy(&json!({"bridge":true,"mode":"mixed"}), 1) == Strategy::Split);
        assert!(strategy(&json!({"bridge":true,"mode":"direct"}), 1) == Strategy::Off);
        let mut history = Traffic::default();
        let now = crate::now();
        for i in [0u64, 1] {
            let info = json!({"connections":[
                {"id":"secret","chains":["s1","VPN"],"download":100+i*30,"upload":5+i*2,"metadata":{"host":"private.example"}},
                {"id":"plain","chains":["direct"],"download":i*9000,"upload":i*5000},
                {"id":"blocked","chains":["WAIT","VPN"],"download":i*500,"upload":i*600}
            ]});
            history.record(
                now + PERIOD * i,
                None,
                Strategy::Split,
                Some(&info),
                1,
                Some("s1"),
            );
        }
        let view = history.snapshot();
        assert_eq!(view["samples"][1]["vpnDown"], 30);
        assert_eq!(view["samples"][1]["vpnUp"], 2);
        for word in ["secret", "private", "plain", "chains", "s1"] {
            assert!(!view.to_string().contains(word));
        }
    }

    #[test]
    fn stale_samples_do_not_cross_servers_or_sessions() {
        let mut history = Traffic::default();
        for (i, (session, active)) in [(1, "a"), (1, "b"), (2, "b"), (2, "b")]
            .into_iter()
            .enumerate()
        {
            let i = i as u64;
            history.record(
                i * PERIOD,
                None,
                Strategy::All,
                Some(&totals(100 + i, 100 + i)),
                session,
                Some(active),
            );
        }
        let results: Vec<_> = history.samples.iter().map(|s| s.vpn).collect();
        assert_eq!(results, [None, None, None, Some(Bytes { down: 1, up: 1 })]);
    }

    #[test]
    fn only_sustained_unanswered_upload_or_interface_changes_signal_incidents() {
        let mut history = Traffic::default();
        let mut step = |i: u64, down, up, id| {
            history.record(
                i * PERIOD,
                nic(id, 1, 1),
                Strategy::All,
                Some(&totals(down, up)),
                1,
                Some("s"),
            )
        };
        assert_eq!(step(0, 0, 0, 1), None);
        assert_eq!(step(1, 0, 0, 1), None);
        assert_eq!(step(2, 0, 1, 1), None);
        assert_eq!(step(3, 0, 2, 1), None);
        assert_eq!(step(4, 1, 3, 1), None);
        assert_eq!(step(5, 1, 4, 1), None);
        assert_eq!(step(6, 1, 5, 1), None);
        assert_eq!(step(7, 1, 6, 1), Some("stall"));
        assert_eq!(step(8, 1, 7, 1), None);
        assert_eq!(step(9, 1, 7, 2), Some("network"));
        assert_eq!(step(16, 1, 7, 2), Some("network"));
    }

    #[test]
    fn switched_servers_and_bounded_history() {
        let mut history = Traffic::default();
        history.mark(Some("Latvia".into()));
        history.mark(None);
        assert_eq!(history.snapshot()["events"][0]["name"], "Latvia");
        assert!(history.snapshot()["events"][1]["name"].is_null());
        for _ in 0..1030 {
            history.mark(None);
        }
        assert_eq!(history.events.len(), 1024);
        history.trim(crate::now() + HOUR + 1000);
        assert!(history.events.is_empty());
    }
}
