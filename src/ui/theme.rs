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

use crate::core::{AppState, Error, arg, error, error_with, with_detail};

#[derive(Debug, Clone, Copy, Default)]
pub struct Palette {
    pub dark: bool,
    pub high_contrast: bool,
    pub transparency: bool,
    pub background: D2D1_COLOR_F,
    pub card: D2D1_COLOR_F,
    pub text: D2D1_COLOR_F,
    pub muted: D2D1_COLOR_F,
    pub line: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    pub accent_hover: D2D1_COLOR_F,
    pub accent_pressed: D2D1_COLOR_F,
    pub accent_text: D2D1_COLOR_F,
    pub secondary: D2D1_COLOR_F,
    pub secondary_hover: D2D1_COLOR_F,
    pub secondary_pressed: D2D1_COLOR_F,
    pub secondary_border: D2D1_COLOR_F,
    pub secondary_text: D2D1_COLOR_F,
    pub soft: D2D1_COLOR_F,
    pub soft_hover: D2D1_COLOR_F,
    pub soft_pressed: D2D1_COLOR_F,
    pub track: D2D1_COLOR_F,
    pub selected_fill: D2D1_COLOR_F,
    pub selected_border: D2D1_COLOR_F,
    pub scrollbar: D2D1_COLOR_F,
    pub danger: D2D1_COLOR_F,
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

const fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

const fn rgb_hex(hex: u32) -> D2D1_COLOR_F {
    let r = ((hex >> 16) & 0xFF) as f32 / 255.0;
    let g = ((hex >> 8) & 0xFF) as f32 / 255.0;
    let b = (hex & 0xFF) as f32 / 255.0;
    rgba(r, g, b, 1.0)
}

fn blend(base: D2D1_COLOR_F, tint: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    rgba(
        base.r + (tint.r - base.r) * t,
        base.g + (tint.g - base.g) * t,
        base.b + (tint.b - base.b) * t,
        1.0,
    )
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
    let settings = UISettings::new()
        .map_err(|err| with_detail(error("error.theme.initialize_failed"), err.message()))?;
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
        .ok_or_else(|| error("error.theme.watch_failed"))?;
    let handler = TypedEventHandler::new(move |_, _| {
        let guard = cb_target.lock().unwrap();
        if guard.hwnd != 0 {
            let hwnd = HWND(guard.hwnd as *mut c_void);
            let _ = unsafe { PostMessageW(Some(hwnd), guard.message, WPARAM(0), LPARAM(0)) };
        }
        Ok(())
    });
    let token = settings
        .ColorValuesChanged(&handler)
        .map_err(|err| with_detail(error("error.theme.watch_failed"), err.message()))?;

    {
        let mut theme = state.theme.borrow_mut();
        theme.changed = Some(token);
        theme.notification = Some(notification);
    }

    if unsafe { PostMessageW(Some(target), message, WPARAM(0), LPARAM(0)) }.is_err() {
        let code = unsafe { GetLastError().0 };
        shutdown(state);
        return Err(error_with("error.theme.notify_failed", vec![arg(code)]));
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
        transparency: !high_contrast && personalize_dword(w!("EnableTransparency"), 1) != 0,
        background: rgb_hex(if dark { 0x191919 } else { 0xEFEFEF }),
        card: rgb_hex(if dark { 0x272727 } else { 0xFFFFFF }),
        text: rgb_hex(if dark { 0xECECEC } else { 0x1B1B1B }),
        muted: rgb_hex(if dark { 0x9D9D9D } else { 0x6B6B6B }),
        line: rgb_hex(if dark { 0x3D3D3D } else { 0xE5E5E5 }),
        secondary: rgb_hex(if dark { 0x373737 } else { 0xFFFFFF }),
        secondary_hover: rgb_hex(if dark { 0x3F3F3F } else { 0xF7F7F7 }),
        secondary_pressed: rgb_hex(if dark { 0x323232 } else { 0xEEEEEE }),
        secondary_border: rgb_hex(if dark { 0x606060 } else { 0xD1D1D1 }),
        secondary_text: rgb_hex(if dark { 0xECECEC } else { 0x1B1B1B }),
        soft: rgb_hex(if dark { 0x313131 } else { 0xF2F2F2 }),
        soft_hover: if dark {
            rgba(1.0, 1.0, 1.0, 0.08)
        } else {
            rgba(0.0, 0.0, 0.0, 0.05)
        },
        soft_pressed: if dark {
            rgba(1.0, 1.0, 1.0, 0.12)
        } else {
            rgba(0.0, 0.0, 0.0, 0.09)
        },
        track: rgb_hex(if dark { 0x1E1E1E } else { 0xF2F2F2 }),
        scrollbar: if dark {
            rgba(1.0, 1.0, 1.0, 0.28)
        } else {
            rgba(0.0, 0.0, 0.0, 0.24)
        },
        danger: rgb_hex(if dark { 0xF85149 } else { 0xC72E0F }),
        ..Default::default()
    };

    if high_contrast {
        result.background = from_colorref(unsafe { GetSysColor(COLOR_WINDOW) });
        result.card = result.background;
        result.text = from_colorref(unsafe { GetSysColor(COLOR_WINDOWTEXT) });
        result.muted = result.text;
        result.line = result.text;
        result.accent = from_colorref(unsafe { GetSysColor(COLOR_HIGHLIGHT) });
        result.accent_hover = result.accent;
        result.accent_pressed = result.accent;
        result.accent_text = from_colorref(unsafe { GetSysColor(COLOR_HIGHLIGHTTEXT) });
        result.secondary = from_colorref(unsafe { GetSysColor(COLOR_BTNFACE) });
        result.secondary_hover = result.secondary;
        result.secondary_pressed = result.secondary;
        result.secondary_border = from_colorref(unsafe { GetSysColor(COLOR_BTNTEXT) });
        result.secondary_text = result.secondary_border;
        result.soft = from_colorref(unsafe { GetSysColor(COLOR_BTNFACE) });
        result.soft_hover = result.soft;
        result.soft_pressed = result.soft;
        result.track = result.soft;
        result.selected_fill = result.soft;
        result.selected_border = result.accent;
        result.scrollbar = result.text;
        result.danger = result.text;
    } else {
        let settings = state
            .theme
            .borrow()
            .settings
            .clone()
            .ok_or_else(|| error("error.theme.read_failed"))?;
        apply_accent(&mut result, &settings)
            .map_err(|err| with_detail(error("error.theme.read_failed"), err.message()))?;
        result.selected_fill = blend(
            result.secondary,
            result.accent,
            if dark { 0.14 } else { 0.06 },
        );
        result.selected_border = blend(
            result.secondary_border,
            result.accent,
            if dark { 0.48 } else { 0.42 },
        );
    }

    state.theme.borrow_mut().colors = result;
    Ok(())
}

pub fn resolve(state: &AppState) -> Palette {
    state.theme.borrow().colors
}
