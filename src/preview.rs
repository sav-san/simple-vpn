//! Offline renderer regression test. Rasterize the actual egui frame in memory
//! on a headless Linux builder, with no adapter, VPN connection or service.
use egui::{
    epaint::{Primitive, Vertex},
    pos2, vec2, ColorImage, Context, Event, ImageData, PointerButton, Pos2, RawInput, Rect,
    TextureId,
};
use image::{Rgb, RgbImage};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;

const WIDTH: u32 = 1013;
const HEIGHT: u32 = 662;

fn sample(img: &ColorImage, uv: Pos2) -> [f32; 4] {
    let [w, h] = img.size;
    let x = (uv.x * w as f32 - 0.5).clamp(0., (w - 1) as f32);
    let y = (uv.y * h as f32 - 0.5).clamp(0., (h - 1) as f32);
    let (a, b) = (x as usize, y as usize);
    let (c, d) = ((a + 1).min(w - 1), (b + 1).min(h - 1));
    let (tx, ty) = (x.fract(), y.fract());
    std::array::from_fn(|i| {
        let above = img[(a, b)][i] as f32 * (1. - tx) + img[(c, b)][i] as f32 * tx;
        let below = img[(a, d)][i] as f32 * (1. - tx) + img[(c, d)][i] as f32 * tx;
        above * (1. - ty) + below * ty
    })
}

fn edge(a: Pos2, b: Pos2, p: Pos2) -> f32 {
    (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
}

fn included(v: f32, a: Pos2, b: Pos2) -> bool {
    v > 0. || (v == 0. && (a.y < b.y || (a.y == b.y && a.x > b.x)))
}

fn triangle(canvas: &mut RgbImage, texture: &ColorImage, clip: Rect, vertices: [Vertex; 3]) {
    let [a, mut b, mut c] = vertices;
    let area = edge(a.pos, b.pos, c.pos);
    if area.abs() < 0.00001 {
        return;
    }
    if area < 0. {
        std::mem::swap(&mut b, &mut c);
    }
    let inv_area = 1. / area.abs();
    let bounds = Rect::from_points(&[a.pos, b.pos, c.pos]).intersect(clip);
    let solid = a.uv == Pos2::ZERO && b.uv == Pos2::ZERO && c.uv == Pos2::ZERO;
    let constant = solid && a.color == b.color && b.color == c.color;
    for y in bounds.top().round() as u32..bounds.bottom().round() as u32 {
        for x in bounds.left().round() as u32..bounds.right().round() as u32 {
            let p = pos2(x as f32 + 0.5, y as f32 + 0.5);
            let u = edge(b.pos, c.pos, p);
            if !included(u, b.pos, c.pos) {
                continue;
            }
            let v = edge(c.pos, a.pos, p);
            if !included(v, c.pos, a.pos) {
                continue;
            }
            let w = edge(a.pos, b.pos, p);
            if !included(w, a.pos, b.pos) {
                continue;
            }
            let pixel = canvas.get_pixel_mut(x, y);
            if constant && a.color.a() == 255 {
                *pixel = Rgb([a.color.r(), a.color.g(), a.color.b()]);
                continue;
            }
            let (u, v, w) = (u * inv_area, v * inv_area, w * inv_area);
            let tex = if solid {
                [255.; 4]
            } else {
                let uv = (a.uv.to_vec2() * u + b.uv.to_vec2() * v + c.uv.to_vec2() * w).to_pos2();
                sample(texture, uv)
            };
            let frag = |i: usize| {
                let color = a.color[i] as f32 * u + b.color[i] as f32 * v + c.color[i] as f32 * w;
                color * tex[i] / 255.
            };
            let remaining = 1. - frag(3) / 255.;
            for i in 0..3 {
                pixel[i] = (frag(i) + pixel[i] as f32 * remaining).round() as u8;
            }
        }
    }
}

// A stand-in for an already blurred desktop in the offline renderer only.
// Distinct colours let us measure the lens transmission in final pixels.
fn desktop(x: f32, y: f32) -> Rgb<u8> {
    let band = |d: f32| (-d * d).exp();
    let blue = band((y - 0.66 + 0.21 * (x * 5.2).sin()) * 4.4);
    let rose = band((y - 0.49 - 0.26 * (x * 4.7 + 0.8).cos()) * 5.);
    let sky = band((x + 0.6 * y - 0.92) * 2.8);
    Rgb([
        (148. + 44. * sky + 58. * rose - 46. * blue) as u8,
        (155. + 41. * sky + 18. * rose - 25. * blue) as u8,
        (238. + 11. * sky - 22. * rose - 14. * blue) as u8,
    ])
}

#[derive(Default)]
struct Preview {
    ctx: Context,
    ui: crate::ui::Ui,
    textures: HashMap<TextureId, ColorImage>,
    time: f64,
    size: Option<(u32, u32)>,
    unfocused: bool,
    labels: Vec<(String, Pos2)>,
    actions: Vec<String>,
    options: Vec<Value>,
    refresh_requests: Vec<Value>,
    imports: Vec<Value>,
    protection_requests: Vec<Value>,
    priority_requests: Vec<Value>,
    picks: Vec<Value>,
}

impl Preview {
    fn frame(&mut self, state: &Value, data: &Value, events: Vec<Event>, name: Option<&str>) {
        let (width, height) = self.size.unwrap_or((WIDTH, HEIGHT));
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(width as f32, height as f32));
        self.time += 0.1;
        let mut input = RawInput {
            focused: !self.unfocused,
            screen_rect: Some(screen),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        input.viewports.get_mut(&input.viewport_id).unwrap().focused = Some(input.focused);
        let output = self.ctx.run(input, |ctx| {
            self.ui.render(ctx, state, data, &mut |cmd, data| {
                if cmd == "options" {
                    self.options.push(data);
                } else if cmd == "refreshHours" {
                    self.refresh_requests.push(data);
                } else if cmd == "import" {
                    self.imports.push(data);
                } else if cmd == "killSwitch" {
                    self.protection_requests.push(data);
                } else if cmd == "priority" {
                    self.priority_requests.push(data);
                } else if cmd == "pick" {
                    self.picks.push(data);
                }
                self.actions.push(cmd.to_string())
            });
        });
        self.labels = output
            .shapes
            .iter()
            .filter_map(|item| {
                let egui::Shape::Text(text) = &item.shape else {
                    return None;
                };
                let center = text.pos + text.galley.size() * 0.5;
                item.clip_rect
                    .contains(center)
                    .then(|| (text.galley.text().to_owned(), center))
            })
            .collect();
        for (id, delta) in output.textures_delta.set {
            let size = delta.image.size();
            let patch = match delta.image {
                ImageData::Color(img) => (*img).clone(),
                ImageData::Font(img) => ColorImage {
                    size,
                    pixels: img.srgba_pixels(None).collect(),
                },
            };
            if let Some([x, y]) = delta.pos {
                let target = self.textures.get_mut(&id).unwrap();
                for i in 0..size[1] {
                    let start = (y + i) * target.width() + x;
                    target.pixels[start..start + size[0]]
                        .copy_from_slice(&patch.pixels[i * size[0]..(i + 1) * size[0]]);
                }
            } else {
                self.textures.insert(id, patch);
            }
        }
        if let Some(name) = name {
            let colour = self.ui.is_light()
                || matches!(name, "-Glass" | "-GlassInactive" | "-Compact" | "-About");
            let background = |x, y| desktop(x as f32 / width as f32, y as f32 / height as f32);
            let mut canvas = if colour {
                RgbImage::from_fn(width, height, background)
            } else {
                RgbImage::new(width, height)
            };
            let meshes = self.ctx.tessellate(output.shapes, output.pixels_per_point);
            assert!(!meshes.is_empty());
            for item in meshes {
                let clip = item.clip_rect.intersect(screen);
                let Primitive::Mesh(mesh) = item.primitive else {
                    panic!("unexpected paint callback")
                };
                let texture = &self.textures[&mesh.texture_id];
                for indices in mesh.indices.chunks_exact(3) {
                    triangle(
                        &mut canvas,
                        texture,
                        clip,
                        [0, 1, 2].map(|i| mesh.vertices[indices[i] as usize]),
                    );
                }
            }
            let bright = canvas.pixels().filter(|p| p[0] > 180).count();
            let dir = std::env::var_os("SIMPLEVPN_PREVIEW_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("target"));
            canvas
                .save(dir.join(format!("SimpleVPN-Rust{name}.png")))
                .unwrap();
            // In compact dialogs the glass buttons no longer cover the canvas
            // with bright fills. Verify the actual text of each relevant action.
            let labels: &[&str] = match name {
                "-Auto" => &["Полная автоматизация", "Отмена", "Включить"],
                "-PriorityMenu" => &[
                    "Приоритет сервера",
                    "Избранный",
                    "Обычный",
                    "Заблокированный",
                ],
                "-Group" => &["Обновить подписку", "Удалить группу"],
                "-Processes" => &["Запущенные приложения", "Mail.exe", "Music.exe"],
                _ => &[],
            };
            if name == "-About" {
                assert!(canvas.get_pixel(18, height - 27)[0] > canvas.get_pixel(18, 324)[0] + 10);
            }
            if colour {
                // Both active and unfocused frames must preserve the same
                // amount of the background in the clear part of the window.
                for y in [height / 5, height / 2, height * 4 / 5] {
                    let x = width - 8;
                    let original = background(x, y);
                    let pixel = canvas.get_pixel(x, y);
                    let chroma = |p: &Rgb<u8>| p[2] as f32 - p[0] as f32;
                    let transmitted = chroma(pixel) / chroma(&original);
                    let range = if self.ui.is_light() {
                        0.78..=0.93
                    } else {
                        0.15..=0.30
                    };
                    assert!(
                        range.contains(&transmitted),
                        "{name} at {x},{y}: {transmitted}"
                    );
                }
            }
            if self.ui.is_light() {
                assert!(
                    canvas.pixels().filter(|p| p[0] < 80).count() > 2000,
                    "missing light theme text"
                );
            } else if !labels.is_empty() {
                for &label in labels {
                    let center = self.center(label);
                    let top = center.y as u32 - 9;
                    let half = if label.chars().count() < 10 { 40 } else { 85 };
                    let x = center.x as u32;
                    let lit = (top..top + 18)
                        .flat_map(|y| (x - half..x + half).map(move |x| (x, y)))
                        .filter(|&(x, y)| canvas.get_pixel(x, y)[0] > 180)
                        .count();
                    assert!(lit > 60, "missing menu label {label}");
                }
            } else {
                assert!(bright > 2000, "missing UI content {name} ({bright})");
            }
        }
        for id in output.textures_delta.free {
            self.textures.remove(&id);
        }
    }

    fn center(&self, label: &str) -> Pos2 {
        self.labels
            .iter()
            .find(|(text, _)| text == label)
            .map(|(_, pos)| *pos)
            .unwrap_or_else(|| panic!("Missing {label:?} in {:?}", self.labels))
    }
    fn click_label(&mut self, state: &Value, label: &str) {
        self.click(state, &Value::Null, self.center(label));
    }
    fn change_option(
        &mut self,
        state: &mut Value,
        data: &Value,
        pos: Pos2,
        key: &str,
        value: Value,
    ) {
        let count = self.options.len();
        self.click(state, data, pos);
        assert_eq!(self.options.len(), count + 1, "{key} at {pos:?}");
        state[key] = value;
        let options = self.options.last().unwrap();
        for field in [
            "auto",
            "rules",
            "mode",
            "defaultRoute",
            "connection",
            "tunStack",
            "localDns",
        ] {
            assert_eq!(options[field], state[field], "{field}");
        }
        self.ui.receive("options", state.clone());
        self.frame(state, data, vec![], None);
    }

    fn click(&mut self, state: &Value, data: &Value, pos: Pos2) {
        self.click_with(state, data, pos, PointerButton::Primary);
    }

    fn click_with(&mut self, state: &Value, data: &Value, pos: Pos2, button: PointerButton) {
        for pressed in [true, false] {
            self.frame(
                state,
                data,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
                None,
            );
        }
        self.frame(state, data, vec![Event::PointerGone], None);
        self.frame(state, data, vec![], None);
    }
}

fn fixture(now: u64) -> Value {
    let names = [
        "Latvia",
        "Sweden",
        "Estonia",
        "Netherlands",
        "Germany",
        "Finland",
        "Poland",
        "France",
        "Switzerland",
        "Norway",
    ];
    let mut pings = json!({});
    let servers:Vec<_>=names.iter().zip([23,36,39,47,51,55,60,74,89,101]).enumerate().map(|(i,(name,ping))|{
        let id=format!("s{i}");
        pings[&id]=json!(ping);
        json!({"id":id,"name":name,"protocol":"vless","transport":"tcp","security":"Reality","core":"Xray","priority":"normal"})
    }).collect();
    json!({
        "groups":[{"id":"g0","title":"Europe Network","updated":now,"servers":servers,"remote":true,
            "usage":{"upload":0,"download":340u64*1073741824,"total":750u64*1073741824,"expire":now/1000+2419200}}],
        "phase":"online","activeId":"s0","selectedId":"s0","started":now-1092000,"wanted":true,
        "mode":"mixed","defaultRoute":"vpn","auto":true,"pings":pings,
        "connection":"tun","tunStack":"auto","localDns":false,"killSwitch":false,"killReady":false,
        "rules":[{"kind":"folder","path":r"C:\Users\Alex\AppData\Local\Chat","action":"direct"}],
        "logs":[],"check":{"kind":"health","started":now-3800,"finished":now-3500,"nextAt":now+296500}
    })
}

fn exercise_priorities(render: bool) {
    let mut state = fixture(crate::now());
    let servers = state["groups"][0]["servers"].as_array_mut().unwrap();
    servers.truncate(7);
    servers[0]["priority"] = json!("favorite");
    servers[1]["priority"] = json!("blocked");
    servers[2].as_object_mut().unwrap().remove("priority");
    servers[4]["priority"] = json!("favorite");
    servers[6]["priority"] = json!("blocked");
    state["pings"]["s5"] = json!(19);

    let mut app = Preview::default();
    let data = Value::Null;
    app.frame(&state, &data, vec![], None);
    app.frame(&state, &data, vec![], render.then_some("-Priorities"));
    assert!(app.center("Germany").y < app.center("Estonia").y);
    assert!(app.center("Estonia").y < app.center("Finland").y);
    assert!(app.center("Finland").y < app.center("Sweden").y);
    app.click_label(&state, "Sweden");
    assert_eq!(
        app.picks,
        vec![json!("s1")],
        "manual selection even in Auto"
    );

    let action = pos2(491., app.center("Sweden").y);
    app.click(&state, &data, action);
    app.frame(&state, &data, vec![], render.then_some("-PriorityMenu"));
    app.click_label(&state, "Избранный");
    assert_eq!(
        app.priority_requests,
        vec![json!({"id":"s1","priority":"favorite"})]
    );
    state["groups"][0]["servers"][1]["priority"] = json!("favorite");
    app.ui.receive("priority", state.clone());
    app.frame(&state, &data, vec![], None);
    assert!(app.center("Sweden").y < app.center("Germany").y);

    app.click(&state, &data, pos2(500., 113.));
    app.click_label(&state, "Сортировать по задержке");
    assert!(app.center("Germany").y < app.center("Finland").y);
    assert!(app.center("Finland").y < app.center("Estonia").y);
    assert!(app.center("Netherlands").y < app.center("Poland").y);

    state["auto"] = json!(false);
    for (label, kind) in [("Обычный", "normal"), ("Заблокированный", "blocked")]
    {
        app.click_with(
            &state,
            &data,
            app.center("Sweden"),
            PointerButton::Secondary,
        );
        app.click_label(&state, label);
        assert_eq!(
            app.priority_requests.last(),
            Some(&json!({"id":"s1","priority":kind}))
        );
        state["groups"][0]["servers"][1]["priority"] = json!(kind);
        app.ui.receive("priority", state.clone());
        app.frame(&state, &data, vec![], None);
    }
    assert!(app.center("Netherlands").y < app.center("Sweden").y);
    assert_eq!(app.picks.len(), 1, "editing priority must not connect");
}

#[test]
fn server_priorities_and_manual_pick() {
    exercise_priorities(false);
}

#[test]
#[ignore = "software rasterization of the server list and priority picker"]
fn priorities_preview() {
    exercise_priorities(true);
}

#[test]
fn manual_ping_shows_partial_and_final_results_while_vpn_is_off() {
    let assert_row = |app: &Preview, server: &str, result: &str| {
        let name = app.center(server);
        let ping = app.center(result);
        assert!(
            ping.x > name.x && (ping.y - name.y).abs() < 20.,
            "{server}: {result}"
        );
    };
    for auto in [false, true] {
        for protected in [false, true] {
            let now = crate::now();
            let mut state = fixture(now);
            state["groups"][0]["servers"]
                .as_array_mut()
                .unwrap()
                .truncate(3);
            state["auto"] = json!(auto);
            state["killSwitch"] = json!(protected);
            state["killReady"] = json!(protected);
            state["wanted"] = json!(false);
            state["activeId"] = Value::Null;
            if auto {
                state["selectedId"] = Value::Null;
            }
            state["phase"] = json!("stopped");
            state["started"] = json!(0);
            state["check"] = Value::Null;
            state["pings"] = json!({});
            let mut app = Preview::default();
            app.frame(&state, &Value::Null, vec![], None);
            app.center("Отключено");
            app.click_label(&state, "Тест пинга");
            assert_eq!(app.actions, ["test"], "auto={auto}, killSwitch={protected}");

            state["test"] = json!({"started":now-1000,"total":3,"done":1});
            state["pings"]["s1"] = json!(37);
            app.frame(&state, &Value::Null, vec![], None);
            assert_row(&app, "Sweden", "37 мс");
            app.click_label(&state, "Проверка пинга · 1 / 3");
            assert_eq!(
                app.actions,
                ["test"],
                "a running test must not start another"
            );

            state["test"]["done"] = json!(3);
            state["test"]["finished"] = json!(now);
            state["pings"]["s0"] = json!(24);
            state["pings"]["s2"] = json!(-1);
            app.frame(&state, &Value::Null, vec![], None);
            app.center("Отключено");
            assert_row(&app, "Sweden", "37 мс");
            assert_row(&app, "Estonia", "—");
            app.center("24 мс");
            app.click_label(&state, "Тест пинга");
            assert_eq!(
                app.actions,
                ["test", "test"],
                "auto={auto}, killSwitch={protected}"
            );
        }
    }
}

#[test]
fn unavailable_service_does_not_look_like_a_new_install() {
    let mut app = Preview::default();
    let data = Value::Null;
    app.frame(&json!({}), &data, vec![], None);
    app.center("Загружаем список серверов…");
    assert!(!app.labels.iter().any(|(s, _)| s == "Добавить сервер"));

    let offline = json!({"disconnected":"service unavailable"});
    app.frame(&offline, &data, vec![], None);
    app.center("Нет связи со службой SimpleVPN");
    app.click_label(&offline, "Повторить сейчас");
    assert_eq!(app.actions, ["state"]);

    let mut saved = fixture(crate::now());
    app.frame(&saved, &data, vec![], None);
    app.center("Europe Network");
    app.center("Sweden");
    saved["disconnected"] = json!("service unavailable");
    app.frame(&saved, &data, vec![], None);
    app.center("Sweden");
    app.center("Нет связи");
    assert!(!app
        .labels
        .iter()
        .any(|(s, _)| s == "Добавьте первый сервер"));

    let empty = json!({"groups":[], "mode":"mixed","phase":"stopped","auto":false});
    app.frame(&empty, &data, vec![], None);
    app.center("Добавьте первый сервер");
    app.center("Добавить сервер");
}

#[test]
fn list_refresh_cannot_close_a_new_import_or_release_its_pending_state() {
    let mut app = Preview::default();
    let state = fixture(crate::now());
    let data = Value::Null;
    app.frame(&state, &data, vec![], None);
    let title = app.center("Europe Network");
    app.click(&state, &data, pos2(461., title.y + 9.));
    assert_eq!(app.actions, ["refresh"]);
    app.click(&state, &data, pos2(32., 99.));
    let draft = json!("https://example.test/unsaved");
    app.ui.receive("paste", draft.clone());
    app.ui.receive("refresh", state.clone());
    app.frame(&state, &data, vec![], None);
    app.center("Добавить сервер");
    app.click_label(&state, "Добавить");
    assert_eq!(app.imports, [draft]);
    app.ui.receive("refreshError", json!("Ошибка обновления"));
    app.frame(&state, &data, vec![], None);
    app.center("Проверяем профиль…");
    app.click_label(&state, "Добавить");
    assert_eq!(app.imports.len(), 1);
}

#[test]
fn external_imports_wait_for_group_refresh_then_require_confirmation_in_order() {
    let mut app = Preview::default();
    let mut state = fixture(crate::now());
    let data = Value::Null;
    app.frame(&state, &data, vec![], None);
    app.click(&state, &data, pos2(492., 172.));
    let first = json!("https://example.test/first");
    let second = json!("https://example.test/second");
    app.ui.receive("import-url", first.clone());
    app.frame(&state, &data, vec![], None);
    app.center("Удалить группу");
    app.click_label(&state, "Обновить подписку");
    assert_eq!(app.actions, ["refreshGroup"]);
    app.ui.receive("refreshGroup", state.clone());
    for _ in 0..3 {
        app.frame(&state, &data, vec![], None);
    }
    app.center("Добавить сервер");
    assert!(app.imports.is_empty());
    app.ui.receive("import-url", second.clone());
    app.ui.receive("import-url", second.clone());
    app.click_label(&state, "Добавить");
    assert_eq!(app.imports, [first.clone()]);
    state["groups"][0]["skipped"] = json!(1);
    app.ui.receive("import", state.clone());
    for _ in 0..3 {
        app.frame(&state, &data, vec![], None);
    }
    app.click_label(&state, "Понятно");
    assert_eq!(app.imports.len(), 1);
    app.click_label(&state, "Добавить");
    assert_eq!(app.imports, [first, second]);
    state["groups"][0]["skipped"] = json!(0);
    app.ui.receive("import", state.clone());
    app.frame(&state, &data, vec![], None);
    assert!(!app.labels.iter().any(|(s, _)| s == "Добавить сервер"));
}

#[test]
fn closing_a_busy_dialog_reveals_queued_link_without_submitting_it() {
    let mut app = Preview::default();
    let state = fixture(crate::now());
    let data = Value::Null;
    app.frame(&state, &data, vec![], None);
    app.click(&state, &data, pos2(492., 172.));
    let link = json!("https://example.test/link");
    app.ui.receive("import-url", link.clone());
    app.click(&state, &data, pos2(780., 342.));
    for _ in 0..3 {
        app.frame(&state, &data, vec![], None);
    }
    app.center("Добавить сервер");
    assert!(app.imports.is_empty());
    app.click_label(&state, "Добавить");
    assert_eq!(app.imports, [link]);
}

#[test]
fn reimport_opens_the_saved_subscription_even_if_filtered_and_folded() {
    let mut app = Preview::default();
    let mut state = fixture(crate::now());
    let data = Value::Null;
    app.frame(&state, &data, vec![], None);
    app.click_label(&state, "Europe Network");
    assert!(!app.labels.iter().any(|(s, _)| s == "Sweden"));
    app.click(&state, &data, pos2(140., 115.));
    app.frame(&state, &data, vec![Event::Text("no match".into())], None);
    app.frame(&state, &data, vec![], None);
    app.center("Серверы не найдены");
    app.click(&state, &data, pos2(32., 99.));
    state["existingGroupId"] = json!("g0");
    app.ui.receive("import", state.clone());
    app.frame(&state, &data, vec![], None);
    app.center("Открыта сохранённая подписка");
    app.center("Europe Network");
    app.center("Sweden");
    assert!(app.actions.is_empty());
}

#[test]
#[ignore = "software rasterization of the native UI, no desktop required"]
fn preview() {
    let now = crate::now();
    let mut state = fixture(now);
    let samples:Vec<_>=(0..=150u64).map(|i|{
        let k=i as f64;
        let down=(4300000.+2600000.*(k/9.).sin()+1200000.*(k*7.).sin()+300000.*k.cos()) as u64;
        let up=(900000.+540000.*(k/8.).cos()+100000.*(k*22.).sin()) as u64;
        json!({"time":now-300000+i*2000,"down":down,"up":up,"vpnDown":down*7/10,"vpnUp":up*65/100})
    }).collect();
    let data = json!({"samples":samples,"events":[{"time":now-203000,"name":"Germany"},{"time":now-81000,"name":"Latvia"}]});
    let mut app = Preview::default();
    app.frame(&state, &data, vec![], None);
    app.frame(&state, &data, vec![], Some(""));
    let mut switching = state.clone();
    switching["phase"] = json!("switching");
    switching["check"] = json!({"started":now-180,"kind":"manual"});
    app.frame(&switching, &data, vec![], Some("-Switching"));
    app.click(&state, &data, pos2(32., 189.));
    app.frame(&state, &data, vec![], Some("-Settings"));
    app.click(&state, &data, pos2(32., 234.));
    app.frame(&grouped_fixture(), &data, vec![], Some("-Rules"));
    state["logs"] = json!([
        {"time":now-31000,"text":"Подписка обновлена"},
        {"time":now-81000,"text":"Подключено · Latvia"},
        {"time":now-203000,"text":"Подключено · Germany"}
    ]);
    app.click(&state, &data, pos2(32., 279.));
    assert!(app.ui.analytics_open());
    app.frame(&state, &data, vec![], Some("-Analytics"));
    app.click(&state, &data, app.center("Журнал"));
    app.frame(&state, &data, vec![], Some("-Journal"));
    app.click(&state, &data, pos2(32., 144.));
    assert!(!app.ui.analytics_open());
    app.click(&state, &data, pos2(713., 402.));
    assert!(app.actions.iter().any(|cmd| cmd == "test"));
    app.click(&state, &data, pos2(777., 231.));
    assert!(app.actions.iter().any(|cmd| cmd == "stop"));
    state["groups"][0]["skipped"] = json!(1);
    app.click(&state, &data, pos2(492., 172.));
    app.frame(&state, &data, vec![], Some("-Group"));
    app.click(&state, &data, pos2(685., 245.));
    app.click(&state, &data, pos2(902., 402.));
    assert_eq!(app.actions.last().unwrap(), "options");
    state["auto"] = json!(false);
    app.ui.receive("options", state.clone());
    state["phase"] = json!("stopped");
    state["wanted"] = json!(false);
    state["activeId"] = Value::Null;
    state["started"] = json!(0);
    state["check"] = Value::Null;
    app.frame(&state, &data, vec![], Some("-Off"));
    app.click(&state, &data, pos2(777., 231.));
    assert_eq!(app.actions.last().unwrap(), "connect");
    app.click(&state, &data, pos2(32., 234.));
    app.click_label(&state, "Программы");
    app.click_label(&state, "Из процессов");
    assert_eq!(app.actions.last().unwrap(), "processes");
    app.ui.receive(
        "processes",
        json!([
            {"path":r"C:\Apps\Chat\app-2.0\Chat.exe","pid":2114,"name":"Chat.exe"},
            {"path":r"C:\Apps\Mail\Mail.exe","pid":1918,"name":"Mail.exe"},
            {"path":r"C:\Apps\Music\Music.exe","pid":3064,"name":"Music.exe"}
        ]),
    );
    app.frame(&state, &data, vec![], None);
    app.frame(&state, &data, vec![], Some("-Processes"));
    app.click(&state, &data, pos2(686., 185.));
    app.click(&state, &data, pos2(32., 144.));
    assert_eq!(app.options.len(), 1);
    assert_eq!(app.options[0]["auto"], false);
    assert_eq!(app.options[0]["rules"], state["rules"]);
    app.actions.clear();
    app.click(&state, &data, pos2(902., 402.));
    assert!(
        app.actions.is_empty(),
        "auto needs confirmation before activation"
    );
    app.frame(&state, &data, vec![], Some("-Auto"));
    app.click_label(&state, "Включить");
    assert_eq!(app.options.len(), 2);
    assert_eq!(app.options[1]["auto"], true);
    for key in ["rules", "defaultRoute", "mode"] {
        assert_eq!(app.options[1][key], state[key]);
    }
    state["auto"] = json!(true);
    app.ui.receive("options", state.clone());
    app.frame(&state, &data, vec![], None);
    app.frame(&state, &data, vec![], None);
    app.click(&state, &data, pos2(32., 234.));
    app.click_label(&state, "По правилам");
    let vpn = app.center("Всё через VPN");
    app.change_option(&mut state, &data, vpn, "mode", json!("vpn"));
    app.click(&state, &data, pos2(32., 144.));
    app.click(&state, &data, pos2(830., 70.));
    app.click(&state, &data, pos2(830., 164.));
    assert_eq!(app.options.len(), 3, "cannot switch off the only route");
    app.change_option(
        &mut state,
        &data,
        pos2(830., 118.),
        "connection",
        json!("both"),
    );
    app.frame(&state, &data, vec![], Some("-Modes"));
    app.change_option(
        &mut state,
        &data,
        pos2(830., 296.),
        "tunStack",
        json!("gvisor"),
    );
    app.change_option(&mut state, &data, pos2(830., 378.), "localDns", json!(true));
    app.change_option(
        &mut state,
        &data,
        pos2(830., 164.),
        "connection",
        json!("proxy"),
    );
    app.frame(&state, &data, vec![], Some("-Proxy"));
    app.click(&state, &data, pos2(830., 118.));
    assert_eq!(app.options.len(), 7, "cannot disable the only proxy");
    app.change_option(
        &mut state,
        &data,
        pos2(830., 164.),
        "connection",
        json!("both"),
    );
    app.change_option(
        &mut state,
        &data,
        pos2(830., 118.),
        "connection",
        json!("tun"),
    );
    app.click(&state, &data, pos2(830., 70.));
    state["connection"] = json!("proxy");
    state["proxyError"] = json!("Не удалось изменить системный прокси Windows.");
    state["wanted"] = json!(true);
    state["phase"] = json!("online");
    state["activeId"] = json!("s0");
    app.frame(&state, &data, vec![], Some("-ProxyError"));
}

#[test]
fn refresh_interval_is_independent_of_routes_and_connection_options() {
    let mut state = fixture(crate::now());
    let mut app = Preview::default();
    let data = Value::Null;
    app.frame(&state, &data, vec![], None);
    app.click(&state, &data, pos2(32., 189.));
    app.center("Обновление подписок");
    assert!(!app.labels.iter().any(|(s, _)| s == "Программы"));
    app.click_label(&state, "1 ч"); // default on upgrade
    assert!(app.actions.is_empty());
    assert!(!app.labels.iter().any(|(s, _)| s == "24 ч"));
    for hours in [2, 4, 6, 1] {
        app.click_label(&state, &format!("{hours} ч"));
        assert_eq!(app.refresh_requests.last(), Some(&json!(hours)));
        state["refreshHours"] = json!(hours);
        app.ui.receive("refreshHours", state.clone());
        app.frame(&state, &data, vec![], None);
        app.click_label(&state, &format!("{hours} ч")); // already selected
    }
    assert_eq!(app.actions, ["refreshHours"; 4]);
    assert!(app.options.is_empty());
    app.click(&state, &data, pos2(32., 234.));
    app.center("Маршрутизация приложений и сайтов");
    app.center("Программы");
    assert!(!app.labels.iter().any(|(s, _)| s == "Обновление подписок"));
}

#[test]
fn journal_can_be_opened_and_closed_inside_analytics() {
    let mut state = fixture(crate::now());
    let mut app = Preview::default();
    let data = Value::Null;
    app.frame(&state, &data, vec![], None);
    app.click(&state, &data, pos2(32., 279.));
    assert!(app.ui.analytics_open());
    app.center("Скорость");
    app.click_label(&state, "Журнал");
    app.center("Событий пока нет.");
    state["logs"] = json!([{"time":crate::now(),"text":"Подписка обновлена"}]);
    app.frame(&state, &data, vec![], None);
    app.center("Подписка обновлена");
    app.click_label(&state, "Журнал");
    assert!(!app.labels.iter().any(|(s, _)| s == "Подписка обновлена"));
    assert!(app.ui.analytics_open());
    assert!(app.actions.is_empty());
}

fn exercise_protection(render: bool) {
    let modal_button = |app: &Preview, key: &str, confirm: bool| {
        let rect = app
            .ctx
            .memory(|m| m.area_rect(egui::Id::new(("modal", key))))
            .expect("confirmation dialog");
        rect.right_bottom() - vec2(if confirm { 78. } else { 190. }, 40.)
    };
    let mut app = Preview::default();
    let mut state = fixture(crate::now());
    let data = Value::Null;
    let switch = pos2(472., 122.);
    app.frame(&state, &data, vec![], None);
    app.click(&state, &data, pos2(617., 70.)); // badge opens settings
    app.click(&state, &data, switch);
    app.frame(&state, &data, vec![], render.then_some("-KillConfirm"));
    assert!(app.actions.is_empty());
    let cancel = modal_button(&app, "killOn", false);
    app.click(&state, &data, cancel);
    assert!(app.actions.is_empty());
    app.click(&state, &data, switch);
    let ok = modal_button(&app, "killOn", true);
    app.click(&state, &data, ok);
    assert_eq!(app.protection_requests, vec![json!(true)]);
    state["killSwitch"] = json!(true);
    state["killReady"] = json!(true);
    state["mode"] = json!("vpn");
    state["connection"] = json!("both");
    app.ui.receive("killSwitch", state.clone());
    app.frame(&state, &data, vec![], None);
    app.frame(&state, &data, vec![], None);
    app.click(&state, &data, pos2(830., 70.));
    app.click(&state, &data, pos2(830., 164.)); // cannot disable TUN
    app.click(&state, &data, pos2(830., 378.)); // cannot use local DNS
    assert!(app.options.is_empty());
    app.frame(&state, &data, vec![], render.then_some("-KillModes"));
    app.click(&state, &data, pos2(830., 70.));
    state["phase"] = json!("stopped");
    state["wanted"] = json!(false);
    state["activeId"] = Value::Null;
    state["started"] = json!(0);
    state["check"] = Value::Null;
    app.frame(&state, &data, vec![], render.then_some("-KillBlocked"));
    state["mode"] = json!("mixed");
    state["defaultRoute"] = json!("direct");
    state["rules"] = json!([{"kind":"site","path":"https://youtube.com","youtube":true,"action":"vpn"},
        {"kind":"folder","path":r"C:\Apps\Chat","action":"vpn"}]);
    app.frame(&state, &data, vec![], None);
    app.frame(&state, &data, vec![], render.then_some("-KillSelective"));
    app.click(&state, &data, switch);
    assert_eq!(app.protection_requests.len(), 1);
    let ok = modal_button(&app, "killOff", true);
    app.click(&state, &data, ok);
    assert_eq!(app.protection_requests, vec![json!(true), json!(false)]);
}

#[test]
fn kill_switch_requires_deliberate_confirmation_and_locks_conflicts() {
    exercise_protection(false);
}

#[test]
#[ignore = "software rasterization of the Kill Switch UI"]
fn protection_preview() {
    exercise_protection(true);
}

fn exercise_site_rules(render: bool) {
    let mut state = fixture(crate::now());
    state["connection"] = json!("both");
    state["defaultRoute"] = json!("direct");
    let mut app = Preview::default();
    let data = Value::Null;

    let submit = |app: &Preview| {
        let modal = app
            .ctx
            .memory(|m| m.area_rect(egui::Id::new(("modal", "site"))))
            .expect("site dialog");
        modal.right_bottom() - vec2(78., 40.)
    };
    let paste = |app: &mut Preview, state: &Value, url: &str| {
        app.ui.receive("paste", json!(url));
        for _ in 0..3 {
            app.frame(state, &data, vec![], None);
        }
    };
    app.frame(&state, &data, vec![], None);
    app.click(&state, &data, pos2(32., 234.));
    app.click_label(&state, "Сайты");
    app.click_label(&state, "Добавить сайт");
    paste(&mut app, &state, "http://example.org/");
    app.click(&state, &data, submit(&app));
    assert!(app.options.is_empty(), "invalid URL must stay local");
    paste(&mut app, &state, "https://youtu.be/demo?t=10#clip");
    app.frame(&state, &data, vec![], render.then_some("-SiteAdd"));
    let folder = state["rules"][0].clone();
    let bundle = json!({"kind":"site","path":"https://youtube.com","action":"vpn","youtube":true});
    let rules = json!([bundle, folder]);
    app.change_option(&mut state, &data, submit(&app), "rules", rules);
    app.frame(&state, &data, vec![], render.then_some("-SiteRules"));

    // Changing direction keeps the group intact, removing it preserves the app.
    let row_y = app.center("YouTube · 8 доменов").y;
    app.click(&state, &data, pos2(434., row_y));
    let mut rules = state["rules"].clone();
    rules[0]["action"] = json!("direct");
    app.change_option(&mut state, &data, pos2(423., row_y + 68.), "rules", rules);
    app.change_option(
        &mut state,
        &data,
        pos2(484., row_y),
        "rules",
        json!([folder]),
    );
    state["defaultRoute"] = json!("vpn");
    app.click_label(&state, "Добавить сайт");
    paste(&mut app, &state, "https://www.youtube.com/watch?v=private");
    let single = json!({"kind":"site","path":"https://www.youtube.com","action":"direct"});
    app.change_option(
        &mut state,
        &data,
        submit(&app),
        "rules",
        json!([single, folder]),
    );
}

#[test]
fn website_dialog_validates_and_sends_only_domains() {
    exercise_site_rules(false);
}

#[test]
#[ignore = "software rasterization of website rules and the Add Site dialog"]
fn website_preview() {
    exercise_site_rules(true);
}

fn grouped_fixture() -> Value {
    let mut state = fixture(crate::now());
    state["connection"] = json!("both");
    state["killSwitch"] = json!(true);
    state["killReady"] = json!(true);
    state["defaultRoute"] = json!("direct");
    // Match the service order, which differs from the display order.
    state["rules"] = json!([
        {"kind":"site","path":"https://chatgpt.com","action":"vpn"},
        {"kind":"site","path":"https://youtube.com","action":"vpn","youtube":true},
        {"kind":"file","path":r"C:\Apps\Telegram Desktop\Telegram.exe","action":"vpn"},
        {"kind":"folder","path":r"C:\Apps\Discord","action":"vpn"}
    ]);
    state
}

fn open_site_rules(state: &Value) -> Preview {
    let mut app = Preview {
        size: Some((1013, 1010)),
        ..Default::default()
    };
    app.frame(state, &Value::Null, vec![], None);
    app.click(state, &Value::Null, pos2(32., 234.));
    app.click_label(state, "Сайты");
    app
}

#[test]
fn rapid_rule_deletions_are_serialized_and_persist_after_reload() {
    use crate::service::Service;
    let mut state = grouped_fixture();
    state["auto"] = json!(false);
    let mut app = open_site_rules(&state);
    let a = app.center("chatgpt.com");
    let b = app.center("YouTube · 8 доменов");
    app.click(&state, &Value::Null, pos2(484., a.y));
    app.click(&state, &Value::Null, pos2(484., b.y));
    assert_eq!(app.options.len(), 1);
    assert_eq!(app.options[0]["rules"][0]["path"], "https://youtube.com");

    let temp = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(temp.join("private")).unwrap();
    let svc = Service::load(temp.clone()).unwrap();
    let first = svc.command("options", app.options[0].clone()).unwrap();
    state["rules"] = first["rules"].clone();
    app.ui.receive("options", state.clone());
    app.frame(&state, &Value::Null, vec![], None);
    assert_eq!(app.options.len(), 2);
    let second = svc.command("options", app.options[1].clone()).unwrap();
    state["rules"] = second["rules"].clone();
    app.ui.receive("options", state.clone());
    app.frame(&state, &Value::Null, vec![], None);
    assert_eq!(app.options.len(), 2);
    let saved = Service::load(temp.clone())
        .unwrap()
        .command("state", Value::Null)
        .unwrap();
    std::fs::remove_dir_all(temp).unwrap();
    let original = grouped_fixture();
    assert_eq!(
        saved["rules"],
        json!([original["rules"][2], original["rules"][3]])
    );
}

#[test]
fn rapid_rule_changes_use_the_latest_draft_and_keep_kill_switch_routes() {
    let mut state = grouped_fixture();
    let mut app = open_site_rules(&state);
    let a = app.center("chatgpt.com");
    let b = app.center("YouTube · 8 доменов");
    app.click(&state, &Value::Null, pos2(484., a.y));
    app.click(&state, &Value::Null, pos2(425., b.y));
    app.click(&state, &Value::Null, pos2(425., b.y + 68.));
    assert_eq!(app.options.len(), 1);
    state["rules"] = app.options[0]["rules"].clone();
    app.ui.receive("options", state.clone());
    app.frame(&state, &Value::Null, vec![], None);
    state["rules"][0]["action"] = json!("direct");
    assert_eq!(app.options[1]["rules"], state["rules"]);

    let mut state = grouped_fixture();
    state["rules"].as_array_mut().unwrap().truncate(2);
    let mut app = open_site_rules(&state);
    app.click(&state, &Value::Null, pos2(484., a.y));
    app.click(&state, &Value::Null, pos2(484., b.y));
    state["rules"] = app.options[0]["rules"].clone();
    app.ui.receive("options", state.clone());
    app.frame(&state, &Value::Null, vec![], None);
    assert_eq!(
        app.options.len(),
        1,
        "cannot delete the last protected rule"
    );
    assert_eq!(state["rules"][0]["path"], "https://youtube.com");
}

#[test]
fn failed_rule_save_discards_unconfirmed_changes_and_allows_retry() {
    let state = grouped_fixture();
    let mut app = open_site_rules(&state);
    let a = app.center("chatgpt.com");
    let b = app.center("YouTube · 8 доменов");
    app.click(&state, &Value::Null, pos2(484., a.y));
    app.click(&state, &Value::Null, pos2(484., b.y));
    app.ui.receive("optionsError", json!("Ошибка записи"));
    app.frame(&state, &Value::Null, vec![], None);
    assert_eq!(app.options.len(), 1);
    app.center("Изменения маршрутизации не сохранены. Ошибка записи");
    app.click(&state, &Value::Null, pos2(484., b.y));
    assert_eq!(app.options.len(), 2);
    assert_eq!(app.options[1]["rules"][0]["path"], "https://chatgpt.com");
    assert_eq!(app.options[1]["rules"].as_array().unwrap().len(), 3);
}

fn exercise_rule_groups(render: bool) {
    let mut app = Preview {
        size: Some((1013, 1010)),
        ..Default::default()
    };
    let data = Value::Null;
    let mut state = grouped_fixture();
    app.frame(&state, &data, vec![], None);
    app.click(&state, &data, pos2(32., 234.));
    let programs = app.center("Программы");
    assert!(programs.y < app.center("Папки").y && app.center("Папки").y < app.center("Сайты").y);
    let hidden = |app: &Preview, label: &str| {
        assert!(!app.labels.iter().any(|(s, _)| s == label), "{label}")
    };
    for name in [
        "Telegram.exe",
        "Discord",
        "chatgpt.com",
        "Файл .exe",
        "Из процессов",
        "Добавить папку",
        "Добавить сайт",
    ] {
        hidden(&app, name);
    }
    app.click_label(&state, "Программы");
    assert!(app.center("Telegram.exe").y < app.center("Файл .exe").y);
    assert!(app.center("Из процессов").y < app.center("Папки").y);
    hidden(&app, "Добавить сайт");
    hidden(&app, "Добавить папку");
    app.click_label(&state, "Папки");
    assert!(app.center("Discord").y < app.center("Добавить папку").y);
    app.click_label(&state, "Сайты");
    assert!(app.center("Добавить папку").y < app.center("Сайты").y);
    assert!(app.center("chatgpt.com").y < app.center("YouTube · 8 доменов").y);
    assert!(app.center("YouTube · 8 доменов").y < app.center("Добавить сайт").y);
    app.frame(&state, &data, vec![], render.then_some("-GroupedRules"));
    app.click_label(&state, "Папки");
    hidden(&app, "Discord");
    hidden(&app, "Добавить папку");
    assert!(app.center("Из процессов").y < app.center("Сайты").y);
    assert!(app.center("Добавить сайт").y > app.center("Сайты").y);
    assert!(
        app.actions.is_empty(),
        "expanding sections must not change service state"
    );
    // The first visible entry is index 2, the second section is hidden.
    let y = app.center("Telegram.exe").y;
    app.click(&state, &data, pos2(425., y));
    let mut next = state["rules"].clone();
    next[2]["action"] = json!("direct");
    app.change_option(&mut state, &data, pos2(425., y + 68.), "rules", next);
    let y = app.center("chatgpt.com").y;
    let mut next = state["rules"].clone();
    next.as_array_mut().unwrap().remove(0);
    app.change_option(&mut state, &data, pos2(484., y), "rules", next);
    hidden(&app, "chatgpt.com");
    app.center("Telegram.exe");
    app.center("YouTube · 8 доменов");
    hidden(&app, "Discord");
}

#[test]
fn rule_groups_are_independent_and_edit_by_original_index() {
    exercise_rule_groups(false);
}

#[test]
#[ignore = "software rasterization of grouped rules"]
fn grouped_rules_preview() {
    exercise_rule_groups(true);
}

#[test]
fn empty_group_actions_open_the_expected_dialog_and_add_only_the_requested_rule() {
    for (group, button, kind, path) in [
        ("Программы", "Файл .exe", "file", r"C:\Tools\Chat.exe"),
        ("Программы", "Из процессов", "file", r"C:\Tools\Mail.exe"),
        ("Папки", "Добавить папку", "folder", r"C:\Tools\Music"),
    ] {
        let data = Value::Null;
        let mut state = fixture(crate::now());
        state["rules"] = json!([]);
        state["defaultRoute"] = json!("direct");
        let mut app = Preview::default();
        app.frame(&state, &data, vec![], None);
        app.click(&state, &data, pos2(32., 234.));
        app.click_label(&state, group);
        app.click_label(&state, button);
        if button == "Из процессов" {
            assert_eq!(app.actions, ["processes"]);
            app.ui.receive(
                "processes",
                json!([{"name":"Mail.exe","pid":2114,"path":path}]),
            );
            for _ in 0..3 {
                app.frame(&state, &data, vec![], None);
            }
            app.click_label(&state, "Mail.exe");
        } else {
            app.click_label(&state, "Обзор");
            assert_eq!(app.actions, ["pickPath"]);
            app.ui.receive("pickPath", json!(path));
        }
        for _ in 0..3 {
            app.frame(&state, &data, vec![], None);
        }
        let submit = app.center("Добавить");
        app.change_option(
            &mut state,
            &data,
            submit,
            "rules",
            json!([{"kind":kind,"path":path,"action":"vpn"}]),
        );
        app.center(button);
        app.center(path.rsplit('\\').next().unwrap());
    }
}

#[test]
fn short_window_reveals_site_actions_when_expanded() {
    let state = grouped_fixture();
    let mut app = Preview {
        size: Some((880, 570)),
        ..Default::default()
    };
    app.frame(&state, &Value::Null, vec![], None);
    app.click(&state, &Value::Null, pos2(32., 234.));
    app.click_label(&state, "Сайты");
    for _ in 0..8 {
        app.frame(&state, &Value::Null, vec![], None);
    }
    assert!(app.center("Сайты").y > 94.);
    assert!(app.center("Добавить сайт").y + 18. < 554.);
    app.click_label(&state, "Добавить сайт");
    assert!(app
        .ctx
        .memory(|m| m.area_rect(egui::Id::new(("modal", "site"))))
        .is_some());
}

#[test]
fn direct_only_split_routes_do_not_claim_an_active_vpn_session() {
    let mut state = fixture(crate::now());
    state["defaultRoute"] = json!("direct");
    let mut app = Preview::default();
    let check = |app: &mut Preview, state: &Value, direct: bool| {
        app.frame(state, &Value::Null, vec![], None);
        let visible = |text: &str| app.labels.iter().any(|(s, _)| s == text);
        assert_eq!(visible("Напрямую"), direct);
        assert_eq!(visible("Трафик приложений идёт напрямую"), direct);
        assert_eq!(visible("Подключено"), !direct);
        let timer = app
            .labels
            .iter()
            .any(|(s, _)| s.len() == 8 && s.as_bytes()[2] == b':' && s.as_bytes()[5] == b':');
        assert_eq!(timer, !direct);
    };
    // A direct-only folder and no rules at all have the same effect.
    check(&mut app, &state, true);
    state["rules"] = json!([]);
    check(&mut app, &state, true);
    state["rules"] = json!([{"kind":"site","action":"vpn","path":"https://example.org"}]);
    check(&mut app, &state, false);
    // Global modes ignore the stored rule list and mixed-mode fallback.
    state["mode"] = json!("direct");
    check(&mut app, &state, true);
    state["mode"] = json!("vpn");
    check(&mut app, &state, false);
}

#[test]
#[ignore = "software rasterization of the wide and compact glass layouts"]
fn glass_preview() {
    let mut state = fixture(crate::now());
    state["groups"][0]["servers"]
        .as_array_mut()
        .unwrap()
        .truncate(8);
    for (i, status) in [(0, "favorite"), (1, "favorite"), (7, "blocked")] {
        state["groups"][0]["servers"][i]["priority"] = json!(status);
    }
    let mut app = Preview {
        size: Some((1120, 662)),
        ..Default::default()
    };
    app.frame(&state, &Value::Null, vec![], None);
    app.frame(&state, &Value::Null, vec![], Some("-Glass"));
    app.unfocused = true;
    app.frame(
        &state,
        &Value::Null,
        vec![Event::WindowFocused(false)],
        Some("-GlassInactive"),
    );
    app.unfocused = false;
    app.frame(&state, &Value::Null, vec![Event::WindowFocused(true)], None);
    app.size = Some((880, 570));
    for _ in 0..3 {
        app.frame(&state, &Value::Null, vec![], None);
    }
    app.frame(&state, &Value::Null, vec![], Some("-Compact"));
    app.click(&state, &Value::Null, pos2(32., 543.));
    app.center("О приложении");
    app.frame(&state, &Value::Null, vec![], Some("-About"));
    app.click(&state, &Value::Null, pos2(32., 144.));
    app.size = Some((1120, 662));
    app.ui.set_preview_light(true);
    for _ in 0..3 {
        app.frame(&state, &Value::Null, vec![], None);
    }
    app.frame(&state, &Value::Null, vec![], Some("-Light"));
    app.unfocused = true;
    app.frame(
        &state,
        &Value::Null,
        vec![Event::WindowFocused(false)],
        Some("-LightInactive"),
    );
    app.unfocused = false;
    app.frame(&state, &Value::Null, vec![Event::WindowFocused(true)], None);
    app.center("Подключено");
    state["wanted"] = json!(false);
    state["phase"] = json!("stopped");
    for _ in 0..4 {
        app.frame(&state, &Value::Null, vec![], None);
    }
    app.frame(&state, &Value::Null, vec![], Some("-LightOff"));
    app.center("Отключено");
    app.click_label(&state, "Настройки");
    app.frame(&state, &Value::Null, vec![], Some("-LightSettings"));
}

#[test]
fn round_button_has_no_clickable_corners() {
    let state = fixture(crate::now());
    let mut app = Preview::default();
    app.frame(&state, &Value::Null, vec![], None);
    app.click(&state, &Value::Null, pos2(709., 144.));
    assert!(app.actions.is_empty());
    app.click(&state, &Value::Null, pos2(777., 212.));
    assert_eq!(app.actions, vec!["stop"]);
}

#[test]
fn glass_sidebar_can_dock_collapse_and_reopen_while_resizing() {
    let state = fixture(crate::now());
    let mut app = Preview {
        size: Some((1120, 662)),
        ..Default::default()
    };
    app.frame(&state, &Value::Null, vec![], None);
    let labeled = |app: &Preview| app.labels.iter().any(|(s, _)| s == "Меню");
    assert!(labeled(&app));
    app.click_label(&state, "Меню");
    assert!(!labeled(&app));
    app.click(&state, &Value::Null, pos2(32., 54.));
    assert!(labeled(&app));
    app.click_label(&state, "Маршрутизация");
    app.center("Маршрутизация приложений и сайтов");
    assert!(labeled(&app));
    app.size = Some((880, 570));
    for _ in 0..3 {
        app.frame(&state, &Value::Null, vec![], None);
    }
    assert!(!labeled(&app));
    app.click(&state, &Value::Null, pos2(32., 54.));
    assert!(labeled(&app));
    app.click_label(&state, "Серверы");
    assert!(!labeled(&app));
    app.center("Europe Network");
    assert!(app.actions.is_empty());
    app.click_label(&state, "Подключено");
    assert_eq!(app.actions, vec!["stop"]);
}

#[test]
fn device_id_is_opt_in_for_each_import_and_never_part_of_a_link() {
    let state = fixture(crate::now());
    let data = Value::Null;
    let site = "https://sub.ascella.agency/";
    for mode in ["default", "opt-in", "replace"] {
        let mut app = Preview::default();
        app.frame(&state, &data, vec![], None);
        app.click(&state, &data, pos2(32., 99.));
        app.ui.receive("paste", json!(site));
        for _ in 0..3 {
            app.frame(&state, &data, vec![], None);
        }
        if mode != "default" {
            app.click_label(&state, "Передавать ID этого ПК в Ascella");
        }
        if mode == "replace" {
            app.ui.receive("paste", json!(site));
        }
        app.click_label(&state, "Добавить");
        let expected = if mode == "opt-in" {
            json!({"url":site,"deviceEnabled":true})
        } else {
            json!(site)
        };
        assert_eq!(app.imports, [expected]);
    }
}
