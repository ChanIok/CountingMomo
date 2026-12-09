use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{Arc, Mutex};

use windows::Foundation::TypedEventHandler;
use windows::UI::ViewManagement::{UIColorType, UISettings};
use windows::Win32::Foundation::{GetLastError, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Gdi::{
    COLOR_BTNFACE, COLOR_BTNTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW,
    COLOR_WINDOWTEXT, GetSysColor,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::{
    PostMessageW, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::{PCWSTR, w};

use crate::core::{AppState, Error, error, with_detail};

/// Corner radii for app-drawn surfaces, in DIPs.
pub mod radius {
    pub const SURFACE: f32 = 6.0;
    pub const CONTAINER: f32 = 6.0;
    pub const CONTROL: f32 = 4.0;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Palette {
    pub dark: bool,
    pub high_contrast: bool,
    pub canvas: D2D1_COLOR_F,
    pub island: D2D1_COLOR_F,
    pub sub: D2D1_COLOR_F,
    pub tab_active: D2D1_COLOR_F,
    pub segment_selected: D2D1_COLOR_F,
    pub hover_island: D2D1_COLOR_F,
    pub hover_canvas: D2D1_COLOR_F,
    pub pressed: D2D1_COLOR_F,
    pub text: D2D1_COLOR_F,
    pub muted: D2D1_COLOR_F,
    pub subtle: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    pub accent_hover: D2D1_COLOR_F,
    pub accent_pressed: D2D1_COLOR_F,
    pub accent_text: D2D1_COLOR_F,
    pub warn_bg: D2D1_COLOR_F,
    pub warn_fg: D2D1_COLOR_F,
    pub danger_bg: D2D1_COLOR_F,
    pub danger_fg: D2D1_COLOR_F,
    pub close_hover: D2D1_COLOR_F,
    pub close_pressed: D2D1_COLOR_F,
    pub scrollbar: D2D1_COLOR_F,
}

struct NotificationTarget {
    hwnd: isize,
    message: u32,
}

#[derive(Default)]
pub struct State {
    settings: Option<UISettings>,
    notification: Option<Arc<Mutex<NotificationTarget>>>,
    changed: Option<i64>,
    pub colors: Palette,
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(notification) = self.notification.take() {
            notification
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .hwnd = 0;
        }
        if let (Some(token), Some(settings)) = (self.changed.take(), self.settings.as_ref()) {
            let _ = settings.RemoveColorValuesChanged(token);
        }
    }
}

const fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

const fn rgb_hex(hex: u32) -> D2D1_COLOR_F {
    let r = ((hex >> 16) & 0xFF) as f32 / 255.0;
    let g = ((hex >> 8) & 0xFF) as f32 / 255.0;
    let b = (hex & 0xFF) as f32 / 255.0;
    rgba(r, g, b, 1.0)
}

fn from_colorref(value: u32) -> D2D1_COLOR_F {
    let r = (value & 0xFF) as f32 / 255.0;
    let g = ((value >> 8) & 0xFF) as f32 / 255.0;
    let b = ((value >> 16) & 0xFF) as f32 / 255.0;
    rgba(r, g, b, 1.0)
}

fn personalize_dword(key: PCWSTR, default_value: u32) -> u32 {
    let mut size = size_of::<u32>() as u32;
    let mut value = default_value;
    let _ = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            key,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    value
}

fn luminance(value: D2D1_COLOR_F) -> f64 {
    let linear = |channel: f32| -> f64 {
        let c = channel as f64;
        if channel <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(value.r) + 0.7152 * linear(value.g) + 0.0722 * linear(value.b)
}

fn contrast(first: D2D1_COLOR_F, second: D2D1_COLOR_F) -> f64 {
    let l1 = luminance(first);
    let l2 = luminance(second);
    (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
}

fn apply_accent(colors: &mut Palette, settings: &UISettings) -> windows::core::Result<()> {
    const TYPES: [UIColorType; 7] = [
        UIColorType::AccentDark3,
        UIColorType::AccentDark2,
        UIColorType::AccentDark1,
        UIColorType::Accent,
        UIColorType::AccentLight1,
        UIColorType::AccentLight2,
        UIColorType::AccentLight3,
    ];
    let mut shades = [D2D1_COLOR_F::default(); 7];
    for (slot, color_type) in shades.iter_mut().zip(TYPES) {
        let value = settings.GetColorValue(color_type)?;
        *slot = rgba(
            value.R as f32 / 255.0,
            value.G as f32 / 255.0,
            value.B as f32 / 255.0,
            1.0,
        );
    }

    let mut base: usize = if colors.dark { 5 } else { 2 };
    colors.accent = shades[base];
    let black = rgb_hex(0x000000);
    let white = rgb_hex(0xFFFFFF);
    colors.accent_text = if contrast(colors.accent, black) >= contrast(colors.accent, white) {
        black
    } else {
        white
    };
    while !colors.dark && base > 0 && contrast(shades[base], colors.accent_text) < 4.5 {
        base -= 1;
        colors.accent = shades[base];
    }
    colors.accent_hover = rgba(1.0, 1.0, 1.0, 0.10);
    colors.accent_pressed = rgba(0.0, 0.0, 0.0, 0.16);
    Ok(())
}

pub fn initialize(state: &AppState) -> Result<(), Error> {
    let settings = UISettings::new().map_err(|err| {
        with_detail(
            error("error.unexpected"),
            format!("UISettings::new: {}", err.message()),
        )
    })?;
    state.theme.borrow_mut().settings = Some(settings);
    refresh(state)
}

pub fn watch(state: &AppState, target: HWND, message: u32) -> Result<(), Error> {
    let notification = Arc::new(Mutex::new(NotificationTarget {
        hwnd: target.0 as isize,
        message,
    }));
    let cb_target = notification.clone();
    let settings = state
        .theme
        .borrow()
        .settings
        .clone()
        .ok_or_else(|| with_detail(error("error.unexpected"), "theme settings missing"))?;
    let handler = TypedEventHandler::new(move |_, _| {
        let guard = cb_target.lock().unwrap();
        if guard.hwnd != 0 {
            let hwnd = HWND(guard.hwnd as *mut c_void);
            let _ = unsafe { PostMessageW(Some(hwnd), guard.message, WPARAM(0), LPARAM(0)) };
        }
        Ok(())
    });
    let token = settings.ColorValuesChanged(&handler).map_err(|err| {
        with_detail(
            error("error.unexpected"),
            format!("ColorValuesChanged: {}", err.message()),
        )
    })?;

    {
        let mut theme = state.theme.borrow_mut();
        theme.changed = Some(token);
        theme.notification = Some(notification);
    }

    if unsafe { PostMessageW(Some(target), message, WPARAM(0), LPARAM(0)) }.is_err() {
        let code = unsafe { GetLastError().0 };
        shutdown(state);
        return Err(with_detail(
            error("error.unexpected"),
            format!("theme PostMessageW: {code}"),
        ));
    }
    Ok(())
}

pub fn shutdown(state: &AppState) {
    let (token, settings) = {
        let mut theme = state.theme.borrow_mut();
        if let Some(notification) = &theme.notification {
            notification.lock().unwrap().hwnd = 0;
        }
        theme.notification = None;
        (theme.changed.take(), theme.settings.clone())
    };
    if let (Some(token), Some(settings)) = (token, settings) {
        let _ = settings.RemoveColorValuesChanged(token);
    }
}

pub fn refresh(state: &AppState) -> Result<(), Error> {
    let mode = state.settings.borrow().values.theme.clone();
    let dark =
        mode == "dark" || (mode == "system" && personalize_dword(w!("AppsUseLightTheme"), 1) == 0);

    let mut hc = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            size_of::<HIGHCONTRASTW>() as u32,
            Some(&mut hc as *mut HIGHCONTRASTW as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    let high_contrast = (hc.dwFlags & HCF_HIGHCONTRASTON).0 != 0;

    let mut result = Palette {
        dark,
        high_contrast,
        canvas: rgb_hex(if dark { 0x111316 } else { 0xF1F2F5 }),
        island: rgb_hex(if dark { 0x181B20 } else { 0xFFFFFF }),
        sub: rgb_hex(if dark { 0x1F232A } else { 0xF4F5F8 }),
        tab_active: rgb_hex(if dark { 0x262B34 } else { 0xECEEF3 }),
        segment_selected: rgb_hex(if dark { 0x353C48 } else { 0xFFFFFF }),
        hover_island: rgb_hex(if dark { 0x22262E } else { 0xF3F4F7 }),
        hover_canvas: if dark {
            rgba(1.0, 1.0, 1.0, 0.07)
        } else {
            rgba(0.0, 0.0, 0.0, 0.05)
        },
        pressed: if dark {
            rgba(1.0, 1.0, 1.0, 0.12)
        } else {
            rgba(0.0, 0.0, 0.0, 0.09)
        },
        text: rgb_hex(if dark { 0xF3F4F6 } else { 0x111317 }),
        muted: rgb_hex(if dark { 0x9CA3AF } else { 0x6B7280 }),
        subtle: rgb_hex(if dark { 0x6B7280 } else { 0x9CA3AF }),
        warn_bg: if dark {
            rgba(245.0 / 255.0, 158.0 / 255.0, 11.0 / 255.0, 0.14)
        } else {
            rgb_hex(0xFEF5E7)
        },
        warn_fg: rgb_hex(if dark { 0xFBBF24 } else { 0x9A5B00 }),
        danger_bg: if dark {
            rgba(248.0 / 255.0, 113.0 / 255.0, 113.0 / 255.0, 0.14)
        } else {
            rgb_hex(0xFDECEC)
        },
        danger_fg: rgb_hex(if dark { 0xF87171 } else { 0xB42318 }),
        close_hover: rgb_hex(0xC42B1C),
        close_pressed: rgb_hex(0xA62417),
        scrollbar: if dark {
            rgba(1.0, 1.0, 1.0, 0.24)
        } else {
            rgba(0.0, 0.0, 0.0, 0.20)
        },
        ..Default::default()
    };

    if high_contrast {
        result.canvas = from_colorref(unsafe { GetSysColor(COLOR_WINDOW) });
        result.island = result.canvas;
        result.sub = from_colorref(unsafe { GetSysColor(COLOR_BTNFACE) });
        result.tab_active = from_colorref(unsafe { GetSysColor(COLOR_HIGHLIGHT) });
        result.segment_selected = result.tab_active;
        result.hover_island = result.sub;
        result.hover_canvas = result.sub;
        result.pressed = result.sub;
        result.text = from_colorref(unsafe { GetSysColor(COLOR_WINDOWTEXT) });
        result.muted = result.text;
        result.subtle = result.text;
        result.accent = from_colorref(unsafe { GetSysColor(COLOR_HIGHLIGHT) });
        result.accent_hover = result.accent;
        result.accent_pressed = result.accent;
        result.accent_text = from_colorref(unsafe { GetSysColor(COLOR_HIGHLIGHTTEXT) });
        result.warn_bg = result.sub;
        result.warn_fg = from_colorref(unsafe { GetSysColor(COLOR_BTNTEXT) });
        result.danger_bg = result.sub;
        result.danger_fg = result.text;
        result.close_hover = result.accent;
        result.close_pressed = result.accent;
        result.scrollbar = result.text;
    } else {
        let settings = state
            .theme
            .borrow()
            .settings
            .clone()
            .ok_or_else(|| with_detail(error("error.unexpected"), "theme settings missing"))?;
        apply_accent(&mut result, &settings).map_err(|err| {
            with_detail(
                error("error.unexpected"),
                format!("apply_accent: {}", err.message()),
            )
        })?;
    }

    state.theme.borrow_mut().colors = result;
    Ok(())
}

pub fn resolve(state: &AppState) -> Palette {
    state.theme.borrow().colors
}
