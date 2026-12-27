//! A selector change redirects new dials. Existing browser and TUN flows may
//! still be carrying traffic through an old exit after a successful PUT.
use super::{Engine, API_ERR};
use serde_json::{json, Value as V};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use uuid::Uuid;

fn obsolete(snapshot: &V, keep: &str) -> Result<Vec<Uuid>, String> {
    let rows = match snapshot.get("connections") {
        Some(V::Null) => return Ok(Vec::new()),
        Some(V::Array(rows)) => rows,
        _ => return Err(API_ERR.into()),
    };
    let mut ids = Vec::new();
    for row in rows {
        let path = row["chains"].as_array().ok_or(API_ERR)?;
        if path.iter().any(|tag| tag == "VPN") && !path.iter().any(|tag| tag == keep) {
            ids.push(Uuid::parse_str(row["id"].as_str().ok_or(API_ERR)?).map_err(|_| API_ERR)?);
        }
    }
    Ok(ids)
}

impl Engine {
    fn retire_old_flows(&self, keep: &str) -> Result<(), String> {
        // Never DELETE /connections: it also interrupts direct applications,
        // new flows, and the physical sockets Xray uses to reach its servers.
        let deadline = Instant::now() + Duration::from_secs(4);
        for _ in 0..3 {
            let ids = obsolete(&self.connections()?, keep)?;
            if ids.is_empty() {
                return Ok(());
            }
            let workers = ids.len().min(8);
            std::thread::scope(|scope| {
                for offset in 0..workers {
                    let ids = &ids;
                    scope.spawn(move || {
                        for id in ids.iter().skip(offset).step_by(workers) {
                            if Instant::now() >= deadline {
                                break;
                            }
                            // The application can close a flow itself mid-request.
                            // The fresh snapshot below is authoritative.
                            let _ = self.request(
                                self.client
                                    .delete(format!("{}/connections/{id}", self.controller)),
                                900,
                            );
                        }
                    });
                }
            });
        }
        if obsolete(&self.connections()?, keep)?.is_empty() {
            Ok(())
        } else {
            Err("Не удалось закрыть соединения предыдущего сервера.".into())
        }
    }

    fn set_exit(&self, id: &str) -> Result<(), String> {
        self.request(
            self.client
                .put(format!("{}/proxies/VPN", self.controller))
                .json(&json!({"name":id})),
            2000,
        )?;
        if self.get("/proxies/VPN", 1200)?["now"] != id {
            return Err(API_ERR.into());
        }
        Ok(())
    }

    /// Leave the routing engine and direct flows intact, but close the VPN
    /// path when no eligible exit is available. A rolled-back manual exit
    /// must not start carrying traffic again behind an offline indicator.
    pub(crate) fn park(&self) {
        let _guard = self.selection.lock().unwrap();
        if self
            .set_exit("WAIT")
            .and_then(|_| self.flush_dns())
            .and_then(|_| self.retire_old_flows("WAIT"))
            .is_err()
        {
            self.stop();
            return;
        }
        self.diagnostics.selected.lock().unwrap().clear();
        self.diagnostics.incident.store(false, Ordering::Release);
    }

    pub(crate) fn select(&self, id: &str, confirm: impl FnOnce() -> bool) -> Result<(), String> {
        let _guard = self.selection.lock().unwrap();
        let state = self.get("/proxies/VPN", 1200)?;
        let old = state["now"].as_str().ok_or(API_ERR)?;
        let allowed = state["all"].as_array().ok_or(API_ERR)?;
        if id == "WAIT" || !allowed.iter().any(|item| item == id) {
            return Err("Сервер недоступен для подключения.".into());
        }
        if old != id {
            let switched = self.set_exit(id).and_then(|()| {
                if old != "WAIT" {
                    // A fast failover can deliberately skip the named probe.
                    // Confirm the route itself before retiring any good flows.
                    self.flush_dns()?;
                    if !confirm() {
                        return Err("Новый маршрут не отвечает.".into());
                    }
                    self.retire_old_flows(id)?;
                }
                Ok(())
            });
            if let Err(error) = switched {
                // Even a timed-out PUT may have changed the active exit.
                if self
                    .set_exit(old)
                    .and_then(|_| self.flush_dns())
                    .and_then(|_| self.retire_old_flows(old))
                    .is_err()
                {
                    // Let the service handle loss of the core instead of
                    // displaying the previous server on an uncertain route.
                    self.stop();
                }
                return Err(error);
            }
        }
        *self.diagnostics.selected.lock().unwrap() = id.to_owned();
        self.diagnostics.incident.store(false, Ordering::Release);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_obsolete_vpn_flows_are_retired() {
        let first = Uuid::new_v4();
        let packet = Uuid::new_v4();
        let rows = json!({"connections":[
            {"id":first.to_string(),"chains":["old","VPN"],"metadata":{"network":"tcp"}},
            {"id":packet.to_string(),"chains":["older","VPN"],"metadata":{"network":"udp"}},
            {"id":"keep","chains":["new","VPN"]},
            {"id":"direct_app","chains":["direct"]},
            {"id":"uplink","chains":["direct"],"metadata":{"type":"socks/xray-uplink"}},
            {"id":"probe","chains":["old"]}
        ]});
        assert_eq!(obsolete(&rows, "new").unwrap(), vec![first, packet]);
        assert!(obsolete(&json!({"connections":null}), "new")
            .unwrap()
            .is_empty());
        assert!(obsolete(
            &json!({"connections":[{"id":"../","chains":["old","VPN"]}]}),
            "new"
        )
        .is_err());
    }
}
