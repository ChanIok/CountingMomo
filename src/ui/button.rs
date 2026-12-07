use std::mem::size_of;

use windows::Win32::Foundation::{HWND, LPARAM, POINT};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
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

use crate::core::{AppState, Error, error};
use crate::ui::composition::{self, Layer, Node};
use crate::ui::drawing::{self, Alignment, DEFAULT_FONT, ICON_FONT, point_f, rect_f};
use crate::ui::theme::{self, Palette};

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
    Theme,
    Repository,
    Language,
    Copy,
    View,
    StopKey,
    WindowPicker,
    RefreshWindows,
    SelectAutoWindow,
    SelectWindow(usize),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Style {
    Primary,
    Secondary,
    #[default]
    Quiet,
}

#[derive(Debug, Clone, Default)]
pub struct Spec {
    pub action: Action,
    pub label: String,
    pub subtitle: String,
    pub bounds: D2D_RECT_F,
    pub clip: D2D_RECT_F,
    pub style: Style,
    pub enabled: bool,
    pub icon: String,
    pub focused: bool,
    pub selected: bool,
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
            if hovered { 0.12 } else { 0.16 }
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
            && matches!(btn.spec.style, Style::Secondary | Style::Primary)
            && !high_contrast;
        let ink_opacity = if soften_ink {
            if btn.spec.style == Style::Primary {
                0.80
            } else {
                0.85
            }
        } else {
            1.0
        };
        let ink_dur = if soften_ink || !btn.spec.enabled || high_contrast {
            0.0
        } else {
            0.08
        };
        composition::opacity(app, &mut btn.ink.node, ink_opacity, ink_dur)?;
    }
    Ok(())
}

fn paint_button(app: &AppState, btn: &mut Button, colors: &Palette, dpi: u32) -> Result<(), Error> {
    let spec = &btn.spec;
    let width = spec.bounds.right - spec.bounds.left;
    let height = spec.bounds.bottom - spec.bounds.top;
    let pixel_width = (width * dpi as f32 / 96.0).ceil().max(1.0) as u32;
    let pixel_height = (height * dpi as f32 / 96.0).ceil().max(1.0) as u32;

    let primary = spec.style == Style::Primary;
    let secondary = spec.style == Style::Secondary;
    let mut normal = if primary {
        colors.accent
    } else if secondary {
        colors.secondary
    } else {
        colors.soft
    };
    let mut foreground = if primary {
        colors.accent_text
    } else if secondary {
        colors.secondary_text
    } else {
        colors.text
    };
    if !spec.enabled {
        normal = if colors.high_contrast {
            colors.soft
        } else {
            colors.line
        };
        foreground = colors.muted;
    }
    if spec.style == Style::Quiet {
        normal.a = 0.0;
    }

    let fills = [
        normal,
        if primary {
            colors.accent_hover
        } else if secondary {
            colors.secondary_hover
        } else {
            colors.soft_hover
        },
        if primary {
            colors.accent_pressed
        } else if secondary {
            colors.secondary_pressed
        } else {
            colors.soft_pressed
        },
    ];
    let background_bounds = if secondary {
        rect_f(0.5, 0.5, width - 0.5, height - 0.5)
    } else {
        rect_f(1.0, 1.0, width - 1.0, height - 1.0)
    };
    let radius = if primary { 7.0 } else { 4.0 };

    composition::draw(
        app,
        &mut btn.base,
        pixel_width,
        pixel_height,
        dpi,
        |target, _| {
            drawing::fill(target, background_bounds, fills[0], radius);
        },
    )?;
    composition::draw(
        app,
        &mut btn.hover,
        pixel_width,
        pixel_height,
        dpi,
        |target, _| {
            drawing::fill(target, background_bounds, fills[1], radius);
        },
    )?;
    composition::draw(
        app,
        &mut btn.pressed,
        pixel_width,
        pixel_height,
        dpi,
        |target, _| {
            drawing::fill(target, background_bounds, fills[2], radius);
        },
    )?;

    composition::draw(
        app,
        &mut btn.ink,
        pixel_width,
        pixel_height,
        dpi,
        |target, _| {
            if spec.focused {
                drawing::outline(
                    target,
                    rect_f(2.0, 2.0, width - 2.0, height - 2.0),
                    colors.text,
                    radius,
                    2.0,
                );
            }
            if secondary {
                let (border, border_width) = if spec.selected && spec.enabled {
                    (colors.accent, 1.5)
                } else if spec.enabled || colors.high_contrast {
                    (colors.secondary_border, 1.0)
                } else {
                    (colors.line, 1.0)
                };
                drawing::outline(target, background_bounds, border, radius, border_width);
            }
            if !spec.subtitle.is_empty() {
                let text_right = if spec.selected {
                    width - 36.0
                } else {
                    width - 14.0
                };
                drawing::text_single_line(
                    app,
                    target,
                    &spec.label,
                    rect_f(14.0, 6.0, text_right, 30.0),
                    14.0,
                    foreground,
                    Alignment::Leading,
                    DEFAULT_FONT,
                );
                drawing::text_single_line(
                    app,
                    target,
                    &spec.subtitle,
                    rect_f(14.0, 30.0, text_right, height - 6.0),
                    12.0,
                    colors.muted,
                    Alignment::Leading,
                    DEFAULT_FONT,
                );
                if spec.selected {
                    let check_color = if colors.high_contrast {
                        foreground
                    } else {
                        colors.accent
                    };
                    drawing::text(
                        app,
                        target,
                        "\u{E73E}",
                        rect_f(width - 32.0, 0.0, width - 10.0, height),
                        12.0,
                        check_color,
                        Alignment::Center,
                        ICON_FONT,
                    );
                }
            } else if !spec.icon.is_empty() {
                drawing::text(
                    app,
                    target,
                    &spec.icon,
                    rect_f(12.0, 0.0, 26.0, height),
                    12.0,
                    foreground,
                    Alignment::Center,
                    ICON_FONT,
                );
                drawing::text(
                    app,
                    target,
                    &spec.label,
                    rect_f(32.0, 0.0, width - 8.0, height),
                    13.0,
                    foreground,
                    Alignment::Leading,
                    DEFAULT_FONT,
                );
            } else {
                drawing::text(
                    app,
                    target,
                    &spec.label,
                    rect_f(0.0, 0.0, width, height),
                    if height <= 34.0 { 13.0 } else { 14.0 },
                    foreground,
                    Alignment::Center,
                    DEFAULT_FONT,
                );
            }
        },
    )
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
                return Err(error("error.ui.remove_button_failed"));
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
            || btn.spec.subtitle != spec.subtitle
            || btn.spec.style != spec.style
            || btn.spec.enabled != spec.enabled
            || btn.spec.icon != spec.icon
            || btn.spec.focused != spec.focused
            || btn.spec.selected != spec.selected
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
            let mut local_clip = rect_f(
                (clip.left - bounds.left).max(0.0) * scale,
                (clip.top - bounds.top).max(0.0) * scale,
                (bounds.right.min(clip.right) - bounds.left).max(0.0) * scale,
                (bounds.bottom.min(clip.bottom) - bounds.top).max(0.0) * scale,
            );
            local_clip.left = local_clip.left.min(local_clip.right);
            local_clip.top = local_clip.top.min(local_clip.bottom);
            composition::place(
                &btn.root,
                bounds.left * scale,
                bounds.top * scale,
                local_clip,
            )?;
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
