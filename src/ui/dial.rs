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

fn gradient_circle(p: &Painter, c: Pos2, r: f32, start: Color32, end: Color32) {
    let mut mesh = Mesh::default();
    let value =
        |ratio: f32| Color32::from_gray(lerp(start.r() as f32..=end.r() as f32, ratio) as u8);
    mesh.colored_vertex(c, value(0.5));
    for i in 0..=96 {
        let v = Vec2::angled(TAU * i as f32 / 96.);
        mesh.colored_vertex(c + r * v, value((1. + v.dot(vec2(0.42, 0.905))) * 0.5));
        if i > 0 {
            mesh.add_triangle(0, i, i + 1);
        }
    }
    p.add(Shape::mesh(mesh));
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
        let width = (r.width() * 0.72).min(232.);
        let picker = bounds(r.right() - 22. - width, top, width, 36.);
        if let Some(value) = forms::choose(ui, picker, s(&state["mode"]), true, t) {
            send("options", settings(state, "mode", json!(value)));
        }
        let disconnected = s(&state["disconnected"]);
        let active = state["wanted"] == true
            && state["activeId"].is_string()
            && !matches!(s(&state["phase"]), "offline" | "stopped")
            && disconnected.is_empty();
        let direct = state["mode"] == "direct";
        let online = active && !direct;
        let offline = state["phase"] == "offline" || !disconnected.is_empty();
        let wanted = state["wanted"] == true;
        let status = if !disconnected.is_empty() {
            "НЕТ СВЯЗИ"
        } else if offline {
            "НЕТ СОЕДИНЕНИЯ"
        } else if active && direct {
            "НАПРЯМУЮ"
        } else if online {
            "ПОДКЛЮЧЁН"
        } else if wanted {
            "ПОДКЛЮЧЕНИЕ"
        } else {
            "ОТКЛЮЧЁН"
        };
        let time = now();
        let timer = online && ms(&state["started"]) > 0;
        let center = pos2(
            r.center().x,
            picker.bottom()
                + 112.
                + if compact {
                    8.
                } else {
                    ((r.height() + 30.) * 0.047).clamp(12., 65.)
                },
        );
        let power =
            click(ui, Rect::from_center_size(center, Vec2::splat(150.))).on_hover_text(if wanted {
                "Отключить"
            } else {
                "Подключить"
            });
        if power.clicked() {
            if wanted {
                send("stop", V::Null)
            } else if all(state).next().is_none() {
                self.open("add");
            } else {
                send("connect", V::Null)
            }
        }
        p.circle_stroke(
            center,
            111.5,
            Stroke::new(
                1.,
                if online {
                    t.green.linear_multiply(0.4)
                } else {
                    t.muted.linear_multiply(0.24)
                },
            ),
        );
        for n in 0..60 {
            let v = Vec2::angled(TAU * n as f32 / 60.);
            let major = n % 5 == 0;
            let col = t
                .muted
                .linear_multiply(if online { 0.85 } else { 0.5 } * if major { 1. } else { 0.68 });
            p.line_segment(
                [
                    center + v * 104.,
                    center + v * if major { 97. } else { 100. },
                ],
                Stroke::new(1.3, col),
            );
        }
        for radius in 91..100 {
            p.circle_filled(
                center + vec2(0., 5.),
                radius as f32,
                Color32::from_black_alpha(if t.light { 2 } else { 12 }),
            );
        }
        gradient_circle(&p, center, 91., t.gray(59, 201), t.gray(16, 246));
        p.circle_filled(center, 80., t.bar);
        p.circle_stroke(center, 80., Stroke::new(1., t.gray(42, 205)));
        let radius = if power.is_pointer_button_down_on() {
            73.
        } else {
            75.
        };
        gradient_circle(
            &p,
            center,
            radius,
            t.gray(if power.hovered() { 45 } else { 38 }, 255),
            t.gray(19, 233),
        );
        p.circle_stroke(
            center,
            radius - 0.5,
            Stroke::new(1., if power.hovered() { t.muted } else { t.edge }),
        );
        icon(
            &p,
            "power",
            center - vec2(0., if timer { 25. } else { 14. }),
            34.,
            if online {
                t.green
            } else if offline {
                t.danger
            } else {
                t.text
            },
        );
        label(
            &p,
            center + vec2(0., if timer { 12. } else { 23. }),
            Align2::CENTER_CENTER,
            status,
            11.5,
            t.text,
        );
        if timer {
            label(
                &p,
                center + vec2(0., 33.),
                Align2::CENTER_CENTER,
                &clock(time - ms(&state["started"])),
                14.,
                t.text,
            );
        }
        let ping_center = center + vec2(0., 112. + if compact { 10. } else { 22. } + 27.);
        let ping_rect = Rect::from_center_size(ping_center, vec2(266., 54.));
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
        p.rect_filled(
            ping_rect,
            11,
            if hover { t.gray(222, 55) } else { t.accent },
        );
        let measure = |text: &str, size: f32| {
            p.layout_no_wrap(text.into(), FontId::proportional(size), t.contrast)
                .size()
                .x
        };
        let len = measure(&heading, 14.).max(measure(&details, 11.)).min(210.);
        let a = ping_center - vec2((len + 34.) * 0.5 - 11., 0.);
        if busy {
            ui.ctx().request_repaint_after(Duration::from_millis(32));
            let angle = (time % 1000) as f32 / 1000. * TAU;
            p.add(Shape::line(
                (0..32)
                    .map(|i| a + Vec2::angled(angle + i as f32 * 0.16) * 9.)
                    .collect(),
                Stroke::new(2., t.contrast),
            ));
        } else {
            icon(&p, "test", a, 22., t.contrast);
        }
        let origin = a + vec2(23., 0.);
        left(
            &p,
            origin - vec2(0., if details.is_empty() { 0. } else { 8. }),
            &heading,
            14.,
            t.contrast,
        );
        left(
            &p,
            origin + vec2(0., 10.),
            &details,
            11.,
            t.contrast.linear_multiply(0.76),
        );
        let note = if !disconnected.is_empty() {
            disconnected
        } else if offline {
            s(&state["reason"])
        } else if direct {
            "Трафик приложений идёт напрямую"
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
            let g = p.layout(note.into(), FontId::proportional(12.), t.muted, 320.);
            p.with_clip_rect(Rect::from_min_max(
                pos2(r.left(), ping_rect.bottom()),
                pos2(r.right(), flagpos.y - 21.),
            ))
            .galley(
                pos2(center.x - g.size().x / 2., ping_rect.bottom() + 12.),
                g,
                t.muted,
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
