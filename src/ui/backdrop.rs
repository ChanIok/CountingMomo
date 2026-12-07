use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Dwm::{
    DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE, DWMSBT_MAINWINDOW, DWMSBT_NONE,
    DWMSBT_TRANSIENTWINDOW, DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DWMWCP_ROUNDSMALL, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::UI::Controls::{
    MARGINS, SetWindowThemeAttribute, WTA_NONCLIENT, WTA_OPTIONS, WTNCA_NODRAWCAPTION,
    WTNCA_NODRAWICON,
};
use windows::core::BOOL;

use crate::ui::theme::Palette;

fn color_ref(color: D2D1_COLOR_F) -> u32 {
    let r = (color.r * 255.0).round().clamp(0.0, 255.0) as u32;
    let g = (color.g * 255.0).round().clamp(0.0, 255.0) as u32;
    let b = (color.b * 255.0).round().clamp(0.0, 255.0) as u32;
    r | (g << 8) | (b << 16)
}

pub fn apply(hwnd: HWND, colors: &Palette, transient: bool) -> bool {
    let dark = BOOL(if colors.dark && !colors.high_contrast {
        1
    } else {
        0
    });
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const BOOL as *const c_void,
            size_of::<BOOL>() as u32,
        )
    };

    let corner: DWM_WINDOW_CORNER_PREFERENCE = if transient {
        DWMWCP_ROUNDSMALL
    } else {
        DWMWCP_ROUND
    };
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const c_void,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        )
    };

    let mut material: DWM_SYSTEMBACKDROP_TYPE = if colors.transparency {
        if transient {
            DWMSBT_TRANSIENTWINDOW
        } else {
            DWMSBT_MAINWINDOW
        }
    } else {
        DWMSBT_NONE
    };

    let mut enabled = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &material as *const _ as *const c_void,
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        )
    }
    .is_ok()
        && material != DWMSBT_NONE;

    let margins = if enabled {
        MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        }
    } else {
        MARGINS::default()
    };

    if unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) }.is_err() {
        if enabled {
            material = DWMSBT_NONE;
            let _ = unsafe {
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    &material as *const _ as *const c_void,
                    size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
                )
            };
        }
        enabled = false;
    }

    if !transient {
        let hidden = WTNCA_NODRAWCAPTION | WTNCA_NODRAWICON;
        let options = WTA_OPTIONS {
            dwFlags: hidden,
            dwMask: hidden,
        };
        let _ = unsafe {
            SetWindowThemeAttribute(
                hwnd,
                WTA_NONCLIENT,
                &options as *const WTA_OPTIONS as *const c_void,
                size_of::<WTA_OPTIONS>() as u32,
            )
        };

        let solid = !enabled && !colors.high_contrast;
        let caption = if solid {
            color_ref(colors.background)
        } else {
            DWMWA_COLOR_DEFAULT
        };
        let text = if solid {
            color_ref(colors.text)
        } else {
            DWMWA_COLOR_DEFAULT
        };
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR,
                &caption as *const u32 as *const c_void,
                size_of::<u32>() as u32,
            )
        };
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_TEXT_COLOR,
                &text as *const u32 as *const c_void,
                size_of::<u32>() as u32,
            )
        };
    }

    enabled
}
