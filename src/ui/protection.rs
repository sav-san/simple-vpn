//! Only a fresh service snapshot can confirm that Windows filters are active.
//! VPN session status and Kill Switch status are independent.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Protection {
    Unknown,
    Off,
    Active,
    Pending,
    Alert,
}

pub(super) use crate::kill::has_direct_route;

impl Protection {
    pub(super) fn read(state: &V) -> Self {
        if !s(&state["disconnected"]).is_empty() || !state["killSwitch"].is_boolean() {
            Self::Unknown
        } else if !s(&state["killError"]).is_empty() {
            Self::Alert
        } else if state["killSwitch"] == false {
            Self::Off
        } else if !crate::kill::has_vpn_route(state)
            || state["localDns"] != false
            || !matches!(s(&state["connection"]), "tun" | "both")
            || (crate::kill::needs_proxy(state)
                && (state["connection"] != "both" || !s(&state["proxyError"]).is_empty()))
        {
            Self::Alert
        } else if state["killRoutingPending"] == true
            || (crate::kill::needs_proxy(state) && state["proxyPending"] == true)
        {
            Self::Pending
        } else if state["killReady"] == true {
            Self::Active
        } else {
            Self::Alert
        }
    }

    pub(super) fn description(self) -> &'static str {
        match self {
            Self::Unknown => "Нет данных о состоянии Kill Switch",
            Self::Off => "Kill Switch выключен. Без VPN возможен прямой доступ в интернет.",
            Self::Active => {
                "При обрыве блокируются соединения с маршрутом «Через VPN». Прямые подключения сохраняют ваш обычный IP."
            }
            Self::Pending => "Обновляем маршруты. Прямые подключения могут временно прерваться.",
            Self::Alert => "Защита не подтверждена. Проверьте Kill Switch в настройках.",
        }
    }

    pub(super) fn color(self, t: Theme) -> Color32 {
        match self {
            Self::Active => t.emphasis,
            Self::Alert => t.danger,
            _ => t.muted,
        }
    }

    pub(super) fn glyph(self) -> &'static str {
        match self {
            Self::Active => "shield-check",
            Self::Alert => "shield-alert",
            _ => "shield",
        }
    }
}

impl super::Ui {
    pub(super) fn protection_badge(&mut self, ui: &mut egui::Ui, r: Rect, state: &V, t: Theme) {
        let status = Protection::read(state);
        let text = match status {
            Protection::Active => "Kill Switch · вкл.",
            Protection::Pending => "Kill Switch · запуск",
            Protection::Off => "Kill Switch · выкл.",
            Protection::Alert => "Kill Switch · сбой",
            Protection::Unknown => "Kill Switch · ?",
        };
        let status_color = status.color(t);
        let response = click(ui, r).on_hover_text(format!(
            "{}\nОткрыть настройки защиты",
            status.description()
        ));
        let p = ui.painter();
        let hover = motion(
            ui.ctx(),
            response.id.with("hover"),
            response.hovered() || response.has_focus(),
        );
        if hover > 0. {
            p.rect_filled(r, 8, t.hover.gamma_multiply(hover));
        }
        icon(
            p,
            status.glyph(),
            r.left_center() + vec2(16., 0.),
            18.,
            status_color,
        );
        left(p, r.left_center() + vec2(32., 0.), text, 12.5, status_color);
        if response.clicked() {
            self.page = "settings";
            self.focus_protection = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protection_is_independent_of_vpn_and_needs_live_confirmation() {
        let snapshot = json!({"killSwitch":true,"killReady":true,"phase":"stopped",
            "connection":"tun","mode":"vpn","localDns":false});
        assert_eq!(Protection::read(&snapshot), Protection::Active);
        assert_eq!(Protection::read(&V::Null), Protection::Unknown);
        for (field, value, status) in [
            ("phase", json!("offline"), Protection::Active),
            ("killRoutingPending", json!(true), Protection::Pending),
            ("connection", json!("both"), Protection::Active),
            ("connection", json!("proxy"), Protection::Alert),
            ("mode", json!("direct"), Protection::Alert),
            ("localDns", json!(true), Protection::Alert),
            ("killReady", V::Null, Protection::Alert),
            ("killReady", json!(false), Protection::Alert),
            ("killError", json!("error"), Protection::Alert),
            ("disconnected", json!("offline"), Protection::Unknown),
        ] {
            let mut state = snapshot.clone();
            state[field] = value;
            assert_eq!(Protection::read(&state), status);
        }
    }

    #[test]
    fn protected_settings_keep_split_routes_and_force_capture_for_sites() {
        let cfg = json!({"killSwitch":true,"killReady":true,"connection":"tun","mode":"mixed",
            "localDns":false,"defaultRoute":"direct","rules":[{"kind":"file","action":"vpn","path":"C:/App.exe"}]});
        assert_eq!(Protection::read(&cfg), Protection::Active);
        assert!(has_direct_route(&cfg));
        for (key, value) in [
            ("auto", json!(true)),
            ("connection", json!("proxy")),
            ("localDns", json!(true)),
        ] {
            let options = settings(&cfg, key, value);
            assert!(options.get("killSwitch").is_none());
            assert_eq!(options["mode"], "mixed");
            assert_eq!(options["defaultRoute"], "direct");
            assert_eq!(options["localDns"], false);
            assert!(matches!(s(&options["connection"]), "tun" | "both"));
            assert_eq!(options["rules"], cfg["rules"]);
        }
        let rules = json!([{"kind":"site","action":"vpn","path":"https://example.org"}]);
        let mut next = settings(&cfg, "rules", rules.clone());
        assert_eq!(next["rules"], rules);
        assert_eq!(next["connection"], "both");
        next["killSwitch"] = json!(true);
        next["killReady"] = json!(true);
        assert_eq!(Protection::read(&next), Protection::Active);
        assert_eq!(
            settings(&next, "connection", json!("tun"))["connection"],
            "both"
        );
        next["proxyPending"] = json!(true);
        assert_eq!(Protection::read(&next), Protection::Pending);
        next["proxyPending"] = json!(false);
        next["proxyError"] = json!("error");
        assert_eq!(Protection::read(&next), Protection::Alert);
        next["proxyError"] = V::Null;
        next["connection"] = json!("tun");
        assert_eq!(Protection::read(&next), Protection::Alert);
        next["rules"] = json!([]);
        assert_eq!(Protection::read(&next), Protection::Alert);
    }
}
