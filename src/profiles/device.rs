//! Optional device registration. Consent belongs to a subscription, not to
//! provider-supplied JSON. Never send the Windows identifier itself.
use super::*;
use reqwest::header::HeaderValue;
use sha2::{Digest, Sha256};

const PROVIDER: &str = "sub.ascella.agency";
pub(crate) fn supported(input: &str) -> bool {
    input.len() <= MAX_LINK && Url::parse(input).is_ok_and(|url| trusted(&url))
}

fn trusted(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some(PROVIDER)
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

#[cfg(windows)]
fn machine_id() -> Option<uuid::Uuid> {
    use windows_sys::{core::w, Win32::System::Registry::*};
    let mut buf = [0u16; 64];
    let mut bytes = std::mem::size_of_val(&buf) as u32;
    // The string buffer and its size (in bytes) stay valid for this call.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Cryptography"),
            w!("MachineGuid"),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if result != 0 {
        return None;
    }
    let len = buf.iter().position(|&x| x == 0)?;
    uuid::Uuid::parse_str(&String::from_utf16(&buf[..len]).ok()?).ok()
}

#[cfg(not(windows))]
fn machine_id() -> Option<uuid::Uuid> {
    None
}

fn pseudonym(id: uuid::Uuid) -> Option<HeaderValue> {
    if id.is_nil() {
        return None;
    }
    let mut digest = Sha256::new();
    digest.update(b"SimpleVPN/device/v1/");
    digest.update(PROVIDER);
    digest.update(id.as_bytes());
    let mut value = HeaderValue::from_str(&format!("{:x}", digest.finalize())).ok()?;
    value.set_sensitive(true);
    Some(value)
}

pub(super) fn headers(url: &Url, consent: bool) -> Option<HeaderMap> {
    let mut map = HeaderMap::new();
    if consent {
        if !trusted(url) {
            return None;
        }
        map.insert("x-hwid", pseudonym(machine_id()?)?);
        map.insert("x-device-os", HeaderValue::from_static("Windows"));
    }
    Some(map)
}

pub(super) fn limit(headers: &HeaderMap) -> bool {
    ["x-hwid-limit", "x-hwid-max-devices-reached"]
        .iter()
        .any(|key| enabled(headers, key))
}

pub(super) fn enabled(headers: &HeaderMap, key: &str) -> bool {
    headers
        .get(key)
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"true") || v == "1")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_consent_is_origin_bound_and_off_by_default() {
        let url = Url::parse(&format!("https://{PROVIDER}/")).unwrap();
        assert!(trusted(&url));
        assert!(headers(&url, false).unwrap().is_empty());
        for v in [
            format!("https://{PROVIDER}.example/"),
            format!("https://{PROVIDER}@example.org/"),
            format!("https://{PROVIDER}:8080/"),
            format!("http://{PROVIDER}/"),
            format!("https://user@{PROVIDER}/"),
        ] {
            assert!(!supported(&v));
            assert!(headers(&Url::parse(&v).unwrap(), true).is_none());
        }
        let machine = uuid::Uuid::new_v4();
        let val = pseudonym(machine).unwrap();
        assert!(val.is_sensitive() && val.len() == 64);
        assert!(val == pseudonym(machine).unwrap());
        assert!(val != pseudonym(uuid::Uuid::new_v4()).unwrap());
        assert!(pseudonym(uuid::Uuid::nil()).is_none());
    }
}
