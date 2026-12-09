use std::ffi::c_void;
use std::io::{self, Write};
use std::mem::size_of;

use windows::Foundation::{AsyncStatus, IPropertyValue, PropertyValue};
use windows::Graphics::Effects::{
    IGraphicsEffect, IGraphicsEffect_Impl, IGraphicsEffectSource, IGraphicsEffectSource_Impl,
};
use windows::System::{DispatcherQueue, DispatcherQueueController};
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionEffectBrush, CompositionEffectSourceParameter, Compositor, SpriteVisual,
};
use windows::Win32::Foundation::{E_INVALIDARG, E_NOTIMPL, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D1_BORDER_MODE_HARD;
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1GaussianBlur, CLSID_D2D1Saturation, D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED,
};
use windows::Win32::Graphics::Dwm::{
    DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE, DWMSBT_NONE, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_HOSTBACKDROPBRUSH, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::Graphics::Direct2D::{
    GRAPHICS_EFFECT_PROPERTY_MAPPING, IGraphicsEffectD2D1Interop, IGraphicsEffectD2D1Interop_Impl,
};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PostThreadMessageW, WM_NULL,
};
use windows::core::{AgileReference, BOOL, GUID, HSTRING, Interface, PCWSTR, Result, implement};
use windows_numerics::Vector2;

use crate::ui::theme::Palette;

const LIGHT_SATURATION: f32 = 2.0;

enum Stage {
    Blur(CompositionEffectSourceParameter),
    Saturate(AgileReference<IGraphicsEffectSource>),
}

// WinRT accepts the built-in D2D effect through this descriptor rather than an ID2D1Effect.
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct BackdropEffect(Stage);

impl IGraphicsEffectSource_Impl for BackdropEffect_Impl {}

impl IGraphicsEffect_Impl for BackdropEffect_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(HSTRING::new())
    }

    fn SetName(&self, _: &HSTRING) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

impl IGraphicsEffectD2D1Interop_Impl for BackdropEffect_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(match &self.0 {
            Stage::Blur(_) => CLSID_D2D1GaussianBlur,
            Stage::Saturate(_) => CLSID_D2D1Saturation,
        })
    }

    fn GetNamedPropertyMapping(
        &self,
        _: &PCWSTR,
        _: *mut u32,
        _: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> Result<()> {
        Err(E_INVALIDARG.into())
    }

    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(match &self.0 {
            Stage::Blur(_) => 3,
            Stage::Saturate(_) => 1,
        })
    }

    fn GetProperty(&self, index: u32) -> Result<IPropertyValue> {
        match (&self.0, index) {
            (Stage::Blur(_), 0) => PropertyValue::CreateSingle(18.0)?,
            (Stage::Blur(_), 1) => {
                PropertyValue::CreateUInt32(D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32)?
            }
            (Stage::Blur(_), 2) => PropertyValue::CreateUInt32(D2D1_BORDER_MODE_HARD.0 as u32)?,
            (Stage::Saturate(_), 0) => PropertyValue::CreateSingle(LIGHT_SATURATION)?,
            _ => return Err(E_INVALIDARG.into()),
        }
        .cast()
    }

    fn GetSource(&self, index: u32) -> Result<IGraphicsEffectSource> {
        match (&self.0, index) {
            (Stage::Blur(source), 0) => source.cast(),
            (Stage::Saturate(source), 0) => source.resolve(),
            _ => Err(E_INVALIDARG.into()),
        }
    }

    fn GetSourceCount(&self) -> Result<u32> {
        Ok(1)
    }
}

struct Layer {
    _target: DesktopWindowTarget,
    visual: SpriteVisual,
    dark_brush: CompositionEffectBrush,
    light_brush: CompositionEffectBrush,
    _compositor: Compositor,
}

impl Layer {
    fn create(hwnd: HWND) -> Result<Self> {
        let compositor = Compositor::new()?;
        let interop = compositor.cast::<ICompositorDesktopInterop>()?;
        // The existing DirectComposition foreground owns this HWND's topmost target.
        let target = unsafe { interop.CreateDesktopWindowTarget(hwnd, false)? };
        let host = BOOL(1);
        let host_enabled = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                (&host as *const BOOL).cast(),
                size_of::<BOOL>() as u32,
            )
        }
        .is_ok();
        let backdrop = if host_enabled {
            compositor.CreateHostBackdropBrush()?
        } else {
            compositor.CreateBackdropBrush()?
        };

        let source = HSTRING::from("Backdrop");
        let parameter = CompositionEffectSourceParameter::Create(&source)?;
        let blur: IGraphicsEffect = BackdropEffect(Stage::Blur(parameter)).into();
        let make_brush = |effect: &IGraphicsEffect| -> Result<CompositionEffectBrush> {
            let brush = compositor.CreateEffectFactory(effect)?.CreateBrush()?;
            brush.SetSourceParameter(&source, &backdrop)?;
            Ok(brush)
        };
        let dark_brush = make_brush(&blur)?;
        let light_brush = (|| {
            let input = AgileReference::new(&blur.cast::<IGraphicsEffectSource>()?)?;
            // Boost only the backdrop's color; the foreground tint still anchors neutral tones.
            let effect: IGraphicsEffect = BackdropEffect(Stage::Saturate(input)).into();
            make_brush(&effect)
        })()
        .unwrap_or_else(|err| {
            let _ = writeln!(io::stderr(), "Backdrop saturation unavailable: {err}");
            dark_brush.clone()
        });

        let fill = Vector2 { x: 1.0, y: 1.0 };
        let root = compositor.CreateContainerVisual()?;
        root.SetRelativeSizeAdjustment(fill)?;
        let visual = compositor.CreateSpriteVisual()?;
        visual.SetRelativeSizeAdjustment(fill)?;
        visual.SetIsVisible(false)?;
        root.Children()?.InsertAtTop(&visual)?;
        target.SetRoot(&root)?;
        Ok(Self {
            _target: target,
            visual,
            dark_brush,
            light_brush,
            _compositor: compositor,
        })
    }
}

#[derive(Default)]
pub struct Acrylic {
    layer: Option<Layer>,
    queue: Option<DispatcherQueueController>,
    pub visible: bool,
}

impl Acrylic {
    pub fn new(hwnd: HWND) -> Self {
        let mut acrylic = Self::default();
        let layer = (|| {
            if DispatcherQueue::GetForCurrentThread().is_err() {
                acrylic.queue = Some(unsafe {
                    CreateDispatcherQueueController(DispatcherQueueOptions {
                        dwSize: size_of::<DispatcherQueueOptions>() as u32,
                        threadType: DQTYPE_THREAD_CURRENT,
                        apartmentType: DQTAT_COM_NONE,
                    })?
                });
            }
            Layer::create(hwnd)
        })();
        match layer {
            Ok(layer) => acrylic.layer = Some(layer),
            Err(err) => {
                let _ = writeln!(io::stderr(), "Window backdrop unavailable: {err}");
            }
        }
        acrylic
    }

    pub fn apply_theme(&mut self, colors: &Palette) {
        let Some(layer) = &self.layer else { return };
        let brush = if colors.dark {
            &layer.dark_brush
        } else {
            &layer.light_brush
        };
        let enabled = colors.transparency_allowed && layer.visual.SetBrush(brush).is_ok();
        if enabled != self.visible {
            self.visible = layer.visual.SetIsVisible(enabled).is_ok() && enabled;
        }
    }

    pub fn detach(&mut self) {
        self.layer = None;
        self.visible = false;
    }

    pub fn shutdown(mut self) {
        self.detach();
        let Some(action) = self
            .queue
            .as_ref()
            .and_then(|queue| queue.ShutdownQueueAsync().ok())
        else {
            return;
        };
        // The UI thread must dispatch the queue's shutdown messages before leaving its STA.
        let thread = unsafe { GetCurrentThreadId() };
        if action
            .when(move |_| {
                let _ = unsafe { PostThreadMessageW(thread, WM_NULL, WPARAM(0), LPARAM(0)) };
            })
            .is_ok()
        {
            let mut msg = MSG::default();
            while matches!(action.Status(), Ok(AsyncStatus::Started))
                && unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0
            {
                unsafe { DispatchMessageW(&msg) };
            }
        }
    }
}

pub fn apply(hwnd: HWND, colors: &Palette, transient: bool) {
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

    let corner = DWMWCP_ROUND;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const c_void,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        )
    };

    let material: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_NONE;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &material as *const _ as *const c_void,
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        )
    };

    // Extending 1px of DWM frame into the client area preserves Win11 native rounded corners and drop shadow
    // while our custom WM_NCCALCSIZE removes the standard OS caption bar.
    let margins = if transient {
        MARGINS::default()
    } else {
        MARGINS {
            cxLeftWidth: 0,
            cxRightWidth: 0,
            cyTopHeight: 1,
            cyBottomHeight: 0,
        }
    };
    let _ = unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) };
}
