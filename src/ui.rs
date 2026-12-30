//! Native immediate-mode view of the public service snapshot. The GUI never
//! receives outbound credentials or subscription URLs from saved profiles.
use crate::service::REFRESH_HOURS;
#[cfg(windows)]
use eframe::egui;
use egui::*;
use serde_json::{json, Value as V};
use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};
mod charts;
mod dial;
mod forms;
mod glass;
use glass::{draw_switch, glass, motion};
mod icons;
mod protection;
mod rules;
use icons::icon;
use protection::Protection;
type SendAction<'a> = dyn FnMut(&str, V) + 'a;

fn s(v: &V) -> &str {
    v.as_str().unwrap_or_default()
}
fn list(v: &V) -> &[V] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn ms(v: &V) -> i64 {
    v.as_i64().unwrap_or_default()
}
fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
fn date(t: i64, format: &str) -> String {
    chrono::DateTime::from_timestamp_millis(t)
        .map(|d| d.with_timezone(&chrono::Local).format(format).to_string())
        .unwrap_or_default()
}
fn flagless(n: &str) -> String {
    n.chars()
        .filter(|c| !('\u{1f1e6}'..='\u{1f1ff}').contains(c))
        .collect::<String>()
        .trim()
        .to_owned()
}
fn all(state: &V) -> impl Iterator<Item = &V> {
    list(&state["groups"])
        .iter()
        .flat_map(|g| list(&g["servers"]))
}
fn selected(state: &V) -> &str {
    state["activeId"]
        .as_str()
        .unwrap_or_else(|| s(&state["selectedId"]))
}

// Ordered as displayed both in the picker and in each subscription.
const PRIORITIES: [(&str, &str, &str, &str); 3] = [
    (
        "favorite",
        "favorite",
        "Избранный",
        "В первую очередь в режиме «Авто»",
    ),
    ("normal", "next", "Обычный", "Если нет доступных избранных"),
    (
        "blocked",
        "blocked",
        "Заблокированный",
        "Только ручное подключение",
    ),
];

fn priority_rank(server: &V) -> usize {
    let kind = s(&server["priority"]);
    PRIORITIES.iter().position(|p| p.0 == kind).unwrap_or(1)
}

fn refresh_hours(state: &V) -> u64 {
    state["refreshHours"]
        .as_u64()
        .filter(|n| REFRESH_HOURS.contains(n))
        .unwrap_or(1)
}
fn settings(v: &V, key: &str, value: V) -> V {
    let mut options = json!({
        "auto": v["auto"], "mode": v["mode"], "defaultRoute": v["defaultRoute"],
        "rules": v["rules"], "connection": v["connection"].as_str().unwrap_or("tun"),
        "tunStack": v["tunStack"].as_str().unwrap_or("auto"), "localDns": v["localDns"] == true
    });
    options[key] = value;
    // Only the explicit, confirmed killSwitch command may change protection.
    // Keep application and site rules editable while enforcing the capture
    // requirements of the resulting rule set, including the first site.
    if v["killSwitch"] == true {
        // Distinguish an explicit mode choice from a temporary site proxy,
        // including edits queued before the service returns the restored mode.
        options["connectionEdited"] = json!(key == "connection");
        options["localDns"] = json!(false);
        if options["connection"] == "proxy" || crate::kill::needs_proxy(&options) {
            options["connection"] = json!("both");
        }
    }
    options
}
fn bounds(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w, h))
}
fn band(ui: &mut egui::Ui, h: f32) -> Rect {
    ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover())
        .0
}
fn click(ui: &mut egui::Ui, r: Rect) -> Response {
    let id = ui.next_auto_id();
    ui.skip_ahead_auto_ids(1);
    ui.interact(r, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
}
fn label(p: &Painter, at: Pos2, align: Align2, text: &str, size: f32, col: Color32) {
    p.text(at, align, text, FontId::proportional(size), col);
}
fn left(p: &Painter, at: Pos2, text: &str, size: f32, col: Color32) {
    label(p, at, Align2::LEFT_CENTER, text, size, col)
}
fn limited(p: &Painter, r: Rect, text: &str, size: f32, col: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.replace(['\n', '\r'], " "),
        FontId::proportional(size),
        col,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(r.width().max(1.0));
    let g = p.layout_job(job);
    p.galley(r.left_center() - vec2(0., g.size().y * 0.5), g, col);
}
fn outline(p: &Painter, r: Rect, radius: u8, col: Color32) {
    p.rect_stroke(r, radius, Stroke::new(1., col), StrokeKind::Inside);
}
fn flag(p: &Painter, name: &str, at: Pos2, size: f32, t: Theme) {
    if !crate::flags::paint(p, name, at, size) {
        icon(p, "servers", at, size * 0.72, t.text);
    }
}
fn segments(ui: &mut egui::Ui, r: Rect, items: &[&str], selected: usize, t: Theme) -> usize {
    let p = ui.painter().clone();
    p.rect_filled(r, 8, t.bar);
    outline(&p, r, 8, t.line);
    let mut next = selected;
    let item_w = (r.width() - 6.) / items.len() as f32;
    for (i, item) in items.iter().enumerate() {
        let b = bounds(
            r.min.x + 3. + i as f32 * item_w,
            r.min.y + 3.,
            item_w,
            r.height() - 6.,
        );
        let resp = click(ui, b);
        if resp.clicked() {
            next = i;
        }
        let chosen = motion(p.ctx(), resp.id.with("choice"), selected == i);
        let hover = motion(p.ctx(), resp.id.with("hover"), resp.hovered());
        p.rect_filled(
            b.shrink(1.),
            5,
            t.selected.gamma_multiply(chosen.max(hover * 0.48)),
        );
        label(
            &p,
            b.center(),
            Align2::CENTER_CENTER,
            item,
            11.,
            if selected == i { t.text } else { t.muted },
        );
    }
    next
}
fn draw_group(
    ui: &egui::Ui,
    hit: &Response,
    panel: Rect,
    (glyph, title): (&str, &str),
    count: usize,
    open: bool,
    t: Theme,
) {
    let header = hit.rect;
    let p = ui.painter();
    let hover = motion(
        p.ctx(),
        hit.id.with("hover"),
        hit.hovered() || hit.has_focus(),
    );
    p.rect_filled(panel, 10, t.row);
    p.rect_filled(header, 10, t.hover.gamma_multiply(hover));
    outline(p, panel, 10, if hit.has_focus() { t.edge } else { t.line });
    let col = if open || hit.hovered() {
        t.text
    } else {
        t.muted
    };
    icon(p, glyph, header.left_center() + vec2(23., 0.), 20., col);
    let name = p.text(
        header.left_center() + vec2(43., 0.),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(14.5),
        t.text,
    );
    let count = count.to_string();
    let badge = bounds(
        name.right() + 9.,
        header.center().y - 10.,
        15. + 7. * count.len() as f32,
        20.,
    );
    p.rect_filled(badge, 10, t.line);
    label(
        p,
        badge.center(),
        Align2::CENTER_CENTER,
        &count,
        12.,
        t.muted,
    );
    chevron(p, hit.id, header.right_center() - vec2(24., 0.), open, col);
}

fn chevron(p: &Painter, id: Id, at: Pos2, open: bool, color: Color32) {
    let v = motion(p.ctx(), id.with("chevron"), open);
    let direction = Vec2::angled(std::f32::consts::FRAC_PI_2 * v) * 3.8;
    let tail = at - direction * 0.5;
    p.add(Shape::line(
        vec![
            tail - direction.rot90(),
            at + direction * 0.5,
            tail + direction.rot90(),
        ],
        Stroke::new(1.35, color),
    ));
}
fn glyph_button(ui: &mut egui::Ui, r: Rect, glyph: &str, hint: &str, t: Theme) -> bool {
    let resp = click(ui, r).on_hover_text(hint);
    let p = ui.painter();
    let hot = motion(
        p.ctx(),
        resp.id.with("hover"),
        resp.hovered() || resp.has_focus(),
    );
    p.rect_filled(r, 7, t.selected.gamma_multiply(hot));
    icon(
        p,
        glyph,
        r.center(),
        18.,
        if resp.hovered() { t.text } else { t.muted },
    );
    resp.clicked()
}
#[derive(Clone, Copy)]
struct Theme {
    light: bool,
    base: Color32,
    backdrop: Color32,
    bar: Color32,
    row: Color32,
    hover: Color32,
    selected: Color32,
    line: Color32,
    edge: Color32,
    text: Color32,
    muted: Color32,
    accent: Color32,
    contrast: Color32,
    danger: Color32,
    emphasis: Color32,
}
impl Theme {
    fn new(light: bool) -> Self {
        let g = |d, l| Color32::from_gray(if light { l } else { d });
        let ink = |alpha| {
            if light {
                Color32::from_black_alpha(alpha)
            } else {
                Color32::WHITE.gamma_multiply_u8(alpha)
            }
        };
        Self {
            light,
            // Dense surfaces for text over other controls.
            base: g(27, 217),
            // Leave most of the native blur visible. Give the clear lens a
            // neutral floor, with specular highlights confined to its edges.
            backdrop: if light {
                Color32::from_gray(222).gamma_multiply_u8(40)
            } else {
                Color32::from_rgb(12, 12, 13).gamma_multiply_u8(202)
            },
            bar: if light {
                Color32::WHITE.gamma_multiply_u8(11)
            } else {
                Color32::from_black_alpha(30)
            },
            row: Color32::WHITE.gamma_multiply_u8(if light { 19 } else { 6 }),
            hover: Color32::WHITE.gamma_multiply_u8(if light { 38 } else { 14 }),
            selected: Color32::WHITE.gamma_multiply_u8(if light { 73 } else { 32 }),
            line: ink(if light { 34 } else { 24 }),
            edge: ink(if light { 62 } else { 49 }),
            text: g(245, 9),
            muted: g(193, 31),
            accent: g(244, 26),
            contrast: g(18, 255),
            danger: if light {
                Color32::from_rgb(136, 16, 40)
            } else {
                Color32::from_rgb(255, 152, 152)
            },
            emphasis: g(250, 18),
        }
    }
    fn gray(&self, d: u8, l: u8) -> Color32 {
        Color32::from_gray(if self.light { l } else { d })
    }
}
const NAV: [(&str, &str); 7] = [
    ("expand", "Меню"),
    ("add", "Добавить"),
    ("servers", "Серверы"),
    ("settings", "Настройки"),
    ("route", "Маршрутизация"),
    ("analytics", "Аналитика"),
    ("about", "О приложении"),
];

fn theme_path() -> Option<std::path::PathBuf> {
    std::env::var_os("APPDATA").map(|dir| {
        std::path::PathBuf::from(dir)
            .join("SimpleVPN")
            .join("light")
    })
}
pub(crate) fn light_theme() -> bool {
    theme_path()
        .and_then(|path| std::fs::read(path).ok())
        .is_some_and(|v| v == b"1")
}

#[derive(Default)]
pub struct Ui {
    logo: Option<egui::TextureHandle>,
    page: &'static str,
    expanded: bool,
    compact_sidebar: bool,
    last_page: &'static str,
    page_changed: f64,
    light: bool,
    initialized: bool,
    sorted: bool,
    query: String,
    folded: HashSet<String>,
    reveal_group: Option<String>,
    rule_groups: rules::Groups,
    edits: rules::Edits,
    dialog: &'static str,
    import_links: VecDeque<String>,
    target: String,
    editor: String,
    register_device: bool,
    route: String,
    youtube_bundle: Option<bool>,
    processes: V,
    message: String,
    toast: Option<(Instant, String)>,
    pending: bool,
    focus_protection: bool,
    autofocus: bool,
    range: usize,
    vpn_rate: bool,
    journal_open: bool,
}
impl Ui {
    pub(crate) fn is_light(&self) -> bool {
        self.light
    }
    #[cfg(test)]
    pub(crate) fn set_preview_light(&mut self, light: bool) {
        self.light = light;
    }
    pub fn analytics_open(&self) -> bool {
        self.page == "analytics"
    }
    fn open(&mut self, dialog: &'static str) {
        self.dialog = dialog;
        self.editor.clear();
        self.register_device = false;
        self.youtube_bundle = None;
        self.message.clear();
        self.autofocus = true;
    }
    fn notify(&mut self, text: impl Into<String>) {
        self.toast = Some((Instant::now(), text.into()));
    }
    pub fn receive(&mut self, cmd: &str, data: V) {
        match cmd {
            "options" if self.edits.latest().is_some() => {
                self.edits.acknowledge();
                self.pending = self.edits.latest().is_some();
            }
            "optionsError" | "error" => {
                let message = if cmd == "optionsError" && self.edits.latest().is_some() {
                    // Dropping the draft restores the last confirmed state.
                    self.edits = rules::Edits::default();
                    format!("Изменения маршрутизации не сохранены. {}", s(&data))
                } else {
                    s(&data).to_owned()
                };
                self.pending = self.edits.latest().is_some();
                if self.dialog.is_empty() {
                    self.notify(message)
                } else {
                    self.message = message
                }
            }
            "paste" | "qr"
                if (self.dialog == "add" || (cmd == "paste" && self.dialog == "site"))
                    && data.is_string() =>
            {
                self.editor = s(&data).to_owned();
                self.register_device = false;
                self.youtube_bundle = None;
                self.message.clear();
            }
            "pickPath" if matches!(self.dialog, "folder" | "file") && data.is_string() => {
                self.editor = s(&data).to_owned()
            }
            "processes" if self.dialog == "processes" => self.processes = data,
            "import-url" => {
                let V::String(link) = data else { return };
                if link.trim().is_empty()
                    || (self.dialog == "add" && self.editor == link)
                    || self.import_links.contains(&link)
                {
                    return;
                }
                self.import_links.push_back(link);
            }
            // The refresh icon doesn't own a dialog. Its completion may
            // arrive while an unrelated form is being edited or submitted.
            "refresh" | "refreshGroup" => {
                if cmd == "refreshGroup" && self.dialog == "group" {
                    self.pending = false;
                    self.open("");
                }
                self.notify("Подписка обновлена");
            }
            "refreshError" => self.notify(s(&data)),
            "subscriptionDevice" => {
                self.pending = false;
                self.message =
                    "Сохранено. Изменение действует со следующего обновления подписки.".into();
            }
            "refreshHours" => self.pending = false,
            "killSwitch" => {
                self.pending = false;
                self.open("");
                // The live badge supersedes any stale toast if the service
                // stops reporting a confirmed state after the change.
                self.toast = None;
            }
            "import" | "delete" | "options" | "priority" => {
                self.pending = false;
                self.open("");
                if cmd == "import" {
                    self.page = "servers";
                    self.query.clear();
                    self.expanded = false;
                    if let Some(id) = data["existingGroupId"].as_str() {
                        self.folded.remove(id);
                        self.reveal_group = Some(id.to_owned());
                        self.notify("Открыта сохранённая подписка");
                    } else if let Some(g) = list(&data["groups"]).last() {
                        self.notify(format!(
                            "Добавлено серверов · {}",
                            list(&g["servers"]).len()
                        ));
                        if ms(&g["extracted"]) > 0
                            || ms(&g["skipped"]) > 0
                            || ms(&g["notes"]) > 0
                            || g["deviceRequired"] == true
                        {
                            self.target = s(&g["id"]).to_owned();
                            self.open("summary");
                        }
                    } else {
                        self.notify("Серверы добавлены")
                    }
                }
            }
            _ => {}
        }
    }

    pub fn flush_edits(&mut self, send: &mut SendAction<'_>) {
        // Acknowledgements arrive between frames, including while another
        // page is open or the window has been hidden in the tray.
        self.edits.flush(send);
        self.pending |= self.edits.latest().is_some();
    }

    pub fn render(&mut self, ctx: &Context, state: &V, analytics: &V, send: &mut SendAction<'_>) {
        self.flush_edits(send);
        // A protocol link is only a draft. Wait for the previous form,
        // including a possible import summary, and never submit it here.
        if self.dialog.is_empty() && !self.pending {
            if let Some(link) = self.import_links.pop_front() {
                self.open("add");
                self.editor = link;
            }
        }
        if !self.initialized {
            self.initialized = true;
            if let Ok(ico) = image::load_from_memory_with_format(
                include_bytes!("../app.ico"),
                image::ImageFormat::Ico,
            ) {
                let mut icon = ico.thumbnail(32, 32).to_rgba8();
                // Only the in-window mark is monochrome. The system icon stays unchanged.
                for pixel in icon.pixels_mut() {
                    pixel.0[..3].fill(255);
                }
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [icon.width() as usize, icon.height() as usize],
                    icon.as_raw(),
                );
                self.logo =
                    Some(ctx.load_texture("SimpleVPN", image, egui::TextureOptions::LINEAR));
            }
            #[cfg(windows)]
            if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
                self.rule_groups = rules::Groups::load(
                    std::path::PathBuf::from(dir)
                        .join("SimpleVPN")
                        .join("rule-groups.json"),
                );
            }
            self.light = light_theme();
            self.page = "servers";
            self.range = 5;
        }
        let t = Theme::new(self.light);
        if ctx.style().visuals.dark_mode == self.light {
            ctx.set_visuals(if self.light {
                Visuals::light()
            } else {
                Visuals::dark()
            });
        }
        let waiting = !state["groups"].is_array()
            || (list(&state["groups"]).is_empty() && !s(&state["disconnected"]).is_empty());
        CentralPanel::default()
            .frame(Frame::NONE.fill(t.backdrop))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                ui.visuals_mut().override_text_color = Some(t.text);
                ui.visuals_mut().panel_fill = t.base;
                ui.visuals_mut().extreme_bg_color = t.row;
                ui.visuals_mut().selection.bg_fill = t.edge;
                ui.visuals_mut().selection.stroke = Stroke::new(1., t.text);
                ui.visuals_mut().widgets.inactive.bg_fill = t.selected;
                ui.visuals_mut().widgets.inactive.weak_bg_fill = t.selected;
                ui.visuals_mut().widgets.hovered.weak_bg_fill = t.hover;
                ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::new(1., t.edge);
                let area = ui.max_rect();
                let w = area.width();
                let h = area.height();
                let wide = w >= 1080.;
                if wide {
                    self.expanded = false;
                }
                let docked = motion(
                    ctx,
                    Id::new("sidebar-docked"),
                    wide && !self.compact_sidebar,
                );
                // Keep controls usable when shrinking the window during an animation.
                let extra = (118. * docked).min((w - 962.).max(0.)).round();
                let rail = 65. + extra;
                let divider = ((w - extra) * 0.534).round() + extra;
                self.header(ui, t, w, h, send);
                if waiting {
                    self.loading(
                        ui,
                        area.center(),
                        !s(&state["disconnected"]).is_empty(),
                        t,
                        send,
                    );
                    return;
                }
                let mut right = ui.new_child(UiBuilder::new().id_salt("right").max_rect(bounds(
                    divider,
                    30.,
                    w - divider,
                    h - 30.,
                )));
                self.right(&mut right, state, t, send);
                let r = bounds(rail + 22., 46., divider - rail - 48., h - 62.);
                let mut main = ui.new_child(UiBuilder::new().max_rect(r).id_salt(self.page));
                main.set_clip_rect(r.expand(1.));
                let drawer = motion(ui.ctx(), Id::new("nav-drawer"), self.expanded);
                if self.expanded || (!wide && drawer > 0.) {
                    main.disable();
                }
                // Fade in the new page without moving click targets.
                let time = ctx.input(|i| i.time);
                if self.last_page != self.page {
                    self.page_changed = if self.last_page.is_empty() {
                        f64::NEG_INFINITY
                    } else {
                        time
                    };
                    self.last_page = self.page;
                }
                let duration = ctx.style().animation_time.min(0.16);
                let elapsed = (time - self.page_changed) as f32;
                if elapsed < duration && duration > 0. {
                    main.set_opacity(1. - 0.55 * (1. - elapsed / duration).powi(2));
                    ctx.request_repaint();
                }
                let title = NAV
                    .iter()
                    .find(|(k, _)| *k == self.page)
                    .map(|(_, v)| *v)
                    .unwrap_or("");
                let heading = band(&mut main, 38.);
                if self.page == "route" {
                    left(
                        main.painter(),
                        heading.left_center(),
                        "Маршрутизация приложений и сайтов",
                        (heading.width() / 20.).min(24.),
                        t.text,
                    );
                } else {
                    left(main.painter(), heading.left_center(), title, 24., t.text);
                }
                if self.analytics_open() {
                    self.period_picker(&mut main, heading, t);
                }
                main.add_space(10.);
                if self.page == "servers" {
                    self.servers(&mut main, state, t, send);
                } else {
                    let mut area = ScrollArea::vertical()
                        .id_salt(self.page)
                        .auto_shrink([false, false]);
                    if std::mem::take(&mut self.focus_protection) {
                        area = area.vertical_scroll_offset(0.);
                    }
                    area.show(&mut main, |u| {
                        u.set_width((r.width() - 6.).max(200.));
                        if self.analytics_open() {
                            self.analytics(u, analytics, list(&state["logs"]), t)
                        } else {
                            self.settings_page(u, state, t, send)
                        }
                    });
                }
                self.navigation(ui, h, wide, rail, drawer, t);
                if let Some((when, msg)) = &self.toast {
                    if when.elapsed().as_millis() >= 9000 {
                        self.toast = None;
                    } else if self.dialog.is_empty() {
                        let g = ui.painter().layout(
                            msg.clone(),
                            FontId::proportional(14.),
                            t.text,
                            w - 160.,
                        );
                        let r = Rect::from_center_size(
                            pos2(w * 0.5, h - 33. - g.size().y * 0.5),
                            g.size() + vec2(36., 24.),
                        );
                        let duration = ctx.style().animation_time.min(0.16);
                        let mut r = r;
                        if when.elapsed().as_secs_f32() < duration {
                            let remaining = 1. - when.elapsed().as_secs_f32() / duration;
                            r = r.translate(vec2(0., 10. * remaining * remaining));
                            ctx.request_repaint();
                        }
                        ui.painter()
                            .rect_filled(r, 16, t.base.gamma_multiply_u8(229));
                        glass(ui.painter(), r, 16, 0.78);
                        ui.painter().galley(r.min + vec2(18., 12.), g, t.text);
                        ctx.request_repaint_after(Duration::from_millis(500));
                    }
                }
            });
        if !waiting && !self.dialog.is_empty() {
            self.draw_modal(ctx, state, t, send);
        }
    }
    fn loading(
        &self,
        ui: &mut egui::Ui,
        center: Pos2,
        offline: bool,
        t: Theme,
        send: &mut SendAction<'_>,
    ) {
        if let Some(logo) = &self.logo {
            ui.painter().image(
                logo.id(),
                Rect::from_center_size(center - vec2(0., 52.), Vec2::splat(32.)),
                bounds(0., 0., 1., 1.),
                Color32::WHITE,
            );
        }
        let title = if offline {
            "Нет связи со службой SimpleVPN"
        } else {
            "Загружаем список серверов…"
        };
        label(
            ui.painter(),
            center,
            Align2::CENTER_CENTER,
            title,
            18.,
            t.text,
        );
        if offline {
            label(
                ui.painter(),
                center + vec2(0., 32.),
                Align2::CENTER_CENTER,
                "Повторяем подключение автоматически.",
                13.,
                t.muted,
            );
            if forms::button(
                ui,
                Rect::from_center_size(center + vec2(0., 86.), vec2(190., 38.)),
                "Повторить сейчас",
                "refresh",
                "primary",
                t,
            ) {
                send("state", V::Null);
            }
        }
    }

    fn header(&self, ui: &mut egui::Ui, t: Theme, w: f32, h: f32, send: &mut SendAction<'_>) {
        let p = ui.painter().clone();
        p.rect_filled(bounds(0., 0., w, 30.), 0, t.bar);
        p.hline(0.0..=w, 29.5, Stroke::new(1., t.line));
        if let Some(logo) = &self.logo {
            p.image(
                logo.id(),
                bounds(14., 7., 16., 16.),
                bounds(0., 0., 1., 1.),
                t.text,
            );
        }
        left(
            &p,
            pos2(38., 15.),
            concat!("SimpleVPN ", env!("CARGO_PKG_VERSION")),
            12.,
            t.muted,
        );
        let drag = ui.interact(
            bounds(4., 4., w - 142., 26.),
            ui.id().with("drag"),
            Sense::click_and_drag(),
        );
        if drag.double_clicked() {
            send("max", V::Null)
        }
        if drag.drag_started() {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag)
        }
        for (i, key) in ["hide", "max", "min"].iter().enumerate() {
            let r = bounds(w - 46. * (i + 1) as f32, 0., 46., 30.);
            let b = click(ui, r);
            let close = i == 0 && b.hovered();
            if b.hovered() {
                p.rect_filled(
                    r,
                    0,
                    if close {
                        Color32::from_rgb(190, 48, 68)
                    } else {
                        t.hover
                    },
                );
            }
            icon(
                &p,
                key,
                r.center(),
                15.,
                if close { Color32::WHITE } else { t.muted },
            );
            if b.clicked() {
                send(key, V::Null);
            }
        }
        if !ui.input(|i| i.viewport().maximized.unwrap_or(false)) {
            use egui::ResizeDirection::*;
            for (i, (r, d, c)) in [
                (
                    bounds(0., 5., 4., h - 10.),
                    West,
                    CursorIcon::ResizeHorizontal,
                ),
                (
                    bounds(w - 4., 5., 4., h - 10.),
                    East,
                    CursorIcon::ResizeHorizontal,
                ),
                (
                    bounds(5., 0., w - 10., 4.),
                    North,
                    CursorIcon::ResizeVertical,
                ),
                (
                    bounds(5., h - 4., w - 10., 4.),
                    South,
                    CursorIcon::ResizeVertical,
                ),
                (bounds(0., 0., 6., 6.), NorthWest, CursorIcon::ResizeNwSe),
                (
                    bounds(w - 6., h - 6., 6., 6.),
                    SouthEast,
                    CursorIcon::ResizeNwSe,
                ),
                (
                    bounds(w - 6., 0., 6., 6.),
                    NorthEast,
                    CursorIcon::ResizeNeSw,
                ),
                (
                    bounds(0., h - 6., 6., 6.),
                    SouthWest,
                    CursorIcon::ResizeNeSw,
                ),
            ]
            .into_iter()
            .enumerate()
            {
                if ui
                    .interact(r, ui.id().with(("resize", i)), Sense::drag())
                    .on_hover_cursor(c)
                    .drag_started()
                {
                    ui.ctx().send_viewport_cmd(ViewportCommand::BeginResize(d));
                }
            }
        }
    }
    fn navigation(
        &mut self,
        ui: &mut egui::Ui,
        h: f32,
        wide: bool,
        rail: f32,
        drawer: f32,
        t: Theme,
    ) {
        let w = if wide {
            rail
        } else {
            rail.max(65. + 126. * drawer)
        };
        if self.expanded
            && ui.input(|i| {
                i.key_pressed(Key::Escape)
                    || (i.pointer.any_pressed() && i.pointer.latest_pos().is_some_and(|p| p.x > w))
            })
        {
            self.expanded = false
        }
        let p = ui.painter().clone();
        let sidebar = bounds(0., 30., w, h - 30.);
        if drawer > 0. {
            p.rect_filled(sidebar, 0, t.base);
        }
        p.rect_filled(sidebar, 0, t.bar);
        p.vline(w - 0.5, 30.0..=h, Stroke::new(1., t.line));
        p.hline(14.0..=w - 14., h - 54., Stroke::new(1., t.line));
        let show_labels = wide && !self.compact_sidebar || self.expanded;
        // A single layout for painting, hit testing and the selection.
        // Interpolate row indices so a resize always keeps About bottom-aligned.
        let item = |i: usize| {
            let y = if NAV[i].0 == "about" {
                h - 46.
            } else {
                35. + i as f32 * 45.
            };
            bounds(9., y, w - 18., 38.)
        };
        if let Some(index) = NAV.iter().position(|&(page, _)| page == self.page) {
            let duration = ui.ctx().style().animation_time;
            let position = if duration > 0. {
                ui.ctx().animate_value_with_time(
                    ui.id().with("nav-highlight"),
                    index as f32,
                    duration.min(0.16),
                )
            } else {
                index as f32
            }
            .clamp(0., (NAV.len() - 1) as f32);
            let start = item(position.floor() as usize);
            let end = item(position.ceil() as usize);
            glass(
                &p,
                start.translate((end.min - start.min) * position.fract()),
                12,
                0.82,
            );
        }
        for (i, (key, text)) in NAV.iter().copied().enumerate() {
            let r = item(i);
            let mut b = click(ui, r);
            if !show_labels {
                b = b.on_hover_text(text);
            }
            let active = self.page == key;
            let hot = motion(p.ctx(), b.id.with("hot"), b.hovered() || b.has_focus());
            p.rect_filled(r, 12, t.hover.gamma_multiply(hot));
            let color = if active || b.hovered() {
                t.text
            } else {
                t.muted
            };
            icon(
                &p,
                if key == "expand" && show_labels {
                    "collapse"
                } else {
                    key
                },
                pos2(32., r.center().y),
                if i == 6 { 18. } else { 20. },
                color,
            );
            if w > 65. {
                let mut labels = p.with_clip_rect(r.shrink(3.));
                labels.set_opacity(((w - 65.) / 100.).min(1.));
                left(
                    &labels,
                    pos2(53., r.center().y),
                    text,
                    14.,
                    if active { t.text } else { t.gray(219, 50) },
                );
            }
            if b.clicked() {
                if key == "expand" {
                    if wide {
                        self.compact_sidebar = !self.compact_sidebar;
                    } else {
                        self.expanded = !self.expanded;
                    }
                } else {
                    self.expanded = false;
                    if key == "add" {
                        self.open("add");
                    } else {
                        self.page = key;
                    }
                }
            }
        }
    }
    fn servers(&mut self, ui: &mut egui::Ui, state: &V, t: Theme, send: &mut SendAction<'_>) {
        let tools = band(ui, 40.);
        let search = Rect::from_min_max(tools.min, tools.max - vec2(33., 0.));
        glass(ui.painter(), search, 10, 0.);
        let edit = ui.put(
            Rect::from_min_max(search.min + vec2(12., 9.), search.max - vec2(37., 9.)),
            TextEdit::singleline(&mut self.query)
                .frame(false)
                .desired_width(f32::INFINITY)
                .font(FontId::proportional(14.))
                .hint_text(RichText::new("Введите текст для поиска").color(t.muted)),
        );
        outline(
            ui.painter(),
            search,
            10,
            t.muted
                .gamma_multiply(0.65 * motion(ui.ctx(), edit.id.with("focus"), edit.has_focus())),
        );
        icon(
            ui.painter(),
            "search",
            search.right_center() - vec2(20., 0.),
            18.,
            t.muted,
        );
        if glyph_button(
            ui,
            Rect::from_center_size(tools.right_center() - vec2(13., 0.), vec2(26., 34.)),
            "more",
            "Действия с серверами",
            t,
        ) {
            self.open("menu");
        }
        ui.add_space(20.);
        let groups = list(&state["groups"]);
        if groups.is_empty() {
            let r = ui.available_rect_before_wrap();
            let c = r.center();
            icon(ui.painter(), "servers", c - vec2(0., 78.), 44., t.muted);
            label(
                ui.painter(),
                c - vec2(0., 31.),
                Align2::CENTER_CENTER,
                "Добавьте первый сервер",
                17.,
                t.text,
            );
            let g = ui.painter().layout(
                "Вставьте ссылку на подписку или откройте QR-код с настройками.".into(),
                FontId::proportional(13.),
                t.muted,
                r.width() - 20.,
            );
            ui.painter()
                .galley(c - vec2(g.size().x / 2., 5.), g, t.muted);
            if forms::button(
                ui,
                Rect::from_center_size(c + vec2(0., 65.), vec2(186., 36.)),
                "Добавить сервер",
                "add",
                "primary",
                t,
            ) {
                self.open("add");
            }
            return;
        }
        let q = self.query.to_lowercase();
        let q = q.trim();
        let width = tools.width();
        ScrollArea::vertical()
            .id_salt("server-list")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(width);
                let mut found = false;
                for g in groups {
                    let id = s(&g["id"]);
                    let mut servers: Vec<_> = list(&g["servers"])
                        .iter()
                        .filter(|v| {
                            q.is_empty()
                                || format!(
                                    "{} {} {} {} {} {}",
                                    s(&v["name"]),
                                    s(&v["core"]),
                                    s(&v["protocol"]),
                                    s(&v["transport"]),
                                    s(&v["security"]),
                                    s(&g["title"])
                                )
                                .to_lowercase()
                                .contains(q)
                        })
                        .collect();
                    if servers.is_empty() {
                        continue;
                    }
                    servers.sort_by_cached_key(|v| {
                        let ping = if self.sorted {
                            state["pings"][s(&v["id"])].as_u64().unwrap_or(u64::MAX)
                        } else {
                            0
                        };
                        (priority_rank(v), ping)
                    });
                    if found {
                        ui.add_space(9.);
                    }
                    found = true;
                    let closed = q.is_empty() && self.folded.contains(id);
                    let header = band(ui, 52.);
                    let reveal = self.reveal_group.as_deref() == Some(id);
                    if reveal {
                        ui.scroll_to_rect(header, Some(Align::TOP));
                        self.reveal_group = None;
                    }
                    let remote = g["remote"] == true;
                    let p = ui.painter().clone();
                    let group_id = ui.make_persistent_id(("subscription", id));
                    let animation = group_id.with("reveal");
                    let open = if reveal {
                        // Returning to a saved group must show it immediately and
                        // reset the old folded state in the animation cache.
                        ui.ctx().animate_bool_with_time(animation, true, 0.)
                    } else {
                        motion(ui.ctx(), animation, !closed)
                    };
                    let u = &g["usage"];
                    let quota = u["total"].as_f64().filter(|n| *n > 0.);
                    let height =
                        (48. * servers.len() as f32 + if quota.is_some() { 31. } else { 0. } + 4.)
                            * open;
                    let group = Rect::from_min_max(header.min, header.max + vec2(0., height));
                    p.rect_filled(group, 12, t.row);
                    outline(&p, group, 12, t.line);
                    let fold = Rect::from_min_max(
                        header.min,
                        header.max - vec2(if remote { 70. } else { 40. }, 0.),
                    );
                    let b = ui
                        .interact(fold, group_id, Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand);
                    if b.clicked() {
                        if !self.folded.remove(id) {
                            self.folded.insert(id.to_owned());
                        }
                        ui.ctx().request_repaint();
                    }
                    let hover = motion(ui.ctx(), b.id.with("hover"), b.hovered());
                    p.rect_filled(
                        header.shrink(1.),
                        11,
                        t.hover.gamma_multiply(0.35 + hover * 0.6),
                    );
                    chevron(
                        &p,
                        b.id,
                        header.left_center() + vec2(17., 0.),
                        !closed,
                        t.text,
                    );
                    let title = Rect::from_min_max(
                        header.min + vec2(34., 7.),
                        fold.right_top() + vec2(0., 27.),
                    );
                    limited(&p, title, s(&g["title"]), 14., t.text);
                    let mut detail = date(ms(&g["updated"]), "%d.%m.%Y, %H:%M");
                    if remote {
                        detail.push_str(&format!(" · Интервал {} ч", refresh_hours(state)));
                    } else {
                        detail.push_str(&format!(" · {}", servers.len()));
                    }
                    limited(&p, title.translate(vec2(0., 20.)), &detail, 11., t.muted);
                    if remote
                        && glyph_button(
                            ui,
                            Rect::from_center_size(
                                header.right_center() - vec2(53., 0.),
                                vec2(28., 32.),
                            ),
                            "refresh",
                            "Обновить подписку",
                            t,
                        )
                    {
                        self.notify("Получаем подписку…");
                        send("refresh", g["id"].clone());
                    }
                    if glyph_button(
                        ui,
                        Rect::from_center_size(
                            header.right_center() - vec2(23., 0.),
                            vec2(28., 32.),
                        ),
                        "more",
                        "О группе",
                        t,
                    ) {
                        self.target = id.to_string();
                        self.open("group");
                    }
                    if height <= 0. {
                        continue;
                    }
                    // Clip both rendering and hit testing to the animated viewport.
                    let visible = band(ui, height);
                    let mut contents =
                        ui.new_child(UiBuilder::new().id_salt(group_id).max_rect(visible));
                    contents.shrink_clip_rect(visible);
                    if closed {
                        contents.disable();
                    }
                    let ui = &mut contents;
                    let p = ui.painter().clone();
                    if let Some(total) = quota {
                        let used = u["upload"].as_f64().unwrap_or_default()
                            + u["download"].as_f64().unwrap_or_default();
                        let row = band(ui, 31.);
                        p.hline(
                            row.left() + 12. ..=row.right() - 12.,
                            row.bottom() - 0.5,
                            Stroke::new(1., t.line),
                        );
                        icon(&p, "about", row.left_center() + vec2(20., 0.), 16., t.text);
                        let end = ms(&u["expire"]);
                        let meter = Rect::from_min_max(
                            row.min + vec2(40., 7.),
                            row.max - vec2(if end > 0 { 97. } else { 12. }, 7.),
                        );
                        let fill = meter.width() * (used / total).clamp(0., 1.) as f32;
                        if fill > 0. {
                            p.rect_filled(
                                Rect::from_min_size(meter.min, vec2(fill, meter.height())),
                                7,
                                t.selected,
                            );
                        }
                        outline(&p, meter, 8, t.edge);
                        let gb = |n: f64| {
                            format!("{:.1}", n / 1073741824.)
                                .trim_end_matches(".0")
                                .replace('.', ",")
                        };
                        label(
                            &p,
                            meter.center(),
                            Align2::CENTER_CENTER,
                            &format!("{} ГБ / {} ГБ", gb(used), gb(total)),
                            11.,
                            t.text,
                        );
                        if end > 0 {
                            label(
                                &p,
                                row.right_center() - vec2(12., 0.),
                                Align2::RIGHT_CENTER,
                                &format!("До {}", date(end.saturating_mul(1000), "%d.%m.%Y")),
                                11.,
                                t.text,
                            );
                        }
                    }
                    for v in servers {
                        let r = band(ui, 48.);
                        if !ui.is_rect_visible(r) {
                            continue;
                        }
                        let key = s(&v["id"]);
                        let chosen = selected(state) == key;
                        let (kind, glyph, priority_title, _) = PRIORITIES[priority_rank(v)];
                        let body = Rect::from_min_max(r.min, r.max - vec2(41., 0.));
                        let action = Rect::from_min_max(body.right_top(), r.max);
                        // Keep the click bound to this server if ping results reorder rows.
                        let b = ui
                            .interact(body, ui.id().with(("pick-server", key)), Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand);
                        let edit = ui
                            .interact(
                                action,
                                ui.id().with(("server-priority", key)),
                                Sense::click(),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand);
                        let current = motion(ui.ctx(), b.id.with("chosen"), chosen);
                        let hover =
                            motion(ui.ctx(), b.id.with("hover"), b.hovered() || edit.hovered());
                        let item = r.shrink2(vec2(5., 2.));
                        if current > 0. {
                            let mut pane = p.clone();
                            pane.set_opacity(current * p.opacity());
                            glass(&pane, item, 10, 0.87 + hover * 0.13);
                        }
                        p.rect_filled(item, 10, t.hover.gamma_multiply(hover * (1. - current)));
                        let name = s(&v["name"]);
                        flag(&p, name, r.left_center() + vec2(23., 0.), 20., t);
                        let title = Rect::from_min_max(
                            r.min + vec2(45., 4.),
                            r.right_top() + vec2(-98., 24.),
                        );
                        limited(&p, title, &flagless(name), 14., t.text);
                        let info = ["protocol", "transport", "security", "core"]
                            .map(|k| s(&v[k]))
                            .into_iter()
                            .filter(|v| !v.is_empty())
                            .collect::<Vec<_>>()
                            .join(" / ")
                            .to_uppercase();
                        limited(&p, title.translate(vec2(0., 20.)), &info, 10.5, t.muted);
                        if let Some(delay) = state["pings"][key].as_i64() {
                            let color = if state["activeId"] == key
                                && state["phase"] == "online"
                                && !crate::config::direct_only(state)
                                && s(&state["disconnected"]).is_empty()
                                && s(&state["proxyError"]).is_empty()
                            {
                                t.emphasis
                            } else {
                                t.muted
                            };
                            label(
                                &p,
                                r.right_center() - vec2(44., 0.),
                                Align2::RIGHT_CENTER,
                                &if delay < 0 {
                                    "—".into()
                                } else {
                                    format!("{delay} мс")
                                },
                                12.,
                                color,
                            );
                        }
                        let action_hover = motion(ui.ctx(), edit.id.with("hover"), edit.hovered());
                        if action_hover > 0. {
                            p.rect_filled(
                                Rect::from_center_size(action.center(), Vec2::splat(31.)),
                                8,
                                t.selected.gamma_multiply(action_hover),
                            );
                        }
                        icon(
                            &p,
                            glyph,
                            action.center(),
                            if kind == "normal" { 16. } else { 19. },
                            if kind == "favorite" {
                                t.emphasis
                            } else if edit.hovered() {
                                t.text
                            } else {
                                t.muted
                            },
                        );
                        if edit.clicked() || edit.secondary_clicked() || b.secondary_clicked() {
                            self.target = key.to_owned();
                            self.open("priority");
                        } else if b.clicked() {
                            send("pick", v["id"].clone());
                        }
                        edit.on_hover_ui(|ui| {
                            ui.label(format!("{priority_title} · Изменить приоритет"));
                        });
                        b.on_hover_ui(|ui| {
                            ui.label(name);
                            ui.label("Правая кнопка мыши — изменить приоритет");
                        });
                    }
                }
                if !found {
                    ui.add_space(24.);
                    ui.label("Серверы не найдены");
                }
            });
    }
}
