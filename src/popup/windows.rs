//! One queue and one animation clock. Every monitor has a passive body
//! and a small independent dismiss target. No hooks or polling for focus.
use super::{Card, Kind, Placement};
use crate::desktop::backdrop;
use std::{
    cell::Cell,
    collections::HashMap,
    ptr::{null, null_mut},
    rc::Rc,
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
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WAIT_FAILED, WPARAM},
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
};

struct Notice {
    kind: Kind,
    detail: String,
    queued_at: Instant,
}

pub(crate) fn show(kind: Kind, detail: &str) {
    static QUEUE: LazyLock<Sender<Notice>> = LazyLock::new(|| {
        let (tx, rx) = channel();
        let _ = thread::Builder::new()
            .name("notifications".into())
            .spawn(move || {
                // All HWNDs and GDI resources live on this thread.
                unsafe { worker(rx) }
            });
        tx
    });
    let _ = QUEUE.send(Notice {
        kind,
        detail: detail.into(),
        queued_at: Instant::now(),
    });
}

const CLASS: *const u16 = w!("SimpleVPN.StatusPopup");
const LIFETIME: Duration = Duration::from_secs(10);
const MIN_READ: Duration = Duration::from_millis(4200);
const ENTRANCE: Duration = Duration::from_millis(160);
const STYLE: WINDOW_EX_STYLE = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED;
const SHOW: SET_WINDOW_POS_FLAGS = SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;

thread_local! {
    static DISMISS: Cell<bool> = const { Cell::new(false) };
    static REFLOW: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        WM_POINTERACTIVATE => return PA_NOACTIVATE as LRESULT,
        WM_LBUTTONUP | WM_CLOSE => DISMISS.set(true),
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
            if IsWindowVisible(hwnd) != 0 {
                REFLOW.set(true);
            }
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

unsafe fn work_areas() -> Vec<[i32; 4]> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: LPARAM,
    ) -> i32 {
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) != 0 {
            let r = info.rcWork;
            let area = [r.left, r.top, r.right, r.bottom];
            // Enumeration is synchronous. Mirrored displays share an area.
            let areas = &mut *(data as *mut Vec<[i32; 4]>);
            if !areas.contains(&area) {
                areas.push(area);
            }
        }
        1
    }
    let mut areas = Vec::new();
    EnumDisplayMonitors(
        null_mut(),
        null(),
        Some(collect),
        (&raw mut areas) as LPARAM,
    );
    areas
}

struct Window(HWND);
impl Window {
    unsafe fn create(rect: [i32; 4], owner: HWND, extra: WINDOW_EX_STYLE) -> Option<Self> {
        let [x, y, width, height] = rect;
        let hwnd = CreateWindowExW(
            STYLE | extra,
            CLASS,
            w!("SimpleVPN"),
            WS_POPUP,
            x,
            y,
            width,
            height,
            owner,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if hwnd.is_null() {
            None
        } else {
            Some(Self(hwnd))
        }
    }

    unsafe fn show(&self) -> bool {
        SetWindowPos(self.0, HWND_TOPMOST, 0, 0, 0, 0, SHOW) != 0
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.0);
        }
    }
}

struct Popup {
    // Drop the owned button before its owner.
    close: Option<Window>,
    body: Window,
    layout: Placement,
    surface: Option<Rc<Surface>>,
}

impl Popup {
    unsafe fn prepare(
        area: [i32; 4],
        card: &Card<'_>,
        frames: &mut HashMap<u32, Rc<Surface>>,
    ) -> Option<Self> {
        // A hidden window inside the work area picks up that monitor's DPI.
        // On layered windows WS_EX_TRANSPARENT passes clicks across process
        // boundaries, unlike returning HTTRANSPARENT from a hit-test alone.
        let body = Window::create([area[0], area[1], 1, 1], null_mut(), WS_EX_TRANSPARENT)?;
        let layout = Placement::new(area, GetDpiForWindow(body.0))?;
        // Identical scales use the same bitmap, even during the animation.
        let key = layout.scale.to_bits();
        let surface = if let Some(frame) = frames.get(&key) {
            Rc::clone(frame)
        } else {
            let frame = Rc::new(Surface::new(layout, card)?);
            frames.insert(key, Rc::clone(&frame));
            frame
        };
        Some(Self {
            close: None,
            body,
            layout,
            surface: Some(surface),
        })
    }

    unsafe fn present(&mut self, amount: f32, first: bool) -> bool {
        let Some(frame) = &self.surface else {
            return true;
        };
        if !frame.present(self.body.0, self.layout, amount) || (first && !self.body.show()) {
            // Never replace a failed compositor window with an input-blocking
            // GDI window. Other monitors can still show the same notification.
            return false;
        }
        if amount >= 1. {
            // The compositor keeps its copy. No animation or repaint loop
            // is needed while the user reads the message.
            self.surface = None;
            if let Some(close) = Window::create(self.layout.close_rect(), self.body.0, 0) {
                // The actual cross is part of the card. Only this small window
                // accepts a click. Alpha zero would make it click-through too.
                if SetLayeredWindowAttributes(close.0, 0, 1, LWA_ALPHA) != 0 && close.show() {
                    self.close = Some(close);
                }
            }
        }
        true
    }
}

unsafe fn prepare_all(notice: &Notice) -> Vec<Popup> {
    let card = Card {
        kind: notice.kind,
        detail: &notice.detail,
        light: crate::ui::light_theme(),
        translucent: backdrop::allowed(),
    };
    let mut frames = HashMap::new();
    work_areas()
        .into_iter()
        .filter_map(|area| Popup::prepare(area, &card, &mut frames))
        .collect()
}

unsafe fn display(notice: &Notice, rx: &Receiver<Notice>) -> Option<Notice> {
    DISMISS.set(false);
    REFLOW.set(false);
    let mut popups = prepare_all(notice);
    let mut animating = backdrop::animations_enabled();
    let mut first = true;
    let started = Instant::now();
    loop {
        let elapsed = started.elapsed();
        if DISMISS.get() || elapsed >= LIFETIME {
            return None;
        }
        if elapsed >= MIN_READ {
            if let Ok(next) = rx.try_recv() {
                return Some(next);
            }
        }
        if REFLOW.replace(false) {
            popups = prepare_all(notice);
            first = true;
            animating = false;
        }
        if first || animating {
            let t = if animating {
                (elapsed.as_secs_f32() / ENTRANCE.as_secs_f32()).min(1.)
            } else {
                1.
            };
            let amount = 1. - (1. - t).powi(3);
            popups.retain_mut(|p| p.present(amount, first));
            if popups.is_empty() {
                return None;
            }
            first = false;
            animating = t < 1.;
        }
        // A single pump for all monitors. Idle until input or the next
        // deadline, so neither the main UI nor the tunnel waits on a toast.
        let delay = if animating {
            16
        } else if elapsed < MIN_READ {
            (MIN_READ - elapsed).as_millis() as u32 + 1
        } else {
            150.min((LIFETIME - elapsed).as_millis() as u32 + 1)
        };
        if MsgWaitForMultipleObjectsEx(0, null(), delay, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
            == WAIT_FAILED
        {
            return None;
        }
        let mut msg = std::mem::zeroed();
        while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
            DispatchMessageW(&msg);
        }
    }
}

unsafe fn worker(rx: Receiver<Notice>) {
    let instance = GetModuleHandleW(null());
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: GetStockObject(BLACK_BRUSH),
        lpszClassName: CLASS,
        ..std::mem::zeroed()
    };
    if RegisterClassW(&class) == 0 {
        return;
    }
    let mut next = None;
    while let Some(notice) = next.take().or_else(|| rx.recv().ok()) {
        // Avoid replaying an obsolete notification after sleep or a burst.
        if notice.queued_at.elapsed() <= Duration::from_secs(24) {
            next = display(&notice, &rx);
        }
    }
    UnregisterClassW(CLASS, instance);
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
    unsafe fn new(layout: Placement, card: &Card<'_>) -> Option<Self> {
        let (width, height) = (layout.width, layout.height);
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
        // A 32-bit row needs no alignment padding. Initialise every byte
        // before lending the DIB to the platform-independent renderer.
        std::ptr::write_bytes(bits.cast::<u8>(), 0, length * 4);
        card.draw(
            std::slice::from_raw_parts_mut(bits.cast::<[u8; 4]>(), length),
            layout,
        );
        Some(frame)
    }
    unsafe fn present(&self, hwnd: HWND, layout: Placement, amount: f32) -> bool {
        let origin = POINT {
            x: layout.x,
            y: layout.y + (10. * layout.scale * (1. - amount)).round() as i32,
        };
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
