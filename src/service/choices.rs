//! Reconcile local priorities separately from live route IDs. Credentials and
//! transport settings can change without changing the user's notion of a node.
use super::*;
use std::sync::LazyLock;

const HISTORY_LIMIT: usize = 256;

struct Choice {
    exact: String,
    route: String,
    endpoint: String,
    label: String,
    priority: Priority,
    selected: bool,
}

fn label(name: &str) -> String {
    // Drop a provider's changing traffic counter, preserving node numbers and
    // prefixes such as "[Обход LTE]". A country flag alone is not an identity.
    static QUOTA: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)\s*\[\s*\d+(?:[.,]\d+)?\s*(?:[kmgt]i?b|[кмгт]б)\s*\]$").unwrap()
    });
    let name = name
        .chars()
        .filter(|c| !('\u{1f1e6}'..='\u{1f1ff}').contains(c))
        .collect::<String>()
        .to_lowercase();
    QUOTA
        .replace(name.trim(), "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl Choice {
    fn from_server(group: &str, server: &V) -> Self {
        let out = &server["outbound"];
        let transport = &out["transport"];
        let host = text(&out["server"])
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let name = label(text(&server["name"]));
        // A new gRPC authority is a different exit, even on the same socket.
        let family = json!([
            group,
            out["type"],
            transport["type"],
            transport["authority"],
            out["tls"].is_object(),
            out["tls"]["reality"].is_object()
        ]);
        let hash = |v: V| format!("{:x}", Sha256::digest(v.to_string()));
        Self {
            exact: hash(json!([group, out])),
            // On shared hosts a path or SNI can still identify a node after
            // credentials rotate, even when the displayed names are identical.
            route: hash(json!([
                family,
                host,
                out["server_port"],
                transport,
                out["tls"]["server_name"]
            ])),
            endpoint: hash(json!([family, host, out["server_port"]])),
            label: if name.is_empty() || name == host {
                String::new()
            } else {
                hash(json!([family, name]))
            },
            priority: Priority::of(server),
            selected: false,
        }
    }

    fn from_history(row: &V) -> Option<Self> {
        let priority = Priority::parse(&row["priority"]).ok()?;
        (priority != Priority::Normal).then(|| Self {
            exact: text(&row["exact"]).to_owned(),
            route: text(&row["route"]).to_owned(),
            endpoint: text(&row["endpoint"]).to_owned(),
            label: text(&row["label"]).to_owned(),
            priority,
            selected: false,
        })
    }

    fn history(&self) -> V {
        json!({"exact":self.exact, "route":self.route, "endpoint":self.endpoint, "label":self.label,
            "priority":self.priority.key()})
    }
}

// Count *all* rows on both sides, including ordinary and already matched
// servers. Filtering them out would make ambiguous names appear unique.
fn unique(
    rows: &[Choice],
    key: fn(&Choice) -> (&str, &str),
) -> HashMap<(&str, &str), Option<usize>> {
    let mut keys = HashMap::new();
    for (i, row) in rows.iter().enumerate() {
        let pair = key(row);
        if !pair.0.is_empty() {
            keys.entry(pair)
                .and_modify(|slot| *slot = None)
                .or_insert(Some(i));
        }
    }
    keys
}

pub(super) fn restore(old: &V, fresh: &mut V, selected: &mut V) -> R<()> {
    let gid = text(&old["id"]);
    if gid.is_empty() || old["id"] != fresh["id"] {
        return Err("Не совпадает идентификатор подписки.".into());
    }
    let mut previous: Vec<Choice> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for server in list(&old["servers"]) {
        let mut choice = Choice::from_server(gid, server);
        choice.selected = server["id"] == *selected;
        if let Some(&i) = seen.get(&choice.exact) {
            // Different legacy UUID spellings can merge into one route.
            let prior = &mut previous[i];
            if choice.priority == Priority::Blocked || prior.priority == Priority::Normal {
                prior.priority = choice.priority;
            }
            prior.selected |= choice.selected;
        } else {
            seen.insert(choice.exact.clone(), previous.len());
            previous.push(choice);
        }
    }
    for choice in list(&old["priorityHistory"])
        .iter()
        .take(HISTORY_LIMIT)
        .filter_map(Choice::from_history)
    {
        if !seen.contains_key(&choice.exact) {
            previous.push(choice);
        }
    }
    let servers = fresh["servers"]
        .as_array_mut()
        .ok_or("Нет списка серверов.")?;
    let next: Vec<_> = servers
        .iter()
        .map(|s| Choice::from_server(gid, s))
        .collect();
    for server in servers.iter_mut() {
        server["priority"] = json!(Priority::Normal.key());
    }
    let mut used = vec![false; previous.len()];
    let mut assigned = vec![false; next.len()];
    type Key = fn(&Choice) -> (&str, &str);
    let keys: [Key; 5] = [
        |c| (&c.exact, ""),
        |c| (&c.label, &c.endpoint),
        |c| (&c.route, ""),
        |c| (&c.endpoint, ""),
        |c| (&c.label, ""),
    ];
    for key in keys {
        let before = unique(&previous, key);
        for (fingerprint, index) in unique(&next, key) {
            let (Some(j), Some(&Some(i))) = (index, before.get(&fingerprint)) else {
                continue;
            };
            if used[i] || assigned[j] {
                continue;
            }
            used[i] = true;
            assigned[j] = true;
            servers[j]["priority"] = json!(previous[i].priority.key());
            if previous[i].selected {
                *selected = servers[j]["id"].clone();
            }
        }
    }
    // A partial response should not erase a choice. Only salted fingerprints
    // of missing routes are kept, newest first. Returning rows consume them.
    let history: Vec<_> = previous
        .iter()
        .zip(used)
        .filter(|(row, taken)| !taken && row.priority != Priority::Normal)
        .take(HISTORY_LIMIT)
        .map(|(row, _)| row.history())
        .collect();
    if history.is_empty() {
        if let Some(group) = fresh.as_object_mut() {
            group.remove("priorityHistory");
        }
    } else {
        fresh["priorityHistory"] = V::Array(history);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refresh(old: &V, links: &str) -> V {
        let mut next = group(links, old).unwrap();
        restore(old, &mut next, &mut V::Null).unwrap();
        next
    }

    #[test]
    fn renewal_changes_route_ids_but_preserves_priorities_and_selection() {
        let mut old = group("trojan://old@a.example:443#Latvia\ntrojan://old@b.example:443#Europe%201%20%5B4.25%20GiB%5D", &V::Null).unwrap();
        old["servers"][0]["priority"] = json!("favorite");
        old["servers"][1]["priority"] = json!("blocked");
        let mut selected = old["servers"][0]["id"].clone();
        let mut next = group("trojan://new@c.example:8443#Europe%201%20%5B4.10%20GiB%5D\ntrojan://new@a.example:443#Riga", &old).unwrap();
        restore(&old, &mut next, &mut selected).unwrap();
        assert_ne!(selected, old["servers"][0]["id"]);
        assert_eq!(selected, next["servers"][1]["id"]);
        assert_eq!(next["servers"][0]["priority"], "blocked");
        assert_eq!(next["servers"][1]["priority"], "favorite");
        assert!(next["priorityHistory"].is_null());
        assert!(routing_changed(&old, &next));
        assert_eq!(label("🇸🇪   SE   2 [3,0 ГБ]"), "se 2");
        assert_ne!(label("SE 1"), label("SE 2"));
    }

    #[test]
    fn shared_names_or_endpoints_do_not_spread_a_priority() {
        let mut old = group(
            "trojan://a@one.example:443#SE\ntrojan://b@two.example:443#SE",
            &V::Null,
        )
        .unwrap();
        old["servers"][0]["priority"] = json!("favorite");
        old["servers"][1]["priority"] = json!("blocked");
        let next = refresh(
            &old,
            "trojan://c@two.example:443#SE\ntrojan://a@three.example:443#SE",
        );
        assert_eq!(next["servers"][0]["priority"], "blocked");
        assert_eq!(next["servers"][1]["priority"], "normal");
        let mut shared = group(
            "trojan://a@one.example:443#SE\ntrojan://b@one.example:443#UK",
            &V::Null,
        )
        .unwrap();
        shared["servers"][0]["priority"] = json!("blocked");
        let next = refresh(
            &shared,
            "trojan://d@one.example:443#UK\ntrojan://c@one.example:443#SE",
        );
        assert_eq!(next["servers"][0]["priority"], "normal");
        assert_eq!(next["servers"][1]["priority"], "blocked");
        let ambiguous = refresh(
            &shared,
            "trojan://x@one.example:443#SE\ntrojan://y@one.example:443#SE",
        );
        assert!(list(&ambiguous["servers"])
            .iter()
            .all(|row| row["priority"] == "normal"));
    }

    #[test]
    fn credentials_rotate_on_a_shared_host_with_duplicate_labels() {
        let links = "trojan://old@shared.example:443?sni=first.example#SE\ntrojan://old@shared.example:443?sni=second.example#SE";
        let mut old = group(links, &V::Null).unwrap();
        old["servers"][0]["priority"] = json!("blocked");
        old["servers"][1]["priority"] = json!("favorite");
        let next = refresh(
            &old,
            &links
                .replace("old@", "new@")
                .lines()
                .rev()
                .collect::<Vec<_>>()
                .join("\n"),
        );
        assert_eq!(next["servers"][0]["priority"], "favorite");
        assert_eq!(next["servers"][1]["priority"], "blocked");
    }

    #[test]
    fn only_local_choices_within_this_group_and_protocol_are_eligible() {
        let mut old = group("trojan://old@same.example:443#SE", &V::Null).unwrap();
        old["servers"][0]["priority"] = json!("blocked");
        let other = "vless://bf000d23-0752-40b4-affe-68f7707a9661@same.example:443?security=tls#SE";
        let mut next = group(other, &old).unwrap();
        next["servers"][0]["priority"] = json!("favorite");
        restore(&old, &mut next, &mut V::Null).unwrap();
        assert_eq!(next["servers"][0]["priority"], "normal");
        let mut foreign = group("trojan://old@same.example:443#SE", &V::Null).unwrap();
        assert!(restore(&old, &mut foreign, &mut V::Null).is_err());
    }
}
