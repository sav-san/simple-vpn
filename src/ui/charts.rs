use super::Ui;
use super::*;

fn amount(value: Option<f64>, rate: bool) -> String {
    let Some(mut n) = value else {
        return "—".into();
    };
    let units = ["Б", "КБ", "МБ", "ГБ", "ТБ"];
    let mut unit = 0;
    while n >= 1024. && unit < 4 {
        n /= 1024.;
        unit += 1;
    }
    let v = if n < 10. {
        format!("{n:.2}")
    } else {
        format!("{n:.1}")
    };
    format!(
        "{} {}{}",
        v.trim_end_matches('0')
            .trim_end_matches('.')
            .replace('.', ","),
        units[unit],
        if rate { "/с" } else { "" }
    )
}
struct Point {
    time: i64,
    totals: [Option<f64>; 2],
    pc: [Option<f64>; 2],
    vpn: [Option<f64>; 2],
}
impl Point {
    fn read(&self, speed: bool, vpn: bool) -> [Option<f64>; 2] {
        if !speed {
            self.totals
        } else if vpn {
            self.vpn
        } else {
            self.pc
        }
    }
}
fn series(data: &V, start: i64) -> Vec<Point> {
    let mut points = vec![];
    let mut totals = [0., 0.];
    let mut previous = None;
    for sample in list(&data["samples"]) {
        let time = ms(&sample["time"]);
        let elapsed = previous.replace(time).map(|p| time - p);
        if time < start {
            continue;
        }
        let rate = |value: f64| {
            elapsed
                .filter(|ms| *ms > 0 && *ms < 6000)
                .map(|ms| 1000. * value / ms as f64)
        };
        let pc = [sample["down"].as_f64(), sample["up"].as_f64()];
        let vpn = [sample["vpnDown"].as_f64(), sample["vpnUp"].as_f64()];
        let mut usage = [None, None];
        for (i, counters) in [pc, vpn].into_iter().enumerate() {
            if let [Some(a), Some(b)] = counters {
                totals[i] += a + b;
                usage[i] = Some(totals[i]);
            }
        }
        points.push(Point {
            time,
            totals: usage,
            pc: pc.map(|v| v.and_then(rate)),
            vpn: vpn.map(|v| v.and_then(rate)),
        });
    }
    points
}
impl Ui {
    pub(super) fn period_picker(&mut self, ui: &mut egui::Ui, r: Rect, t: Theme) {
        let spans = [1, 5, 15, 60];
        let index = spans.iter().position(|v| *v == self.range).unwrap_or(1);
        self.range = spans[segments(
            ui,
            bounds(r.right() - 160., r.center().y - 16., 160., 32.),
            &["1 м", "5 м", "15 м", "1 ч"],
            index,
            t,
        )];
    }
    pub(super) fn analytics(&mut self, ui: &mut egui::Ui, data: &V, logs: &[V], t: Theme) {
        let end = now();
        let duration = self.range as i64 * 60000;
        let start = end - duration;
        let points = series(data, start);
        let events: Vec<_> = list(&data["events"])
            .iter()
            .filter(|e| ms(&e["time"]) >= start)
            .collect();
        let marker = if t.light {
            Color32::from_rgb(156, 93, 15)
        } else {
            Color32::from_rgb(227, 188, 135)
        };
        let p = ui.painter().clone();
        for speed in [false, true] {
            let card = band(ui, if speed { 186. } else { 175. });
            p.rect_filled(card, 10, t.row);
            outline(&p, card, 10, t.line);
            let heading = card.min + vec2(15., if speed { 29. } else { 24. });
            left(
                &p,
                heading,
                if speed {
                    "Скорость"
                } else {
                    "Объём трафика"
                },
                15.,
                t.text,
            );
            if speed {
                self.vpn_rate = segments(
                    ui,
                    bounds(card.right() - 126., card.top() + 13., 111., 32.),
                    &["Весь ПК", "VPN"],
                    self.vpn_rate as usize,
                    t,
                ) == 1;
            }
            let plot = Rect::from_min_max(
                pos2(card.left() + 20., card.bottom() - 106.),
                card.max - vec2(20., 32.),
            );
            let x = |time: i64| {
                plot.left() + plot.width() * ((time - start) as f32 / duration as f32).clamp(0., 1.)
            };
            let values = |point: &Point| point.read(speed, self.vpn_rate);
            let max = points
                .iter()
                .flat_map(values)
                .flatten()
                .fold(1.0_f64, f64::max);
            for k in [0., 0.5, 1.] {
                p.hline(
                    plot.x_range(),
                    plot.top() + k * plot.height(),
                    Stroke::new(0.8, t.edge.linear_multiply(0.7)),
                );
                let time = start + (k * duration as f32) as i64;
                label(
                    &p,
                    pos2(x(time), plot.bottom() + 14.),
                    if k == 0. {
                        Align2::LEFT_CENTER
                    } else if k == 1. {
                        Align2::RIGHT_CENTER
                    } else {
                        Align2::CENTER_CENTER
                    },
                    &date(time, if self.range == 1 { "%H:%M:%S" } else { "%H:%M" }),
                    10.,
                    t.muted,
                );
            }
            let mut legend = pos2(heading.x + 3., plot.top() - 21.);
            for i in [0, 1] {
                // Keep the series distinguishable even with a neutral accent.
                let color = if i == 0 {
                    t.text
                } else if t.light {
                    Color32::from_rgb(55, 96, 156)
                } else {
                    Color32::from_rgb(144, 178, 224)
                };
                let mut line = vec![];
                let mut last = None;
                let mut counter = None;
                for point in &points {
                    if let Some(n) = values(point)[i] {
                        counter = Some(n);
                        let pt = pos2(
                            x(point.time),
                            plot.bottom() - plot.height() * (n / max) as f32,
                        );
                        line.push(pt);
                        last = Some(pt);
                    } else {
                        if line.len() > 1 {
                            p.add(Shape::line(
                                std::mem::take(&mut line),
                                Stroke::new(1.8, color),
                            ));
                        }
                        line.clear();
                        if speed {
                            counter = None;
                        }
                    }
                }
                if line.len() > 1 {
                    p.add(Shape::line(line, Stroke::new(1.8, color)));
                }
                if let Some(pt) = last {
                    p.circle_filled(pt, 2.7, color);
                }
                p.circle_filled(legend, 3.5, color);
                let caption = if speed {
                    ["Приём", "Отдача"]
                } else {
                    ["Весь ПК", "VPN"]
                };
                let a = p.text(
                    legend + vec2(9., 0.),
                    Align2::LEFT_CENTER,
                    caption[i],
                    FontId::proportional(11.),
                    t.muted,
                );
                let b = p.text(
                    a.right_center() + vec2(5., 0.),
                    Align2::LEFT_CENTER,
                    amount(counter, speed),
                    FontId::proportional(11.),
                    t.text,
                );
                legend.x = b.right() + 19.;
            }
            if speed {
                for e in &events {
                    let at = x(ms(&e["time"]));
                    for i in 0..13 {
                        let y = plot.top() + 6. * i as f32;
                        p.vline(at, y..=y + 3., Stroke::new(1., marker));
                    }
                    p.circle_filled(pos2(at, plot.top() - 3.), 2.7, marker);
                }
            }
            if let Some(pos) = ui
                .input(|i| i.pointer.hover_pos())
                .filter(|pos| plot.contains(*pos) && ui.clip_rect().contains(*pos))
            {
                let time = start + (duration as f32 * (pos.x - plot.left()) / plot.width()) as i64;
                let mut text = String::new();
                if let Some(pt) = points
                    .iter()
                    .min_by_key(|p| p.time.abs_diff(time))
                    .filter(|pt| pt.time.abs_diff(time) < (self.range as u64 * 700).max(4000))
                {
                    let [a, b] = values(pt);
                    text = format!(
                        "{} · {} / {}",
                        date(pt.time, "%H:%M:%S"),
                        amount(a, speed),
                        amount(b, speed)
                    );
                }
                if speed {
                    if let Some(e) = events
                        .iter()
                        .find(|e| (x(ms(&e["time"])) - pos.x).abs() < 4.)
                    {
                        text = format!(
                            "{} · {}",
                            date(ms(&e["time"]), "%H:%M:%S"),
                            e["name"].as_str().unwrap_or("Отключение")
                        );
                    }
                }
                if !text.is_empty() {
                    let g = p.layout(
                        text,
                        FontId::proportional(11.),
                        t.text,
                        (plot.width() - 22.).max(20.),
                    );
                    let width = g.size().x + 16.;
                    let tooltip = bounds(
                        (pos.x - width / 2.)
                            .clamp(card.left(), (card.right() - width).max(card.left())),
                        plot.top() + 4.,
                        width,
                        g.size().y + 10.,
                    );
                    p.rect_filled(tooltip, 7, t.base);
                    outline(&p, tooltip, 7, t.edge);
                    p.galley(tooltip.min + vec2(8., 5.), g, t.text);
                }
            }
            ui.add_space(10.);
        }
        self.journal(ui, logs, t);
        let header = band(ui, 30.);
        p.circle_filled(header.left_center() + vec2(4., 0.), 3.5, marker);
        left(
            &p,
            header.left_center() + vec2(13., 0.),
            "Смена серверов",
            15.,
            t.text,
        );
        label(
            &p,
            header.right_center(),
            Align2::RIGHT_CENTER,
            &format!("За {} мин", self.range),
            11.,
            t.muted,
        );
        if events.is_empty() {
            let r = band(ui, 32.);
            left(
                &p,
                r.left_center(),
                "За этот период переключений не было.",
                12.,
                t.muted,
            );
        }
        for e in events.iter().rev() {
            let row = band(ui, 32.);
            if !ui.is_rect_visible(row) {
                continue;
            }
            left(
                &p,
                row.left_center(),
                &date(ms(&e["time"]), "%H:%M:%S"),
                11.,
                t.muted,
            );
            let name = e["name"].as_str();
            if let Some(value) = name {
                flag(&p, value, row.left_center() + vec2(66., 0.), 16., t);
            }
            limited(
                &p,
                Rect::from_min_max(row.min + vec2(82., 0.), row.max),
                &flagless(name.unwrap_or("Отключение")),
                13.,
                t.text,
            );
            p.hline(row.x_range(), row.bottom() - 0.5, Stroke::new(1., t.line));
        }
        ui.add_space(12.);
        ui.label(RichText::new("Весь ПК — сетевые адаптеры со шлюзом, включая VPN и локальную сеть. При раздельной маршрутизации VPN оценивается по активным соединениям. Короткие передачи могут быть пропущены.").size(11.).color(t.muted));
    }

    fn journal(&mut self, ui: &mut egui::Ui, logs: &[V], t: Theme) {
        let header = band(ui, 48.);
        let hit = click(ui, header);
        if hit.clicked() {
            self.journal_open = !self.journal_open;
        }
        let reveal = motion(ui.ctx(), hit.id.with("reveal"), self.journal_open);
        let mut panel = header;
        let mut entries = Vec::new();
        if reveal > 0. {
            // Measure wrapped log rows before animating the container so text
            // stays fixed and the section below follows its visible edge.
            let mut height = if logs.is_empty() { 38. } else { 0. };
            for item in logs {
                let message = ui.painter().layout(
                    s(&item["text"]).to_owned(),
                    FontId::proportional(13.),
                    t.text,
                    ui.available_width() - 96.,
                );
                let row = bounds(
                    header.left(),
                    header.bottom() + height,
                    header.width(),
                    message.size().y + 18.,
                );
                height += row.height();
                if ui.is_rect_visible(row) {
                    entries.push((row, ms(&item["time"]), message));
                }
            }
            panel = panel.union(band(ui, height * reveal));
            if hit.clicked() && self.journal_open {
                // Even at minimum window height show the newest entries without
                // scrolling the header off the screen.
                let mut target = header;
                target.max.y = (header.bottom() + height).min(header.top() + 170.);
                ui.scroll_to_rect(target.expand2(vec2(0., 4.)), None);
            }
        }
        draw_group(
            ui,
            &hit,
            panel,
            ("logs", "Журнал"),
            logs.len(),
            self.journal_open,
            t,
        );
        let p = &ui.painter().with_clip_rect(panel);
        if reveal > 0. && logs.is_empty() {
            left(
                p,
                header.left_bottom() + vec2(13., 15.),
                "Событий пока нет.",
                13.,
                t.muted,
            );
        }
        for (row, time, message) in entries {
            let inner = row.shrink2(vec2(13., 0.));
            p.hline(inner.x_range(), inner.top(), Stroke::new(1., t.line));
            left(
                p,
                inner.min + vec2(0., 17.),
                &date(time, "%H:%M:%S"),
                11.,
                t.muted,
            );
            p.galley(inner.min + vec2(70., 9.), message, t.text);
        }
        ui.add_space(20.);
    }
}
