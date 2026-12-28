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

// Separate stable IDs keep the controls independent when a ping starts or
// finishes while the user is pressing the neighbouring switch.
fn control(ui: &egui::Ui, key: &str, rect: Rect, enabled: bool) -> Response {
    let id = ui.make_persistent_id(key);
    if enabled {
        ui.interact(rect, id, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
    } else {
        ui.interact(rect, id, Sense::hover())
    }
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
        p.vline(r.left() + 0.5, r.y_range(), Stroke::new(1., t.line));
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
        let online = session && state["phase"] == "online";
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
        } else if session && state["phase"] == "degraded" {
            "Проверяем связь…"
        } else if online {
            "Подключено"
        } else if wanted {
            "Подключение…"
        } else {
            "Отключено"
        };
        let time = now();
        let timer = session && ms(&state["started"]) > 0;
        let measure = |text: &str, size: f32| {
            p.layout_no_wrap(text.into(), FontId::proportional(size), t.text)
                .size()
                .x
        };
        let width = (r.width() - 42.).min(370.);
        let radius = if compact { 70. } else { 80. };
        let gap = if compact {
            24.
        } else {
            ((r.height() - 544.) * 0.5).max(32.)
        };
        let center = pos2(r.center().x, picker.bottom() + gap + radius);
        let under = center + vec2(0., radius);
        let button = Rect::from_center_size(center, Vec2::splat(2. * radius));
        let id = ui.make_persistent_id("power");
        let show_time = motion(ui.ctx(), id.with("timer"), timer);
        let title = under + vec2(0., 35. - 8. * show_time);
        let caption = Rect::from_center_size(title, vec2(measure(status, 19.) + 12., 28.));
        let ready = disconnected.is_empty();
        // Keep one keyboard target, but ignore the corners of the circle's
        // bounding box and the gap between the button and its status label.
        let power = ui.interact(
            button.union(caption),
            id,
            if ready {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let hit = |pos: Pos2| center.distance(pos) <= radius || caption.contains(pos);
        let over = ready && power.hover_pos().is_some_and(hit);
        let down = ready
            && power.is_pointer_button_down_on()
            && power.interact_pointer_pos().is_some_and(hit);
        let clicked = ready
            && power.clicked()
            && (!power.clicked_by(PointerButton::Primary)
                || power.interact_pointer_pos().is_some_and(hit));
        let protection = Protection::read(state);
        if over {
            power
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(if wanted && protection == Protection::Active {
                    "Отключить VPN. Соединения с маршрутом «Через VPN» будут заблокированы."
                } else if wanted {
                    "Отключить"
                } else {
                    "Подключить"
                });
        }
        if clicked {
            if wanted {
                send("stop", V::Null)
            } else if all(state).next().is_none() {
                self.open("add");
            } else {
                send("connect", V::Null)
            }
        }
        let hover = motion(ui.ctx(), id.with("hover"), over);
        let press = motion(ui.ctx(), id.with("press"), down);
        let size = radius + 1.5 * hover - 4. * press;
        // Only a confirmed VPN session can light the rim. A single ripple
        // finishes on its own and is skipped when Windows disables motion.
        let duration = if online {
            ui.ctx().style().animation_time * 2.5
        } else {
            0.
        };
        let progress = ui
            .ctx()
            .animate_bool_with_time(id.with("online"), online, duration);
        let lit = 1. - (1. - progress).powi(3);
        let face = Rect::from_center_size(center, Vec2::splat(2. * size));
        glass(
            &p,
            face,
            size.ceil() as u8,
            0.10 + 0.62 * lit + 0.28 * hover,
        );
        let color = if offline { t.danger } else { t.text };
        if online {
            let pulse = 4. * progress * (1. - progress);
            if pulse > 0. {
                p.circle_stroke(
                    center,
                    size + 15. * progress,
                    Stroke::new(2., t.emphasis.gamma_multiply(0.35 * pulse)),
                );
            }
            // Fade smoothly to transparent on both sides of the lit edge.
            let mut halo = Mesh::default();
            let peak = Color32::WHITE.gamma_multiply(0.145 * lit);
            for i in 0..=96 {
                let ray = Vec2::angled(TAU * i as f32 / 96.);
                halo.colored_vertex(center + ray * (size - 7.), Color32::TRANSPARENT);
                halo.colored_vertex(center + ray * size, peak);
                halo.colored_vertex(center + ray * (size + 11.), Color32::TRANSPARENT);
                if i > 0 {
                    let k = 3 * i;
                    for j in [k, k + 1] {
                        halo.add_triangle(j - 3, j - 2, j);
                        halo.add_triangle(j, j - 2, j + 1);
                    }
                }
            }
            p.add(halo);
            p.circle_stroke(
                center,
                size - 0.8,
                Stroke::new(1.6, t.emphasis.gamma_multiply(lit * 0.78)),
            );
        }
        icon(
            &p,
            "power",
            center,
            size * (0.63 + 0.09 * lit),
            color.gamma_multiply(if offline {
                1.
            } else {
                0.65 + 0.35 * lit.max(hover)
            }),
        );
        label(&p, title, Align2::CENTER_CENTER, status, 19., color);
        if timer {
            label(
                &p,
                under + vec2(0., 50.),
                Align2::CENTER_CENTER,
                &clock(time - ms(&state["started"])),
                14.,
                t.muted.gamma_multiply(0.25 + 0.75 * show_time),
            );
        }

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
        let row = Rect::from_center_size(
            under + vec2(0., if compact { 101. } else { 111. }),
            vec2(width, 56.),
        );
        let w = measure(&target, 16.).min(width - 40.);
        let flagpos = pos2(
            center.x - 0.5 * w - 5.,
            row.bottom() + ((r.bottom() - row.bottom()) * 0.40).min(100.),
        );
        flag(&p, name.unwrap_or_default(), flagpos, 26., t);
        let caption = bounds(flagpos.x + 23., flagpos.y - 12., w + 1., 24.);
        limited(&p, caption, &target, 16., t.text);
        if w >= width - 40. {
            ui.interact(caption, ui.make_persistent_id("target"), Sense::hover())
                .on_hover_text(&target);
        }

        // Only the ping control shows progress and countdowns. Auto remains
        // independently clickable during a ping test.
        let auto_rect = Rect::from_min_max(pos2(row.right() - 117., row.top()), row.max);
        let ping_rect = Rect::from_min_max(row.min, pos2(auto_rect.left() - 10., row.bottom()));
        let ping_center = ping_rect.center();
        let (heading, details, busy) = ping(state, time);
        let enabled = !busy && ready;
        let probe = control(ui, "ping", ping_rect, enabled);
        if enabled && probe.clicked() {
            if all(state).next().is_none() {
                self.open("add");
            } else {
                send("test", V::Null);
            }
        }
        let hover = motion(ui.ctx(), probe.id.with("hover"), enabled && probe.hovered());
        glass(&p, ping_rect, 12, 0.5 * hover);
        let available = ping_rect.width() - 52.;
        let text_width = measure(&heading, 14.)
            .max(measure(&details, 11.))
            .min(available);
        let a = ping_center - vec2((text_width + 33.) * 0.5 - 10., 0.);
        if busy && ui.ctx().style().animation_time > 0. {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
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
        let auto_ready = ready && !self.pending;
        let response = control(ui, "auto", auto_rect, auto_ready).on_hover_text(if automatic {
            "Выключить автоматизацию"
        } else {
            "Включить полную автоматизацию"
        });
        if auto_ready && response.clicked() {
            if automatic {
                self.pending = true;
                send("options", settings(state, "auto", json!(false)));
            } else {
                self.open("auto");
            }
        }
        let auto_hover = auto_ready && response.hovered();
        let hover = motion(ui.ctx(), response.id.with("hover"), auto_hover);
        glass(&p, auto_rect, 12, 0.5 * hover);
        left(
            &p,
            auto_rect.left_center() + vec2(16., 0.),
            "Авто",
            15.,
            t.text,
        );
        let switch =
            Rect::from_center_size(auto_rect.right_center() - vec2(34., 0.), vec2(38., 22.));
        draw_switch(&p, response.id, switch, automatic, auto_hover, t.accent, t);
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
        if !note.is_empty() {
            let note_color = if proxy_error.is_empty() && !protection_alert {
                t.muted
            } else {
                t.danger
            };
            let g = p.layout(note.into(), FontId::proportional(12.), note_color, width);
            p.with_clip_rect(Rect::from_min_max(
                pos2(r.left(), flagpos.y + 16.),
                pos2(r.right(), r.bottom() - 10.),
            ))
            .galley(
                pos2(center.x - g.size().x / 2., flagpos.y + 24.),
                g,
                note_color,
            );
        }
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
