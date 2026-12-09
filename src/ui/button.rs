use std::mem::size_of;

use windows::Win32::Foundation::{HWND, LPARAM, POINT};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::DirectComposition::IDCompositionVisual2;
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT,
    TrackMouseEvent, VK_LBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WindowFromPoint,
};
use windows_numerics::Vector2;

use crate::core::{AppState, Error, error, with_detail};
use crate::features::scan::ScanMode;
use crate::ui::composition::{self, Layer, Node};
use crate::ui::drawing::{self, Alignment, DEFAULT_FONT, point_f, rect_f};
use crate::ui::theme::{self, Palette, radius};

// 图标取自 Lucide（https://github.com/lucide-icons/lucide，commit e284334），ISC 许可，
// 版权归 Lucide Icons and Contributors；arrow-left 与 external-link 源自 Feather，MIT 许可，
// 版权归 Cole Bemis。许可全文见 https://github.com/lucide-icons/lucide/blob/main/LICENSE。
const SETTINGS_ICON: &[u8] = include_bytes!("../../resources/ui/lucide/settings.svg");
const BACK_ICON: &[u8] = include_bytes!("../../resources/ui/lucide/arrow-left.svg");
const EXTERNAL_ICON: &[u8] = include_bytes!("../../resources/ui/lucide/external-link.svg");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeChoice {
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Action {
    #[default]
    None,
    Primary,
    Secondary,
    Settings,
    Back,
    Details,
    Diagnostic,
    Save,
    SetTheme(ThemeChoice),
    Website,
    Repository,
    ReportIssue,
    Language,
    Copy,
    View,
    StopKey,
    DebugDiagnostics,
    RefreshCatalog,
    OpenReleases,
    Minimize,
    Close,
    SelectMode(ScanMode),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Style {
    Primary,
    Secondary,
    NavItem,
    SegmentItem,
    TitleUpdate,
    Close,
    WarningLink,
    #[default]
    Ghost,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Glyph {
    #[default]
    None,
    Settings,
    Minimize,
    Close,
    Back,
    External,
    Chevron,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Accessory {
    #[default]
    None,
    Switch(bool),
}

#[derive(Debug, Clone, Default)]
pub struct Spec {
    pub action: Action,
    pub label: String,
    pub accessory: Accessory,
    pub bounds: D2D_RECT_F,
    pub clip: D2D_RECT_F,
    pub style: Style,
    pub glyph: Glyph,
    pub align: Alignment,
    pub on_canvas: bool,
    pub enabled: bool,
    pub focused: bool,
    pub selected: bool,
    pub accent_text: bool,
    pub danger_text: bool,
    pub subtle_text: bool,
}

#[derive(Default)]
pub struct Button {
    pub spec: Spec,
    pub root: Node,
    pub base: Layer,
    pub hover: Layer,
    pub pressed: Layer,
    pub ink: Layer,
    pub dpi: u32,
}

#[derive(Default)]
pub struct State {
    pub buttons: Vec<Button>,
    pub hovered: Action,
    pub pressed: Action,
}

/// Deferred capture action so callers can execute `SetCapture` / `ReleaseCapture`
/// after dropping any `RefCell` borrows on window state (avoiding reentrant borrow panics).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureOp {
    None,
    Capture,
    Release,
}

pub struct PointerResult {
    pub action: Action,
    pub capture: CaptureOp,
}

fn same_rect(a: D2D_RECT_F, b: D2D_RECT_F) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

fn contains(rect: D2D_RECT_F, point: Vector2) -> bool {
    point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom
}

fn hit(state: &State, point: Vector2) -> Action {
    for btn in &state.buttons {
        if btn.spec.enabled && contains(btn.spec.bounds, point) && contains(btn.spec.clip, point) {
            return btn.spec.action;
        }
    }
    Action::None
}

fn mark_release_press(state: &mut State, hwnd: HWND) -> CaptureOp {
    let pressed = std::mem::replace(&mut state.pressed, Action::None);
    if pressed != Action::None && unsafe { GetCapture() } == hwnd {
        CaptureOp::Release
    } else {
        CaptureOp::None
    }
}

pub fn apply_capture_op(hwnd: HWND, op: CaptureOp) -> bool {
    match op {
        CaptureOp::None => true,
        CaptureOp::Release => {
            if unsafe { GetCapture() } == hwnd {
                let _ = unsafe { ReleaseCapture() };
            }
            true
        }
        CaptureOp::Capture => {
            unsafe { SetCapture(hwnd) };
            unsafe { GetCapture() == hwnd }
        }
    }
}

pub fn animate(app: &AppState, state: &mut State) -> Result<(), Error> {
    let high_contrast = theme::resolve(app).high_contrast;
    for btn in &mut state.buttons {
        let hovered = btn.spec.enabled && state.hovered == btn.spec.action;
        let pressed = hovered && state.pressed == btn.spec.action;

        let hover_dur = if btn.spec.enabled {
            if hovered { 0.10 } else { 0.14 }
        } else {
            0.0
        };
        composition::opacity(
            app,
            &mut btn.hover.node,
            if hovered { 1.0 } else { 0.0 },
            hover_dur,
        )?;

        let press_dur = if pressed || !btn.spec.enabled {
            0.0
        } else {
            0.08
        };
        composition::opacity(
            app,
            &mut btn.pressed.node,
            if pressed { 1.0 } else { 0.0 },
            press_dur,
        )?;

        let soften_ink = pressed
            && matches!(
                btn.spec.style,
                Style::Primary | Style::TitleUpdate | Style::Secondary
            )
            && !high_contrast;
        let ink_opacity = if soften_ink { 0.85 } else { 1.0 };
        let ink_dur = if soften_ink || !btn.spec.enabled || high_contrast {
            0.0
        } else {
            0.08
        };
        composition::opacity(app, &mut btn.ink.node, ink_opacity, ink_dur)?;
    }
    Ok(())
}

const EXTERNAL_ICON_SIZE: f32 = 14.0;
const EXTERNAL_LINK_GAP: f32 = 6.0;
const EXTERNAL_LINK_PAD: f32 = 8.0;
const TEXT_BUTTON_PAD: f32 = 10.0;

fn label_font_size(style: Style) -> f32 {
    match style {
        Style::Primary | Style::NavItem => 13.0,
        Style::TitleUpdate | Style::SegmentItem | Style::WarningLink => 11.5,
        Style::Secondary | Style::Ghost => 12.5,
        Style::Close => 12.0,
    }
}

pub fn text_button_width(app: &AppState, label: &str, style: Style) -> f32 {
    drawing::single_line_width(app, label, label_font_size(style)).unwrap_or_default()
        + 2.0 * TEXT_BUTTON_PAD
}

fn external_font_size(style: Style) -> f32 {
    if style == Style::WarningLink {
        11.5
    } else {
        12.0
    }
}

fn external_label_width(app: &AppState, label: &str, style: Style) -> f32 {
    drawing::single_line_width(app, label, external_font_size(style)).unwrap_or_default()
}

pub fn external_link_width(app: &AppState, label: &str, style: Style) -> f32 {
    external_label_width(app, label, style)
        + EXTERNAL_LINK_GAP
        + EXTERNAL_ICON_SIZE
        + 2.0 * EXTERNAL_LINK_PAD
}

fn paint_button(app: &AppState, btn: &mut Button, colors: &Palette, dpi: u32) -> Result<(), Error> {
    let spec = &btn.spec;
    let scale = dpi as f32 / 96.0;
    let px = 96.0 / dpi as f32;
    let left_px = (spec.bounds.left * scale).round();
    let top_px = (spec.bounds.top * scale).round();
    let right_px = (spec.bounds.right * scale).round();
    let bottom_px = (spec.bounds.bottom * scale).round();
    let pixel_width = (right_px - left_px).max(1.0) as u32;
    let pixel_height = (bottom_px - top_px).max(1.0) as u32;
    let width = pixel_width as f32 * px;
    let height = pixel_height as f32 * px;

    let transparent = D2D1_COLOR_F {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
    let white = D2D1_COLOR_F {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };

    let radius = match spec.style {
        Style::Primary => radius::CONTAINER,
        _ => radius::CONTROL,
    };

    let (normal, hover_fill, pressed_fill, mut foreground) = match spec.style {
        Style::Primary | Style::TitleUpdate => {
            if spec.enabled {
                (
                    colors.accent,
                    colors.accent_hover,
                    colors.accent_pressed,
                    colors.accent_text,
                )
            } else {
                (colors.sub, transparent, transparent, colors.subtle)
            }
        }
        Style::Secondary => {
            if spec.enabled {
                (
                    colors.tab_active,
                    colors.hover_canvas,
                    colors.pressed,
                    colors.text,
                )
            } else {
                (colors.sub, transparent, transparent, colors.subtle)
            }
        }
        Style::NavItem => {
            let mut pressed = colors.pressed;
            if !colors.high_contrast {
                pressed.a = if colors.dark { 0.04 } else { 0.03 };
            }
            let fg = if spec.selected {
                if colors.high_contrast {
                    colors.accent_text
                } else {
                    colors.text
                }
            } else {
                colors.muted
            };
            if spec.selected {
                (colors.tab_active, transparent, pressed, fg)
            } else {
                (transparent, colors.hover_island, pressed, fg)
            }
        }
        Style::SegmentItem => {
            if spec.selected {
                let fg = if colors.high_contrast {
                    colors.accent_text
                } else {
                    colors.text
                };
                (colors.segment_selected, transparent, transparent, fg)
            } else {
                (
                    transparent,
                    colors.hover_canvas,
                    colors.pressed,
                    colors.muted,
                )
            }
        }
        Style::Close => (
            transparent,
            colors.close_hover,
            colors.close_pressed,
            colors.muted,
        ),
        Style::WarningLink => (
            transparent,
            colors.hover_canvas,
            colors.pressed,
            colors.warn_fg,
        ),
        Style::Ghost => {
            let h = if spec.on_canvas {
                colors.hover_canvas
            } else {
                colors.hover_island
            };
            let fg = if !spec.enabled {
                colors.subtle
            } else if spec.subtle_text {
                colors.muted
            } else {
                colors.text
            };
            (transparent, h, colors.pressed, fg)
        }
    };

    if spec.danger_text {
        foreground = colors.danger_fg;
    } else if spec.accent_text && !colors.high_contrast {
        foreground = colors.accent;
    }

    let bounds = rect_f(0.0, 0.0, width, height);
    let half_px = 0.5 * px;
    let close_style = spec.style == Style::Close;

    composition::draw(
        app,
        &mut btn.base,
        pixel_width,
        pixel_height,
        dpi,
        |target, _| {
            if normal.a > 0.0 {
                drawing::fill(target, bounds, normal, radius);
            }
            if close_style {
                drawing::close_glyph(target, bounds, foreground, px);
            }
        },
    )?;
    composition::draw(
        app,
        &mut btn.hover,
        pixel_width,
        pixel_height,
        dpi,
        |target, _| {
            if hover_fill.a > 0.0 {
                drawing::fill(target, bounds, hover_fill, radius);
            }
            if close_style {
                drawing::close_glyph(target, bounds, white, px);
            }
        },
    )?;
    composition::draw(
        app,
        &mut btn.pressed,
        pixel_width,
        pixel_height,
        dpi,
        |target, _| {
            if pressed_fill.a > 0.0 {
                drawing::fill(target, bounds, pressed_fill, radius);
            }
            if close_style {
                drawing::close_glyph(target, bounds, white, px);
            }
        },
    )?;

    let mut svg_result = Ok(());
    composition::draw(
        app,
        &mut btn.ink,
        pixel_width,
        pixel_height,
        dpi,
        |target, _| {
            if spec.focused {
                let inset = 1.5 * px;
                drawing::outline(
                    target,
                    rect_f(inset, inset, width - inset, height - inset),
                    colors.text,
                    (radius - inset).max(0.0),
                    1.5 * px,
                );
            } else if colors.high_contrast
                && matches!(
                    spec.style,
                    Style::Secondary | Style::Primary | Style::TitleUpdate
                )
            {
                drawing::outline(
                    target,
                    rect_f(half_px, half_px, width - half_px, height - half_px),
                    colors.text,
                    (radius - half_px).max(0.0),
                    px,
                );
            }

            if close_style {
                return;
            }

            if let Accessory::Switch(on) = spec.accessory {
                let track_w = 34.0;
                let track_h = 18.0;
                let track_l = ((width - track_w) * 0.5 * scale).round() * px;
                let track_t = ((height - track_h) * 0.5 * scale).round() * px;
                let track_r = track_l + track_w;
                let track_rect = rect_f(track_l, track_t, track_r, track_t + track_h);
                let knob_d = 12.0;
                let knob_t = track_t + 3.0;
                if on {
                    drawing::fill(target, track_rect, colors.accent, track_h * 0.5);
                    let knob_l = track_r - 3.0 - knob_d;
                    drawing::fill(
                        target,
                        rect_f(knob_l, knob_t, knob_l + knob_d, knob_t + knob_d),
                        colors.accent_text,
                        knob_d * 0.5,
                    );
                } else {
                    drawing::fill(target, track_rect, colors.tab_active, track_h * 0.5);
                    let knob_l = track_l + 3.0;
                    drawing::fill(
                        target,
                        rect_f(knob_l, knob_t, knob_l + knob_d, knob_t + knob_d),
                        colors.muted,
                        knob_d * 0.5,
                    );
                }
                return;
            }

            match spec.glyph {
                Glyph::Minimize => {
                    drawing::minimize_glyph(target, bounds, foreground, px);
                }
                Glyph::Settings => {
                    svg_result = drawing::lucide_glyph(
                        target,
                        SETTINGS_ICON,
                        point_f(width * 0.5, height * 0.5),
                        16.0,
                        foreground,
                    );
                }
                Glyph::Back => {
                    svg_result = drawing::lucide_glyph(
                        target,
                        BACK_ICON,
                        point_f(width * 0.5, height * 0.5),
                        24.0,
                        foreground,
                    );
                }
                Glyph::External => {
                    let (text_l, text_r, icon_x, align) = if spec.align == Alignment::Center {
                        let label_w = external_label_width(app, &spec.label, spec.style);
                        let content_w = label_w + EXTERNAL_LINK_GAP + EXTERNAL_ICON_SIZE;
                        let text_l = (width - content_w) * 0.5;
                        let text_r = text_l + label_w;
                        let icon_x = text_r + EXTERNAL_LINK_GAP + EXTERNAL_ICON_SIZE * 0.5;
                        (text_l, text_r, icon_x, Alignment::Leading)
                    } else {
                        let icon_x = width - 10.0;
                        let text_r = (icon_x - EXTERNAL_ICON_SIZE * 0.5 - 1.0).max(8.0);
                        let text_l = if spec.align == Alignment::Leading {
                            10.0
                        } else {
                            6.0
                        };
                        (text_l, text_r, icon_x, spec.align)
                    };
                    drawing::text_single_line(
                        app,
                        target,
                        &spec.label,
                        rect_f(text_l, 0.0, text_r, height),
                        external_font_size(spec.style),
                        foreground,
                        align,
                        DEFAULT_FONT,
                    );
                    svg_result = drawing::lucide_glyph(
                        target,
                        EXTERNAL_ICON,
                        point_f(icon_x, height * 0.5),
                        EXTERNAL_ICON_SIZE,
                        foreground,
                    );
                }
                Glyph::Chevron => {
                    const FONT_SIZE: f32 = 12.0;
                    const ICON_WIDTH: f32 = 6.0;
                    const GAP: f32 = 4.0;
                    let label_w =
                        drawing::single_line_width(app, &spec.label, FONT_SIZE).unwrap_or_default();
                    let text_l = (width - label_w - GAP - ICON_WIDTH) * 0.5;
                    let text_r = text_l + label_w;
                    let icon_l = text_r + GAP;
                    drawing::text_single_line(
                        app,
                        target,
                        &spec.label,
                        rect_f(text_l, 0.0, text_r, height),
                        FONT_SIZE,
                        foreground,
                        Alignment::Leading,
                        DEFAULT_FONT,
                    );
                    drawing::chevron_glyph(
                        target,
                        rect_f(icon_l, 0.0, icon_l + ICON_WIDTH, height),
                        foreground,
                        px,
                    );
                }
                Glyph::Close => {
                    drawing::close_glyph(target, bounds, foreground, px);
                }
                Glyph::None => {
                    let font_size = label_font_size(spec.style);
                    let pad = if spec.align == Alignment::Leading {
                        TEXT_BUTTON_PAD
                    } else {
                        6.0
                    };
                    let text_rect = rect_f(pad, 0.0, width - pad, height);
                    drawing::text_single_line(
                        app,
                        target,
                        &spec.label,
                        text_rect,
                        font_size,
                        foreground,
                        spec.align,
                        DEFAULT_FONT,
                    );
                }
            }
        },
    )?;
    svg_result.map_err(|err| {
        with_detail(
            error("error.unexpected"),
            format!("Lucide {:?}: {}", spec.glyph, err.message()),
        )
    })
}

/// Query cursor position in logical DIPs if the cursor currently hits `hwnd`.
/// Must be called without holding window `RefCell` borrows because `WindowFromPoint`
/// synchronously sends `WM_NCHITTEST` to `hwnd`.
pub fn cursor_position(hwnd: HWND, dpi: u32) -> Option<Vector2> {
    let mut cursor = POINT::default();
    if unsafe { GetCursorPos(&mut cursor) }.is_ok()
        && unsafe { WindowFromPoint(cursor) } == hwnd
        && unsafe { ScreenToClient(hwnd, &mut cursor) }.as_bool()
    {
        Some(point_f(
            cursor.x as f32 * 96.0 / dpi as f32,
            cursor.y as f32 * 96.0 / dpi as f32,
        ))
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
pub fn sync(
    app: &AppState,
    state: &mut State,
    hwnd: HWND,
    parent: &IDCompositionVisual2,
    specs: Vec<Spec>,
    colors: &Palette,
    dpi: u32,
    repaint: bool,
    cursor: Option<Vector2>,
) -> Result<CaptureOp, Error> {
    let mut i = 0;
    while i < state.buttons.len() {
        let visible = specs
            .iter()
            .any(|s| s.action == state.buttons[i].spec.action);
        if !visible {
            let visual = state.buttons[i].root.visual.as_ref().unwrap();
            if unsafe { parent.RemoveVisual(visual) }.is_err() {
                return Err(with_detail(
                    error("error.unexpected"),
                    "RemoveVisual button failed",
                ));
            }
            state.buttons.remove(i);
        } else {
            i += 1;
        }
    }

    let mut capture_op = CaptureOp::None;

    for spec in specs {
        let index = match state
            .buttons
            .iter()
            .position(|b| b.spec.action == spec.action)
        {
            Some(idx) => idx,
            None => {
                let mut btn = Button::default();
                composition::attach(app, &mut btn.root, Some(parent))?;
                let root_visual = btn.root.visual.as_ref().unwrap().clone();
                composition::attach(app, &mut btn.base.node, Some(&root_visual))?;
                composition::attach(app, &mut btn.hover.node, Some(&root_visual))?;
                composition::attach(app, &mut btn.pressed.node, Some(&root_visual))?;
                composition::attach(app, &mut btn.ink.node, Some(&root_visual))?;
                composition::opacity(app, &mut btn.hover.node, 0.0, 0.0)?;
                composition::opacity(app, &mut btn.pressed.node, 0.0, 0.0)?;
                state.buttons.push(btn);
                state.buttons.len() - 1
            }
        };

        let btn = &mut state.buttons[index];
        let changed = repaint
            || btn.dpi != dpi
            || btn.spec.label != spec.label
            || btn.spec.accessory != spec.accessory
            || btn.spec.style != spec.style
            || btn.spec.glyph != spec.glyph
            || btn.spec.align != spec.align
            || btn.spec.on_canvas != spec.on_canvas
            || btn.spec.enabled != spec.enabled
            || btn.spec.focused != spec.focused
            || btn.spec.selected != spec.selected
            || btn.spec.accent_text != spec.accent_text
            || btn.spec.danger_text != spec.danger_text
            || btn.spec.subtle_text != spec.subtle_text
            || ((btn.spec.bounds.right - btn.spec.bounds.left)
                - (spec.bounds.right - spec.bounds.left))
                .abs()
                > 0.01
            || ((btn.spec.bounds.bottom - btn.spec.bounds.top)
                - (spec.bounds.bottom - spec.bounds.top))
                .abs()
                > 0.01;
        let moved = !same_rect(btn.spec.bounds, spec.bounds)
            || !same_rect(btn.spec.clip, spec.clip)
            || btn.dpi != dpi;

        if state.pressed == spec.action
            && (moved || btn.spec.label != spec.label || btn.spec.enabled != spec.enabled)
        {
            capture_op = mark_release_press(state, hwnd);
        }

        let btn = &mut state.buttons[index];
        btn.spec = spec;
        if changed {
            paint_button(app, btn, colors, dpi)?;
        }
        if moved {
            let bounds = btn.spec.bounds;
            let clip = btn.spec.clip;
            let scale = dpi as f32 / 96.0;
            let px_x = (bounds.left * scale).round();
            let px_y = (bounds.top * scale).round();
            let mut local_clip = rect_f(
                ((clip.left * scale).round() - px_x).max(0.0),
                ((clip.top * scale).round() - px_y).max(0.0),
                ((bounds.right.min(clip.right) * scale).round() - px_x).max(0.0),
                ((bounds.bottom.min(clip.bottom) * scale).round() - px_y).max(0.0),
            );
            local_clip.left = local_clip.left.min(local_clip.right);
            local_clip.top = local_clip.top.min(local_clip.bottom);
            composition::place(&btn.root, px_x, px_y, local_clip)?;
        }
        btn.dpi = dpi;
    }

    let pressed_available = state
        .buttons
        .iter()
        .any(|b| b.spec.action == state.pressed && b.spec.enabled);
    if !pressed_available && mark_release_press(state, hwnd) == CaptureOp::Release {
        capture_op = CaptureOp::Release;
    }

    state.hovered = cursor.map_or(Action::None, |point| hit(state, point));

    animate(app, state)?;
    Ok(capture_op)
}

pub fn pointer(
    app: &AppState,
    state: &mut State,
    hwnd: HWND,
    message: u32,
    lparam: LPARAM,
    dpi: u32,
) -> Result<PointerResult, Error> {
    let previous_hovered = state.hovered;
    let previous_pressed = state.pressed;
    let scale = 96.0 / dpi as f32;
    let x = (lparam.0 & 0xFFFF) as i16 as f32 * scale;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 * scale;
    let point = point_f(x, y);

    let mut action = Action::None;
    let mut capture = CaptureOp::None;

    if message == WM_MOUSELEAVE {
        state.hovered = Action::None;
    } else {
        state.hovered = hit(state, point);
        if message == WM_MOUSEMOVE {
            if state.pressed != Action::None
                && (unsafe { GetKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000) == 0
            {
                capture = mark_release_press(state, hwnd);
            }
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut track) };
        } else if message == WM_LBUTTONDOWN && state.hovered != Action::None {
            state.pressed = state.hovered;
            capture = CaptureOp::Capture;
        } else if message == WM_LBUTTONUP {
            if state.pressed == state.hovered {
                action = state.pressed;
            }
            capture = mark_release_press(state, hwnd);
        }
    }

    if state.hovered != previous_hovered || state.pressed != previous_pressed {
        animate(app, state)?;
    }
    Ok(PointerResult { action, capture })
}

pub fn cancel(app: &AppState, state: &mut State, hwnd: HWND) -> Result<CaptureOp, Error> {
    state.hovered = Action::None;
    let capture = mark_release_press(state, hwnd);
    animate(app, state)?;
    Ok(capture)
}
