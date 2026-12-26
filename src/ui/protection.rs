//! Only a fresh service snapshot can confirm that Windows filters are active.
//! VPN session status and Kill Switch status are independent.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Protection {
    Unknown,
    Off,
    Active,
    Alert,
}

impl Protection {
    pub(super) fn read(state: &V) -> Self {
        if !s(&state["disconnected"]).is_empty() || !state["killSwitch"].is_boolean() {
            Self::Unknown
        } else if !s(&state["killError"]).is_empty() {
            Self::Alert
        } else if state["killSwitch"] == false {
            Self::Off
        } else if state["killReady"] == true
            && state["mode"] == "vpn"
            && state["localDns"] == false
            && matches!(s(&state["connection"]), "tun" | "both")
        {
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
                "Kill Switch включён. Выход приложений в интернет без VPN заблокирован."
            }
            Self::Alert => "Защита не подтверждена. Проверьте Kill Switch в настройках.",
        }
    }

    pub(super) fn color(self, t: Theme) -> Color32 {
        match self {
            Self::Active => t.green,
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
        if response.hovered() {
            p.rect_filled(r, 8, t.hover);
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
    fn normal_options_do_not_change_guard_or_override_strict_routes() {
        let cfg = json!({"killSwitch":true, "connection":"both","mode":"vpn",
            "localDns":false,"rules":[{"kind":"file","action":"direct"}]});
        for (key, value) in [
            ("auto", json!(true)),
            ("connection", json!("proxy")),
            ("localDns", json!(true)),
            ("mode", json!("mixed")),
            ("rules", json!([])),
        ] {
            let options = settings(&cfg, key, value);
            assert!(options.get("killSwitch").is_none());
            assert_eq!(options["mode"], "vpn");
            assert_eq!(options["localDns"], false);
            assert!(matches!(s(&options["connection"]), "tun" | "both"));
            assert_eq!(options["rules"], cfg["rules"]);
        }
    }
}
