use super::*;
use std::f32::consts::TAU;

fn clock(ms: i64) -> String {
    let secs = ms.max(0) / 1000;
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

fn ping(state: &V, now: i64) -> (String, String, bool) {
    let check = &state["check"];
    let test = &state["test"];
    let running = |v: &V| ms(&v["started"]) > 0 && ms(&v["finished"]) == 0;
    let auto = |v: &V| matches!(s(&v["kind"]), "health" | "startup" | "incident");
    let elapsed = |value: i64| {
        if (1..100).contains(&value) {
            format!("{value} мс")
        } else {
            format!("{:.1} с", value.max(0) as f64 / 1000.).replace('.', ",")
        }
    };
    let mut title = "Тест пинга".to_owned();
    if !s(&state["disconnected"]).is_empty() {
        return (title, "Нет связи".into(), false);
    }
    let mut lines = vec![];
    if ms(&check["nextAt"]) > 0 && !running(check) {
        let remain = ((ms(&check["nextAt"]) - now + 999) / 1000).max(0);
        let retry = check["kind"] == "retry";
        lines.push(if remain > 0 {
            format!(
                "{} через {}:{:02}",
                if retry {
                    "Перезапуск"
                } else {
                    "Авто"
                },
                remain / 60,
                remain % 60
            )
        } else if retry {
            "Перезапуск".into()
        } else {
            "Автопроверка".into()
        });
    }
    let busy = running(test) || running(check);
    if busy {
        let job = if running(test) { test } else { check };
        title = if auto(job) {
            "Автопроверка"
        } else {
            "Проверка пинга"
        }
        .to_owned();
        if ms(&job["total"]) > 0 {
            title += &format!(" · {} / {}", ms(&job["done"]), ms(&job["total"]));
        }
        lines.push(elapsed(now - ms(&job["started"])));
        if running(test) && running(check) {
            lines.push(
                if auto(check) {
                    "Идёт автопроверка"
                } else {
                    "Выбор сервера"
                }
                .into(),
            );
        }
    } else {
        let job = if ms(&test["finished"]) > ms(&check["finished"]) {
            test
        } else {
            check
        };
        let end = ms(&job["finished"]);
        if end > 0 {
            if let Some(error) = job["error"].as_str() {
                title = error.into();
            } else if auto(job) && now - end < 2200 {
                title = "Автопроверка завершена".into();
            }
            lines.push(date(end, "%H:%M:%S"));
            lines.push(elapsed(end - ms(&job["started"])));
        }
    }
    (title, lines.join(" · "), busy)
}

fn background(p: &Painter, r: Rect, t: Theme) {
    p.rect_filled(r, 0, t.gray(10, 244));
    // Original curved ribbons, represented as strips with varying opacity.
    let mut mesh = Mesh::default();
    let bez = |pts: [(f32, f32); 4], u: f32| {
        let v = 1. - u;
        let [a, b, c, d] = pts.map(|(x, y)| vec2(x / 472., y / 632.));
        a * v * v * v + b * 3. * v * v * u + c * 3. * v * u * u + d * u * u * u
    };
    for i in 0..=60 {
        let u = i as f32 / 60.;
        let a = bez([(0., 402.), (79., 531.), (182., 522.), (248., 632.)], u);
        let b = bez([(0., 0.), (49., 443.), (384., 304.), (437., 632.)], u);
        let c = bez([(159., 0.), (277., 308.), (426., 227.), (472., 449.)], u);
        let d = vec2(0.337 + u * 0.663, 0.);
        for (pt, opacity) in [
            (a, 0.),
            (b, 0.023),
            (b, 0.045),
            (c, 0.005),
            (c, 0.),
            (d, 0.038),
        ] {
            mesh.colored_vertex(
                r.min + r.size() * pt,
                t.accent.gamma_multiply(opacity * (1. - 0.65 * u)),
            );
        }
        if i > 0 {
            for j in [0, 2, 4] {
                let k = (i - 1) * 6 + j;
                mesh.add_triangle(k, k + 1, k + 7);
                mesh.add_triangle(k, k + 7, k + 6);
            }
        }
    }
    p.add(Shape::mesh(mesh));
    p.vline(r.left() + 0.5, r.y_range(), Stroke::new(1., t.line));
}

impl Ui {
    pub(super) fn right(
        &mut self,
        ui: &mut egui::Ui,
        state: &V,
        t: Theme,
        send: &mut SendAction<'_>,
    ) {
        let r = ui.max_rect();
        let p = ui.painter().clone();
        background(&p, r, t);
        let compact = r.height() <= 570.;
        let top = r.top() + if compact { 16. } else { 22. };
        let width = (r.width() - 202.).min(264.);
        let picker = bounds(r.right() - 22. - width, top, width, 36.);
        self.protection_badge(ui, bounds(r.left() + 16., top, 150., 36.), state, t);
        let disconnected = s(&state["disconnected"]);
        if let Some(options) = forms::connection_menu(ui, picker, state, t) {
            if !self.pending && disconnected.is_empty() {
                self.pending = true;
                send("options", options);
            }
        }
        let proxy_error = s(&state["proxyError"]);
        let active = state["wanted"] == true
            && state["proxyPending"] != true
            && state["activeId"].is_string()
            && !matches!(s(&state["phase"]), "offline" | "stopped")
            && disconnected.is_empty();
        let direct = crate::config::direct_only(state);
        let session = active && !direct && proxy_error.is_empty();
        let switching = session && state["phase"] == "switching";
        let online = session && !switching;
        let offline =
            state["phase"] == "offline" || !disconnected.is_empty() || !proxy_error.is_empty();
        let wanted = state["wanted"] == true;
        let status = if !disconnected.is_empty() {
            "Нет связи"
        } else if !proxy_error.is_empty() {
            "Ошибка прокси"
        } else if offline {
            "Нет соединения"
        } else if active && direct {
            "Напрямую"
        } else if switching {
            "Переключение…"
        } else if online {
            "Подключено"
        } else if wanted {
            "Подключение…"
        } else {
            "Отключено"
        };
        let time = now();
        let timer = session && ms(&state["started"]) > 0;
        let size = if compact { 70. } else { 80. };
        let gap = if compact {
            24.
        } else {
            (r.height() * 0.07).clamp(34., 80.)
        };
        let center = pos2(r.center().x, picker.bottom() + gap + size);
        let protection = Protection::read(state);
        let power = click(ui, Rect::from_center_size(center, Vec2::splat(2. * size)))
            .on_hover_text(if wanted && protection == Protection::Active {
                "Отключить VPN. Соединения с маршрутом «Через VPN» будут заблокированы."
            } else if wanted {
                "Отключить"
            } else {
                "Подключить"
            });
        if power.clicked() && disconnected.is_empty() {
            if wanted {
                send("stop", V::Null)
            } else if all(state).next().is_none() {
                self.open("add");
            } else {
                send("connect", V::Null)
            }
        }
        let color = if online {
            t.green
        } else if offline {
            t.danger
        } else {
            t.text
        };
        let radius = size
            - if power.is_pointer_button_down_on() {
                2.
            } else {
                0.
            };
        let fill = if power.hovered() { t.hover } else { t.row };
        let line = if online || offline {
            color.gamma_multiply(if power.hovered() { 1. } else { 0.70 })
        } else if power.hovered() {
            t.muted
        } else {
            t.gray(85, 170)
        };
        p.circle_filled(center, radius, fill);
        if online {
            p.circle_filled(center, radius - 1., t.green.gamma_multiply(0.045));
        }
        p.circle_stroke(center, radius - 0.8, Stroke::new(1.6, line));
        icon(&p, "power", center, radius * 0.70, color);
        let under = center + vec2(0., size);
        label(
            &p,
            under + vec2(0., if timer { 28. } else { 36. }),
            Align2::CENTER_CENTER,
            status,
            19.,
            t.text,
        );
        if timer {
            label(
                &p,
                under + vec2(0., 51.),
                Align2::CENTER_CENTER,
                &clock(time - ms(&state["started"])),
                14.,
                t.muted,
            );
        }

        // Both actions share a single row. Only the ping control displays
        // progress, timing and countdowns. Auto remains independently clickable.
        let row = Rect::from_center_size(
            under + vec2(0., if compact { 101. } else { 111. }),
            vec2((r.width() - 42.).min(370.), 56.),
        );
        let auto_rect = Rect::from_min_max(pos2(row.right() - 117., row.top()), row.max);
        let ping_rect = Rect::from_min_max(row.min, pos2(auto_rect.left() - 10., row.bottom()));
        let ping_center = ping_rect.center();
        let (heading, details, busy) = ping(state, time);
        let enabled = !busy && disconnected.is_empty();
        let hover = if enabled {
            let b = click(ui, ping_rect);
            if b.clicked() {
                if all(state).next().is_none() {
                    self.open("add");
                } else {
                    send("test", V::Null);
                }
            }
            b.hovered()
        } else {
            false
        };
        let surface = |hover| {
            if hover {
                t.gray(43, 222)
            } else {
                t.gray(29, 234)
            }
        };
        p.rect_filled(ping_rect, 11, surface(hover));
        outline(&p, ping_rect, 11, if hover { t.muted } else { t.edge });
        let measure = |text: &str, size: f32| {
            p.layout_no_wrap(text.into(), FontId::proportional(size), t.text)
                .size()
                .x
        };
        let available = ping_rect.width() - 52.;
        let text_width = measure(&heading, 14.)
            .max(measure(&details, 11.))
            .min(available);
        let a = ping_center - vec2((text_width + 33.) * 0.5 - 10., 0.);
        if busy {
            ui.ctx().request_repaint_after(Duration::from_millis(32));
            let angle = (time % 1000) as f32 / 1000. * TAU;
            p.add(Shape::line(
                (0..32)
                    .map(|i| a + Vec2::angled(angle + i as f32 * 0.16) * 9.)
                    .collect(),
                Stroke::new(2., t.text),
            ));
        } else {
            icon(&p, "test", a, 22., t.text);
        }
        let origin = a + vec2(23., 0.);
        limited(
            &p,
            bounds(
                origin.x,
                origin.y - if details.is_empty() { 10. } else { 19. },
                available,
                20.,
            ),
            &heading,
            14.,
            t.text,
        );
        if !details.is_empty() {
            let font_size = if measure(&details, 11.) > available {
                10.
            } else {
                11.
            };
            limited(
                &p,
                bounds(origin.x, origin.y + 2., available, 16.),
                &details,
                font_size,
                t.muted,
            );
        }
        let automatic = state["auto"] == true;
        let mut auto_hover = false;
        if disconnected.is_empty() && !self.pending {
            let response = click(ui, auto_rect).on_hover_text(if automatic {
                "Выключить автоматизацию"
            } else {
                "Включить полную автоматизацию"
            });
            auto_hover = response.hovered();
            if response.clicked() {
                if automatic {
                    self.pending = true;
                    send("options", settings(state, "auto", json!(false)));
                } else {
                    self.open("auto");
                }
            }
        }
        p.rect_filled(auto_rect, 11, surface(auto_hover));
        outline(&p, auto_rect, 11, if auto_hover { t.muted } else { t.edge });
        left(
            &p,
            auto_rect.left_center() + vec2(16., 0.),
            "Авто",
            15.,
            t.text,
        );
        let switch =
            Rect::from_center_size(auto_rect.right_center() - vec2(34., 0.), vec2(38., 22.));
        p.rect_filled(
            switch,
            11,
            if automatic { t.green } else { t.gray(75, 176) },
        );
        p.circle_filled(
            switch.center() + vec2(if automatic { 8. } else { -8. }, 0.),
            8.,
            if automatic {
                t.gray(22, 255)
            } else {
                t.gray(218, 255)
            },
        );
        let protection_alert = protection == Protection::Alert;
        let note = if !disconnected.is_empty() {
            disconnected
        } else if !proxy_error.is_empty() {
            proxy_error
        } else if protection_alert {
            Protection::Alert.description()
        } else if protection == Protection::Pending {
            Protection::Pending.description()
        } else if offline {
            s(&state["reason"])
        } else if direct {
            "Трафик приложений идёт напрямую"
        } else if !wanted && protection == Protection::Active {
            if protection::has_direct_route(state) {
                "Соединения «Через VPN» заблокированы. Прямые подключения доступны."
            } else {
                "Интернет заблокирован до подключения VPN"
            }
        } else {
            ""
        };
        let name = all(state)
            .find(|v| s(&v["id"]) == selected(state))
            .map(|v| s(&v["name"]));
        let target = match name {
            Some(n) => flagless(n),
            None if state["auto"] == true && all(state).next().is_some() => {
                "Автовыбор сервера".into()
            }
            None => "Сервер не выбран".into(),
        };
        let flagpos = pos2(center.x, r.bottom() - if compact { 54. } else { 83. });
        if !note.is_empty() {
            let note_color = if proxy_error.is_empty() && !protection_alert {
                t.muted
            } else {
                t.danger
            };
            let g = p.layout(
                note.into(),
                FontId::proportional(12.),
                note_color,
                (r.width() - 42.).min(370.),
            );
            p.with_clip_rect(Rect::from_min_max(
                pos2(r.left(), ping_rect.bottom()),
                pos2(r.right(), flagpos.y - 21.),
            ))
            .galley(
                pos2(center.x - g.size().x / 2., ping_rect.bottom() + 12.),
                g,
                note_color,
            );
        }
        flag(
            &p,
            name.unwrap_or_default(),
            flagpos,
            if compact { 30. } else { 38. },
            t,
        );
        let textpos = flagpos + vec2(0., if compact { 29. } else { 39. });
        let w = measure(&target, 15.).min(r.width() - 40.);
        limited(
            &p,
            Rect::from_center_size(textpos, vec2(w + 1., 20.)),
            &target,
            15.,
            t.text,
        );
        if timer || ms(&state["check"]["nextAt"]) > 0 {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn countdown_and_standalone_test_are_independent() {
        let mut st =
            json!({"check":{"kind":"health","started":100,"finished":500,"nextAt":300500}});
        let (_, detail, busy) = ping(&st, 1500);
        assert!(detail.starts_with("Авто через 4:59") && !busy);
        st["test"] = json!({"started":1000,"total":12,"done":5});
        let (title, _, busy) = ping(&st, 1900);
        assert!(title.contains("5 / 12") && busy);
        assert_eq!(clock(3661000), "01:01:01");
    }
}
