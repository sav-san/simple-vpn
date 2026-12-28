pub(crate) mod backdrop;

use crate::{channel, config::sorted_rules, startup, ui::Ui, windows};
use eframe::egui::{self, ViewportCommand as Cmd};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::{json, Value as V};
use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel as queue, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem},
    MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindowAsync, SWP_NOACTIVATE,
            SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE, SW_SHOW, WINDOWPOS, WM_NCDESTROY,
            WM_WINDOWPOSCHANGING,
        },
    },
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Event = (String, V, Instant);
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
        "refreshGroup" => channel::request(&windows::endpoint(), "refresh", data),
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
// The client has a single root window. Eframe 0.31 calls set_visible(true)
// unconditionally after the first frame, even when created with visible=false.
// Suppress that initial show until an actual tray click or user launch.
static HIDDEN: AtomicBool = AtomicBool::new(false);
unsafe extern "system" fn start_hidden(
    hwnd: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if message == WM_NCDESTROY || !HIDDEN.load(Ordering::Acquire) {
        RemoveWindowSubclass(hwnd, Some(start_hidden), id);
    } else if message == WM_WINDOWPOSCHANGING && l != 0 {
        // Windows passes a mutable WINDOWPOS for this message only.
        let pos = &mut *(l as *mut WINDOWPOS);
        pos.flags = (pos.flags & !SWP_SHOWWINDOW) | SWP_NOACTIVATE;
    }
    DefSubclassProc(hwnd, message, w, l)
}

#[derive(Clone)]
struct Window {
    hwnd: isize,
    ctx: egui::Context,
    tx: Sender<Event>,
    refresh: SyncSender<()>,
}
fn login_worker(state: &V) -> bool {
    state["auto"] == true || (crate::kill::split(state) && crate::kill::needs_proxy(state))
}

impl Window {
    fn event(&self, cmd: &str, v: V) {
        self.reply(cmd, v, Instant::now());
    }
    fn reply(&self, cmd: &str, mut v: V, started: Instant) {
        if v["proxyWanted"] == true
            && matches!(v["connection"].as_str(), Some("both" | "proxy"))
            && v["proxyWorker"] != true
            && crate::proxy_watch::ensure().is_err()
        {
            v["proxyError"] = json!("Не удалось запустить настройку прокси Windows.");
        }
        let startup_error = matches!(cmd, "state" | "options" | "killSwitch")
            && v["auto"].is_boolean()
            && startup::sync(login_worker(&v)).is_err();
        if self.tx.send((cmd.to_string(), v, started)).is_ok() {
            if startup_error {
                let _ = self.tx.send(("error".into(), json!("Не удалось настроить автозапуск значка и уведомлений. Проверьте параметры входа Windows."), started));
            }
            self.ctx.request_repaint()
        }
    }
    fn show(&self) {
        HIDDEN.store(false, Ordering::Release);
        // Wake a sleeping tray poll immediately. Multiple requests can share one read.
        let _ = self.refresh.try_send(());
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
        HIDDEN.store(true, Ordering::Release);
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
            "state" => {
                let _ = self.refresh.try_send(());
            }
            _ => {
                let w = self.clone();
                let command = cmd.to_string();
                thread::spawn(move || {
                    let started = Instant::now();
                    match action(&command, data) {
                        Ok(value) => w.reply(&command, value, started),
                        Err(e) if command == "refresh" => w.event("refreshError", json!(e)),
                        Err(e) if command == "options" => {
                            w.event("optionsError", json!(e));
                            let _ = w.refresh.try_send(());
                        }
                        Err(e) => w.event("error", json!(e)),
                    }
                });
            }
        }
    }
    fn tray(&self, icon: tray_icon::Icon) -> Result<tray_icon::TrayIcon> {
        let menu = Menu::new();
        for (cmd, title) in [
            ("open", "Открыть SimpleVPN"),
            ("stop", "Отключить VPN"),
            (
                "quit",
                "Закрыть окно и значок • VPN продолжит работу без уведомлений",
            ),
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
    saved_options: Option<Instant>,
    stats: V,
    analytics: Arc<AtomicBool>,
    _tray: tray_icon::TrayIcon,
    quit: bool,
    translucent: bool,
    light: bool,
}
impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        if self.translucent {
            [0.; 4]
        } else {
            egui::Color32::from_gray(if self.light { 245 } else { 12 }).to_normalized_gamma_f32()
        }
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if backdrop::changed() {
            let translucent = backdrop::apply(self.window.hwnd as _, ctx, self.light);
            if self.translucent != translucent {
                // glow clears the frame before App::update.
                self.translucent = translucent;
                ctx.request_repaint();
            }
        }
        for (cmd, data, started) in self.rx.try_iter() {
            // A poll can start before a save and deliver its old rule list
            // after the acknowledgement. Never use it as the next edit base.
            let stale = self.saved_options.is_some_and(|saved| started < saved);
            match cmd.as_str() {
                "quit" => {
                    self.quit = true;
                    ctx.send_viewport_cmd(Cmd::Close);
                    return;
                }
                "analytics" => self.stats = data,
                "offline" | "state" if stale => continue,
                "offline" => self.state["disconnected"] = data,
                "state" if data["groups"].is_array() => self.state = data,
                "state" => self.state["disconnected"] = json!("Нет данных от службы SimpleVPN."),
                other => {
                    if data["groups"].is_array() {
                        if other == "options" {
                            self.saved_options = Some(Instant::now());
                            self.state = data.clone();
                        } else if stale {
                            let _ = self.window.refresh.try_send(());
                        } else {
                            self.state = data.clone();
                        }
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
        // An in-flight ping may outlast the visible window. Do not keep
        // scheduling spinner/timer frames in the tray, but finish pending edits.
        if unsafe {
            IsIconic(window.hwnd as _) != 0
                || (HIDDEN.load(Ordering::Acquire) && IsWindowVisible(window.hwnd as _) == 0)
        } {
            self.ui.flush_edits(&mut |cmd, data| window.send(cmd, data));
            self.analytics.store(false, Ordering::Relaxed);
            return;
        }
        self.ui
            .render(ctx, &self.state, &self.stats, &mut |cmd, data| {
                window.send(cmd, data)
            });
        if self.light != self.ui.is_light() {
            self.light = self.ui.is_light();
            backdrop::set_light(self.window.hwnd as _, self.light);
            ctx.request_repaint();
        }
        self.analytics
            .store(self.ui.analytics_open(), Ordering::Relaxed);
    }
}
// The service may still be starting when Windows processes the Run key.
// A failed or outdated startup entry must never open the full desktop UI.
fn tray_state() -> Option<V> {
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Ok(state) = action("state", V::Null) {
            if let Some(enabled) = state["auto"].as_bool() {
                let _ = startup::sync(login_worker(&state));
                // Site protection needs WinINet on login even if auto-connect
                // and the tray are disabled. Keep only the proxy worker alive.
                if !enabled && state["proxyWanted"] == true {
                    let _ = crate::proxy_watch::ensure();
                }
                // Keep the entire public snapshot, including the saved server
                // groups. While hidden we normally poll only the proxy worker.
                return enabled.then_some(state);
            }
        }
        thread::sleep(Duration::from_secs(2));
    }
    None
}

// Enqueue once per program launch, including a shortcut that activates
// an existing tray process. Merely changing tabs or showing the tray UI
// never triggers repeated downloads from the desktop polling loop.
fn notify_startup() {
    thread::spawn(|| {
        for _ in 0..30 {
            if action("appStarted", V::Null).is_ok() {
                break;
            }
            thread::sleep(Duration::from_secs(2));
        }
    });
}

// This hook runs after winit enables DPI awareness. Use the same primary
// display egui-winit uses to convert the initial size to physical pixels.
fn fit_window(builder: egui::ViewportBuilder) -> egui::ViewportBuilder {
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::{
            HiDpi::GetDpiForSystem,
            WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA},
        },
    };
    let mut work = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let dpi = unsafe { GetDpiForSystem() };
    if dpi == 0
        || unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut work).cast(), 0) } == 0
    {
        return builder;
    }
    let scale = 96. / dpi as f32;
    let available = (work.right - work.left) as f32 * scale - 56.;
    let width = if available >= 1120. {
        1120.
    } else {
        available.clamp(880., 1013.)
    };
    let height = ((work.bottom - work.top) as f32 * scale - 56.).clamp(570., 662.);
    builder.with_inner_size([width, height])
}

pub fn run() -> Result<()> {
    if crate::sysproxy::has_backup() {
        let _ = crate::proxy_watch::ensure();
    }
    let tray_only = std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--tray");
    let initial_state = if tray_only {
        let Some(state) = tray_state() else {
            return Ok(());
        };
        state
    } else {
        // Missing groups means loading. Only an authoritative groups: []
        // from the service means that this is a fresh installation.
        json!({})
    };
    let path =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA")?).join("SimpleVPN");
    fs::create_dir_all(&path)?;
    let endpoint = path.join("window.json");
    let deep = launch_url();
    // Acquire the per-user lock before creating the window. A launch from
    // Explorer can race the login shortcut before either RPC endpoint exists.
    let instance = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.join("window.lock"))?;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match instance.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) => {
                if tray_only || channel::request(&endpoint, "show", deep.clone()).is_ok() {
                    return Ok(());
                }
                if Instant::now() >= deadline {
                    return Err("SimpleVPN desktop is not responding".into());
                }
                thread::sleep(Duration::from_millis(150));
            }
            Err(std::fs::TryLockError::Error(err)) => return Err(err.into()),
        }
    }
    HIDDEN.store(tray_only, Ordering::Release);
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
            .with_active(!tray_only)
            .with_visible(!tray_only)
            .with_inner_size([1013., 662.])
            .with_min_inner_size([880., 570.])
            .with_decorations(false),
        window_builder: Some(Box::new(fit_window)),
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
            let (refresh, wake) = sync_channel(1);
            let window = Window {
                hwnd: hwnd.hwnd.get(),
                ctx,
                tx,
                refresh,
            };
            if tray_only
                && unsafe { SetWindowSubclass(window.hwnd as _, Some(start_hidden), 1, 0) } == 0
            {
                return Err("Could not start in the notification area".into());
            }
            let light = crate::ui::light_theme();
            let translucent = backdrop::init(window.hwnd as _, &window.ctx, light);
            let tray = window.tray(tray).map_err(|e| e.to_string())?;
            let second = window.clone();
            channel::serve(&endpoint, move |cmd, data| {
                if cmd != "show" {
                    return Err("Команда не поддерживается.".into());
                }
                notify_startup();
                second.show();
                if data.is_string() {
                    second.event("import-url", data)
                }
                Ok(V::Null)
            })?;
            if deep.is_string() {
                window.event("import-url", deep)
            }
            notify_startup();
            thread::spawn(crate::notices::listen);
            let analytics = Arc::new(AtomicBool::new(false));
            let poll = window.clone();
            let stats = analytics.clone();
            thread::spawn(move || {
                let mut last = 0;
                let mut forced = false;
                loop {
                    let mut wait = 750;
                    // Windows can restore a window without going through the tray
                    // handler. Never leave a visible window polling only proxy data.
                    if forced
                        || !HIDDEN.load(Ordering::Acquire)
                        || unsafe { IsWindowVisible(poll.hwnd as _) != 0 }
                    {
                        let started = Instant::now();
                        match action("state", V::Null) {
                            Ok(v) => {
                                if ["check", "test"].iter().any(|k| {
                                    v[*k]["started"].is_number() && v[*k]["finished"].is_null()
                                }) {
                                    wait = 230
                                }
                                poll.reply("state", v, started)
                            }
                            Err(e) => poll.reply("offline", json!(e), started),
                        }
                        if stats.load(Ordering::Relaxed)
                            && crate::now().saturating_sub(last) >= 1900
                        {
                            if let Ok(v) = action("analytics", V::Null) {
                                poll.event("analytics", v)
                            }
                            last = crate::now()
                        }
                    } else {
                        // Keep the proxy working in the tray, including on
                        // automatic login before the first window is shown.
                        wait = 1800;
                        if let Ok(status) = action("proxy", V::Null) {
                            if status["wanted"] == true && status["worker"].is_null() {
                                let _ = crate::proxy_watch::ensure();
                            }
                        }
                    }
                    forced = match wake.recv_timeout(Duration::from_millis(wait)) {
                        Ok(()) => true,
                        Err(RecvTimeoutError::Timeout) => false,
                        Err(RecvTimeoutError::Disconnected) => return,
                    };
                }
            });
            Ok(Box::new(App {
                translucent,
                light,
                saved_options: None,
                window,
                rx,
                ui: Ui::default(),
                state: initial_state,
                stats: json!({"samples":[],"events":[]}),
                analytics,
                _tray: tray,
                quit: false,
            }))
        }),
    )?;
    Ok(())
}
