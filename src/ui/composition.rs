use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory,
    ID2D1DeviceContext, ID2D1Factory1,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice2, IDCompositionAnimation, IDCompositionDesktopDevice,
    IDCompositionDevice, IDCompositionEffectGroup, IDCompositionSurface, IDCompositionTarget,
    IDCompositionVisual2,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    BLACK_BRUSH, BeginPaint, EndPaint, FillRect, GetStockObject, HBRUSH, InvalidateRect,
    PAINTSTRUCT,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetClientRect, GetWindowLongPtrW, IsIconic, SPI_GETCLIENTAREAANIMATION,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW, WS_EX_NOREDIRECTIONBITMAP,
};
use windows::core::{BOOL, Error as WinError, Interface};
use windows_numerics::Matrix3x2;

use crate::core::{AppState, Error, error, with_detail};
use crate::ui::button;
use crate::ui::shared_render_resources;

pub struct Node {
    pub visual: Option<IDCompositionVisual2>,
    effect: Option<IDCompositionEffectGroup>,
    opacity: Transition,
    pulsing: bool,
}

impl Default for Node {
    fn default() -> Self {
        Self {
            visual: None,
            effect: None,
            opacity: Transition::settled(1.0),
            pulsing: false,
        }
    }
}

#[derive(Default)]
pub struct Layer {
    pub node: Node,
    pub surface: Option<IDCompositionSurface>,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
}

#[derive(Default)]
pub struct Host {
    pub target: Option<IDCompositionTarget>,
    pub root: Node,
    pub content: Layer,
}

fn comp_err(err: WinError) -> Error {
    with_detail(
        error("error.unexpected"),
        format!("composition: {:08X}", err.code().0 as u32),
    )
}

fn checked<T>(res: windows::core::Result<T>) -> Result<T, Error> {
    res.map_err(comp_err)
}

fn ensure_effect(state: &AppState, node: &mut Node) -> Result<(), Error> {
    if node.effect.is_some() {
        return Ok(());
    }
    let comp = state
        .shared_render_resources
        .borrow()
        .composition
        .clone()
        .unwrap();
    let replacement = checked(unsafe { comp.CreateEffectGroup() })?;
    checked(unsafe { node.visual.as_ref().unwrap().SetEffect(&replacement) })?;
    node.effect = Some(replacement);
    Ok(())
}

struct SurfaceGuard<'a> {
    surface: &'a IDCompositionSurface,
    context: Option<ID2D1DeviceContext>,
    open: bool,
}

impl Drop for SurfaceGuard<'_> {
    fn drop(&mut self) {
        if self.open {
            self.context = None;
            let _ = unsafe { self.surface.EndDraw() };
        }
    }
}

#[derive(Clone, Copy)]
pub struct Transition {
    from: f32,
    to: f32,
    duration: f64,
    started: i64,
}

impl Transition {
    pub fn settled(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            duration: 0.0,
            started: 0,
        }
    }

    pub fn retarget(self, value: f32, duration: f64) -> Option<Self> {
        if self.to == value && (duration > 0.0 || self.duration == 0.0) {
            return None;
        }
        if duration <= 0.0 {
            return Some(Self::settled(value));
        }

        let mut now = 0;
        unsafe {
            let _ = QueryPerformanceCounter(&mut now);
        }
        Some(self.retarget_at(value, duration, now))
    }

    fn retarget_at(self, to: f32, duration: f64, now: i64) -> Self {
        Self {
            from: self.value_at(now),
            to,
            duration,
            started: now,
        }
    }

    fn value_at(self, now: i64) -> f32 {
        if self.duration <= 0.0 {
            return self.to;
        }
        let mut frequency = 1;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut frequency);
        }
        let elapsed = (now - self.started) as f64 / frequency as f64;
        let remaining = 1.0 - (elapsed / self.duration).clamp(0.0, 1.0);
        self.to + (self.from - self.to) * (remaining * remaining * remaining) as f32
    }

    fn animation(self, state: &AppState, scale: f32) -> Result<IDCompositionAnimation, Error> {
        let comp = state
            .shared_render_resources
            .borrow()
            .composition
            .clone()
            .unwrap();
        let animation = checked(unsafe { comp.CreateAnimation() })?;
        let from = self.from * scale;
        let to = self.to * scale;
        let delta = to - from;
        let time = self.duration as f32;
        checked(unsafe { animation.SetAbsoluteBeginTime(self.started) })?;
        checked(unsafe {
            animation.AddCubic(
                0.0,
                from,
                3.0 * delta / time,
                -3.0 * delta / (time * time),
                delta / (time * time * time),
            )
        })?;
        checked(unsafe { animation.End(self.duration, to) })?;
        Ok(animation)
    }

    pub fn apply_opacity(self, state: &AppState, nodes: &mut [&mut Node]) -> Result<(), Error> {
        let animation = (self.duration > 0.0)
            .then(|| self.animation(state, 1.0))
            .transpose()?;
        for node in nodes {
            ensure_effect(state, node)?;
            let effect = node.effect.as_ref().unwrap();
            if let Some(animation) = &animation {
                checked(unsafe { effect.SetOpacity(animation) })?;
            } else {
                checked(unsafe { effect.SetOpacity2(self.to) })?;
            }
        }
        Ok(())
    }

    pub fn apply_offset_x(self, state: &AppState, node: &Node, scale: f32) -> Result<(), Error> {
        let visual = node.visual.as_ref().unwrap();
        if self.duration > 0.0 {
            let animation = self.animation(state, scale)?;
            checked(unsafe { visual.SetOffsetX(&animation) })
        } else {
            checked(unsafe { visual.SetOffsetX2(self.to * scale) })
        }
    }
}

pub fn initialize(state: &AppState) -> Result<(), Error> {
    if state.shared_render_resources.borrow().composition.is_some() {
        return Ok(());
    }

    let created = (|| -> windows::core::Result<shared_render_resources::State> {
        let mut d3d = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )?;
        }
        let d3d = d3d.unwrap();
        let factory: ID2D1Factory1 =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dxgi: IDXGIDevice = d3d.cast()?;
        let d2d = unsafe { factory.CreateDevice(&dxgi)? };
        let write: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let composition: IDCompositionDesktopDevice = unsafe { DCompositionCreateDevice2(&d2d)? };
        Ok(shared_render_resources::State {
            d3d: Some(d3d),
            factory: Some(factory),
            d2d: Some(d2d),
            write: Some(write),
            composition: Some(composition),
        })
    })();

    match created {
        Ok(resources) => {
            *state.shared_render_resources.borrow_mut() = resources;
            Ok(())
        }
        Err(err) => {
            *state.shared_render_resources.borrow_mut() = shared_render_resources::State::default();
            Err(comp_err(err))
        }
    }
}

pub fn attach(
    state: &AppState,
    node: &mut Node,
    parent: Option<&IDCompositionVisual2>,
) -> Result<(), Error> {
    if node.visual.is_some() {
        return Ok(());
    }
    let comp = state
        .shared_render_resources
        .borrow()
        .composition
        .clone()
        .unwrap();
    let visual = checked(unsafe { comp.CreateVisual() })?;
    if let Some(parent) = parent {
        checked(unsafe { parent.AddVisual(&visual, false, None) })?;
    }
    node.visual = Some(visual);
    Ok(())
}

pub fn detach(parent: &IDCompositionVisual2, node: &Node) -> Result<(), Error> {
    checked(unsafe { parent.RemoveVisual(node.visual.as_ref().unwrap()) })
}

pub fn create(state: &AppState, host: &mut Host, hwnd: HWND) -> Result<(), Error> {
    if host.target.is_some() {
        return Ok(());
    }
    initialize(state)?;
    attach(state, &mut host.root, None)?;
    let comp = state
        .shared_render_resources
        .borrow()
        .composition
        .clone()
        .unwrap();
    let target = checked(unsafe { comp.CreateTargetForHwnd(hwnd, true) })?;
    let root_visual = host.root.visual.as_ref().unwrap().clone();
    checked(unsafe { target.SetRoot(&root_visual) })?;
    host.target = Some(target);
    attach(state, &mut host.content.node, Some(&root_visual))
}

pub fn draw<F>(
    state: &AppState,
    layer: &mut Layer,
    width: u32,
    height: u32,
    dpi: u32,
    paint: F,
) -> Result<(), Error>
where
    F: FnOnce(&ID2D1DeviceContext, Matrix3x2),
{
    let width = width.max(1);
    let height = height.max(1);

    if layer.surface.is_none() || layer.width != width || layer.height != height || layer.dpi != dpi
    {
        let comp = state
            .shared_render_resources
            .borrow()
            .composition
            .clone()
            .unwrap();
        let replacement = checked(unsafe {
            comp.CreateSurface(
                width,
                height,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_ALPHA_MODE_PREMULTIPLIED,
            )
        })?;
        checked(unsafe { layer.node.visual.as_ref().unwrap().SetContent(&replacement) })?;
        layer.surface = Some(replacement);
        layer.width = width;
        layer.height = height;
        layer.dpi = dpi;
    }

    let surface = layer.surface.as_ref().unwrap();
    let mut offset = POINT::default();
    let context: ID2D1DeviceContext = checked(unsafe { surface.BeginDraw(None, &mut offset) })?;
    let mut guard = SurfaceGuard {
        surface,
        context: Some(context),
        open: true,
    };

    {
        let ctx = guard.context.as_ref().unwrap();
        let scale = 96.0 / dpi as f32;
        let origin = Matrix3x2::translation(offset.x as f32 * scale, offset.y as f32 * scale);
        unsafe {
            ctx.SetDpi(dpi as f32, dpi as f32);
            ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            ctx.SetTransform(&origin);
            ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }
        paint(ctx, origin);
    }

    // Release D2D context before calling EndDraw on the DirectComposition surface.
    guard.context = None;
    guard.open = false;
    checked(unsafe { surface.EndDraw() })
}

pub fn place(node: &Node, x: f32, y: f32, clip: D2D_RECT_F) -> Result<(), Error> {
    let visual = node.visual.as_ref().unwrap();
    checked(unsafe { visual.SetOffsetX2(x) })?;
    checked(unsafe { visual.SetOffsetY2(y) })?;
    checked(unsafe { visual.SetClip2(&clip) })?;
    Ok(())
}

pub fn animations_enabled() -> bool {
    let mut enabled = BOOL(1);
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut enabled as *mut BOOL as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    enabled.as_bool()
}

pub fn opacity(
    state: &AppState,
    node: &mut Node,
    value: f32,
    mut duration: f64,
) -> Result<(), Error> {
    if !animations_enabled() {
        duration = 0.0;
    }
    let Some(transition) = node
        .opacity
        .retarget(value, duration)
        .or_else(|| node.pulsing.then(|| Transition::settled(value)))
    else {
        return Ok(());
    };
    transition.apply_opacity(state, &mut [node])?;
    node.opacity = transition;
    node.pulsing = false;
    Ok(())
}

pub fn pulse(state: &AppState, node: &mut Node, active: bool) -> Result<(), Error> {
    let active = active && animations_enabled();
    if !active {
        return opacity(state, node, 1.0, 0.0);
    }
    if node.pulsing {
        return Ok(());
    }
    ensure_effect(state, node)?;

    let comp = state
        .shared_render_resources
        .borrow()
        .composition
        .clone()
        .unwrap();
    let animation = checked(unsafe { comp.CreateAnimation() })?;
    checked(unsafe { animation.AddSinusoidal(0.0, 0.65, 0.35, 0.64, 90.0) })?;
    checked(unsafe { node.effect.as_ref().unwrap().SetOpacity(&animation) })?;
    node.pulsing = true;
    Ok(())
}

pub fn commit(state: &AppState) -> Result<(), Error> {
    let comp = state
        .shared_render_resources
        .borrow()
        .composition
        .clone()
        .unwrap();
    checked(unsafe { comp.Commit() })
}

pub fn recover(state: &AppState) -> Result<bool, Error> {
    let lost = {
        let shared = state.shared_render_resources.borrow();
        let Some(d3d) = &shared.d3d else {
            return Ok(false);
        };
        let mut lost = unsafe { d3d.GetDeviceRemovedReason() }.is_err();
        if let Some(comp) = &shared.composition
            && let Ok(device) = comp.cast::<IDCompositionDevice>()
            && let Ok(valid) = unsafe { device.CheckDeviceState() }
            && !valid.as_bool()
        {
            lost = true;
        }
        lost
    };
    if !lost {
        return Ok(false);
    }

    let (main_hwnd, status_hwnd, release_capture) = {
        let mut main = state.main_window.borrow_mut();
        let mut status = state.status_window.borrow_mut();
        let captured = unsafe { GetCapture() };
        let button_capture = !captured.0.is_null()
            && ((captured == main.hwnd && main.buttons.pressed != button::Action::None)
                || (captured == status.hwnd && status.buttons.pressed != button::Action::None));
        main.buttons.pressed = button::Action::None;
        status.buttons.pressed = button::Action::None;
        (main.hwnd, status.hwnd, button_capture)
    };
    if release_capture {
        let _ = unsafe { ReleaseCapture() };
    }

    {
        let mut main = state.main_window.borrow_mut();
        let mut status = state.status_window.borrow_mut();
        main.buttons = button::State::default();
        main.composition = Host::default();
        status.buttons = button::State::default();
        status.indicator = Layer::default();
        status.composition = Host::default();
    }
    *state.shared_render_resources.borrow_mut() = shared_render_resources::State::default();

    initialize(state)?;

    let (invalidate_main, invalidate_status) = {
        let mut main = state.main_window.borrow_mut();
        let mut status = state.status_window.borrow_mut();
        main.redraw = true;
        main.repaint_buttons = true;
        status.redraw = true;
        status.repaint_buttons = true;
        main.graphics_failed = false;
        status.graphics_failed = false;
        (
            !main_hwnd.0.is_null() && !unsafe { IsIconic(main_hwnd) }.as_bool(),
            !status_hwnd.0.is_null() && status.visible,
        )
    };

    if invalidate_main {
        let _ = unsafe { InvalidateRect(Some(main_hwnd), None, false) };
    }
    if invalidate_status {
        let _ = unsafe { InvalidateRect(Some(status_hwnd), None, false) };
    }

    Ok(true)
}

pub struct PaintGuard {
    hwnd: HWND,
    ps: PAINTSTRUCT,
}

impl Drop for PaintGuard {
    fn drop(&mut self) {
        let _ = unsafe { EndPaint(self.hwnd, &self.ps) };
    }
}

/// Guarantees `EndPaint` on drop, clearing the backing surface only for GDI-redirected windows.
pub fn begin_paint(hwnd: HWND) -> PaintGuard {
    let mut ps = PAINTSTRUCT::default();
    let dc = unsafe { BeginPaint(hwnd, &mut ps) };
    let guard = PaintGuard { hwnd, ps };
    if unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_NOREDIRECTIONBITMAP.0 == 0 {
        let mut client = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut client) };
        let brush = HBRUSH(unsafe { GetStockObject(BLACK_BRUSH) }.0);
        let _ = unsafe { FillRect(dc, &client, brush) };
    }
    guard
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversing_a_transition_starts_at_its_current_value() {
        let mut frequency = 0;
        unsafe { QueryPerformanceFrequency(&mut frequency) }
            .expect("performance counter frequency");
        let start = frequency;
        let half = frequency / 16;
        let duration = (2 * half) as f64 / frequency as f64;
        let opening = Transition::settled(0.0).retarget_at(1.0, duration, start);
        let turn = start + half;
        let closing = opening.retarget_at(0.0, duration, turn);

        assert_eq!(opening.value_at(turn), 0.875);
        assert_eq!(closing.value_at(turn), opening.value_at(turn));
        assert!(closing.value_at(turn + half) < closing.value_at(turn));
        assert_eq!(closing.value_at(turn + 2 * half), 0.0);
    }

    #[test]
    fn disabling_animations_settles_an_in_flight_transition() {
        let opening = Transition::settled(0.0).retarget_at(1.0, 0.140, 0);
        assert!(opening.retarget(1.0, 0.140).is_none());

        let settled = opening.retarget(1.0, 0.0).expect("settled transition");
        assert_eq!(settled.value_at(0), 1.0);
        assert!(settled.retarget(1.0, 0.0).is_none());
    }
}
