//! One worker for all subscriptions. Desktop activation only queues work.
//! Only the service reads the private URLs, including on an unattended boot.
use super::*;

const HOUR: u64 = 3_600_000;
const RETRY_MS: u64 = 5 * 60_000;

pub(super) fn hours(value: &V) -> Option<u64> {
    value.as_u64().filter(|n| REFRESH_HOURS.contains(n))
}

#[derive(Default)]
pub(super) struct Schedule {
    // IDs only. Overlapping service and desktop starts share outstanding work.
    startup: HashSet<String>,
    retries: HashMap<String, u64>,
    // A transfer can itself break the quiet window. Keep its result until it
    // is safe to reload, instead of perpetually downloading the same data.
    staged: HashMap<String, V>,
}

impl Schedule {
    pub(super) fn clear(&mut self, id: &str) {
        self.startup.remove(id);
        self.retries.remove(id);
        self.staged.remove(id);
    }

    fn due(&self, group: &V, interval: u64, now: u64, idle: bool) -> bool {
        if text(&group["url"]).is_empty() {
            return false;
        }
        let id = text(&group["id"]);
        if self.startup.contains(id) {
            return true;
        }
        idle && match self.retries.get(id) {
            Some(deadline) => now >= *deadline,
            None => now.saturating_sub(group["updated"].as_u64().unwrap_or(0)) >= interval,
        }
    }
}

impl Inner {
    pub(super) fn queue_startup(&mut self) {
        for g in list(&self.cfg["groups"]) {
            if !text(&g["url"]).is_empty() {
                let id = text(&g["id"]);
                self.refresh.clear(id);
                self.refresh.startup.insert(id.to_owned());
            }
        }
    }

    fn interval(&self) -> u64 {
        hours(&self.cfg["refreshHours"]).unwrap_or(1) * HOUR
    }

    fn can_refresh(&self, at: u64) -> bool {
        if self.closing
            || self.uninstall_until > at
            || self.protection.check().is_err()
            || self.test.is_some()
            || self.test_status["started"].is_number() && self.test_status["finished"].is_null()
        {
            return false;
        }
        let snap = self.live.as_ref().map(|l| l.monitor.snapshot());
        let state = snap.as_ref().unwrap_or(&self.pending);
        if matches!(
            text(&state["phase"]),
            "starting" | "testing" | "switching" | "degraded"
        ) || (self.live.is_some() && state["phase"] == "stopped")
            || (state["check"]["started"].is_number() && state["check"]["finished"].is_null())
        {
            return false;
        }
        !self.protection.enabled || (state["phase"] == "online" && state["activeId"].is_string())
    }
}

// Before 0.2.16 the parser discarded gRPC authority. Match the old
// representation once on upgrade, without reusing IDs across distinct exits.
fn migrate_grpc_choices(old: &V, fresh: &mut V, selected: &mut V) {
    if old["grpcAuthorityParsed"] == true || fresh["grpcAuthorityParsed"] != true {
        return;
    }
    let Some(servers) = fresh["servers"].as_array_mut() else {
        return;
    };
    let mut aliases: HashMap<V, Vec<usize>> = HashMap::new();
    for (index, server) in servers.iter().enumerate() {
        let out = &server["outbound"];
        if out["transport"]["type"] == "grpc" {
            let mut key = out.clone();
            if let Some(transport) = key["transport"].as_object_mut() {
                transport.remove("authority");
            }
            aliases.entry(key).or_default().push(index);
        }
    }
    for previous in list(&old["servers"]) {
        let Some(indices) = aliases.get(&previous["outbound"]) else {
            continue;
        };
        let priority = Priority::of(previous);
        // Keep exclusions on every alias. Do not silently promote or pick
        // a particular variant when the old record split into several.
        if priority == Priority::Blocked {
            for &index in indices {
                servers[index]["priority"] = json!(priority.key());
            }
        }
        if let [index] = indices.as_slice() {
            let server = &mut servers[*index];
            if priority == Priority::Favorite && Priority::of(server) == Priority::Normal {
                server["priority"] = json!(priority.key());
            }
            if previous["id"] == *selected {
                *selected = server["id"].clone();
            }
        }
    }
}

impl Service {
    pub(super) fn run_refresh_worker(self: Arc<Self>) {
        loop {
            if !self.traffic.lock().unwrap().waiting_for_network() {
                self.refresh_once(
                    |after| self.traffic.lock().unwrap().idle_for_refresh(now(), after),
                    group,
                );
            }
            thread::sleep(Duration::from_secs(2));
            if self.inner.lock().unwrap().closing {
                break;
            }
        }
    }

    fn refresh_once(
        self: &Arc<Self>,
        idle: impl Fn(u64) -> bool,
        fetch: impl FnOnce(&str, &V) -> R<V>,
    ) {
        let (old, staged) = {
            let Ok(_gate) = self.commands.try_lock() else {
                return;
            };
            let mut i = self.inner.lock().unwrap();
            let at = now();
            let quiet = i.refresh.startup.is_empty() && idle(0);
            let interval = i.interval();
            let Some(g) = list(&i.cfg["groups"])
                .iter()
                .find(|g| i.refresh.due(g, interval, at, quiet))
            else {
                return;
            };
            if !i.can_refresh(at) {
                return;
            }
            let old = g.clone();
            let staged = i.refresh.staged.remove(text(&old["id"])).filter(|fresh| {
                at.saturating_sub(fresh["updated"].as_u64().unwrap_or_default()) < interval
            });
            (old, staged)
        };

        // HTTPS may take 15 s. Keep Stop, the Kill Switch and settings responsive.
        let result = staged
            .map(Ok)
            .unwrap_or_else(|| fetch(text(&old["url"]), &old));
        let _gate = self.commands.lock().unwrap();
        let id = text(&old["id"]);
        let outcome = {
            let mut i = self.inner.lock().unwrap();
            // Don't resurrect a deleted group or overwrite a newer manual update.
            let Some(pos) = list(&i.cfg["groups"]).iter().position(|g| *g == old) else {
                return;
            };
            if i.closing {
                return;
            }
            match result {
                Err(e) => Err(e),
                Ok(fresh) => {
                    let at = now();
                    let startup = i.refresh.startup.contains(id);
                    if !i.refresh.due(&old, i.interval(), at, true) {
                        return;
                    }
                    // Require a sample newer than the response before replacing
                    // a live route. A game may have started during the transfer.
                    let downloaded = fresh["updated"].as_u64().unwrap_or(at);
                    if !i.can_refresh(at)
                        || (!startup && routing_changed(&old, &fresh) && !idle(downloaded))
                    {
                        i.refresh.staged.insert(id.to_owned(), fresh);
                        return;
                    }
                    let cfg = i.cfg.clone();
                    let wanted = i.wanted;
                    drop(i);
                    self.apply_refresh(cfg, pos, fresh, wanted)
                }
            }
        };
        if outcome.is_err() {
            let mut i = self.inner.lock().unwrap();
            i.refresh.clear(id);
            i.refresh.retries.insert(id.to_owned(), now() + RETRY_MS);
            i.log("Не удалось обновить подписку");
        }
    }

    pub(super) fn apply_refresh(
        self: &Arc<Self>,
        mut cfg: V,
        pos: usize,
        mut fresh: V,
        wanted: bool,
    ) -> R<()> {
        let old = &cfg["groups"][pos];
        if (fresh["deviceRequired"] == true || fresh["notes"].as_u64().unwrap_or_default() > 0)
            && list(&fresh["servers"]).len() < list(&old["servers"]).len()
        {
            return Err("Провайдер прислал сокращённый список со служебным сообщением. Прежние серверы сохранены.".into());
        }
        let id = text(&old["id"]).to_owned();
        let changed = routing_changed(old, &fresh);
        let mut selected = refreshed_selection(old, &fresh, &cfg["selectedId"]);
        // Merge at commit time, including edits made while the download was staged.
        choices::restore(old, &mut fresh, &mut selected)?;
        migrate_grpc_choices(old, &mut fresh, &mut selected);
        cfg["selectedId"] = selected;
        cfg["groups"][pos] = fresh;
        self.commit(cfg, changed, wanted)?;
        let mut i = self.inner.lock().unwrap();
        i.refresh.clear(&id);
        i.log("Подписка обновлена");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_profile(test: impl FnOnce(&Arc<Service>, &std::path::Path)) {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir_all(root.join("private")).unwrap();
        let mut cfg = empty();
        let mut remote = group("trojan://fake@proxy.example:443#Latvia", &V::Null).unwrap();
        remote["url"] = json!("https://provider.invalid/sub");
        let local = group("trojan://fake@other.example:443#Sweden", &V::Null).unwrap();
        cfg["selectedId"] = remote["servers"][0]["id"].clone();
        cfg["groups"] = json!([remote, local]);
        channel::atomic(&root.join("private/settings.json"), &cfg).unwrap();
        let svc = Service::load(root.clone()).unwrap();
        test(&svc, &root);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn incomplete_update_does_not_remove_saved_exits() {
        with_profile(|svc, _| {
            let mut cfg = svc.inner.lock().unwrap().cfg.clone();
            let mut partial = cfg["groups"][0].clone();
            let other = cfg["groups"][1]["servers"][0].clone();
            cfg["groups"][0]["servers"]
                .as_array_mut()
                .unwrap()
                .push(other);
            partial["notes"] = json!(2);
            let before = fs::read(&svc.file).unwrap();
            assert!(svc
                .apply_refresh(cfg, 0, partial, false)
                .unwrap_err()
                .contains("сокращённый"));
            assert_eq!(before, fs::read(&svc.file).unwrap());
        });
    }

    fn unexpected(_: &str, _: &V) -> R<V> {
        panic!("no download should be made")
    }

    fn refreshed(url: &str, old: &V) -> R<V> {
        assert_eq!(url, "https://provider.invalid/sub");
        let mut next = old.clone();
        next["title"] = json!("New title");
        next["updated"] = json!(now());
        Ok(next)
    }

    #[test]
    fn importing_a_saved_url_returns_a_public_snapshot_without_fetch_or_restart() {
        with_profile(|svc, _| {
            let before = fs::read(&svc.file).unwrap();
            let serial = {
                let mut i = svc.inner.lock().unwrap();
                // Downloading a new URL is forbidden with the Kill Switch offline.
                i.protection.enabled = true;
                i.serial
            };
            let state = svc
                .command("import", json!("  https://provider.invalid/sub  "))
                .unwrap();
            assert_eq!(state["existingGroupId"], state["groups"][0]["id"]);
            assert_eq!(state["groups"][0]["servers"][0]["name"], "Latvia");
            assert_eq!(list(&state["groups"]).len(), 2);
            assert!(!state.to_string().contains("provider.invalid"));
            assert!(!state.to_string().contains("fake"));
            assert!(svc
                .command("state", V::Null)
                .unwrap()
                .get("existingGroupId")
                .is_none());
            assert!(svc
                .command("import", json!("https://provider.invalid/new"))
                .is_err());
            assert_eq!(svc.inner.lock().unwrap().serial, serial);
            assert_eq!(fs::read(&svc.file).unwrap(), before);
        });
    }

    #[test]
    fn priorities_are_local_persistent_and_do_not_restart_the_service() {
        with_profile(|svc, root| {
            let state = svc.command("state", V::Null).unwrap();
            let id = state["groups"][0]["servers"][0]["id"].clone();
            let serial = svc.inner.lock().unwrap().serial;
            let file = fs::read(&svc.file).unwrap();
            for bad in [
                json!({"id":id,"priority":"default"}),
                json!({"id":"missing","priority":"blocked"}),
                json!({"id":id,"priority":null}),
            ] {
                assert!(svc.command("priority", bad).is_err());
                assert_eq!(fs::read(&svc.file).unwrap(), file);
            }
            for kind in ["favorite", "normal", "blocked"] {
                let v = svc
                    .command("priority", json!({"id":id,"priority":kind}))
                    .unwrap();
                assert_eq!(v["groups"][0]["servers"][0]["priority"], kind);
                assert_eq!(v["groups"][1], state["groups"][1]);
                assert_eq!(v["selectedId"], state["selectedId"]);
                assert_eq!(svc.inner.lock().unwrap().serial, serial);
                let reloaded = Service::load(root.to_owned()).unwrap();
                let saved = reloaded.command("state", V::Null).unwrap();
                assert_eq!(saved["groups"], v["groups"]);
            }
            {
                let mut i = svc.inner.lock().unwrap();
                i.cfg["auto"] = json!(true);
                i.visible = public(&i.cfg);
            }
            let picked = svc.command("pick", id.clone()).unwrap();
            assert_eq!(picked["selectedId"], id);
            assert_eq!(picked["auto"], true);
            assert_eq!(picked["wanted"], false);
            assert!(Service::load(root.to_owned())
                .unwrap()
                .command("state", V::Null)
                .unwrap()["selectedId"]
                .is_null());
        });
    }

    #[test]
    fn uuid_spelling_keeps_legacy_ids_selection_and_priorities_without_restart() {
        with_profile(|original, root| {
            let uuid = "bf000d23-0752-40b4-affe-68f7707a9661";
            let upper = uuid.to_ascii_uppercase();
            let link =
                |id: &str, port: u16| format!("vless://{id}@node.example:{port}?security=tls");
            let mut old = group(
                &format!("{}\n{}", link(uuid, 443), link(uuid, 8443)),
                &V::Null,
            )
            .unwrap();
            old["url"] = json!("https://provider.invalid/sub");
            old["servers"][0]["outbound"]["uuid"] = json!(upper);
            old["servers"][0]["id"] = json!("legacy");
            old["servers"][0]["priority"] = json!("blocked");
            old["servers"][1]["priority"] = json!("favorite");
            let favorite = old["servers"][1]["id"].clone();
            let mut cfg = empty();
            cfg["selectedId"] = json!("legacy");
            cfg["groups"] = json!([old]);
            channel::atomic(&original.file, &cfg).unwrap();
            let svc = Service::load(root.to_owned()).unwrap();
            let (cfg, serial) = {
                let i = svc.inner.lock().unwrap();
                (i.cfg.clone(), i.serial)
            };
            let old = &cfg["groups"][0];
            // Reverse the order, swap letter case and include a duplicate alias.
            let input = format!(
                "{}\n{}\n{}",
                link(&upper, 8443),
                link(uuid, 443),
                link(&upper, 443)
            );
            let mut fresh = group(&input, old).unwrap();
            fresh["url"] = old["url"].clone();
            assert!(!routing_changed(old, &fresh));
            svc.apply_refresh(cfg, 0, fresh, false).unwrap();
            assert_eq!(svc.inner.lock().unwrap().serial, serial);
            let reloaded = Service::load(root.to_owned()).unwrap();
            let state = reloaded.command("state", V::Null).unwrap();
            let rows = list(&state["groups"][0]["servers"]);
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0]["id"], favorite);
            assert_eq!(rows[0]["priority"], "favorite");
            assert_eq!(rows[1]["id"], "legacy");
            assert_eq!(rows[1]["priority"], "blocked");
            assert_eq!(state["selectedId"], "legacy");
        });
    }

    #[test]
    fn a_blocked_legacy_alias_wins_when_uuid_spellings_merge() {
        let link = "vless://bf000d23-0752-40b4-affe-68f7707a9661@node.example:443";
        let mut old = group(link, &V::Null).unwrap();
        let mut blocked = old["servers"][0].clone();
        blocked["id"] = json!("blocked-alias");
        blocked["priority"] = json!("blocked");
        old["servers"][0]["priority"] = json!("favorite");
        old["servers"].as_array_mut().unwrap().push(blocked);
        let fresh = group(link, &old).unwrap();
        assert_eq!(fresh["servers"][0]["id"], "blocked-alias");
        assert_eq!(
            refreshed_selection(&old, &fresh, &old["servers"][0]["id"]),
            "blocked-alias"
        );
        let moved = group(&link.replace("node.example", "other.example"), &old).unwrap();
        assert_ne!(moved["servers"][0]["id"], "blocked-alias");
        assert!(routing_changed(&old, &moved));
    }

    #[test]
    fn legacy_grpc_migrates_choices_once_and_keeps_distinct_authorities_separate() {
        let url = "vless://bf000d23-0752-40b4-affe-68f7707a9661@node.example:443?security=tls&type=grpc&serviceName=api";
        let mut legacy = group(url, &V::Null).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("grpcAuthorityParsed");
        legacy["servers"][0]["priority"] = json!("favorite");
        let mut selected = legacy["servers"][0]["id"].clone();
        let a = format!("{url}&authority=first.example");
        let b = format!("{url}&authority=second.example");
        let mut one = group(&a, &legacy).unwrap();
        assert_ne!(one["servers"][0]["id"], selected);
        migrate_grpc_choices(&legacy, &mut one, &mut selected);
        assert_eq!(one["servers"][0]["priority"], "favorite");
        assert_eq!(one["servers"][0]["id"], selected);
        let mut split = group(&format!("{a}\n{b}"), &legacy).unwrap();
        assert_ne!(split["servers"][0]["id"], split["servers"][1]["id"]);
        let mut original = legacy["servers"][0]["id"].clone();
        migrate_grpc_choices(&legacy, &mut split, &mut original);
        assert!(list(&split["servers"])
            .iter()
            .all(|s| Priority::of(s) == Priority::Normal));
        assert_eq!(original, legacy["servers"][0]["id"]);
        legacy["servers"][0]["priority"] = json!("blocked");
        migrate_grpc_choices(&legacy, &mut split, &mut original);
        assert!(list(&split["servers"])
            .iter()
            .all(|s| Priority::of(s) == Priority::Blocked));

        // A server whose authority genuinely changes later is a new exit.
        let mut current = group(url, &V::Null).unwrap();
        current["servers"][0]["priority"] = json!("favorite");
        let mut next = group(&a, &current).unwrap();
        choices::restore(&current, &mut next, &mut original).unwrap();
        migrate_grpc_choices(&current, &mut next, &mut original);
        assert_eq!(next["servers"][0]["priority"], "normal");
    }

    #[test]
    fn interval_is_validated_persisted_and_does_not_restart_the_service() {
        with_profile(|svc, root| {
            let state = svc.command("state", V::Null).unwrap();
            assert_eq!(state["refreshHours"], 1);
            let serial = svc.inner.lock().unwrap().serial;
            for h in REFRESH_HOURS {
                let v = svc.command("refreshHours", json!(h)).unwrap();
                assert_eq!(v["refreshHours"], h);
                assert_eq!(v["selectedId"], state["selectedId"]);
                assert_eq!(v["groups"], state["groups"]);
                assert_eq!(svc.inner.lock().unwrap().serial, serial);
            }
            for bad in [
                json!(0),
                json!(3),
                json!(24),
                json!(-1),
                json!("2"),
                V::Null,
            ] {
                assert!(svc.command("refreshHours", bad).is_err());
            }
            let reloaded = Service::load(root.to_owned()).unwrap();
            assert_eq!(
                reloaded.command("state", V::Null).unwrap()["refreshHours"],
                6
            );
        });
    }

    #[test]
    fn old_daily_interval_migrates_to_six_hours_without_touching_profiles() {
        with_profile(|svc, root| {
            let mut cfg = svc.inner.lock().unwrap().cfg.clone();
            cfg["refreshHours"] = json!(24);
            channel::atomic(&svc.file, &cfg).unwrap();
            let upgraded = Service::load(root.to_owned()).unwrap();
            let state = upgraded.command("state", V::Null).unwrap();
            assert_eq!(state["refreshHours"], 6);
            assert_eq!(upgraded.inner.lock().unwrap().interval(), 6 * HOUR);
            assert_eq!(
                serde_json::from_slice::<V>(&fs::read(&svc.file).unwrap()).unwrap(),
                cfg
            );
            upgraded.command("pick", cfg["selectedId"].clone()).unwrap();
            cfg["refreshHours"] = json!(6);
            assert_eq!(
                serde_json::from_slice::<V>(&fs::read(&svc.file).unwrap()).unwrap(),
                cfg
            );
        });
    }

    #[test]
    fn scheduled_refresh_needs_both_expiry_and_idle_for_every_interval() {
        let g = json!({"url":"https://provider.invalid/sub", "id":"a", "updated":500});
        let mut schedule = Schedule::default();
        for h in REFRESH_HOURS {
            let interval = h * HOUR;
            assert!(!schedule.due(&g, interval, 499 + interval, true));
            assert!(!schedule.due(&g, interval, 500 + interval, false));
            assert!(schedule.due(&g, interval, 500 + interval, true));
        }
        schedule.retries.insert("a".into(), RETRY_MS);
        assert!(!schedule.due(&g, HOUR, RETRY_MS - 1, true));
        assert!(!schedule.due(&g, HOUR, RETRY_MS, false));
        assert!(schedule.due(&g, HOUR, RETRY_MS, true));
    }

    #[test]
    fn startup_coalesces_pending_launches_but_later_launch_fetches_again() {
        with_profile(|svc, _| {
            svc.inner.lock().unwrap().queue_startup();
            svc.command("appStarted", V::Null).unwrap();
            svc.refresh_once(|_| false, refreshed);
            let state = svc.command("state", V::Null).unwrap();
            assert_eq!(state["groups"][0]["title"], "New title");
            assert!(!state.to_string().contains("provider.invalid"));
            svc.refresh_once(|_| true, unexpected);
            svc.command("appStarted", V::Null).unwrap();
            svc.refresh_once(
                |_| false,
                |url, old| {
                    // Both the RPC gate and the settings lock must be free during HTTPS.
                    svc.command("refreshHours", json!(6)).unwrap();
                    let mut next = refreshed(url, old)?;
                    next["title"] = json!("Later title");
                    Ok(next)
                },
            );
            let state = svc.command("state", V::Null).unwrap();
            assert_eq!(state["groups"][0]["title"], "Later title");
            assert_eq!(state["refreshHours"], 6);
            svc.refresh_once(|_| true, unexpected);
        });
    }

    #[test]
    fn protection_and_active_tests_defer_startup_without_losing_it() {
        with_profile(|svc, _| {
            svc.command("appStarted", V::Null).unwrap();
            svc.inner.lock().unwrap().protection.enabled = true;
            svc.refresh_once(|_| true, unexpected);
            {
                let mut i = svc.inner.lock().unwrap();
                i.protection.enabled = false;
                i.test_status = json!({"started":now()});
            }
            svc.refresh_once(|_| true, unexpected);
            svc.inner.lock().unwrap().test_status = V::Null;
            for phase in ["starting", "testing", "switching", "degraded"] {
                svc.inner.lock().unwrap().pending["phase"] = json!(phase);
                svc.refresh_once(|_| true, unexpected);
            }
            svc.inner.lock().unwrap().pending["phase"] = json!("stopped");
            svc.refresh_once(|_| false, refreshed);
            assert_eq!(
                svc.command("state", V::Null).unwrap()["groups"][0]["title"],
                "New title"
            );
        });
    }

    #[test]
    fn failed_refresh_preserves_profiles_and_new_launch_bypasses_backoff() {
        with_profile(|svc, _| {
            let before = fs::read(&svc.file).unwrap();
            svc.command("appStarted", V::Null).unwrap();
            svc.refresh_once(|_| false, |_, _| Err("private error".into()));
            assert_eq!(fs::read(&svc.file).unwrap(), before);
            assert!(!svc
                .command("state", V::Null)
                .unwrap()
                .to_string()
                .contains("private error"));
            svc.refresh_once(|_| true, unexpected);
            svc.command("appStarted", V::Null).unwrap();
            svc.refresh_once(|_| false, refreshed);
            assert_eq!(
                svc.command("state", V::Null).unwrap()["groups"][0]["title"],
                "New title"
            );
        });
    }

    #[test]
    fn pending_result_cannot_replace_a_newer_manual_update() {
        with_profile(|svc, _| {
            svc.command("appStarted", V::Null).unwrap();
            svc.refresh_once(
                |_| false,
                |url, old| {
                    let cfg = svc.inner.lock().unwrap().cfg.clone();
                    let mut manual = refreshed(url, old)?;
                    manual["title"] = json!("Manual");
                    svc.apply_refresh(cfg, 0, manual, false)?;
                    refreshed(url, old)
                },
            );
            assert_eq!(
                svc.command("state", V::Null).unwrap()["groups"][0]["title"],
                "Manual"
            );
        });
    }

    #[test]
    fn missing_server_returns_after_restart_then_an_explicit_reset_sticks() {
        let Some(binary) = std::env::var_os("SING_BOX") else {
            return;
        };
        with_profile(|svc, root| {
            fs::create_dir(root.join("core")).unwrap();
            fs::hard_link(&binary, &svc.binary)
                .or_else(|_| fs::copy(&binary, &svc.binary).map(|_| ()))
                .unwrap();
            let update = |svc: &Arc<Service>, links: &str| {
                let cfg = svc.inner.lock().unwrap().cfg.clone();
                let mut next = group(links, &cfg["groups"][0]).unwrap();
                next["url"] = cfg["groups"][0]["url"].clone();
                svc.apply_refresh(cfg, 0, next, false).unwrap();
                svc.command("state", V::Null).unwrap()
            };
            let id = svc.command("state", V::Null).unwrap()["selectedId"].clone();
            svc.command("priority", json!({"id":id,"priority":"favorite"}))
                .unwrap();
            let partial = "trojan://other@uk.example:443#UK";
            let complete = "trojan://new@new.example:443#Latvia\ntrojan://other@uk.example:443#UK";
            let state = update(svc, partial);
            assert!(state["groups"][0].get("priorityHistory").is_none());
            let saved = svc.inner.lock().unwrap().cfg["groups"][0]["priorityHistory"].clone();
            assert_eq!(list(&saved).len(), 1);
            for secret in ["fake", "proxy.example", "Latvia"] {
                assert!(!saved.to_string().contains(secret));
            }
            let reloaded = Service::load(root.to_owned()).unwrap();
            let state = update(&reloaded, complete);
            let restored = &state["groups"][0]["servers"][0];
            assert_eq!(restored["priority"], "favorite");
            assert_ne!(restored["id"], id);
            reloaded
                .command("priority", json!({"id":restored["id"],"priority":"normal"}))
                .unwrap();
            update(&reloaded, partial);
            assert_eq!(
                update(&reloaded, complete)["groups"][0]["servers"][0]["priority"],
                "normal"
            );
        });
    }

    #[test]
    fn changed_routes_wait_for_a_fresh_quiet_sample_and_reuse_the_download() {
        let Some(binary) = std::env::var_os("SING_BOX") else {
            return;
        };
        with_profile(|svc, root| {
            fs::create_dir(root.join("core")).unwrap();
            fs::hard_link(&binary, &svc.binary)
                .or_else(|_| fs::copy(&binary, &svc.binary).map(|_| ()))
                .unwrap();
            let serial = {
                let mut i = svc.inner.lock().unwrap();
                i.cfg["groups"][0]["updated"] = json!(now() - 2 * HOUR);
                i.serial
            };
            svc.refresh_once(|_| false, unexpected);
            svc.refresh_once(
                |after| after == 0,
                |url, old| {
                    let mut next = group("trojan://fake@new.example:443#Netherlands\ntrojan://fake@proxy.example:443#Russia", old)?;
                    next["url"] = json!(url);
                    Ok(next)
                },
            );
            assert_eq!(svc.inner.lock().unwrap().refresh.staged.len(), 1);
            let id = svc.command("state", V::Null).unwrap()["selectedId"].clone();
            svc.command("priority", json!({"id":id,"priority":"blocked"}))
                .unwrap();
            svc.refresh_once(|_| false, unexpected);
            assert_eq!(svc.inner.lock().unwrap().serial, serial);
            svc.refresh_once(|_| true, unexpected);
            let i = svc.inner.lock().unwrap();
            assert!(i.refresh.staged.is_empty());
            assert_eq!(i.cfg["groups"][0]["servers"][0]["name"], "Netherlands");
            assert_eq!(i.cfg["groups"][0]["servers"][0]["priority"], "normal");
            assert_eq!(i.cfg["groups"][0]["servers"][1]["id"], id);
            assert_eq!(i.cfg["groups"][0]["servers"][1]["priority"], "blocked");
            assert_eq!(i.serial, serial + 1);
        });
    }
}
