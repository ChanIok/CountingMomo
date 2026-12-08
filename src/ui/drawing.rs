use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ROUNDED_RECT, ID2D1DeviceContext,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::core::{PCWSTR, w};
use windows_numerics::Vector2;

use crate::core::AppState;
use crate::core::i18n::{self, Language};
use crate::utils::string::to_utf16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alignment {
    Leading,
    Center,
    Trailing,
}

pub const DEFAULT_FONT: PCWSTR = w!("Microsoft YaHei UI");
pub const ICON_FONT: PCWSTR = w!("Segoe MDL2 Assets");

pub const fn rect_f(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

pub const fn point_f(x: f32, y: f32) -> Vector2 {
    Vector2 { x, y }
}

pub fn fill(target: &ID2D1DeviceContext, rect: D2D_RECT_F, color: D2D1_COLOR_F, radius: f32) {
    if let Ok(brush) = unsafe { target.CreateSolidColorBrush(&color, None) } {
        let rounded = D2D1_ROUNDED_RECT {
            rect,
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { target.FillRoundedRectangle(&rounded, &brush) };
    }
}

pub fn outline(
    target: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    color: D2D1_COLOR_F,
    radius: f32,
    width: f32,
) {
    if let Ok(brush) = unsafe { target.CreateSolidColorBrush(&color, None) } {
        let rounded = D2D1_ROUNDED_RECT {
            rect,
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { target.DrawRoundedRectangle(&rounded, &brush, width, None) };
    }
}

pub fn line(
    target: &ID2D1DeviceContext,
    first: Vector2,
    second: Vector2,
    color: D2D1_COLOR_F,
    width: f32,
) {
    if let Ok(brush) = unsafe { target.CreateSolidColorBrush(&color, None) } {
        unsafe { target.DrawLine(first, second, &brush, width, None) };
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text_impl(
    state: &AppState,
    target: &ID2D1DeviceContext,
    value: &str,
    rect: D2D_RECT_F,
    size: f32,
    color: D2D1_COLOR_F,
    alignment: Alignment,
    font_family: PCWSTR,
    single_line: bool,
    semibold: bool,
) {
    let write = match state.shared_render_resources.borrow().write.clone() {
        Some(w) => w,
        None => return,
    };
    let locale = if i18n::current(state) == Language::ZhCn {
        w!("zh-CN")
    } else {
        w!("en-US")
    };
    let weight = if semibold {
        DWRITE_FONT_WEIGHT_SEMI_BOLD
    } else {
        DWRITE_FONT_WEIGHT_NORMAL
    };
    let Ok(format) = (unsafe {
        write.CreateTextFormat(
            font_family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            locale,
        )
    }) else {
        return;
    };
    let Ok(brush) = (unsafe { target.CreateSolidColorBrush(&color, None) }) else {
        return;
    };

    let dwrite_align = match alignment {
        Alignment::Leading => DWRITE_TEXT_ALIGNMENT_LEADING,
        Alignment::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
        Alignment::Trailing => DWRITE_TEXT_ALIGNMENT_TRAILING,
    };
    let utf16 = to_utf16(value);
    unsafe {
        let _ = format.SetTextAlignment(dwrite_align);
        let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        if single_line {
            let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            let sign = write.CreateEllipsisTrimmingSign(&format).ok();
            let _ = format.SetTrimming(&trimming, sign.as_ref());
        } else {
            let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
        }
        target.DrawText(
            &utf16,
            &format,
            &rect,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

pub fn measure_text_width(
    state: &AppState,
    value: &str,
    size: f32,
    semibold: bool,
    font_family: PCWSTR,
) -> f32 {
    let write = match state.shared_render_resources.borrow().write.clone() {
        Some(w) => w,
        None => return 0.0,
    };
    let locale = if i18n::current(state) == Language::ZhCn {
        w!("zh-CN")
    } else {
        w!("en-US")
    };
    let weight = if semibold {
        DWRITE_FONT_WEIGHT_SEMI_BOLD
    } else {
        DWRITE_FONT_WEIGHT_NORMAL
    };
    let Ok(format) = (unsafe {
        write.CreateTextFormat(
            font_family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            locale,
        )
    }) else {
        return 0.0;
    };
    let _ = unsafe { format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP) };
    let utf16 = to_utf16(value);
    let Ok(layout) = (unsafe { write.CreateTextLayout(&utf16, &format, 4096.0, 128.0) }) else {
        return 0.0;
    };
    let mut metrics = DWRITE_TEXT_METRICS::default();
    if unsafe { layout.GetMetrics(&mut metrics) }.is_ok() {
        metrics.widthIncludingTrailingWhitespace.ceil()
    } else {
        0.0
    }
}

#[allow(clippy::too_many_arguments)]
pub fn text(
    state: &AppState,
    target: &ID2D1DeviceContext,
    value: &str,
    rect: D2D_RECT_F,
    size: f32,
    color: D2D1_COLOR_F,
    alignment: Alignment,
    font_family: PCWSTR,
) {
    draw_text_impl(
        state,
        target,
        value,
        rect,
        size,
        color,
        alignment,
        font_family,
        false,
        false,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn text_semibold(
    state: &AppState,
    target: &ID2D1DeviceContext,
    value: &str,
    rect: D2D_RECT_F,
    size: f32,
    color: D2D1_COLOR_F,
    alignment: Alignment,
    font_family: PCWSTR,
) {
    draw_text_impl(
        state,
        target,
        value,
        rect,
        size,
        color,
        alignment,
        font_family,
        false,
        true,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn text_single_line(
    state: &AppState,
    target: &ID2D1DeviceContext,
    value: &str,
    rect: D2D_RECT_F,
    size: f32,
    color: D2D1_COLOR_F,
    alignment: Alignment,
    font_family: PCWSTR,
) {
    draw_text_impl(
        state,
        target,
        value,
        rect,
        size,
        color,
        alignment,
        font_family,
        true,
        false,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn text_single_line_semibold(
    state: &AppState,
    target: &ID2D1DeviceContext,
    value: &str,
    rect: D2D_RECT_F,
    size: f32,
    color: D2D1_COLOR_F,
    alignment: Alignment,
    font_family: PCWSTR,
) {
    draw_text_impl(
        state,
        target,
        value,
        rect,
        size,
        color,
        alignment,
        font_family,
        true,
        true,
    );
}
