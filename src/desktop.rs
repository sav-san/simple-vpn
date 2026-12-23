use crate::{channel, config::sorted_rules, ui::Ui, windows};
use eframe::egui::{self, ViewportCommand as Cmd};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::{json, Value as V};
use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel as queue, Receiver, Sender},
        Arc,
    },
    thread,
    time::Duration,
};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem},
    MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IsIconic, SetForegroundWindow, ShowWindowAsync, SW_HIDE, SW_RESTORE, SW_SHOW,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Event = (String, V);
fn launch_url() -> V {
    for arg in std::env::args_os().skip(1) {
        let Ok(url) = url::Url::parse(&arg.to_string_lossy()) else {
            continue;
        };
        if matches!(url.scheme(), "simplevpn" | "vpntester") && url.host_str() == Some("import") {
            if let Some((_, value)) = url.query_pairs().find(|(k, _)| k == "url") {
                return json!(value);
            }
        }
    }
    V::Null
}
fn action(cmd: &str, mut data: V) -> std::result::Result<V, String> {
    match cmd {
        "processes" => {
            windows::processes().map_err(|_| "Не удалось получить список процессов.".into())
        }
        "paste" => arboard::Clipboard::new()
            .and_then(|mut c| c.get_text())
            .map(|s| json!(s.chars().take(2100000).collect::<String>()))
            .map_err(|_| "В буфере обмена нет текста.".into()),
        "pickPath" => Ok(json!(if data == "folder" {
            rfd::FileDialog::new().pick_folder()
        } else {
            rfd::FileDialog::new()
                .add_filter("Приложения Windows", &["exe"])
                .pick_file()
        })),
        "qr" => {
            let Some(file) = rfd::FileDialog::new()
                .add_filter("QR", &["png", "jpeg", "jpg", "webp"])
                .pick_file()
            else {
                return Ok(V::Null);
            };
            let mut reader =
                image::ImageReader::open(file).map_err(|_| "Не удалось открыть изображение.")?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(8192);
            limits.max_image_height = Some(8192);
            limits.max_alloc = Some(160 * 1024 * 1024);
            reader.limits(limits);
            let image = reader
                .decode()
                .map_err(|_| "Изображение слишком большое или повреждено.")?;
            let mut qr = rqrr::PreparedImage::prepare(image.thumbnail(2400, 2400).to_luma8());
            for grid in qr.detect_grids() {
                if let Ok((_, s)) = grid.decode() {
                    return Ok(json!(s));
                }
            }
            Err("QR-код не распознан.".into())
        }
        _ => {
            if cmd == "options" {
                data["rules"] = sorted_rules(&data["rules"])?
            }
            channel::request(&windows::endpoint(), cmd, data)
        }
    }
}
#[derive(Clone)]
struct Window {
    hwnd: isize,
    ctx: egui::Context,
    tx: Sender<Event>,
    hidden: Arc<AtomicBool>,
}
impl Window {
    fn event(&self, cmd: &str, v: V) {
        if self.tx.send((cmd.to_string(), v)).is_ok() {
            self.ctx.request_repaint()
        }
    }
    fn show(&self) {
        self.hidden.store(false, Ordering::Relaxed);
        unsafe {
            let h = self.hwnd as _;
            ShowWindowAsync(
                h,
                if IsIconic(h) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            SetForegroundWindow(h);
        }
        self.ctx.request_repaint()
    }
    fn hide(&self) {
        self.hidden.store(true, Ordering::Relaxed);
        unsafe {
            ShowWindowAsync(self.hwnd as _, SW_HIDE);
        }
    }
    fn send(&self, cmd: &str, data: V) {
        match cmd {
            "min" => self.ctx.send_viewport_cmd(Cmd::Minimized(true)),
            "max" => self.ctx.send_viewport_cmd(Cmd::Maximized(
                !self.ctx.input(|i| i.viewport().maximized.unwrap_or(false)),
            )),
            "hide" => self.hide(),
            _ => {
                let w = self.clone();
                let command = cmd.to_string();
                thread::spawn(move || match action(&command, data) {
                    Ok(value) => w.event(&command, value),
                    Err(e) => w.event("error", json!(e)),
                });
            }
        }
    }
    fn tray(&self, icon: tray_icon::Icon) -> Result<tray_icon::TrayIcon> {
        let menu = Menu::new();
        for (cmd, title) in [
            ("open", "Открыть SimpleVPN"),
            ("stop", "Отключить VPN"),
            ("quit", "Закрыть окно и значок • VPN продолжит работу"),
        ] {
            menu.append(&MenuItem::with_id(cmd, title, true, None))?;
        }
        let handle = self.clone();
        MenuEvent::set_event_handler(Some(move |e: MenuEvent| match e.id.0.as_str() {
            "open" => handle.show(),
            "stop" => handle.send("stop", V::Null),
            "quit" => {
                handle.show();
                handle.event("quit", V::Null)
            }
            _ => {}
        }));
        let handle = self.clone();
        TrayIconEvent::set_event_handler(Some(move |e| {
            if matches!(
                e,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                handle.show()
            }
        }));
        Ok(TrayIconBuilder::new()
            .with_tooltip("SimpleVPN")
            .with_icon(icon)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?)
    }
}
struct App {
    window: Window,
    rx: Receiver<Event>,
    ui: Ui,
    state: V,
    stats: V,
    analytics: Arc<AtomicBool>,
    _tray: tray_icon::TrayIcon,
    quit: bool,
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        for (cmd, data) in self.rx.try_iter() {
            match cmd.as_str() {
                "quit" => {
                    self.quit = true;
                    ctx.send_viewport_cmd(Cmd::Close);
                    return;
                }
                "analytics" => self.stats = data,
                "offline" => self.state["disconnected"] = data,
                "state" => self.state = data,
                other => {
                    if data["groups"].is_array() {
                        self.state = data.clone()
                    }
                    self.ui.receive(other, data)
                }
            }
        }
        if !self.quit && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(Cmd::CancelClose);
            self.window.hide()
        }
        let window = &self.window;
        self.ui
            .render(ctx, &self.state, &self.stats, &mut |cmd, data| {
                window.send(cmd, data)
            });
        self.analytics
            .store(self.ui.analytics_open(), Ordering::Relaxed);
    }
}
pub fn run() -> Result<()> {
    let path =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA")?).join("SimpleVPN");
    fs::create_dir_all(&path)?;
    let endpoint = path.join("window.json");
    let deep = launch_url();
    if channel::request(&endpoint, "show", deep.clone()).is_ok() {
        return Ok(());
    }
    let icon =
        image::load_from_memory_with_format(include_bytes!("../app.ico"), image::ImageFormat::Ico)?
            .to_rgba8();
    let tray = tray_icon::Icon::from_rgba(icon.clone().into_raw(), icon.width(), icon.height())?;
    let image = egui::IconData {
        width: icon.width(),
        height: icon.height(),
        rgba: icon.into_raw(),
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(image)
            .with_inner_size([1013., 662.])
            .with_min_inner_size([880., 570.])
            .with_decorations(false),
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "SimpleVPN",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            if let Ok(bytes) = fs::read(
                PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("Fonts/segoeui.ttf"),
            ) {
                let mut fonts = egui::FontDefinitions::default();
                fonts
                    .font_data
                    .insert("segoe".into(), egui::FontData::from_owned(bytes).into());
                fonts
                    .families
                    .get_mut(&egui::FontFamily::Proportional)
                    .unwrap()
                    .insert(0, "segoe".into());
                ctx.set_fonts(fonts)
            }
            let RawWindowHandle::Win32(hwnd) = cc.window_handle()?.as_raw() else {
                return Err("Windows only".into());
            };
            let (tx, rx) = queue();
            let window = Window {
                hwnd: hwnd.hwnd.get(),
                ctx,
                tx,
                hidden: Arc::default(),
            };
            let tray = window.tray(tray).map_err(|e| e.to_string())?;
            let second = window.clone();
            channel::serve(&endpoint, move |cmd, data| {
                if cmd != "show" {
                    return Err("Команда не поддерживается.".into());
                }
                second.show();
                if data.is_string() {
                    second.event("import-url", data)
                }
                Ok(V::Null)
            })?;
            if deep.is_string() {
                window.event("import-url", deep)
            }
            let analytics = Arc::new(AtomicBool::new(false));
            let poll = window.clone();
            let stats = analytics.clone();
            thread::spawn(move || {
                let mut last = 0;
                loop {
                    let mut wait = 750;
                    if !poll.hidden.load(Ordering::Relaxed) {
                        match action("state", V::Null) {
                            Ok(v) => {
                                if ["check", "test"].iter().any(|k| {
                                    v[*k]["started"].is_number() && v[*k]["finished"].is_null()
                                }) {
                                    wait = 230
                                }
                                poll.event("state", v)
                            }
                            Err(e) => poll.event("offline", json!(e)),
                        }
                        if stats.load(Ordering::Relaxed)
                            && crate::now().saturating_sub(last) >= 1900
                        {
                            if let Ok(v) = action("analytics", V::Null) {
                                poll.event("analytics", v)
                            }
                            last = crate::now()
                        }
                    }
                    thread::sleep(Duration::from_millis(wait))
                }
            });
            Ok(Box::new(App {
                window,
                rx,
                ui: Ui::default(),
                state: json!({"groups":[],"rules":[],"auto":false,"mode":"mixed","defaultRoute":"vpn","phase":"stopped"}),
                stats: json!({"samples":[],"events":[]}),
                analytics,
                _tray: tray,
                quit: false,
            }))
        }),
    )?;
    Ok(())
}
