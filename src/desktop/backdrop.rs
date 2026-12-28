//! Let DWM composite the window. egui paints the tint, text and controls
//! separately, so desktop transparency never changes the opacity of text.
use super::{
    egui, DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass, HWND, LPARAM, LRESULT,
    WM_NCDESTROY, WPARAM,
};
use std::{
    ffi::c_void,
    mem::size_of,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::{
    core::{s, w},
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        Graphics::{
            Dwm::*,
            Gdi::{CreateRectRgn, DeleteObject, InvalidateRect},
        },
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD},
        },
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            WindowsAndMessaging::{
                GetWindowLongW, SetWindowLongW, SetWindowPos, SystemParametersInfoW, GWL_STYLE,
                SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, STYLESTRUCT, SWP_FRAMECHANGED,
                SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WM_ACTIVATE,
                WM_DWMCOMPOSITIONCHANGED, WM_SETTINGCHANGE, WM_STYLECHANGING, WM_THEMECHANGED,
                WS_CAPTION,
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
        // winit may reapply its window styles when changing visibility or size.
        WM_STYLECHANGING if w as i32 == GWL_STYLE && l != 0 => {
            (*(l as *mut STYLESTRUCT)).styleNew &= !WS_CAPTION;
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(observe), id);
        }
        // Reinstall the same material after both activation and deactivation.
        // Let winit handle focus normally, including keyboard and tray state.
        WM_ACTIVATE | WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOMPOSITIONCHANGED => {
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

pub(super) fn init(hwnd: HWND, ctx: &egui::Context, light: bool) -> Surface {
    unsafe {
        SetWindowSubclass(hwnd, Some(observe), 2, 0);
        // A transparent client can expose native caption glyphs underneath
        // our controls. Keep the resize and menu styles.
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        if style & WS_CAPTION != 0 {
            SetWindowLongW(hwnd, GWL_STYLE, (style & !WS_CAPTION) as i32);
            SetWindowPos(
                hwnd,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    apply(hwnd, ctx, light)
}

pub(crate) fn allowed() -> bool {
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

pub(crate) fn animations_enabled() -> bool {
    let mut animate = 1i32;
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut animate).cast(), 0);
    }
    animate != 0
}

// The Win11 transient-window backdrop owns its tint and replaces the blur
// with an opaque surface on deactivation. Use a per-window accent over a
// separate alpha channel instead. No screen capture or polling is involved.
#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct CompositionAttribute {
    attribute: u32,
    data: *mut c_void,
    size: usize,
}

fn accent(hwnd: HWND, enabled: bool) -> bool {
    const WCA_ACCENT_POLICY: u32 = 19;
    const DISABLED: u32 = 0;
    const BLUR: u32 = 3;
    const ACRYLIC: u32 = 4;
    type SetAttribute = unsafe extern "system" fn(HWND, *mut CompositionAttribute) -> i32;
    // SetWindowCompositionAttribute is an optional User32 export. Use only
    // the already loaded module, and keep per-pixel transparency if absent.
    let set = unsafe {
        let module = GetModuleHandleW(w!("user32.dll"));
        if module.is_null() {
            return false;
        }
        let Some(address) = GetProcAddress(module, s!("SetWindowCompositionAttribute")) else {
            return false;
        };
        std::mem::transmute::<unsafe extern "system" fn() -> isize, SetAttribute>(address)
    };
    let apply = |state, flags, gradient_color| {
        let mut policy = AccentPolicy {
            state,
            flags,
            gradient_color,
            animation_id: 0,
        };
        let mut data = CompositionAttribute {
            attribute: WCA_ACCENT_POLICY,
            data: (&raw mut policy).cast(),
            size: size_of::<AccentPolicy>(),
        };
        // Both structures live for the duration of this synchronous call.
        unsafe { set(hwnd, &raw mut data) != 0 }
    };
    if !enabled {
        apply(DISABLED, 0, 0);
        return false;
    }
    // AABBGGRR. A zero alpha disables acrylic on some Windows builds. Leave
    // the actual tint to the UI so the light lens preserves desktop colour.
    apply(ACRYLIC, 0, 0x01_F0_F0_F0) || apply(BLUR, 2, 0x01_F0_F0_F0)
}

// Keep glutin's standard alpha-capable format. WGL_TRANSPARENT_ARB would
// request colour keying and exclude otherwise compatible Windows drivers.
fn enable_alpha(hwnd: HWND) -> bool {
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Surface {
    Frosted,
    Clear,
    Solid,
}

impl Surface {
    pub(super) fn clear_color(self, light: bool) -> [f32; 4] {
        let neutral = egui::Color32::from_gray(if light { 190 } else { 12 });
        // With alpha but no blur, reduce the contrast of sharp text behind
        // the window. Only accessibility/driver fallback is fully opaque.
        match self {
            Self::Frosted => [0.; 4],
            Self::Clear => neutral.gamma_multiply_u8(132).to_normalized_gamma_f32(),
            Self::Solid => neutral.to_normalized_gamma_f32(),
        }
    }
}

pub(super) fn apply(hwnd: HWND, ctx: &egui::Context, light: bool) -> Surface {
    let animate = animations_enabled();
    ctx.all_styles_mut(|style| style.animation_time = if animate { 0.16 } else { 0. });
    attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, i32::from(!light));
    attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE);
    attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND);
    if !allowed() {
        accent(hwnd, false);
        return Surface::Solid;
    }
    let alpha = enable_alpha(hwnd);
    if accent(hwnd, true) {
        Surface::Frosted
    } else if alpha {
        Surface::Clear
    } else {
        Surface::Solid
    }
}
