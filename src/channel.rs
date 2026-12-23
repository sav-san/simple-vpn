//! Local authenticated RPC. Only the installing account can read the service
//! session key. Every response is bound to the corresponding request nonce.
use crate::now;
use aes_gcm::{
    aead::{Aead, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use serde_json::{json, Value as V};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
type R<T> = Result<T, String>;
const ERROR: &str =
    "Нет связи с фоновой службой SimpleVPN. Проверьте установку и права пользователя.";
const LIMIT: usize = 4 * 1024 * 1024;
pub fn atomic(file: &Path, v: &V) -> R<()> {
    let path = file.with_extension("tmp");
    let err = |_| "Не удалось сохранить данные SimpleVPN.".to_string();
    let mut f = fs::File::create(&path).map_err(err)?;
    f.write_all(v.to_string().as_bytes()).map_err(err)?;
    f.sync_all().map_err(err)?;
    drop(f);
    fs::rename(path, file).map_err(err)
}
fn cipher(key: &[u8; 32]) -> Aes256Gcm {
    Aes256Gcm::new(key.into())
}
fn write(s: &mut TcpStream, c: &Aes256Gcm, aad: &[u8], value: &V) -> R<[u8; 12]> {
    let nonce: [u8; 12] = rand::random();
    let data = c
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                aad,
                msg: value.to_string().as_bytes(),
            },
        )
        .map_err(|_| ERROR)?;
    if data.len() > LIMIT {
        return Err("Слишком много данных.".into());
    }
    s.write_all(&(data.len() as u32).to_be_bytes())
        .and_then(|_| s.write_all(&nonce))
        .and_then(|_| s.write_all(&data))
        .map_err(|_| ERROR)?;
    Ok(nonce)
}
fn read(s: &mut TcpStream, c: &Aes256Gcm, aad: &[u8]) -> R<([u8; 12], V)> {
    let mut size = [0; 4];
    let mut nonce = [0; 12];
    s.read_exact(&mut size)
        .and_then(|_| s.read_exact(&mut nonce))
        .map_err(|_| ERROR)?;
    let size = u32::from_be_bytes(size) as usize;
    if size > LIMIT {
        return Err(ERROR.into());
    }
    let mut buf = vec![0; size];
    s.read_exact(&mut buf).map_err(|_| ERROR)?;
    let plain = c
        .decrypt(Nonce::from_slice(&nonce), Payload { aad, msg: &buf })
        .map_err(|_| ERROR)?;
    Ok((nonce, serde_json::from_slice(&plain).map_err(|_| ERROR)?))
}
pub fn request(file: &Path, cmd: &str, data: V) -> R<V> {
    let (port, key): (u16, [u8; 32]) =
        serde_json::from_slice(&fs::read(file).map_err(|_| ERROR)?).map_err(|_| ERROR)?;
    let mut s =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_secs(2))
            .map_err(|_| ERROR)?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(
        if matches!(cmd, "state" | "analytics" | "show" | "proxy") {
            3
        } else {
            60
        },
    )));
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    let c = cipher(&key);
    let nonce = write(
        &mut s,
        &c,
        b"rpc",
        &json!({"cmd":cmd,"data":data,"at":now()}),
    )?;
    let (_, mut v) = read(&mut s, &c, &nonce)?;
    if let Some(message) = v["error"].as_str() {
        return Err(message.into());
    }
    Ok(v["value"].take())
}
pub fn serve(file: &Path, handler: impl Fn(&str, V) -> R<V> + Send + Sync + 'static) -> R<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| ERROR)?;
    let key: [u8; 32] = rand::random();
    atomic(
        file,
        &json!([listener.local_addr().map_err(|_| ERROR)?.port(), key]),
    )?;
    let shared = Arc::new((
        handler,
        Mutex::new(HashMap::<[u8; 12], Instant>::new()),
        AtomicUsize::new(0),
        cipher(&key),
    ));
    thread::spawn(move || {
        for mut s in listener.incoming().flatten() {
            if shared.2.load(Ordering::Relaxed) >= 24 {
                continue;
            }
            shared.2.fetch_add(1, Ordering::Relaxed);
            let rpc = shared.clone();
            thread::spawn(move || {
                let t = Some(Duration::from_secs(5));
                let _ = s.set_read_timeout(t);
                let _ = s.set_write_timeout(t);
                if let Ok((nonce, mut v)) = read(&mut s, &rpc.3, b"rpc") {
                    let mut seen = rpc.1.lock().unwrap();
                    seen.retain(|_, at| at.elapsed() < Duration::from_secs(61));
                    if now().abs_diff(v["at"].as_u64().unwrap_or_default()) <= 30_000
                        && seen.len() < 2000
                        && seen.insert(nonce, Instant::now()).is_none()
                    {
                        drop(seen);
                        let data = v["data"].take();
                        let response = match rpc.0(v["cmd"].as_str().unwrap_or_default(), data) {
                            Ok(v) => json!({"value":v}),
                            Err(e) => json!({"error":e}),
                        };
                        let _ = write(&mut s, &rpc.3, &nonce, &response);
                    }
                }
                rpc.2.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip() {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        serve(&path, |cmd, data| {
            if cmd == "state" {
                Ok(data)
            } else {
                Err("Отказ".into())
            }
        })
        .unwrap();
        assert_eq!(request(&path, "state", json!("Привет")).unwrap(), "Привет");
        assert_eq!(request(&path, "invalid", V::Null).unwrap_err(), "Отказ");
        fs::remove_file(path).unwrap();
    }
}
