//! Desktop-only notifications. The worker owns its windows and message pump,
//! so notices also work while the main eframe window is hidden in the tray.
mod glass;

use crate::desktop::backdrop;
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
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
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
const ENTRANCE: Duration = Duration::from_millis(160);
const STYLE: WINDOW_EX_STYLE = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;

unsafe fn worker(rx: Receiver<Notice>) {
    let instance = GetModuleHandleW(null());
    let class = WNDCLASSW {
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
            STYLE | WS_EX_LAYERED,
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
        let scale = Scale::for_window(hwnd);
        let px = |value| scale.px(value);
        let margin = px(16);
        let width = px(384).min(work.right - work.left - margin * 2);
        let height = px(106);
        let origin = POINT {
            x: work.right - margin - width,
            y: work.bottom - margin - height,
        };
        let light = crate::ui::light_theme();
        let glass_enabled = backdrop::allowed();
        let mut animate = glass_enabled && backdrop::animations_enabled();
        let mut surface = Surface::new(width, height, &scale, &notice, light, glass_enabled);
        let mut fallback = Some(notice);
        if !surface
            .as_ref()
            .is_some_and(|s| s.present(hwnd, origin, &scale, if animate { 0. } else { 1. }))
        {
            // Keep a conventional opaque GDI path for machines without
            // layered window support or when allocating a surface fails.
            surface = None;
            animate = false;
            use_solid_window(hwnd, width, height, &scale, fallback.take());
        }
        let started = Instant::now();
        let flags = if surface.is_some() {
            SWP_NOMOVE | SWP_NOSIZE
        } else {
            0
        };
        if !animate {
            surface = None;
        }
        if SetTimer(hwnd, 1, if animate { 16 } else { 150 }, None) == 0
            || SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                origin.x,
                origin.y,
                width,
                height,
                flags | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            ) == 0
        {
            DestroyWindow(hwnd);
        }
        let mut msg = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_TIMER && msg.hwnd == hwnd {
                // Let the user read both parts of even a fast loss/recovery pair.
                let elapsed = started.elapsed();
                if animate {
                    let t = (elapsed.as_secs_f32() / ENTRANCE.as_secs_f32()).min(1.);
                    let painted = surface.as_ref().is_some_and(|frame| {
                        frame.present(hwnd, origin, &scale, 1. - (1. - t).powi(3))
                    });
                    if !painted {
                        // Losing composition during the entrance should not
                        // leave an invisible notice until the timeout.
                        use_solid_window(hwnd, width, height, &scale, fallback.take());
                        SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            origin.x,
                            origin.y,
                            width,
                            height,
                            SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                        );
                        InvalidateRect(hwnd, null(), 1);
                    }
                    if !painted || elapsed >= ENTRANCE {
                        animate = false;
                        // The compositor retains the finished image. No
                        // continuous painting or animation while reading.
                        surface = None;
                        if SetTimer(hwnd, 1, 150, None) == 0 {
                            DestroyWindow(hwnd);
                            continue;
                        }
                    }
                }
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

unsafe fn use_solid_window(
    hwnd: HWND,
    width: i32,
    height: i32,
    scale: &Scale,
    notice: Option<Notice>,
) {
    CURRENT.set(notice);
    SetWindowLongW(hwnd, GWL_EXSTYLE, STYLE as i32);
    let diameter = scale.px(2 * glass::RADIUS);
    let corners = CreateRoundRectRgn(0, 0, width + 1, height + 1, diameter, diameter);
    // SetWindowRgn takes ownership on success.
    if !corners.is_null() && SetWindowRgn(hwnd, corners, 0) == 0 {
        DeleteObject(corners);
    }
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

/// A top-down 32-bit bitmap retained just for the short entrance transition.
/// GDI objects belong exclusively to the notification thread.
struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    size: SIZE,
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

impl Surface {
    unsafe fn new(
        width: i32,
        height: i32,
        scale: &Scale,
        notice: &Notice,
        light: bool,
        glass_enabled: bool,
    ) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let length = (width as usize).checked_mul(height as usize)?;
        if length > isize::MAX as usize / 4 {
            return None;
        }
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return None;
        }
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() {
            DeleteDC(dc);
            return None;
        }
        let previous = SelectObject(dc, bitmap);
        if previous.is_null() || bits.is_null() {
            DeleteDC(dc);
            DeleteObject(bitmap);
            return None;
        }
        let frame = Self {
            dc,
            bitmap,
            previous,
            size: SIZE {
                cx: width,
                cy: height,
            },
        };
        // One 32-bit pixel per word, with no row padding. GDI access and
        // mutable Rust access to the pixels must never overlap.
        std::ptr::write_bytes(bits.cast::<u8>(), 0, length * 4);
        draw_text(dc, width, scale, notice, None);
        if GdiFlush() == 0 {
            return None;
        }
        glass::compose(
            std::slice::from_raw_parts_mut(bits.cast::<[u8; 4]>(), length),
            width as usize,
            scale.0 as f32 / 96.,
            light,
            glass_enabled,
            notice.title.starts_with('⚠'),
        );
        Some(frame)
    }
    unsafe fn present(&self, hwnd: HWND, mut origin: POINT, scale: &Scale, amount: f32) -> bool {
        origin.y += (scale.px(10) as f32 * (1. - amount)).round() as i32;
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (amount * 255.).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            hwnd,
            null_mut(),
            &origin,
            &self.size,
            self.dc,
            &POINT { x: 0, y: 0 },
            0,
            &blend,
            ULW_ALPHA,
        ) != 0
    }
}

unsafe fn paint(hwnd: HWND, dc: HDC, notice: &Notice) {
    let light = crate::ui::light_theme();
    let scale = Scale::for_window(hwnd);
    let mut area = std::mem::zeroed();
    GetClientRect(hwnd, &mut area);
    SetDCBrushColor(dc, if light { 0xfcfcfc } else { 0x191919 });
    FillRect(dc, &area, GetStockObject(DC_BRUSH));
    draw_text(dc, area.right, &scale, notice, Some(light));
}

// For layered windows draw a white coverage mask. On opaque fallback
// windows draw the same content using the theme's full-contrast colors.
unsafe fn draw_text(dc: HDC, width: i32, scale: &Scale, notice: &Notice, solid: Option<bool>) {
    let px = |n| scale.px(n);
    let (main, muted, warning) = match solid {
        Some(true) => (0x0f0f0f, 0x353535, 0x0c4f91),
        Some(false) => (0xffffff, 0xd3d3d3, 0x7dc4ff),
        None => (0xffffff, 0xffffff, 0xffffff),
    };
    SetBkMode(dc, TRANSPARENT as i32);
    let edge = width - px(16);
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
            ANTIALIASED_QUALITY.into(),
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
    text("SimpleVPN", 40, 21, 13, FW_SEMIBOLD, muted, ui);
    text(
        "×",
        (edge * 96 / scale.0) - 18,
        20,
        19,
        FW_NORMAL,
        muted,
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
            glass::TITLE_Y,
            18,
            FW_NORMAL,
            if symbol.starts_with('⚠') {
                warning
            } else {
                main
            },
            w!("Segoe UI Emoji"),
        );
        43
    } else {
        17
    };
    text(title, offset, glass::TITLE_Y, 16, FW_SEMIBOLD, main, ui);
    text(&notice.detail, 17, 79, 14, FW_NORMAL, muted, ui);
}
