//! Desktop-only notifications. The worker owns its windows and message pump,
//! so notices also work while the main eframe window is hidden in the tray.
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
    sync::{
        mpsc::{channel, Receiver, Sender},
        LazyLock,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
};

struct Notice {
    title: String,
    detail: String,
    queued_at: Instant,
}

thread_local! {
    static CURRENT: RefCell<Option<Notice>> = const { RefCell::new(None) };
}

pub fn show(title: &str, detail: &str) {
    static QUEUE: LazyLock<Sender<Notice>> = LazyLock::new(|| {
        let (tx, rx) = channel();
        let _ = thread::Builder::new()
            .name("notifications".into())
            .spawn(move || {
                // SAFETY: all window and GDI work remains on this dedicated thread.
                unsafe { worker(rx) }
            });
        tx
    });
    let _ = QUEUE.send(Notice {
        title: title.into(),
        detail: detail.into(),
        queued_at: Instant::now(),
    });
}

const CLASS: *const u16 = w!("SimpleVPN.StatusPopup");
const LIFETIME: Duration = Duration::from_secs(10);
const MIN_READ: Duration = Duration::from_millis(4200);

unsafe fn worker(rx: Receiver<Notice>) {
    let instance = GetModuleHandleW(null());
    let class = WNDCLASSW {
        style: CS_DROPSHADOW,
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: CLASS,
        ..std::mem::zeroed()
    };
    if RegisterClassW(&class) == 0 {
        return;
    }
    let mut next = None;
    while let Some(notice) = next.take().or_else(|| rx.recv().ok()) {
        // Avoid replaying an obsolete notification after sleep or a burst.
        if notice.queued_at.elapsed() > Duration::from_secs(24) {
            continue;
        }
        // Prefer the active monitor. rcWork excludes the taskbar and other app bars.
        let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            continue;
        }
        let work = info.rcWork;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            CLASS,
            w!("SimpleVPN"),
            WS_POPUP,
            work.right - 2,
            work.bottom - 2,
            1,
            1,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            continue;
        }
        CURRENT.set(Some(notice));
        let scale = Scale::for_window(hwnd);
        let px = |value| scale.px(value);
        let margin = px(16);
        let width = px(384).min(work.right - work.left - margin * 2);
        let height = px(106);
        let corners = CreateRoundRectRgn(0, 0, width + 1, height + 1, px(26), px(26));
        // SetWindowRgn takes ownership on success.
        if !corners.is_null() && SetWindowRgn(hwnd, corners, 0) == 0 {
            DeleteObject(corners);
        }
        let started = Instant::now();
        if SetTimer(hwnd, 1, 150, None) == 0
            || SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                work.right - margin - width,
                work.bottom - margin - height,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            ) == 0
        {
            DestroyWindow(hwnd);
        }
        let mut msg = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_TIMER && msg.hwnd == hwnd {
                // Let the user read both parts of even a fast loss/recovery pair.
                let elapsed = started.elapsed();
                if elapsed >= MIN_READ {
                    next = rx.try_recv().ok();
                }
                if next.is_some() || elapsed >= LIFETIME {
                    DestroyWindow(hwnd);
                }
            } else {
                DispatchMessageW(&msg);
            }
        }
        CURRENT.set(None);
    }
    UnregisterClassW(CLASS, instance);
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        WM_PAINT => {
            let mut ps = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            CURRENT.with_borrow(|value| {
                if let Some(notice) = value {
                    paint(hwnd, dc, notice);
                }
            });
            EndPaint(hwnd, &ps);
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_DISPLAYCHANGE => {
            DestroyWindow(hwnd);
        }
        WM_DESTROY => PostQuitMessage(0),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

struct Scale(i32);
impl Scale {
    unsafe fn for_window(hwnd: HWND) -> Self {
        Self(GetDpiForWindow(hwnd).max(96) as i32)
    }
    fn px(&self, n: i32) -> i32 {
        (n * self.0 + 48) / 96
    }
}

unsafe fn paint(hwnd: HWND, dc: HDC, notice: &Notice) {
    let scale = Scale::for_window(hwnd);
    let px = |n| scale.px(n);
    let mut area = std::mem::zeroed();
    GetClientRect(hwnd, &mut area);
    let brush = GetStockObject(DC_BRUSH);
    SetDCBrushColor(dc, 0x191919);
    FillRect(dc, &area, brush);
    let outline = CreateRoundRectRgn(0, 0, area.right + 1, area.bottom + 1, px(26), px(26));
    if !outline.is_null() {
        SetDCBrushColor(dc, 0x414141);
        FrameRgn(dc, outline, brush, px(1), px(1));
        DeleteObject(outline);
    }
    SetBkMode(dc, TRANSPARENT as i32);
    let edge = area.right - px(16);
    let text = |s: &str, left: i32, center: i32, size: i32, weight: u32, color, family| {
        let mut rect = RECT {
            left: px(left),
            top: px(center - 14),
            right: edge,
            bottom: px(center + 14),
        };
        let font = CreateFontW(
            -px(size),
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.into(),
            0,
            0,
            CLEARTYPE_QUALITY.into(),
            0,
            family,
        );
        let previous = SelectObject(dc, font);
        SetTextColor(dc, color);
        // Preserve the measured ping even if a wide provider label must
        // be ellipsized. Keep the two parts together for short names.
        let mut value: Vec<u16> = s.encode_utf16().collect();
        if let Some((name, ping)) = s.rsplit_once("  ·  ") {
            let mut extent: RECT = std::mem::zeroed();
            DrawTextW(
                dc,
                value.as_ptr(),
                value.len() as i32,
                &mut extent,
                DT_SINGLELINE | DT_CALCRECT | DT_NOPREFIX,
            );
            if extent.right > rect.right - rect.left {
                let ping: Vec<u16> = ping.encode_utf16().collect();
                DrawTextW(
                    dc,
                    ping.as_ptr(),
                    ping.len() as i32,
                    &mut rect,
                    DT_VCENTER | DT_RIGHT | DT_SINGLELINE | DT_NOPREFIX,
                );
                rect.right -= px(116);
                value = name.encode_utf16().collect();
            }
        }
        DrawTextW(
            dc,
            value.as_ptr(),
            value.len() as i32,
            &mut rect,
            DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SelectObject(dc, previous);
        DeleteObject(font);
    };

    // Resource 1 is the same app icon as the executable and tray.
    let icon = LoadIconW(GetModuleHandleW(null()), 1 as *const u16);
    DrawIconEx(
        dc,
        px(17),
        px(13),
        icon,
        px(16),
        px(16),
        0,
        null_mut(),
        DI_NORMAL,
    );
    let ui = w!("Segoe UI");
    text("SimpleVPN", 40, 21, 13, FW_SEMIBOLD, 0xbdbdbd, ui);
    text(
        "×",
        (edge * 96 / scale.0) - 18,
        20,
        19,
        FW_NORMAL,
        0xbdbdbd,
        ui,
    );
    let (symbol, title) = notice
        .title
        .split_once(' ')
        .filter(|(s, _)| s.chars().next().is_some_and(|c| !c.is_alphanumeric()))
        .unwrap_or(("", &notice.title));
    let offset = if !symbol.is_empty() {
        text(
            symbol,
            16,
            51,
            18,
            FW_NORMAL,
            if symbol.starts_with('⚠') {
                0x6cbcee
            } else {
                0xb5e189
            },
            w!("Segoe UI Emoji"),
        );
        43
    } else {
        17
    };
    text(title, offset, 51, 16, FW_SEMIBOLD, 0xffffff, ui);
    text(&notice.detail, 17, 79, 14, FW_NORMAL, 0xd0d0d0, ui);
}
