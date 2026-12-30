//! Single-origin subset of Xray's SplitHTTPConfig. Never let a subscription
//! supply a second StreamConfig (downloadSettings) or raw core parameters.
use serde_json::Value;

// Xray Int32Range accepts a number, a decimal string, or two bounds. Keep
// the original representation. A standalone zero requests core defaults.
fn range_max(v: &Value, limit: u64) -> Option<u64> {
    fn number(s: &str) -> Option<u64> {
        if s.len() > 10 || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    }
    let (lo, hi) = if let Some(n) = v.as_u64() {
        (n, n)
    } else {
        let s = v.as_str()?;
        let (lo, hi) = s.split_once('-').unwrap_or((s, s));
        (number(lo)?, number(hi)?)
    };
    (lo <= hi && hi <= limit && (hi == 0 || lo > 0)).then_some(hi)
}

fn xmux(v: &Value) -> Option<()> {
    let mut connections = 0;
    let mut concurrency = 0;
    for (key, val) in v.as_object()? {
        match key.as_str() {
            "maxConnections" => connections = range_max(val, 128)?,
            "maxConcurrency" => concurrency = range_max(val, 1024)?,
            "cMaxReuseTimes" | "hMaxRequestTimes" => {
                range_max(val, 1_000_000)?;
            }
            "hMaxReusableSecs" => {
                range_max(val, 604_800)?;
            }
            "hKeepAlivePeriod" if (-1..=86_400).contains(&val.as_i64()?) => {}
            _ => return None,
        }
    }
    (connections == 0 || concurrency == 0).then_some(())
}

fn headers(v: &Value) -> Option<()> {
    let mut seen = std::collections::HashSet::new();
    for (name, value) in v.as_object()? {
        let key = name.to_ascii_lowercase();
        let text = value.as_str()?;
        if !matches!(key.as_str(), "pragma" | "cache-control" | "accept")
            || !seen.insert(key)
            || text.len() > 512
            || !text.bytes().all(|b| (32..=126).contains(&b))
        {
            return None;
        }
    }
    Some(())
}

// Session, sequence and padding names can become HTTP header names.
// Empty names ask Xray to generate its built-in names.
fn metadata_key(name: &str) -> bool {
    name.len() <= 80
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "host"
                | "connection"
                | "transfer-encoding"
                | "content-length"
                | "te"
                | "trailer"
                | "upgrade"
                | "keep-alive"
                | "proxy-connection"
                | "proxy-authorization"
                | "authorization"
                | "cookie"
                | "expect"
        )
}

pub(super) fn validate(extra: &Value, mode: &str) -> Option<Value> {
    let mut safe = serde_json::Map::new();
    for (key, val) in extra.as_object()? {
        let valid = match key.as_str() {
            "downloadSettings" if val.is_null() => continue,
            "headers" => headers(val).is_some(),
            "xmux" => xmux(val).is_some(),
            "noGRPCHeader" | "noSSEHeader" | "xPaddingObfsMode" => val.is_boolean(),
            "xPaddingBytes" => range_max(val, 16_384).is_some(),
            "uplinkChunkSize" => range_max(val, 65_536).is_some(),
            "scMaxEachPostBytes" => range_max(val, 4_194_304).is_some(),
            "scMinPostsIntervalMs" => range_max(val, 60_000).is_some(),
            "scStreamUpServerSecs" => range_max(val, 86_400).is_some(),
            "scMaxBufferedPosts" => val.as_u64()? <= 1024,
            "serverMaxHeaderBytes" => val.as_u64()? <= 1_048_576,
            "seqKey" | "sessionIDKey" | "uplinkDataKey" | "xPaddingKey" | "xPaddingHeader" => {
                metadata_key(val.as_str()?)
            }
            "seqPlacement" | "sessionIDPlacement" => {
                matches!(val.as_str()?, "" | "path" | "header" | "query" | "cookie")
            }
            "xPaddingPlacement" => {
                matches!(
                    val.as_str()?,
                    "" | "header" | "query" | "cookie" | "queryInHeader"
                )
            }
            "xPaddingMethod" => matches!(val.as_str()?, "" | "repeat-x" | "tokenish"),
            "uplinkDataPlacement" => match val.as_str()? {
                "" | "body" | "auto" => true,
                "cookie" | "header" => mode == "packet-up",
                _ => false,
            },
            "uplinkHTTPMethod" => match val.as_str()?.to_ascii_uppercase().as_str() {
                "" | "POST" => true,
                "GET" => mode == "packet-up",
                _ => false,
            },
            _ => return None,
        };
        if !valid {
            return None;
        }
        safe.insert(key.clone(), val.clone());
    }
    Some(Value::Object(safe))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bounded_packet_options_survive_normalization() {
        let v = json!({
            "xmux":{"maxConnections":"8-8","hKeepAlivePeriod":30,
                "hMaxRequestTimes":"300-600","hMaxReusableSecs":"900-1800"},
            "headers":{"Pragma":"no-cache","Cache-Control":"no-cache"},
            "noGRPCHeader":true,"seqPlacement":"query","seqKey":"sequence",
            "sessionIDPlacement":"query","sessionIDKey":"session",
            "uplinkDataPlacement":"header","uplinkDataKey":"X-Data",
            "uplinkChunkSize":2048,"uplinkHTTPMethod":"GET",
            "scMaxBufferedPosts":200,"scMaxEachPostBytes":2048,
            "scMinPostsIntervalMs":"1-2","serverMaxHeaderBytes":65536
        });
        assert_eq!(validate(&v, "packet-up").as_ref(), Some(&v));
        assert!(validate(&v, "stream-up").is_none());
        let defaults = json!({"xmux":{"maxConcurrency":"16-32","maxConnections":0,
            "hKeepAlivePeriod":-1},"xPaddingBytes":"100-1000"});
        assert_eq!(validate(&defaults, "auto").as_ref(), Some(&defaults));
    }

    #[test]
    fn unsafe_or_ambiguous_options_reject_the_entire_record() {
        for v in [
            json!({"downloadSettings":{"address":"other.example"}}),
            json!({"extra":{"sockopt":{}}}),
            json!({"headers":{"Host":"other.example"}}),
            json!({"headers":{"Pragma":"x\r\nY: z"}}),
            json!({"headers":{"Accept":"text/plain","ACCEPT":"*/*"}}),
            json!({"headers":{"Authorization":"anything"}}),
            json!({"sessionIDKey":"host"}),
            json!({"seqKey":"a\nb"}),
            json!({"uplinkHTTPMethod":"CONNECT"}),
            json!({"scMaxEachPostBytes":"1-999999999"}),
            json!({"scMinPostsIntervalMs":"5-2"}),
            json!({"scMaxBufferedPosts":-1}),
            json!({"sessionIDLength":"1-999999"}),
            json!({"xmux":{"maxConcurrency":3,"maxConnections":"2-8"}}),
            json!({"xmux":{"hKeepAlivePeriod":"5"}}),
            json!({"xmux":{"maxConnections":3.5}}),
            json!({"noGRPCHeader":1}),
        ] {
            assert!(validate(&v, "packet-up").is_none());
        }
    }
}
