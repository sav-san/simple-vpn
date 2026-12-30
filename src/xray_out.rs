//! Translate the app's normalized profile, including saved sing-box records,
//! into one Xray outbound. Never copy subscription JSON into the core config.
use crate::profiles::{
    field, fingerprint, grpc_authority, host, spider_path, valid_reality, xhttp,
};
use serde_json::{json, Value};

const INVALID: &str = "Некорректные параметры сервера Xray. Обновите подписку.";

/// None means this profile should continue to use sing-box.
pub(crate) fn outbound(out: &Value) -> Result<Option<Value>, String> {
    let protocol = match out["type"].as_str() {
        Some(p @ ("vless" | "vmess" | "trojan")) => p,
        _ => return Ok(None),
    };
    let t = &out["transport"];
    let network = if t.is_null() {
        "tcp"
    } else {
        t["type"].as_str().ok_or(INVALID)?
    };
    let tls = &out["tls"];
    // Do not reinterpret a legacy transport or silently change its security.
    if network == "http"
        || (!tls["reality"].is_null() && matches!(network, "ws" | "httpupgrade"))
        || (protocol == "vmess"
            && (out["alter_id"].as_u64().unwrap_or(0) != 0
                || matches!(out["security"].as_str(), Some("none" | "zero"))))
    {
        return Ok(None);
    }
    let address = host(out["server"].as_str().ok_or(INVALID)?).ok_or(INVALID)?;
    // Current Xray rejects unencrypted VLESS on public endpoints.
    if protocol == "vless"
        && tls.is_null()
        && !address
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    {
        return Ok(None);
    }
    let settings = settings(out, protocol, &address, network).ok_or(INVALID)?;
    let mut stream = stream_settings(t, network).ok_or(INVALID)?;
    if !tls.is_null() {
        add_security(&mut stream, tls, protocol, &address).ok_or(INVALID)?;
    } else if protocol == "trojan" || network == "xhttp" || !out["flow"].is_null() {
        return Err(INVALID.into());
    }
    Ok(Some(
        json!({"protocol":protocol,"settings":settings,"streamSettings":stream}),
    ))
}

fn settings(out: &Value, protocol: &str, address: &str, network: &str) -> Option<Value> {
    let port = u16::try_from(out["server_port"].as_u64()?).ok()?;
    if port == 0 || (network == "xhttp" && protocol != "vless") {
        return None;
    }
    // Since Xray 26 the legacy vnext/servers wrapper is no longer accepted.
    let mut s = json!({"address":address,"port":port});
    if protocol == "trojan" {
        let password = field(out["password"].as_str()?)?;
        if password.is_empty() {
            return None;
        }
        s["password"] = json!(password);
    } else {
        s["id"] = json!(uuid::Uuid::parse_str(out["uuid"].as_str()?)
            .ok()?
            .to_string());
        if protocol == "vless" {
            s["encryption"] = json!("none");
            if !out["flow"].is_null() {
                if network != "tcp" || out["flow"] != "xtls-rprx-vision" {
                    return None;
                }
                s["flow"] = json!("xtls-rprx-vision");
            }
        } else {
            let security = out["security"].as_str()?;
            if !matches!(security, "auto" | "aes-128-gcm" | "chacha20-poly1305") {
                return None;
            }
            s["security"] = json!(security);
        }
    }
    Some(s)
}

fn stream_settings(t: &Value, network: &str) -> Option<Value> {
    let mut stream = json!({"network":network});
    match network {
        "tcp" => {}
        "ws" => {
            let mut path = field(t["path"].as_str()?)?.to_owned();
            if !t["max_early_data"].is_null() {
                if t["early_data_header_name"] != "Sec-WebSocket-Protocol" {
                    return None;
                }
                let ed = u16::try_from(t["max_early_data"].as_u64()?).ok()?;
                let sep = if path.contains('?') { '&' } else { '?' };
                path.push_str(&format!("{sep}ed={ed}"));
            }
            stream["wsSettings"] =
                json!({"path":path,"host":field(t["headers"]["Host"].as_str().unwrap_or(""))?});
        }
        "grpc" => {
            let mut grpc = json!({"serviceName":field(t["service_name"].as_str()?)?});
            if let Some(value) = t.get("authority") {
                grpc["authority"] = json!(grpc_authority(value.as_str()?)?);
            }
            stream["grpcSettings"] = grpc;
        }
        "httpupgrade" => {
            stream["httpupgradeSettings"] =
                json!({"host":field(t["host"].as_str()?)?,"path":field(t["path"].as_str()?)?})
        }
        "xhttp" => {
            stream["xhttpSettings"] = xhttp(
                t["path"].as_str()?,
                t["host"].as_str()?,
                t["mode"].as_str()?,
                t.get("extra"),
            )?
        }
        _ => return None,
    }
    Some(stream)
}

fn add_security(stream: &mut Value, tls: &Value, protocol: &str, address: &str) -> Option<()> {
    if tls["enabled"] != true || !matches!(tls["insecure"], Value::Null | Value::Bool(false)) {
        return None;
    }
    let sni = host(tls["server_name"].as_str().unwrap_or(address))?;
    if sni.eq_ignore_ascii_case("frommitm") {
        return None;
    }
    let mut opts = json!({"serverName":sni});
    if !tls["utls"].is_null() {
        if tls["utls"]["enabled"] != true {
            return None;
        }
        opts["fingerprint"] = json!(fingerprint(tls["utls"]["fingerprint"].as_str()?)?);
    }
    let r = &tls["reality"];
    if r.is_null() {
        if !tls["alpn"].is_null() {
            let protocols = tls["alpn"].as_array()?;
            for item in protocols {
                let v = field(item.as_str()?)?;
                if v.is_empty() || v.len() > 255 || v.eq_ignore_ascii_case("frommitm") {
                    return None;
                }
            }
            opts["alpn"] = json!(protocols);
        }
        stream["security"] = json!("tls");
        stream["tlsSettings"] = opts;
    } else {
        let key = r["public_key"].as_str()?;
        let sid = r["short_id"].as_str()?;
        if protocol != "vless"
            || r["enabled"] != true
            || !tls["server_name"].is_string()
            || !valid_reality(key, sid)
        {
            return None;
        }
        opts["password"] = json!(key);
        opts["shortId"] = json!(sid);
        opts["spiderX"] = json!(spider_path(r["spider_x"].as_str().unwrap_or("/"))?);
        if opts["fingerprint"].is_null() {
            opts["fingerprint"] = json!("chrome");
        }
        stream["security"] = json!("reality");
        stream["realitySettings"] = opts;
    }
    Some(())
}
