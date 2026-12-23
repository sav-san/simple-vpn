use super::Ui;
use super::*;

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
    let hover = b.hovered();
    let (fill, fg) = match kind {
        "primary" => (if hover { t.gray(222, 55) } else { t.accent }, t.contrast),
        "delete" => (
            t.danger.linear_multiply(if hover { 0.20 } else { 0.11 }),
            t.danger,
        ),
        "menu" => (if hover { t.hover } else { Color32::TRANSPARENT }, t.text),
        _ => (if hover { t.gray(58, 218) } else { t.hover }, t.text),
    };
    p.rect_filled(r, 7, fill);
    if kind == "delete" {
        outline(p, r, 7, t.danger.linear_multiply(0.65));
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

pub(super) fn choose(
    ui: &mut egui::Ui,
    r: Rect,
    value: &str,
    global: bool,
    t: Theme,
) -> Option<&'static str> {
    let b = click(ui, r);
    let key = b.id.with("route");
    let p = ui.painter();
    let values: &[(&'static str, &'static str)] = if global {
        &[
            ("mixed", "Смешанный"),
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
    let radius = if global { 8 } else { 5 };
    p.rect_filled(r, radius, if global { t.gray(29, 252) } else { t.selected });
    outline(p, r, radius, if b.hovered() { t.muted } else { t.edge });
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
    let mut next = None;
    popup_below_widget(ui, key, &b, PopupCloseBehavior::CloseOnClick, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.set_width((r.width() - 14.).max(95.));
        for &(k, title) in values {
            let row = band(ui, 30.);
            let option = click(ui, row);
            if option.hovered() || value == k {
                ui.painter().rect_filled(
                    row,
                    4,
                    if option.hovered() {
                        t.hover
                    } else {
                        t.selected
                    },
                );
            }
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
    let p = ui.painter();
    p.rect_filled(
        switch,
        11,
        if on {
            t.accent
        } else if b.hovered() {
            t.edge
        } else {
            t.selected
        },
    );
    p.circle_filled(
        switch.center() + vec2(if on { 8. } else { -8. }, 0.),
        8.,
        if on { t.contrast } else { t.muted },
    );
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
) {
    let mut area = ui.new_child(
        UiBuilder::new()
            .id_salt(id)
            .max_rect(r.shrink2(vec2(10., 10.))),
    );
    let multiline = matches!(id, "add" | "https");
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
    ui.painter().rect_filled(r, 7, t.row);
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
    outline(
        ui.painter(),
        r,
        7,
        if resp.has_focus() { t.text } else { t.edge },
    );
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
    pub(super) fn settings_page(
        &mut self,
        ui: &mut egui::Ui,
        state: &V,
        t: Theme,
        send: &mut SendAction<'_>,
    ) {
        match self.page {
            "settings" => {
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
                subhead(ui, "Маршрутизация приложений", t);
                paragraph(ui,"Правила действуют в смешанном режиме. Папка включает все вложенные папки. У файла высший приоритет, затем у самой глубокой папки.",t.muted);
                if state["mode"] != "mixed" {
                    if full(ui, "Включить смешанный режим", "route", "primary", t)
                    {
                        send("options", settings(state, "mode", json!("mixed")));
                    }
                    ui.add_space(8.);
                }
                let row = block(ui, 56., t);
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
                    false,
                    t,
                ) {
                    send("options", settings(state, "defaultRoute", json!(route)));
                }
                let buttons = band(ui, 35.);
                let width = (buttons.width() - 16.) / 3.;
                for (i, (cmd, text, glyph)) in [
                    ("file", "Файл .exe", "file"),
                    ("processes", "Из процессов", "process"),
                    ("folder", "Папка", "folder"),
                ]
                .into_iter()
                .enumerate()
                {
                    if button(
                        ui,
                        bounds(
                            buttons.left() + i as f32 * (width + 8.),
                            buttons.top(),
                            width,
                            35.,
                        ),
                        text,
                        glyph,
                        if i == 1 { "primary" } else { "" },
                        t,
                    ) {
                        self.open(cmd);
                        self.route = if state["defaultRoute"] == "vpn" {
                            "direct"
                        } else {
                            "vpn"
                        }
                        .to_owned();
                        if cmd == "processes" {
                            self.processes = V::Null;
                            send("processes", V::Null);
                        }
                    }
                }
                ui.add_space(11.);
                let rules = list(&state["rules"]);
                for (i, rule) in rules.iter().enumerate() {
                    let r = block(ui, 72., t);
                    let path = s(&rule["path"]);
                    let file = path
                        .trim_end_matches('\\')
                        .rsplit('\\')
                        .next()
                        .unwrap_or(path);
                    limited(
                        ui.painter(),
                        bounds(r.left() + 13., r.top() + 9., r.width() - 199., 28.),
                        file,
                        14.,
                        t.text,
                    );
                    let path_r = bounds(r.left() + 13., r.top() + 42., r.width() - 26., 20.);
                    limited(ui.painter(), path_r, path, 11., t.muted);
                    ui.interact(path_r, ui.id().with(("path", i)), Sense::hover())
                        .on_hover_text(path);
                    if let Some(route) = choose(
                        ui,
                        bounds(r.right() - 175., r.top() + 8., 128., 32.),
                        s(&rule["action"]),
                        false,
                        t,
                    ) {
                        let mut updated = rules.to_vec();
                        updated[i]["action"] = json!(route);
                        send("options", settings(state, "rules", V::Array(updated)));
                    }
                    if glyph_button(
                        ui,
                        bounds(r.right() - 40., r.top() + 8., 30., 32.),
                        "close",
                        "Удалить правило",
                        t,
                    ) {
                        let mut updated = rules.to_vec();
                        updated.remove(i);
                        send("options", settings(state, "rules", V::Array(updated)));
                    }
                }
                paragraph(ui, "При изменении правил туннель перезапустится.", t.muted);
                if full(ui, "Совместимость HTTPS", "servers", "", t) {
                    self.open("https");
                    self.editor = list(&state["httpsHosts"])
                        .iter()
                        .filter_map(V::as_str)
                        .collect::<Vec<_>>()
                        .join("\n");
                }
            }
            "auto" => {
                paragraph(ui,"Включите «Авто» рядом с тестом пинга. SimpleVPN выберет доступный сервер с наименьшей задержкой и подключится при загрузке Windows ещё до входа в систему.",t.muted);
                subhead(ui, "Доступные серверы", t);
                paragraph(ui,"Автоматизация выбирает зарубежные серверы по названию и адресу узла. Россия, Казахстан, «Обход LTE» и узлы с неизвестной локацией исключены. Фактический выходной IP не проверяется.",t.muted);
                let r = block(ui, 50., t);
                left(
                    ui.painter(),
                    r.left_center() + vec2(13., 0.),
                    "Доступно для автовыбора",
                    14.,
                    t.text,
                );
                let total = all(state).count();
                let allowed = all(state).filter(|v| v["eligible"] == true).count();
                label(
                    ui.painter(),
                    r.right_center() - vec2(14., 0.),
                    Align2::RIGHT_CENTER,
                    &format!("{allowed} из {total}"),
                    14.,
                    t.text,
                );
                subhead(ui, "Смена сервера", t);
                paragraph(ui,"При признаках сбоя SimpleVPN проверяет соединение. Если обрыв подтвердится, клиент заново измерит задержку доступных резервных серверов и выберет самый быстрый. Плановая проверка проходит раз в 5 минут.",t.muted);
                subhead(ui, "Уведомления", t);
                paragraph(ui,"При входе в Windows SimpleVPN запустится в трее. При обрыве и восстановлении соединения появятся сообщения справа внизу. Если закрыть значок через меню в трее, уведомления прекратятся до следующего запуска.", t.muted);
                paragraph(ui,"Отключение кнопкой питания приостанавливает подключение до следующего ручного запуска VPN или перезагрузки ПК.",t.muted);
            }
            "logs" => {
                let logs = list(&state["logs"]);
                if logs.is_empty() {
                    paragraph(ui, "Событий пока нет.", t.muted);
                }
                for item in logs {
                    let g = ui.painter().layout(
                        s(&item["text"]).to_owned(),
                        FontId::proportional(13.),
                        t.text,
                        ui.available_width() - 70.,
                    );
                    let r = band(ui, g.size().y + 18.);
                    left(
                        ui.painter(),
                        r.min + vec2(0., 17.),
                        &date(ms(&item["time"]), "%H:%M:%S"),
                        11.,
                        t.muted,
                    );
                    ui.painter().galley(r.min + vec2(70., 9.), g, t.text);
                    ui.painter()
                        .hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1., t.line));
                }
            }
            _ => {
                paragraph(
                    ui,
                    concat!(
                        "Версия ",
                        env!("CARGO_PKG_VERSION"),
                        " · Windows x64 · sing-box 1.13.21"
                    ),
                    t.muted,
                );
                subhead(ui, "Подключение", t);
                paragraph(ui,"Добавьте профиль через «+». Выберите сервер и нажмите кнопку питания. Включите автоматизацию для запуска вместе с ПК.",t.muted);
                subhead(ui, "Важные ограничения", t);
                paragraph(ui,"VPN меняет маршруты для всех пользователей компьютера. Во время перезапуска или аварийного завершения ядра трафик может идти напрямую. Постоянной блокировки сети нет.",t.muted);
                paragraph(ui,"Проверки задержки выполняются через серверы с помощью HTTPS-запросов к www.gstatic.com. DNS использует Cloudflare. В смешанном режиме DNS приложений по умолчанию идёт через VPN.",t.muted);
                paragraph(
                    ui,
                    "Крестик сворачивает окно в трей. Фоновая служба работает независимо от окна.",
                    t.muted,
                );
            }
        }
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
            "menu" => "Серверы",
            "processes" => "Запущенные приложения",
            "https" => "Совместимость HTTPS",
            "folder" => "Добавить папку",
            _ => "Добавить приложение",
        };
        let frame = Frame::NONE
            .fill(t.base)
            .stroke(Stroke::new(1., t.line))
            .corner_radius(10)
            .inner_margin(22);
        let mut close = false;
        let focus = std::mem::take(&mut self.autofocus);
        let res=Modal::new(Id::new(("modal",key))).frame(frame).backdrop_color(Color32::from_black_alpha(140)).show(ctx,|ui|{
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
                "group"|"summary"=>{
                    if key=="group"{paragraph(ui,&format!("Серверов в группе · {count}"),t.muted);}
                    if ms(&group["extracted"])>0{paragraph(ui,"Из JSON взяты только серверы VLESS. Для DNS и маршрутов используются настройки SimpleVPN.",t.muted);}
                    if ms(&group["skipped"])>0{paragraph(ui,&format!("Пропущено несовместимых записей — {}",ms(&group["skipped"])),t.danger);}
                    ui.add_space(10.);
                    if key=="group"{
                        if group["remote"]==true{
                            if full(ui,"Обновить подписку","refresh","primary",t){
                                self.pending=true;
                                self.message="Получаем подписку…".into();
                                send("refresh",json!(self.target));
                            }
                            ui.add_space(10.);
                        }
                        if full(ui,"Удалить группу","trash","delete",t){self.open("delete");}
                    }else{close|=full(ui,"Понятно","","primary",t);}
                }
                "delete"|"auto"=>{
                    let deleting=key=="delete";
                    paragraph(ui,if deleting{"Все серверы этой группы будут удалены."}else{"SimpleVPN выберет самый быстрый доступный сервер и будет подключаться при загрузке Windows для всего ПК. При обрыве он автоматически переключится на резервный сервер. После входа в Windows приложение запустится в трее для показа уведомлений."},t.muted);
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
                    if full(ui,"Автоматизация","","menu",t){self.page="auto";close=true;}
                }
                "add"=>{
                    paragraph(ui,"HTTPS-ссылка на подписку, список серверов или профиль VLESS, VMess, Trojan, Shadowsocks, Hysteria 2.",t.muted);
                    let r=band(ui,137.);
                    entry(ui,r,&mut self.editor,key,"https://… или vless://…",focus,t);
                    ui.add_space(17.);
                    let row=band(ui,36.);
                    for (i,(cmd,text)) in [("paste","Вставить"),("qr","Файл QR"),("import","Добавить")].into_iter().enumerate(){
                        if button(ui,bounds(row.right()-337.+115.*i as f32,row.top(),107.,36.),text,"",if i==2{"primary"}else{""},t){
                            if i==2{
                                self.pending=true;
                                self.message="Проверяем профиль…".into();
                                send(cmd,json!(self.editor));
                            }else{send(cmd,V::Null);}
                        }
                    }
                }
                "https" => {
                    paragraph(ui, "Если имя сайта видно при подключении по HTTPS, VPN-сервер сам определит его IP. Прямые подключения не изменятся.", t.muted);
                    paragraph(ui, "Укажите до 16 точных доменных имён, по одному в строке. Чтобы отключить функцию, очистите список.", t.muted);
                    let r = band(ui, 124.);
                    entry(ui, r, &mut self.editor, key, "example.org", focus, t);
                    ui.add_space(11.);
                    paragraph(ui, "При изменении списка туннель перезапустится.", t.muted);
                    let (cancel, yes) = pair(ui, "Сохранить", "primary", t);
                    close |= cancel;
                    if yes {
                        let hosts: Vec<_> = self.editor.lines().map(str::trim).filter(|s| !s.is_empty()).collect();
                        let value = json!(hosts);
                        if value == state["httpsHosts"] {
                            close = true;
                        } else {
                            self.pending = true;
                            self.message.clear();
                            send("options", settings(state, "httpsHosts", value));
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
                            if b.hovered(){p.rect_filled(r,6,t.hover);}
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
                    if let Some(action)=choose(ui,bounds(row.right()-147.,row.top(),147.,33.),&self.route,false,t){self.route=action.to_owned();}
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
