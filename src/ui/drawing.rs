use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::OnceLock;

use windows::Win32::Foundation::E_OUTOFMEMORY;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
    D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_ROUNDED_RECT, D2D1_SVG_PAINT_TYPE_COLOR,
    ID2D1DeviceContext, ID2D1DeviceContext5,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
    DWRITE_TEXT_RANGE, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP, IDWriteFactory, IDWriteTextFormat,
    IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{Interface, PCWSTR, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::core::AppState;
use crate::core::i18n::{self, Language};
use crate::utils::string::to_utf16;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Alignment {
    #[default]
    Leading,
    Center,
    Trailing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    Normal,
    SemiBold,
}

pub const DEFAULT_FONT: PCWSTR = w!("Microsoft YaHei UI");

const APP_ICON_ICO: &[u8] =
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/resources/ui/app.ico"));

struct DecodedIcon {
    width: u32,
    height: u32,
    pbgra: Vec<u8>,
}

static APP_ICON_PIXELS: OnceLock<Option<DecodedIcon>> = OnceLock::new();

fn load_app_icon_pixels() -> Option<&'static DecodedIcon> {
    APP_ICON_PIXELS
        .get_or_init(|| unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let stream = factory.CreateStream().ok()?;
            stream.InitializeFromMemory(APP_ICON_ICO).ok()?;
            let decoder = factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .ok()?;
            let frame_count = decoder.GetFrameCount().ok()?;
            // Pick the largest icon frame for clean downsampling at every DPI.
            let mut best_idx = 0u32;
            let mut best_area = 0u64;
            for idx in 0..frame_count {
                if let Ok(frame) = decoder.GetFrame(idx) {
                    let mut w = 0u32;
                    let mut h = 0u32;
                    if frame.GetSize(&mut w, &mut h).is_ok() {
                        let area = u64::from(w) * u64::from(h);
                        if area > best_area {
                            best_area = area;
                            best_idx = idx;
                        }
                    }
                }
            }
            let frame = decoder.GetFrame(best_idx).ok()?;
            let converter = factory.CreateFormatConverter().ok()?;
            converter
                .Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;
            let mut width = 0u32;
            let mut height = 0u32;
            converter.GetSize(&mut width, &mut height).ok()?;
            if width == 0 || height == 0 {
                return None;
            }
            let stride = width * 4;
            let mut pbgra = vec![0u8; (stride as usize) * (height as usize)];
            converter
                .CopyPixels(std::ptr::null(), stride, &mut pbgra)
                .ok()?;
            Some(DecodedIcon {
                width,
                height,
                pbgra,
            })
        })
        .as_ref()
}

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

pub fn app_icon(target: &ID2D1DeviceContext, rect: D2D_RECT_F) {
    let Some(icon) = load_app_icon_pixels() else {
        return;
    };
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        colorContext: ManuallyDrop::new(None),
    };
    let size = D2D_SIZE_U {
        width: icon.width,
        height: icon.height,
    };
    let Ok(bitmap) = (unsafe {
        target.CreateBitmap(
            size,
            Some(icon.pbgra.as_ptr() as *const c_void),
            icon.width * 4,
            &props,
        )
    }) else {
        return;
    };
    unsafe {
        target.DrawBitmap(
            &bitmap,
            Some(&rect),
            1.0,
            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
            None,
            None,
        );
    }
}

pub fn minimize_glyph(target: &ID2D1DeviceContext, rect: D2D_RECT_F, color: D2D1_COLOR_F, px: f32) {
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    let half = 5.0;
    line(
        target,
        point_f(cx - half, cy),
        point_f(cx + half, cy),
        color,
        px.max(1.0),
    );
}

pub fn close_glyph(target: &ID2D1DeviceContext, rect: D2D_RECT_F, color: D2D1_COLOR_F, px: f32) {
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    let half = 4.5;
    let w = px.max(1.1);
    line(
        target,
        point_f(cx - half, cy - half),
        point_f(cx + half, cy + half),
        color,
        w,
    );
    line(
        target,
        point_f(cx + half, cy - half),
        point_f(cx - half, cy + half),
        color,
        w,
    );
}

pub fn lucide_glyph(
    target: &ID2D1DeviceContext,
    svg: &[u8],
    center: Vector2,
    size: f32,
    color: D2D1_COLOR_F,
) -> windows::core::Result<()> {
    const VIEWBOX_SIZE: f32 = 24.0;
    let target: ID2D1DeviceContext5 = target.cast()?;
    unsafe {
        let stream = SHCreateMemStream(Some(svg))
            .ok_or_else(|| windows::core::Error::from_hresult(E_OUTOFMEMORY))?;
        let document = target.CreateSvgDocument(
            &stream,
            D2D_SIZE_F {
                width: VIEWBOX_SIZE,
                height: VIEWBOX_SIZE,
            },
        )?;
        let stroke =
            document.CreatePaint(D2D1_SVG_PAINT_TYPE_COLOR, Some(&color), PCWSTR::null())?;
        document
            .GetRoot()?
            .SetAttributeValue(w!("stroke"), &stroke)?;

        // Compose with the surface origin so the glyph stays in this button's draw region.
        let mut origin = Matrix3x2::default();
        target.GetTransform(&mut origin);
        let scale = size / VIEWBOX_SIZE;
        let transform = Matrix3x2::scale(scale, scale)
            * Matrix3x2::translation(center.x - size * 0.5, center.y - size * 0.5)
            * origin;
        target.SetTransform(&transform);
        target.DrawSvgDocument(&document);
        target.SetTransform(&origin);
    }
    Ok(())
}

pub fn chevron_glyph(target: &ID2D1DeviceContext, rect: D2D_RECT_F, color: D2D1_COLOR_F, px: f32) {
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    let w = px.max(1.15);
    line(
        target,
        point_f(cx - 2.0, cy - 3.5),
        point_f(cx + 2.0, cy),
        color,
        w,
    );
    line(
        target,
        point_f(cx + 2.0, cy),
        point_f(cx - 2.0, cy + 3.5),
        color,
        w,
    );
}

fn text_format(
    state: &AppState,
    write: &IDWriteFactory,
    font_family: PCWSTR,
    size: f32,
    weight: Weight,
) -> windows::core::Result<IDWriteTextFormat> {
    let locale = if i18n::current(state) == Language::ZhCn {
        w!("zh-CN")
    } else {
        w!("en-US")
    };
    let dwrite_weight = match weight {
        Weight::Normal => DWRITE_FONT_WEIGHT_NORMAL,
        Weight::SemiBold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
    };
    unsafe {
        write.CreateTextFormat(
            font_family,
            None,
            dwrite_weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            locale,
        )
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
    weight: Weight,
    tabular: bool,
) {
    let Some(write) = state.shared_render_resources.borrow().write.clone() else {
        return;
    };
    let Ok(format) = text_format(state, &write, font_family, size, weight) else {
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
        let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        let sign = write.CreateEllipsisTrimmingSign(&format).ok();
        let _ = format.SetTrimming(&trimming, sign.as_ref());

        if tabular {
            let max_w = (rect.right - rect.left).max(1.0);
            let max_h = (rect.bottom - rect.top).max(1.0);
            if let Ok(layout) = write.CreateTextLayout(&utf16, &format, max_w, max_h) {
                if let Ok(typography) = write.CreateTypography() {
                    let _ = typography.AddFontFeature(DWRITE_FONT_FEATURE {
                        nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                        parameter: 1,
                    });
                    let _ = layout.SetTypography(
                        &typography,
                        DWRITE_TEXT_RANGE {
                            startPosition: 0,
                            length: utf16.len() as u32,
                        },
                    );
                }
                target.DrawTextLayout(
                    point_f(rect.left, rect.top),
                    &layout,
                    &brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
                return;
            }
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

pub fn wrapped_text_layout(
    state: &AppState,
    value: &str,
    width: f32,
    size: f32,
) -> Option<(IDWriteTextLayout, f32)> {
    let (layout, metrics) = measure_text(state, value, size, Some(width))?;
    Some((layout, metrics.height))
}

pub fn single_line_width(state: &AppState, value: &str, size: f32) -> Option<f32> {
    let (_, metrics) = measure_text(state, value, size, None)?;
    Some(metrics.widthIncludingTrailingWhitespace.ceil())
}

pub fn single_line_height(state: &AppState, size: f32) -> Option<f32> {
    let (_, metrics) = measure_text(state, "Ag", size, None)?;
    Some(metrics.height.ceil())
}

fn measure_text(
    state: &AppState,
    value: &str,
    size: f32,
    wrap_width: Option<f32>,
) -> Option<(IDWriteTextLayout, DWRITE_TEXT_METRICS)> {
    let write = state.shared_render_resources.borrow().write.clone()?;
    let format = text_format(state, &write, DEFAULT_FONT, size, Weight::Normal).ok()?;
    let mut metrics = DWRITE_TEXT_METRICS::default();
    let wrapping = if wrap_width.is_some() {
        DWRITE_WORD_WRAPPING_WRAP
    } else {
        DWRITE_WORD_WRAPPING_NO_WRAP
    };
    unsafe {
        format.SetWordWrapping(wrapping).ok()?;
        let layout = write
            .CreateTextLayout(&to_utf16(value), &format, wrap_width.unwrap_or(0.0), 0.0)
            .ok()?;
        layout.GetMetrics(&mut metrics).ok()?;
        Some((layout, metrics))
    }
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
        Weight::Normal,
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
        Weight::SemiBold,
        false,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn text_tabular(
    state: &AppState,
    target: &ID2D1DeviceContext,
    value: &str,
    rect: D2D_RECT_F,
    size: f32,
    color: D2D1_COLOR_F,
    alignment: Alignment,
    weight: Weight,
) {
    draw_text_impl(
        state,
        target,
        value,
        rect,
        size,
        color,
        alignment,
        DEFAULT_FONT,
        weight,
        true,
    );
}
