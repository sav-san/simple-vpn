use super::Ui;
use super::*;
use crate::config::{site_host, sorted_rules, youtube_host, YOUTUBE_DOMAINS};
use crate::kill::{has_vpn_route, needs_proxy};

fn row_highlight(p: &Painter, b: &Response, chosen: bool, t: Theme) {
    let hover = motion(
        p.ctx(),
        b.id.with("row-highlight"),
        b.hovered() || b.has_focus(),
    );
    if chosen {
        p.rect_filled(b.rect, 6, t.selected);
    }
    if hover > 0. {
        p.rect_filled(b.rect, 6, t.hover.gamma_multiply(hover));
    }
}

pub(super) fn button(
    ui: &mut egui::Ui,
    r: Rect,
    text: &str,
    glyph: &str,
    kind: &str,
    t: Theme,
) -> bool {
    let b = click(ui, r);
    let p = ui.painter();
    let fg = if kind == "delete" { t.danger } else { t.text };
    if kind == "menu" {
        row_highlight(p, &b, false, t);
    } else {
        let hover = motion(ui.ctx(), b.id.with("hover"), b.hovered() || b.has_focus());
        let strength = if kind == "primary" {
            0.65 + 0.35 * hover
        } else {
            0.5 * hover
        };
        glass(p, r, 9, strength);
        if kind == "delete" {
            p.rect_filled(r, 9, t.danger.gamma_multiply(0.08 + 0.07 * hover));
            outline(p, r, 9, t.danger.gamma_multiply(0.5));
        }
    }
    let size = if r.width() < 130. { 12.5 } else { 14. };
    let text_w = p
        .layout_no_wrap(text.into(), FontId::proportional(size), fg)
        .size()
        .x;
    let offset = if glyph.is_empty() { 0. } else { 24. };
    let start = if kind == "menu" {
        r.left_center() + vec2(12., 0.)
    } else {
        r.center() - vec2((text_w + offset) * 0.5, 0.)
    };
    if !glyph.is_empty() {
        icon(
            p,
            glyph,
            start + vec2(8., 0.),
            if r.height() > 36. { 18. } else { 16. },
            fg,
        );
    }
    left(p, start + vec2(offset, 0.), text, size, fg);
    b.clicked()
}

fn server_priority_menu(ui: &mut egui::Ui, server: &V, t: Theme) -> Option<&'static str> {
    let name = s(&server["name"]);
    let title = band(ui, 24.);
    flag(
        ui.painter(),
        name,
        title.left_center() + vec2(11., 0.),
        20.,
        t,
    );
    limited(
        ui.painter(),
        Rect::from_min_max(title.min + vec2(29., 0.), title.max),
        &flagless(name),
        15.,
        t.text,
    );
    ui.add_space(8.);
    let mut choice = None;
    for (i, (kind, glyph, title, detail)) in PRIORITIES.into_iter().enumerate() {
        ui.add_space(5.);
        let r = band(ui, 54.);
        let b = click(ui, r);
        let p = ui.painter();
        let chosen = priority_rank(server) == i;
        let hover = motion(ui.ctx(), b.id.with("hover"), b.hovered() || b.has_focus());
        glass(p, r, 9, if chosen { 0.95 } else { 0.5 * hover });
        icon(
            p,
            glyph,
            r.left_center() + vec2(23., 0.),
            20.,
            if kind == "favorite" {
                t.emphasis
            } else {
                t.text
            },
        );
        left(p, r.left_center() + vec2(45., -9.), title, 14., t.text);
        left(p, r.left_center() + vec2(45., 10.), detail, 12., t.muted);
        let c = r.right_center() - vec2(22., 0.);
        p.circle_stroke(
            c,
            7.,
            Stroke::new(1.4, if chosen { t.emphasis } else { t.muted }),
        );
        if chosen {
            p.circle_filled(c, 3.5, t.emphasis);
        }
        if b.clicked() {
            choice = Some(kind);
        }
    }
    choice
}

fn picker(ui: &mut egui::Ui, r: Rect, title: &str, global: bool, t: Theme) -> (Response, Id) {
    let b = click(ui, r);
    let key = b.id.with("route");
    let p = ui.painter();
    let active = ui.memory(|mem| mem.is_popup_open(key));
    let hover = motion(
        ui.ctx(),
        b.id.with("hover"),
        b.hovered() || b.has_focus() || active,
    );
    glass(p, r, if global { 9 } else { 8 }, 0.6 * hover);
    icon(p, "down", r.right_center() - vec2(17., 0.), 15., t.muted);
    if global {
        icon(p, "route", r.left_center() + vec2(19., 0.), 16., t.muted);
    }
    left(
        p,
        r.left_center() + vec2(if global { 36. } else { 11. }, 0.),
        title,
        if global { 13. } else { 12. },
        t.text,
    );
    if b.clicked() {
        ui.memory_mut(|mem| mem.toggle_popup(key));
    }
    (b, key)
}

fn check_row(
    ui: &mut egui::Ui,
    name: &str,
    description: &str,
    on: bool,
    disabled: Option<&str>,
    t: Theme,
) -> bool {
    let r = band(ui, 46.);
    let b = if let Some(reason) = disabled {
        ui.interact(r, ui.id().with(name), Sense::hover())
            .on_hover_text(reason)
    } else {
        click(ui, r)
    };
    let p = ui.painter();
    if disabled.is_none() {
        row_highlight(p, &b, false, t);
    }
    let c = r.right_center() - vec2(19., 0.);
    let check = Rect::from_center_size(c, Vec2::splat(16.));
    if on {
        p.rect_filled(check, 4, t.accent);
        p.add(Shape::line(
            vec![c + vec2(-4., 0.), c + vec2(-1., 3.), c + vec2(4., -3.)],
            Stroke::new(1.7, t.contrast),
        ));
    } else {
        outline(p, check, 4, t.muted);
    }
    left(
        p,
        r.left_center() + vec2(10., -9.),
        name,
        13.5,
        if disabled.is_some() { t.muted } else { t.text },
    );
    left(
        p,
        r.left_center() + vec2(10., 9.),
        description,
        11.,
        t.muted,
    );
    disabled.is_none() && b.clicked()
}

// Keep the menu open across updates so the user can enable both adapters
// and then turn either off, without introducing an invalid all-off state.
pub(super) fn connection_menu(ui: &mut egui::Ui, r: Rect, state: &V, t: Theme) -> Option<V> {
    let strict = state["killSwitch"] == true;
    let proxy_required = strict && needs_proxy(state);
    let need_other = "Сначала включите другой способ подключения";
    let (title, proxy, tun) = match s(&state["connection"]) {
        "both" => ("Смешанный", true, true),
        "proxy" => ("Прокси", true, false),
        _ => ("TUN · Sing-box", false, true),
    };
    let (b, key) = picker(ui, r, title, true, t);
    let mut next = None;
    popup_below_widget(ui, key, &b, PopupCloseBehavior::CloseOnClickOutside, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.set_width(r.width() - 14.);
        if check_row(
            ui,
            "Прокси",
            if proxy_required {
                "Обязателен для правил сайтов"
            } else {
                "Системный прокси Windows"
            },
            proxy,
            if proxy_required {
                Some("Kill Switch использует имена сайтов из запросов к прокси")
            } else {
                (!tun).then_some(need_other)
            },
            t,
        ) {
            next = Some(settings(
                state,
                "connection",
                json!(if proxy { "tun" } else { "both" }),
            ));
        }
        let tun_lock = if strict {
            Some("Kill Switch требует включённого TUN")
        } else {
            (!proxy).then_some(need_other)
        };
        if check_row(
            ui,
            "TUN",
            if strict {
                "Обязателен для Kill Switch"
            } else {
                "Sing-box"
            },
            tun,
            tun_lock,
            t,
        ) {
            next = Some(settings(
                state,
                "connection",
                json!(if tun { "proxy" } else { "both" }),
            ));
        }
        if tun {
            let heading = band(ui, 32.);
            left(
                ui.painter(),
                heading.left_center() + vec2(10., 2.),
                "Стек TUN",
                12.,
                t.muted,
            );
            let stack = state["tunStack"].as_str().unwrap_or("auto");
            for (id, name) in [
                ("auto", "Авто"),
                ("system", "Системный"),
                ("gvisor", "gVisor"),
                ("mixed", "Гибридный"),
            ] {
                let row = band(ui, 31.);
                let active = stack == id;
                let option = click(ui, row);
                let p = ui.painter();
                row_highlight(p, &option, active, t);
                left(p, row.left_center() + vec2(10., 0.), name, 13., t.text);
                let c = row.right_center() - vec2(19., 0.);
                p.circle_stroke(
                    c,
                    7.,
                    Stroke::new(1., if active { t.text } else { t.muted }),
                );
                if active {
                    p.circle_filled(c, 4., t.text);
                }
                if !active && option.clicked() {
                    next = Some(settings(state, "tunStack", json!(id)));
                }
            }
        }
        let line = band(ui, 11.);
        ui.painter()
            .hline(line.x_range(), line.center().y, Stroke::new(1., t.edge));
        let local = state["localDns"] == true;
        if check_row(
            ui,
            "Локальный DNS",
            if strict {
                "Отключён в режиме Kill Switch"
            } else {
                "Запросы вне VPN"
            },
            local,
            strict.then_some("Kill Switch запрещает локальный DNS"),
            t,
        ) {
            next = Some(settings(state, "localDns", json!(!local)));
        }
    });
    next
}

pub(super) fn choose(
    ui: &mut egui::Ui,
    r: Rect,
    value: &str,
    mode: Option<&V>,
    t: Theme,
) -> Option<&'static str> {
    let values: &[(&'static str, &'static str)] =
        if mode.is_some_and(|state| state["killSwitch"] == true) {
            &[("mixed", "По правилам"), ("vpn", "Всё через VPN")]
        } else if mode.is_some() {
            &[
                ("mixed", "По правилам"),
                ("vpn", "Всё через VPN"),
                ("direct", "Всё напрямую"),
            ]
        } else {
            &[("vpn", "Через VPN"), ("direct", "Напрямую")]
        };
    let title = values
        .iter()
        .find(|(k, _)| *k == value)
        .unwrap_or(&values[0])
        .1;
    let (b, key) = picker(ui, r, title, mode.is_some(), t);
    let mut next = None;
    popup_below_widget(ui, key, &b, PopupCloseBehavior::CloseOnClick, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.set_width((r.width() - 14.).max(95.));
        for &(k, title) in values {
            let row = band(ui, 30.);
            let option = click(ui, row);
            row_highlight(ui.painter(), &option, value == k, t);
            left(
                ui.painter(),
                row.left_center() + vec2(7., 0.),
                title,
                12.5,
                t.text,
            );
            if option.clicked() && k != value {
                next = Some(k);
            }
        }
    });
    next
}
fn block(ui: &mut egui::Ui, height: f32, t: Theme) -> Rect {
    let r = band(ui, height);
    ui.painter().rect_filled(r, 8, t.row);
    outline(ui.painter(), r, 8, t.line);
    ui.add_space(8.);
    r
}
fn toggle(ui: &mut egui::Ui, name: &str, on: bool, t: Theme) -> bool {
    let r = block(ui, 50., t);
    left(
        ui.painter(),
        r.left_center() + vec2(13., 0.),
        name,
        14.,
        t.text,
    );
    let switch = Rect::from_center_size(r.right_center() - vec2(33., 0.), vec2(38., 22.));
    let b = click(ui, switch.expand(6.));
    draw_switch(ui.painter(), b.id, switch, on, b.hovered(), t.accent, t);
    b.clicked()
}

fn subhead(ui: &mut egui::Ui, text: &str, t: Theme) {
    ui.add_space(9.);
    let r = band(ui, 25.);
    left(ui.painter(), r.left_center(), text, 15.5, t.text);
    ui.add_space(5.);
}
fn paragraph(ui: &mut egui::Ui, text: &str, col: Color32) {
    let g = ui.painter().layout(
        text.to_string(),
        FontId::proportional(13.),
        col,
        ui.available_width(),
    );
    let r = band(ui, g.size().y + 4.);
    ui.painter().galley(r.min, g, col);
    ui.add_space(7.);
}
fn entry(
    ui: &mut egui::Ui,
    r: Rect,
    field: &mut String,
    id: &str,
    hint: &str,
    focus: bool,
    t: Theme,
) -> bool {
    let mut area = ui.new_child(
        UiBuilder::new()
            .id_salt(id)
            .max_rect(r.shrink2(vec2(10., 10.))),
    );
    let multiline = id == "add";
    let editor = if multiline {
        TextEdit::multiline(field)
    } else {
        TextEdit::singleline(field)
    };
    let editor = editor
        .font(FontId::proportional(14.))
        .char_limit(2_100_000)
        .frame(false)
        .desired_width(f32::INFINITY)
        .hint_text(hint);
    glass(ui.painter(), r, 9, 0.);
    let resp = if multiline {
        ScrollArea::vertical()
            .id_salt("input")
            .max_height(r.height() - 20.)
            .auto_shrink([false, false])
            .show(&mut area, |u| u.add(editor.desired_rows(5)))
            .inner
    } else {
        area.add(editor)
    };
    if focus {
        resp.request_focus();
    }
    let focus = motion(ui.ctx(), resp.id.with("focus"), resp.has_focus());
    if focus > 0. {
        outline(ui.painter(), r, 9, t.text.gamma_multiply(0.65 * focus));
    }
    resp.changed()
}
fn pair(ui: &mut egui::Ui, primary: &str, kind: &str, t: Theme) -> (bool, bool) {
    ui.add_space(12.);
    let row = band(ui, 36.);
    let end = row.right();
    let width = if primary.chars().count() > 10 {
        160.
    } else {
        112.
    };
    let cancel = button(
        ui,
        bounds(end - width - 103., row.top(), 93., 36.),
        "Отмена",
        "",
        "",
        t,
    );
    let ok = button(
        ui,
        bounds(end - width, row.top(), width, 36.),
        primary,
        "",
        kind,
        t,
    );
    (cancel, ok)
}
fn full(ui: &mut egui::Ui, label: &str, glyph: &str, kind: &str, t: Theme) -> bool {
    let r = band(ui, if kind == "menu" { 38. } else { 42. });
    button(ui, r, label, glyph, kind, t)
}

impl Ui {
    fn protection_control(&mut self, ui: &mut egui::Ui, state: &V, t: Theme) {
        let status = Protection::read(state);
        let requested = state["killSwitch"] == true;
        let row = block(ui, 58., t);
        let enabled = !self.pending && status != Protection::Unknown;
        let response = if enabled {
            click(ui, row)
        } else {
            ui.interact(row, ui.id().with("protection-disabled"), Sense::hover())
        };
        let p = ui.painter();
        if enabled {
            row_highlight(p, &response, false, t);
        }
        let color = status.color(t);
        icon(
            p,
            status.glyph(),
            row.left_center() + vec2(23., 0.),
            22.,
            color,
        );
        left(
            p,
            row.left_center() + vec2(45., -10.),
            "Kill Switch",
            15.,
            t.text,
        );
        let desc = match status {
            Protection::Unknown => "Нет связи со службой",
            Protection::Active if protection::has_direct_route(state) => {
                "Защищены маршруты «Через VPN»"
            }
            Protection::Active => "Весь трафик защищён от обрыва",
            Protection::Pending => "Применяем правила подключения…",
            Protection::Off => "Блокировать маршруты VPN при обрыве",
            Protection::Alert => "Защита не подтверждена",
        };
        limited(
            p,
            bounds(
                row.left() + 45.,
                row.center().y + 1.,
                row.width() - 104.,
                20.,
            ),
            desc,
            12.,
            color,
        );
        if status != Protection::Unknown {
            let switch = Rect::from_center_size(row.right_center() - vec2(33., 0.), vec2(38., 22.));
            draw_switch(
                p,
                response.id,
                switch,
                requested,
                response.hovered(),
                color,
                t,
            );
        }
        if enabled && response.clicked() {
            self.open(if requested { "killOff" } else { "killOn" });
        }
        if status == Protection::Alert {
            let error = [s(&state["killError"]), s(&state["proxyError"])]
                .into_iter()
                .find(|msg| !msg.is_empty())
                .unwrap_or_else(|| status.description());
            paragraph(ui, error, t.danger);
        }
    }

    fn confirm_protection(
        &mut self,
        ui: &mut egui::Ui,
        state: &V,
        enable: bool,
        t: Theme,
        send: &mut SendAction<'_>,
    ) -> bool {
        if !self.pending
            && (Protection::read(state) == Protection::Unknown || state["killSwitch"] != !enable)
        {
            paragraph(
                ui,
                "Состояние службы изменилось. Проверьте настройки перед повторной попыткой.",
                t.danger,
            );
            return full(ui, "Закрыть", "", "", t);
        }
        if enable {
            if !has_vpn_route(state) {
                let reason = if state["mode"] == "direct" {
                    "В режиме «Всё напрямую» нет трафика для защиты. Выберите «По правилам» или «Всё через VPN» на вкладке «Маршрутизация»."
                } else {
                    "Сначала добавьте правило «Через VPN» для сайта, приложения или папки либо направьте через VPN остальной трафик."
                };
                paragraph(ui, reason, t.text);
                return full(ui, "Понятно", "", "primary", t);
            }
            if protection::has_direct_route(state) {
                paragraph(ui, "При обрыве или отключении VPN соединения «Через VPN» будут заблокированы. Для прямых подключений ваш обычный IP останется виден.", t.text);
            } else {
                paragraph(ui, "С текущими правилами весь трафик идёт через VPN. При обрыве или отключении VPN доступ в интернет будет заблокирован.", t.text);
            }
            if needs_proxy(state) {
                paragraph(ui, "Для сайтов включится системный прокси Windows. При скрытом имени сайта может сработать правило приложения или маршрут для остального трафика.", t.muted);
            }
            paragraph(ui, "Включится TUN, локальный DNS отключится. Защита действует на всём ПК даже после перезагрузки. При сбое службы могут прерваться все подключения, включая удалённый доступ.", t.muted);
            paragraph(ui, "Дождитесь подтверждения от службы.", t.muted);
        } else {
            paragraph(ui,"После отключения защиты приложения смогут выходить в интернет напрямую при обрыве связи или выключении VPN. Сайты смогут увидеть ваш настоящий IP.",t.danger);
            paragraph(
                ui,
                "Изменение коснётся всех пользователей компьютера.",
                t.muted,
            );
        }
        let (cancel, yes) = if enable {
            pair(ui, "Включить", "primary", t)
        } else {
            pair(ui, "Выключить", "delete", t)
        };
        if yes {
            self.pending = true;
            self.message = "Применяем настройки защиты…".into();
            send("killSwitch", json!(enable));
        }
        cancel
    }

    pub(super) fn edit_routing(
        &mut self,
        state: &V,
        key: &str,
        value: V,
        send: &mut SendAction<'_>,
    ) {
        let options = settings(state, key, value);
        if state["killSwitch"] == true && !has_vpn_route(&options) {
            self.notify("Для Kill Switch нужен хотя бы один маршрут «Через VPN». Сначала добавьте другое правило VPN или измените маршрут для остального трафика.");
        } else {
            self.save_routes(options, send);
        }
    }

    pub(super) fn settings_page(
        &mut self,
        ui: &mut egui::Ui,
        state: &V,
        t: Theme,
        send: &mut SendAction<'_>,
    ) {
        match self.page {
            "settings" => {
                self.protection_control(ui, state, t);
                if toggle(ui, "Светлая тема", self.light, t) {
                    self.light = !self.light;
                    if let Some(path) = theme_path() {
                        if let Some(dir) = path.parent() {
                            if std::fs::create_dir_all(dir)
                                .and_then(|_| {
                                    std::fs::write(path, if self.light { b"1" } else { b"0" })
                                })
                                .is_err()
                            {
                                self.notify("Не удалось сохранить тему.");
                            }
                        }
                    }
                    ui.ctx().request_repaint();
                }
                subhead(ui, "Обновление подписок", t);
                let row = block(ui, 54., t);
                left(
                    ui.painter(),
                    row.left_center() + vec2(13., 0.),
                    "Интервал",
                    14.,
                    t.text,
                );
                let hours = refresh_hours(state);
                let current = REFRESH_HOURS
                    .iter()
                    .position(|&n| n == hours)
                    .unwrap_or_default();
                let control =
                    Rect::from_center_size(row.right_center() - vec2(119., 0.), vec2(212., 34.));
                let next = segments(ui, control, &["1 ч", "2 ч", "4 ч", "6 ч"], current, t);
                if next != current && !self.pending {
                    self.pending = true;
                    send("refreshHours", json!(REFRESH_HOURS[next]));
                }
                paragraph(ui, "При запуске Windows и SimpleVPN подписки обновляются сразу. По расписанию — если приём и отдача на всём ПК в сумме не превышали 1 МБ/с пять минут подряд. Учитывается и трафик в обход VPN.", t.muted);
                subhead(ui, "Способ подключения", t);
                if state["killSwitch"] == true {
                    paragraph(ui, "Kill Switch требует TUN и отключает локальный DNS. При остановке службы могут временно прерваться и прямые подключения.", t.muted);
                } else {
                    paragraph(ui, "В меню справа можно включить прокси Windows, TUN или оба сразу. Прокси используют только совместимые приложения. TUN охватывает и остальные.", t.muted);
                    paragraph(ui, "При автозапуске прокси включается после входа в Windows. Локальный DNS отправляет запросы вне VPN.", t.muted);
                }
                paragraph(
                    ui,
                    "При изменении сетевых настроек подключение перезапустится.",
                    t.muted,
                );
            }
            "route" => {
                let rows = list(&state["rules"]);
                let draft = self.edits.latest().cloned().map(|mut next| {
                    next["killSwitch"] = state["killSwitch"].clone();
                    next["killMigration"] = state["killMigration"].clone();
                    next
                });
                if self.pending && draft.is_none() {
                    ui.disable();
                }
                let state = draft.as_ref().unwrap_or(state);
                let policy = block(ui, 50., t);
                left(
                    ui.painter(),
                    policy.left_center() + vec2(13., 0.),
                    "Режим",
                    14.,
                    t.text,
                );
                if let Some(mode) = choose(
                    ui,
                    Rect::from_center_size(policy.right_center() - vec2(94., 0.), vec2(162., 32.)),
                    s(&state["mode"]),
                    Some(state),
                    t,
                ) {
                    let mut next = settings(state, "mode", json!(mode));
                    // A suspended rule set might contain only direct routes.
                    // Keep the VPN default so users can add protected targets.
                    if state["killSwitch"] == true && mode == "mixed" && !has_vpn_route(&next) {
                        next["defaultRoute"] = json!("vpn");
                    }
                    self.save_routes(next, send);
                }
                if state["killMigration"] == true {
                    paragraph(ui, "После обновления весь трафик по-прежнему идёт через VPN. Выберите «По правилам», чтобы вернуть сохранённые исключения. Для прямых подключений будет виден ваш обычный IP.", t.muted);
                }
                if state["mode"] == "mixed" {
                    let row = block(ui, 50., t);
                    left(
                        ui.painter(),
                        row.left_center() + vec2(13., 0.),
                        "Остальной трафик",
                        14.,
                        t.text,
                    );
                    if let Some(route) = choose(
                        ui,
                        Rect::from_center_size(row.right_center() - vec2(78., 0.), vec2(130., 32.)),
                        s(&state["defaultRoute"]),
                        None,
                        t,
                    ) {
                        self.edit_routing(state, "defaultRoute", json!(route), send);
                    }
                    self.routing_groups(ui, state, rows, t, send);
                    let rules = list(&state["rules"]);
                    if rules.iter().any(|r| r["kind"] == "site") {
                        paragraph(ui, "Сайт имеет приоритет над приложением. Для поддомена можно задать отдельное правило.", t.muted);
                        if state["killSwitch"] == true {
                            paragraph(ui, "Для правил сайтов включён системный прокси Windows. Если имя сайта скрыто или соединение идёт по IP, могут сработать правила приложений или общий маршрут. Чтобы снизить риск утечки, направьте остальной трафик через VPN.", t.muted);
                        } else {
                            paragraph(ui, "Для браузера рекомендуем «Смешанный» режим с прокси и TUN. Если домен не распознан, применяются правила приложений и маршрут для остального трафика.", t.muted);
                        }
                    } else {
                        paragraph(ui, "Чтобы защитить только выбранные сайты, раскройте «Сайты», добавьте правило «Через VPN» и выберите «Напрямую» для остального трафика.", t.muted);
                    }
                    if rules.iter().any(|r| r["kind"] != "site") {
                        paragraph(ui, "Правило для файла важнее правила для папки. Для вложенных папок действует ближайшее к файлу правило.", t.muted);
                    }
                } else {
                    paragraph(ui, "Чтобы настроить сайты, приложения и папки, выберите «По правилам». Сохранённые правила сейчас не действуют.", t.muted);
                }
            }
            _ => {
                paragraph(
                    ui,
                    concat!(
                        "Версия ",
                        env!("CARGO_PKG_VERSION"),
                        " · Windows x64 · sing-box 1.13.21 · Xray 26.12.22"
                    ),
                    t.muted,
                );
                subhead(ui, "Подключение", t);
                paragraph(ui,"Добавьте профиль через «+». Выберите сервер и нажмите кнопку питания. Включите автоматизацию для запуска вместе с ПК.",t.muted);
                paragraph(ui, "Чтобы изменить приоритет для автовыбора, нажмите значок справа от сервера или щёлкните по строке правой кнопкой мыши.", t.muted);
                subhead(ui, "Важные ограничения", t);
                paragraph(ui,"TUN меняет маршруты для всех пользователей компьютера. Системный прокси действует в текущей учётной записи Windows. Без Kill Switch при обрыве VPN трафик может идти напрямую. Защиту можно включить в настройках.",t.muted);
                paragraph(ui,"Проверки задержки выполняются через серверы с помощью HTTPS-запросов к www.gstatic.com. Если сайт недоступен, ручной тест и проверка обрыва также используют cp.cloudflare.com. При включённом локальном DNS запросы идут вне VPN.",t.muted);
                paragraph(
                    ui,
                    "Крестик сворачивает окно в трей. Фоновая служба работает независимо от окна.",
                    t.muted,
                );
            }
        }
    }

    fn site_dialog(
        &mut self,
        ui: &mut egui::Ui,
        state: &V,
        focus: bool,
        t: Theme,
        send: &mut SendAction<'_>,
    ) -> bool {
        if state["mode"] != "mixed" {
            paragraph(
                ui,
                "Правила сайтов доступны в режиме «По правилам».",
                t.muted,
            );
            return full(ui, "Закрыть", "", "", t);
        }
        paragraph(ui, "Вставьте HTTPS-ссылку. Правило охватит весь домен и его поддомены. Путь, параметры и порт не сохраняются.", t.muted);
        let row = band(ui, 40.);
        if entry(
            ui,
            Rect::from_min_max(row.min, row.max - vec2(99., 0.)),
            &mut self.editor,
            "site",
            "https://youtube.com",
            focus,
            t,
        ) {
            self.message.clear();
            self.youtube_bundle = None;
        }
        if button(
            ui,
            bounds(row.right() - 91., row.top(), 91., 40.),
            "Вставить",
            "",
            "",
            t,
        ) {
            send("paste", V::Null);
        }

        ui.add_space(12.);
        let row = band(ui, 34.);
        left(ui.painter(), row.left_center(), "Направление", 14., t.text);
        if let Some(action) = choose(
            ui,
            bounds(row.right() - 147., row.top(), 147., 33.),
            &self.route,
            None,
            t,
        ) {
            self.route = action.to_owned();
            self.youtube_bundle = None;
            self.message.clear();
        }
        ui.add_space(10.);
        let host = site_host(&self.editor).ok();
        let youtube = host.as_deref().is_some_and(youtube_host);
        let mut bundle = youtube && self.youtube_bundle.unwrap_or(self.route == "vpn");
        if youtube {
            if check_row(
                ui,
                "Включить связанные домены YouTube",
                "Видео, обложки и короткие ссылки",
                bundle,
                None,
                t,
            ) {
                bundle = !bundle;
                self.youtube_bundle = Some(bundle);
                self.message.clear();
            }
            ui.add_space(6.);
        }
        if bundle {
            paragraph(ui, &YOUTUBE_DOMAINS.join(", "), t.muted);
        } else if let Some(host) = host {
            paragraph(ui, &format!("Правило для {host} и его поддоменов"), t.muted);
        }
        if state["killSwitch"] == true && state["connection"] != "both" {
            paragraph(
                ui,
                "Для правил сайтов Kill Switch включит системный прокси Windows.",
                t.muted,
            );
        }
        if self.route == "direct" {
            paragraph(
                ui,
                "При прямом подключении сайт увидит ваш настоящий IP.",
                t.danger,
            );
        } else if state["defaultRoute"] == "direct" {
            paragraph(
                ui,
                "Если домен не распознан и нет правила приложения, соединение пойдёт напрямую.",
                t.muted,
            );
        }
        let (cancel, add) = pair(ui, "Добавить", "primary", t);
        if add {
            let mut rule = json!({"kind":"site","path":self.editor,"action":self.route});
            if bundle {
                rule["youtube"] = json!(true);
            }
            let mut rules = list(&state["rules"]).to_vec();
            rules.push(rule);
            // Keep paths and query strings local to the editor.
            match sorted_rules(&V::Array(rules)) {
                Ok(rules) => {
                    self.pending = true;
                    self.message.clear();
                    send("options", settings(state, "rules", rules));
                }
                Err(message) => self.message = message,
            }
        }
        cancel
    }

    pub(super) fn draw_modal(
        &mut self,
        ctx: &Context,
        state: &V,
        t: Theme,
        send: &mut SendAction<'_>,
    ) {
        let key = self.dialog;
        let group = list(&state["groups"])
            .iter()
            .find(|v| s(&v["id"]) == self.target)
            .unwrap_or(&V::Null);
        let count = list(&group["servers"]).len();
        let added = format!("Добавлено серверов · {count}");
        let title = match key {
            "group" => s(&group["title"]),
            "summary" => &added,
            "add" => "Добавить сервер",
            "delete" => "Удалить группу?",
            "auto" => "Полная автоматизация",
            "priority" => "Приоритет сервера",
            "killOn" => "Включить Kill Switch?",
            "killOff" => "Выключить Kill Switch?",
            "menu" => "Серверы",
            "processes" => "Запущенные приложения",
            "folder" => "Добавить папку",
            "site" => "Добавить сайт",
            _ => "Добавить приложение",
        };
        let frame = Frame::NONE
            .fill(t.base.gamma_multiply_u8(245))
            .stroke(Stroke::new(1., t.edge))
            .corner_radius(14)
            .inner_margin(22);
        let mut close = false;
        let focus = std::mem::take(&mut self.autofocus);
        let veil = if t.light {
            Color32::from_gray(196).gamma_multiply_u8(83)
        } else {
            Color32::from_black_alpha(140)
        };
        let res=Modal::new(Id::new(("modal",key))).frame(frame).backdrop_color(veil).show(ctx,|ui|{
            ui.set_width(384.);
            ui.spacing_mut().item_spacing=Vec2::ZERO;
            ui.visuals_mut().override_text_color=Some(t.text);
            ui.visuals_mut().selection.bg_fill=t.edge;
            ui.visuals_mut().selection.stroke=Stroke::new(1.,t.text);
            let heading=band(ui,26.);
            limited(ui.painter(),Rect::from_min_max(heading.min,heading.max-vec2(35.,0.)),title,19.,t.text);
            if self.pending{ui.disable();}
            if glyph_button(ui,Rect::from_center_size(heading.right_center()-vec2(14.,0.),Vec2::splat(28.)),"close","Закрыть",t){close=true}
            ui.add_space(15.);
            match key{
                "site"=>close|=self.site_dialog(ui,state,focus,t,send),
                "priority"=>{
                    if let Some(server)=all(state).find(|v| s(&v["id"])==self.target){
                        if let Some(next)=server_priority_menu(ui,server,t){
                            if next==PRIORITIES[priority_rank(server)].0{
                                close=true;
                            }else{
                                self.pending=true;
                                self.message.clear();
                                send("priority",json!({"id":server["id"],"priority":next}));
                            }
                        }
                    }else{close=true;}
                }
                "killOn"|"killOff"=>{
                    close|=self.confirm_protection(ui,state,key=="killOn",t,send);
                }
                "group"|"summary"=>{
                    if key=="group"{paragraph(ui,&format!("Серверов в группе · {count}"),t.muted);}
                    if group["deviceAvailable"]==true && ms(&group["received"])>0{
                        let format=if ms(&group["extracted"])>0{"JSON Xray"}else{"Ссылки"};
                        paragraph(ui,&format!("{format} · Распознано до удаления повторов — {}",ms(&group["received"])),t.muted);
                    }
                    if ms(&group["extracted"])>0{paragraph(ui,"Из JSON взяты основные серверы. Балансировщики, цепочки, DNS и маршруты провайдера не применяются.",t.muted);}
                    if group["deviceRequired"]==true{paragraph(ui,"Провайдер не получил или не принял ID устройства.",t.danger);}
                    else if group["deviceLimitActive"]==true{paragraph(ui,"Провайдер сообщил о контроле количества устройств.",t.muted);}
                    if ms(&group["notes"])>0{paragraph(ui,&format!("Служебных записей — {}. Список провайдера может быть неполным. Проверьте поддержку клиента и лимит устройств.",ms(&group["notes"])),t.danger);}
                    if ms(&group["skipped"])>0{paragraph(ui,&format!("Пропущено несовместимых записей — {}",ms(&group["skipped"])),t.danger);}
                    ui.add_space(10.);
                    if key=="group"{
                        if group["remote"]==true{
                            if group["deviceAvailable"]==true {
                                let enabled=group["deviceEnabled"]==true;
                                if check_row(ui,"Передавать ID этого ПК в Ascella","При обновлении может занять слот устройства",enabled,None,t){
                                    self.pending=true;
                                    send("subscriptionDevice",json!({"id":self.target,"enabled":!enabled}));
                                }
                                ui.add_space(8.);
                            }
                            if full(ui,"Обновить подписку","refresh","primary",t){
                                self.pending=true;
                                self.message="Получаем подписку…".into();
                                send("refreshGroup",json!(self.target));
                            }
                            ui.add_space(10.);
                        }
                        if full(ui,"Удалить группу","trash","delete",t){self.open("delete");}
                    }else{close|=full(ui,"Понятно","","primary",t);}
                }
                "delete"|"auto"=>{
                    let deleting=key=="delete";
                    paragraph(ui,if deleting{"Все серверы этой группы будут удалены."}else{"При загрузке Windows SimpleVPN выберет избранный сервер с наименьшим пингом. При обрыве сразу попробует другой избранный. Если избранных нет или они недоступны, подключится к самому быстрому из обычных. Заблокированные доступны только вручную.\n\nПосле входа в систему приложение запустится в трее для показа уведомлений и включит прокси, если он выбран."},t.muted);
                    let (cancel,yes)=if deleting{pair(ui,"Удалить","delete",t)}else{pair(ui,"Включить","primary",t)};
                    close|=cancel;
                    if yes{
                        self.pending=true;
                        if deleting{send("delete",json!(self.target));}else{send("options",settings(state,"auto",json!(true)));}
                    }
                }
                "menu"=>{
                    if full(ui,if self.sorted{"Исходный порядок"}else{"Сортировать по задержке"},"","menu",t){self.sorted=!self.sorted;close=true;}
                    if full(ui,"Добавить сервер","","menu",t){self.open("add");}
                }
                "add"=>{
                    paragraph(ui,"HTTPS-ссылка на подписку, список серверов или профиль VLESS, VMess, Trojan, Shadowsocks, Hysteria 2.",t.muted);
                    let r=band(ui,137.);
                    if entry(ui,r,&mut self.editor,key,"https://… или vless://…",focus,t){self.register_device=false;}
                    if crate::profiles::device::supported(self.editor.trim()){
                        if check_row(ui,"Передавать ID этого ПК в Ascella","При импорте и обновлениях. Может занять слот.",self.register_device,None,t){
                            self.register_device=!self.register_device;
                        }
                    } else {self.register_device=false;}
                    ui.add_space(17.);
                    let row=band(ui,36.);
                    for (i,(cmd,text)) in [("paste","Вставить"),("qr","Файл QR"),("import","Добавить")].into_iter().enumerate(){
                        if button(ui,bounds(row.right()-337.+115.*i as f32,row.top(),107.,36.),text,"",if i==2{"primary"}else{""},t){
                            if i==2{
                                self.pending=true;
                                self.message="Проверяем профиль…".into();
                                send(cmd,if self.register_device {json!({"url":self.editor,"deviceEnabled":true})}else{json!(self.editor)});
                            }else{send(cmd,V::Null);}
                        }
                    }
                }
                "processes"=>{
                    let row=band(ui,40.);
                    entry(ui,Rect::from_min_max(row.min,row.max-vec2(40.,0.)),&mut self.editor,key,"Поиск по названию, пути или PID",focus,t);
                    if glyph_button(ui,bounds(row.right()-34.,row.top()+3.,34.,34.),"refresh","Обновить список",t){
                        self.processes=V::Null;self.message.clear();send("processes",V::Null);
                    }
                    ui.add_space(9.);
                    let query=self.editor.trim().to_lowercase();
                    let mut choice=None;
                    ScrollArea::vertical().max_height((ctx.screen_rect().height()-320.).clamp(105.,276.)).show(ui,|u|{
                        u.set_width(375.);
                        let mut found=false;
                        for item in list(&self.processes){
                            let path=s(&item["path"]);
                            let pid=ms(&item["pid"]);
                            if !query.is_empty()&&!format!("{path} {pid}").to_lowercase().contains(&query){continue;}
                            found=true;
                            let r=band(u,56.);
                            let b=click(u,r).on_hover_text(path);
                            if b.clicked(){choice=Some(path.to_owned());}
                            let p=u.painter();
                            if u.is_rect_visible(r){row_highlight(p,&b,false,t);}
                            icon(p,"file",r.left_center()+vec2(17.,0.),17.,t.muted);
                            limited(p,bounds(r.left()+33.,r.top()+7.,r.width()-122.,19.),s(&item["name"]),13.,t.text);
                            label(p,r.right_top()+vec2(-7.,16.),Align2::RIGHT_CENTER,&format!("PID {pid}"),11.,t.muted);
                            limited(p,bounds(r.left()+33.,r.top()+28.,r.width()-40.,20.),path,11.,t.muted);
                            p.hline(r.x_range(),r.bottom()-0.5,Stroke::new(1.,t.line));
                        }
                        if !found&&self.message.is_empty(){paragraph(u,if self.processes.is_null(){"Получаем список…"}else{"Нет подходящих процессов"},t.muted);}
                    });
                    if let Some(path)=choice{self.open("file");self.editor=path;}
                    ui.add_space(11.);
                    paragraph(ui,"Показаны процессы с доступным путём к .exe. Для разных версий одного приложения можно добавить папку целиком.",t.muted);
                    let row=band(ui,35.);
                    if button(ui,bounds(row.right()-147.,row.top(),147.,35.),"Выбрать файл","","",t){self.open("file");}
                }
                _=>{
                    let folder=key=="folder";
                    paragraph(ui,if folder{"Правило охватит все программы внутри папки, в том числе после обновления."}else{"Укажите полный путь к файлу .exe."},t.muted);
                    let row=band(ui,40.);
                    entry(ui,Rect::from_min_max(row.min,row.max-vec2(95.,0.)),&mut self.editor,key,if folder{r"C:\Apps\Program"}else{r"C:\Apps\Program.exe"},focus,t);
                    if button(ui,bounds(row.right()-86.,row.top()+2.,86.,36.),"Обзор","","",t){send("pickPath",json!(key));}
                    if !folder&&full(ui,"Выбрать из процессов","","menu",t){
                        self.open("processes");self.processes=V::Null;send("processes",V::Null);
                    }
                    ui.add_space(12.);
                    let row=band(ui,34.);
                    left(ui.painter(),row.left_center(),"Направление",14.,t.text);
                    if let Some(action)=choose(ui,bounds(row.right()-147.,row.top(),147.,33.),&self.route,None,t){self.route=action.to_owned();}
                    let (cancel,yes)=pair(ui,"Добавить","primary",t);
                    close|=cancel;
                    if yes{
                        let mut rules=list(&state["rules"]).to_vec();
                        rules.push(json!({"kind":key,"path":self.editor,"action":self.route}));
                        self.pending=true;
                        send("options",settings(state,"rules",V::Array(rules)));
                    }
                }
            }
            if !self.message.is_empty(){ui.add_space(12.);paragraph(ui,&self.message,if self.pending{t.muted}else{t.danger});}
        });
        if !self.pending && (close || res.should_close()) {
            self.open("");
        }
    }
}
