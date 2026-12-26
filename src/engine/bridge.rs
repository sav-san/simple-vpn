//! Keep Windows capture, per-app routing and the selector in sing-box.
//! Start a single Xray for all supported exits, including latency probes.
//! Neither core gets executable settings, filenames or routes from a subscription.
use super::{Process, START_ERR};
use crate::xray_out;
use serde_json::{json, Value as V};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub(super) fn binary(sing: &Path) -> PathBuf {
    #[cfg(all(test, not(windows)))]
    if let Some(path) = std::env::var_os("XRAY") {
        return path.into();
    }
    sing.with_file_name(if cfg!(windows) { "xray.exe" } else { "xray" })
}

fn local_socket(exclude: Option<u16>) -> Result<(TcpListener, u16), String> {
    for _ in 0..5 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| START_ERR)?;
        let port = listener.local_addr().map_err(|_| START_ERR)?.port();
        if Some(port) != exclude {
            return Ok((listener, port));
        }
    }
    Err(START_ERR.into())
}

pub(super) struct Bridge {
    pub config: V,
    entry: TcpListener,
    uplink: TcpListener,
}

impl Bridge {
    pub fn prepare(sing: &mut V) -> Result<Option<Self>, String> {
        let mut exits = Vec::new();
        for (index, out) in sing["outbounds"].as_array().unwrap().iter().enumerate() {
            if let Some(exit) = xray_out::outbound(out)? {
                exits.push((index, exit));
            }
        }
        if exits.is_empty() {
            return Ok(None);
        }
        let browser = sing["inbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|inb| inb["listen_port"].as_u64())
            .map(|p| p as u16);
        let (entry, port) = local_socket(browser)?;
        let (uplink, uplink_port) = local_socket(browser)?;
        let password = Uuid::new_v4().simple().to_string();

        // Xray's only physical dials are the connections to the VPN servers.
        // Route those back through sing-box for interface binding and bootstrap
        // DNS, avoiding TUN recursion without exempting any process by name.
        sing["inbounds"].as_array_mut().unwrap().push(json!({
            "type":"socks", "tag":"xray-uplink", "listen":"127.0.0.1",
            "listen_port":uplink_port, "users":[{"username":"egress","password":password}]
        }));
        // The Xray uplink must keep the pinned VPN resolver even when
        // ordinary direct destinations use their own split DNS transport.
        let tag = if sing["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["tag"] == "direct" && o["domain_resolver"] == "bypass-dns")
        {
            sing["outbounds"]
                .as_array_mut()
                .unwrap()
                .push(json!({"type":"direct","tag":"xray.pinned","domain_resolver":"bootstrap"}));
            "xray.pinned"
        } else {
            "direct"
        };
        sing["route"]["rules"].as_array_mut().unwrap().insert(
            0,
            json!({"inbound":"xray-uplink","action":"route","outbound":tag}),
        );
        let mut accounts = Vec::new();
        let mut rules = Vec::new();
        // Fail closed on missing user / no rule match.
        let mut outbounds = vec![json!({"protocol":"blackhole","tag":"blocked"})];
        for (index, mut exit) in exits {
            let tag = format!("node{index}");
            let user = format!("user{index}");
            let pass = Uuid::new_v4().simple().to_string();
            accounts.push(json!({"user":user, "pass":pass}));
            rules
                .push(json!({"type":"field","inboundTag":["app"],"user":[user],"outboundTag":tag}));
            exit["tag"] = json!(tag);
            exit["streamSettings"]["sockopt"] = json!({"dialerProxy":"uplink"});
            outbounds.push(exit);
            let out = &mut sing["outbounds"][index];
            *out = json!({"type":"socks","tag":out["tag"],"server":"127.0.0.1",
                "server_port":port,"version":"5","username":user,"password":pass});
        }
        outbounds.push(json!({"protocol":"socks","tag":"uplink","settings":{
            "address":"127.0.0.1","port":uplink_port,"user":"egress","pass":password
        }}));
        let config = json!({
            "log":{"loglevel":"none","access":"none","error":"none"},
            "inbounds":[{"listen":"127.0.0.1","port":port,"protocol":"socks","tag":"app",
                "settings":{"auth":"password","accounts":accounts,"udp":true,"ip":"127.0.0.1"}}],
            "routing":{"domainStrategy":"AsIs","rules":rules}, "outbounds":outbounds
        });
        Ok(Some(Self {
            config,
            entry,
            uplink,
        }))
    }

    pub fn start(self, sing: &Path, cancelled: &impl Fn() -> bool) -> Result<Process, String> {
        let addr = self.entry.local_addr().map_err(|_| START_ERR)?;
        drop(self.entry);
        let mut core = Process::launch(&binary(sing), &["run", "-config", "stdin:"], &self.config)?;
        let deadline = Instant::now() + Duration::from_secs(8);
        while !cancelled() && core.alive() && Instant::now() < deadline {
            if let Ok(stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) {
                if authenticate(
                    stream,
                    &self.config["inbounds"][0]["settings"]["accounts"][0],
                )
                .is_ok()
                    && core.alive()
                {
                    drop(self.uplink);
                    return Ok(core);
                }
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        Err("Не удалось запустить Xray. Проверьте установку приложения и профили.".into())
    }
}

// Verify that the listener understands the credentials of this session before
// enabling capture. No remote destination is contacted by this handshake.
fn authenticate(mut socket: TcpStream, account: &V) -> std::io::Result<()> {
    let timeout = Some(Duration::from_millis(400));
    socket.set_read_timeout(timeout)?;
    socket.set_write_timeout(timeout)?;
    let mut reply = [0; 2];
    socket.write_all(&[5, 1, 2])?;
    socket.read_exact(&mut reply)?;
    if reply != [5, 2] {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    let mut request = vec![1];
    for key in ["user", "pass"] {
        let bytes = account[key].as_str().unwrap().as_bytes();
        request.push(bytes.len() as u8);
        request.extend_from_slice(bytes);
    }
    socket.write_all(&request)?;
    socket.read_exact(&mut reply)?;
    if reply != [1, 0] {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config, engine::Engine, profiles};

    fn profiles() -> V {
        let mut group = profiles::parse(
            "vless://bf000d23-0752-40b4-affe-68f7707a9661@example.org:443?security=reality&flow=xtls-rprx-vision&sni=example.net&pbk=jNXHt1yRo0vDuchQlIP6Z0ZvjT3KtzVI-T4E7RoLJS0&sid=0123\n\
            hy2://test@hy.example.org:443\n\
            vless://bf000d23-0752-40b4-affe-68f7707a9661@x.example.org:443?security=tls&type=xhttp&mode=packet-up&alpn=h2",
        ).unwrap();
        for (i, s) in group["servers"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .enumerate()
        {
            s["id"] = json!(format!("s{i}"));
        }
        json!({"groups":[group],"mode":"mixed","connection":"both",
            "rules":[{"kind":"folder","path":"C:/Apps","action":"direct"}]})
    }

    #[test]
    fn bridge_preserves_policy_and_isolates_each_exit() {
        let cfg = profiles();
        let mut sing =
            config::build(&cfg, false, &["s0".into(), "s1".into()], 39001, "control").unwrap();
        let original = sing.clone();
        let bridge = Bridge::prepare(&mut sing).unwrap().unwrap();
        let xray = &bridge.config;
        assert_eq!(sing["outbounds"][0], original["outbounds"][0]);
        assert_eq!(sing["outbounds"][3]["type"], "hysteria2");
        assert_eq!(sing["outbounds"][3], original["outbounds"][3]);
        assert_eq!(sing["dns"], original["dns"]);
        assert_eq!(sing["route"]["rules"][0]["inbound"], "xray-uplink");
        assert_eq!(
            &sing["route"]["rules"].as_array().unwrap()[1..],
            original["route"]["rules"].as_array().unwrap()
        );
        assert_eq!(xray["outbounds"][0]["protocol"], "blackhole");
        let sock = &xray["inbounds"][0];
        assert_eq!(sock["listen"], "127.0.0.1");
        assert_eq!(sock["settings"]["auth"], "password");
        for (i, index) in [2, 4].into_iter().enumerate() {
            let client = &sing["outbounds"][index];
            let account = &sock["settings"]["accounts"][i];
            let route = &xray["routing"]["rules"][i];
            let exit = &xray["outbounds"][i + 1];
            assert_eq!(client["username"], account["user"]);
            assert_eq!(client["password"], account["pass"]);
            assert_eq!(client["username"], route["user"][0]);
            assert_eq!(exit["tag"], route["outboundTag"]);
            assert_eq!(exit["streamSettings"]["sockopt"]["dialerProxy"], "uplink");
        }
        assert_ne!(
            sing["outbounds"][2]["password"],
            sing["outbounds"][4]["password"]
        );
        let uplink = sing["inbounds"].as_array().unwrap().last().unwrap();
        assert_eq!(uplink["listen"], "127.0.0.1");
        assert_eq!(
            uplink["users"][0]["password"],
            xray["outbounds"][3]["settings"]["pass"]
        );
        assert_ne!(
            uplink["users"][0]["password"],
            sing["outbounds"][2]["password"]
        );
        assert_ne!(uplink["listen_port"], sock["port"]);
        assert!(!sing.to_string().contains("bf000d23"));
        assert!(!xray.to_string().contains("hy.example.org"));
    }

    #[test]
    fn split_routing_keeps_xray_on_the_pinned_resolver() {
        let mut cfg = profiles();
        cfg["killSwitch"] = json!(true);
        cfg["defaultRoute"] = json!("direct");
        cfg["localDns"] = json!(false);
        cfg["rules"] =
            json!([{"kind":"site","action":"vpn","path":"https://youtube.com","youtube":true}]);
        let mut sing =
            config::build(&cfg, false, &["s0".into(), "s1".into()], 39001, "control").unwrap();
        let _bridge = Bridge::prepare(&mut sing).unwrap().unwrap();
        let uplink = &sing["route"]["rules"][0];
        assert_eq!(uplink["inbound"], "xray-uplink");
        assert_eq!(uplink["outbound"], "xray.pinned");
        let outbounds = sing["outbounds"].as_array().unwrap();
        for (tag, dns) in [("direct", "bypass-dns"), ("xray.pinned", "bootstrap")] {
            assert_eq!(
                outbounds.iter().find(|o| o["tag"] == tag).unwrap()["domain_resolver"],
                dns
            );
        }
        if let (Some(binary), Some(_)) = (std::env::var_os("SING_BOX"), std::env::var_os("XRAY")) {
            Engine::validate(Path::new(&binary), &cfg).unwrap();
        }
    }

    #[test]
    fn both_cores_accept_mixed_profiles_in_every_capture_mode() {
        let (Some(binary), Some(_)) = (std::env::var_os("SING_BOX"), std::env::var_os("XRAY"))
        else {
            return;
        };
        let mut cfg = profiles();
        for mode in ["proxy", "tun", "both"] {
            cfg["connection"] = json!(mode);
            for stack in ["auto", "system", "gvisor", "mixed"] {
                cfg["tunStack"] = json!(stack);
                for local in [true, false] {
                    cfg["localDns"] = json!(local);
                    Engine::validate(Path::new(&binary), &cfg).unwrap();
                }
            }
        }
    }
}
