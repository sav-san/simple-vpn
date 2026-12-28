//! Let DWM composite the window. egui paints the tint, text and controls
//! separately, so desktop transparency never changes the opacity of text.
use super::{
    egui, DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass, HWND, LPARAM, LRESULT,
    WM_NCDESTROY, WPARAM,
};
use std::{
    mem::size_of,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        Graphics::{
            Dwm::*,
            Gdi::{CreateRectRgn, DeleteObject, InvalidateRect},
        },
        System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD},
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            Controls::MARGINS,
            WindowsAndMessaging::{
                SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST,
                WM_DWMCOMPOSITIONCHANGED, WM_SETTINGCHANGE, WM_THEMECHANGED,
            },
        },
    },
};

// There is exactly one root HWND. Defer DWM calls until the UI thread's next
// frame, outside the possibly reentrant window procedure.
static CHANGED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn observe(
    hwnd: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    match message {
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(observe), id);
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOMPOSITIONCHANGED => {
            CHANGED.store(true, Ordering::Relaxed);
            InvalidateRect(hwnd, null(), 0);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, message, w, l)
}

pub(super) fn changed() -> bool {
    CHANGED.swap(false, Ordering::Relaxed)
}

pub(super) fn init(hwnd: HWND, ctx: &egui::Context) -> bool {
    unsafe {
        SetWindowSubclass(hwnd, Some(observe), 2, 0);
    }
    apply(hwnd, ctx)
}

fn allowed() -> bool {
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        dwFlags: 0,
        lpszDefaultScheme: null_mut(),
    };
    unsafe {
        if SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            (&raw mut contrast).cast(),
            0,
        ) == 0
            || contrast.dwFlags & HCF_HIGHCONTRASTON != 0
        {
            return false;
        }
        let mut enabled = 0u32;
        let mut bytes = size_of::<u32>() as u32;
        match RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut enabled).cast(),
            &mut bytes,
        ) {
            ERROR_SUCCESS => enabled != 0,
            ERROR_FILE_NOT_FOUND => true, // Default for a new Windows profile.
            _ => false,
        }
    }
}

fn attribute(hwnd: HWND, key: DWMWINDOWATTRIBUTE, value: i32) -> bool {
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            key as u32,
            (&raw const value).cast(),
            size_of::<i32>() as u32,
        ) >= 0
    }
}

// glutin's regular window format already has 8 alpha bits. Requesting a
// "transparent" GL config also requires WGL_TRANSPARENT_ARB (color keying)
// and can leave eframe with no compatible pixel format on some drivers.
pub(super) fn apply(hwnd: HWND, ctx: &egui::Context) -> bool {
    let mut animate = 1i32;
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut animate).cast(), 0);
    }
    ctx.all_styles_mut(|style| style.animation_time = if animate == 0 { 0. } else { 0.16 });

    if !allowed() {
        // An opaque clear covers the whole client even after a theme change.
        attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE);
        return false;
    }
    attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
    attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND);
    // Windows 11 22H2+ can supply desktop acrylic behind the entire client.
    if attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW) {
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        if unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) } >= 0 {
            return true;
        }
        attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE);
    }
    // Older Windows uses the same composition path as winit's transparent
    // windows. This enables per-pixel alpha, without a native blur effect.
    unsafe {
        let region = CreateRectRgn(0, 0, -1, -1);
        if region.is_null() {
            return false;
        }
        let blur = DWM_BLURBEHIND {
            dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
            fEnable: 1,
            hRgnBlur: region,
            fTransitionOnMaximized: 0,
        };
        let result = DwmEnableBlurBehindWindow(hwnd, &blur);
        DeleteObject(region);
        result >= 0
    }
}
