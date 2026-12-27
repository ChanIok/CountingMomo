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
use crate::ui::composition::{self, Layer, Node, Transition};
use crate::ui::drawing::{self, Alignment, DEFAULT_FONT, point_f, rect_f};
use crate::ui::theme::{self, Palette, radius};

// 图标取自 Lucide（https://github.com/lucide-icons/lucide，commit e284334），ISC 许可，
// 版权归 Lucide Icons and Contributors；arrow-left 与 external-link 源自 Feather，MIT 许可，
// 版权归 Cole Bemis。许可全文见 https://github.com/lucide-icons/lucide/blob/main/LICENSE。
const SETTINGS_ICON: &[u8] = include_bytes!("../../resources/ui/lucide/settings.svg");
const PIN_ICON: &[u8] = include_bytes!("../../resources/ui/lucide/pin.svg");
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
    CopyBundle,
    SaveBundle,
    ClearMode,
    ClearAllCollections,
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
    InstallAppUpdate,
    CheckAppUpdate,
    ToggleAlwaysOnTop,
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
    Pin,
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
    Checkmark,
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
    switch: Option<SwitchVisual>,
}

const TRACK_WIDTH: f32 = 34.0;
const TRACK_HEIGHT: f32 = 18.0;
const THUMB_DIAMETER: f32 = 12.0;
const THUMB_INSET: f32 = (TRACK_HEIGHT - THUMB_DIAMETER) * 0.5;
const THUMB_TRAVEL: f32 = TRACK_WIDTH - 2.0 * THUMB_INSET - THUMB_DIAMETER;
const SWITCH_DURATION: f64 = 0.140;

#[derive(Default)]
struct SwitchVisual {
    track: Layer,
    track_on: Layer,
    track_hover: Layer,
    thumb: Layer,
    thumb_on: Layer,
    progress: Option<Transition>,
}

impl SwitchVisual {
    fn new(app: &AppState, ink: &Node) -> Result<Self, Error> {
        let mut switch = Self::default();
        composition::attach(app, &mut switch.track.node, ink.visual.as_ref())?;
        let track = switch.track.node.visual.as_ref();
        composition::attach(app, &mut switch.track_on.node, track)?;
        // Tint both track states without changing the thumb's color.
        composition::attach(app, &mut switch.track_hover.node, track)?;
        composition::opacity(app, &mut switch.track_hover.node, 0.0, 0.0)?;
        composition::attach(app, &mut switch.thumb.node, track)?;
        composition::attach(
            app,
            &mut switch.thumb_on.node,
            switch.thumb.node.visual.as_ref(),
        )?;
        Ok(switch)
    }

    fn paint(
        &mut self,
        app: &AppState,
        colors: &Palette,
        pixel_width: u32,
        pixel_height: u32,
        dpi: u32,
    ) -> Result<(), Error> {
        let px = 96.0 / dpi as f32;
        let track_l = ((pixel_width as f32 - TRACK_WIDTH / px) * 0.5).round() * px;
        let track_t = ((pixel_height as f32 - TRACK_HEIGHT / px) * 0.5).round() * px;
        let track = rect_f(
            track_l,
            track_t,
            track_l + TRACK_WIDTH,
            track_t + TRACK_HEIGHT,
        );
        let thumb_l = track_l + THUMB_INSET;
        let thumb_t = track_t + THUMB_INSET;
        let thumb = rect_f(
            thumb_l,
            thumb_t,
            thumb_l + THUMB_DIAMETER,
            thumb_t + THUMB_DIAMETER,
        );
        // Keep the system highlight/text pair intact throughout motion in high contrast.
        let thumb_off = if colors.high_contrast {
            colors.accent_text
        } else {
            colors.muted
        };
        for (layer, rect, radius, color) in [
            (
                &mut self.track,
                track,
                TRACK_HEIGHT * 0.5,
                Some(colors.tab_active),
            ),
            (
                &mut self.track_on,
                track,
                TRACK_HEIGHT * 0.5,
                (!colors.high_contrast).then_some(colors.accent),
            ),
            (
                &mut self.track_hover,
                track,
                TRACK_HEIGHT * 0.5,
                (!colors.high_contrast).then_some(colors.hover_canvas),
            ),
            (
                &mut self.thumb,
                thumb,
                THUMB_DIAMETER * 0.5,
                Some(thumb_off),
            ),
            (
                &mut self.thumb_on,
                thumb,
                THUMB_DIAMETER * 0.5,
                (!colors.high_contrast).then_some(colors.accent_text),
            ),
        ] {
            composition::draw(app, layer, pixel_width, pixel_height, dpi, |target, _| {
                if let Some(color) = color {
                    drawing::fill(target, rect, color, radius);
                }
            })?;
        }
        Ok(())
    }

    fn update(
        &mut self,
        app: &AppState,
        on: bool,
        dpi: u32,
        dpi_changed: bool,
    ) -> Result<(), Error> {
        let value = if on { 1.0 } else { 0.0 };
        let travel_px = THUMB_TRAVEL * dpi as f32 / 96.0;
        let next = match self.progress {
            None => Some(Transition::settled(value)),
            Some(progress) => {
                let duration = if composition::animations_enabled() {
                    SWITCH_DURATION
                } else {
                    0.0
                };
                progress.retarget(value, duration)
            }
        };
        if let Some(next) = next {
            // One timeline keeps the colors and thumb aligned when the user reverses direction.
            next.apply_opacity(app, &mut [&mut self.track_on.node, &mut self.thumb_on.node])?;
            next.apply_offset_x(app, &self.thumb.node, travel_px)?;
            self.progress = Some(next);
        } else if dpi_changed && let Some(progress) = self.progress {
            progress.apply_offset_x(app, &self.thumb.node, travel_px)?;
        }
        Ok(())
    }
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
        let show_pressed = hovered
            && state.pressed == btn.spec.action
            && !matches!(btn.spec.accessory, Accessory::Switch(_));

        let hover_dur = if btn.spec.enabled {
            if hovered { 0.10 } else { 0.14 }
        } else {
            0.0
        };
        let hover = if let Some(switch) = &mut btn.switch {
            &mut switch.track_hover.node
        } else {
            &mut btn.hover.node
        };
        composition::opacity(app, hover, if hovered { 1.0 } else { 0.0 }, hover_dur)?;

        let press_dur = if show_pressed || !btn.spec.enabled {
            0.0
        } else {
            0.08
        };
        composition::opacity(
            app,
            &mut btn.pressed.node,
            if show_pressed { 1.0 } else { 0.0 },
            press_dur,
        )?;

        let soften_ink = show_pressed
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
const CHEVRON_ICON_WIDTH: f32 = 6.0;
const CHEVRON_GAP: f32 = 4.0;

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

pub fn chevron_button_width(app: &AppState, label: &str, style: Style) -> f32 {
    text_button_width(app, label, style) + CHEVRON_GAP + CHEVRON_ICON_WIDTH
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
        Style::Ghost if spec.selected && spec.enabled && colors.high_contrast => {
            (colors.accent, transparent, transparent, colors.accent_text)
        }
        Style::Ghost => {
            let background = if spec.selected && spec.enabled {
                colors.pressed
            } else {
                transparent
            };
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
            (background, h, colors.pressed, fg)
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
    let is_switch = matches!(spec.accessory, Accessory::Switch(_));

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
            if is_switch {
                return;
            }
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

            if is_switch {
                return;
            }

            match spec.glyph {
                Glyph::Minimize => {
                    drawing::minimize_glyph(target, bounds, foreground, px);
                }
                Glyph::Pin | Glyph::Settings => {
                    let icon = if spec.glyph == Glyph::Pin {
                        PIN_ICON
                    } else {
                        SETTINGS_ICON
                    };
                    svg_result = drawing::lucide_glyph(
                        target,
                        icon,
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
                    let font_size = label_font_size(spec.style);
                    let label_w =
                        drawing::single_line_width(app, &spec.label, font_size).unwrap_or_default();
                    let text_l = (width - label_w - CHEVRON_GAP - CHEVRON_ICON_WIDTH) * 0.5;
                    let text_r = text_l + label_w;
                    let icon_l = text_r + CHEVRON_GAP;
                    drawing::text_single_line(
                        app,
                        target,
                        &spec.label,
                        rect_f(text_l, 0.0, text_r, height),
                        font_size,
                        foreground,
                        Alignment::Leading,
                        DEFAULT_FONT,
                    );
                    drawing::chevron_glyph(
                        target,
                        rect_f(icon_l, 0.0, icon_l + CHEVRON_ICON_WIDTH, height),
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
                    let right_pad = if spec.accessory == Accessory::Checkmark {
                        22.0
                    } else {
                        pad
                    };
                    let text_rect = rect_f(pad, 0.0, (width - right_pad).max(pad), height);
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
                    if spec.accessory == Accessory::Checkmark {
                        let cx = width - 13.0;
                        let cy = height * 0.5;
                        let check_color = if colors.high_contrast && spec.selected {
                            colors.accent_text
                        } else {
                            colors.accent
                        };
                        let stroke = 1.5_f32.max(px * 1.4);
                        drawing::line(
                            target,
                            point_f(cx - 3.5, cy + 0.2),
                            point_f(cx - 1.0, cy + 2.8),
                            check_color,
                            stroke,
                        );
                        drawing::line(
                            target,
                            point_f(cx - 1.0, cy + 2.8),
                            point_f(cx + 3.8, cy - 2.6),
                            check_color,
                            stroke,
                        );
                    }
                }
            }
        },
    )?;
    svg_result.map_err(|err| {
        with_detail(
            error("error.unexpected"),
            format!("Lucide {:?}: {}", spec.glyph, err.message()),
        )
    })?;

    if is_switch {
        if btn.switch.is_none() {
            btn.switch = Some(SwitchVisual::new(app, &btn.ink.node)?);
        }
        btn.switch
            .as_mut()
            .unwrap()
            .paint(app, colors, pixel_width, pixel_height, dpi)?;
    } else if let Some(switch) = &btn.switch {
        composition::detach(btn.ink.node.visual.as_ref().unwrap(), &switch.track.node)?;
        btn.switch = None;
    }
    Ok(())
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
            composition::detach(parent, &state.buttons[i].root)?;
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
        let dpi_changed = btn.dpi != dpi;
        let changed = repaint
            || dpi_changed
            || btn.spec.label != spec.label
            || (btn.spec.accessory != spec.accessory
                && !(matches!(btn.spec.accessory, Accessory::Switch(_))
                    && matches!(spec.accessory, Accessory::Switch(_))))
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
            || dpi_changed;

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
        if let (Some(switch), Accessory::Switch(on)) = (&mut btn.switch, btn.spec.accessory) {
            switch.update(app, on, dpi, dpi_changed)?;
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
