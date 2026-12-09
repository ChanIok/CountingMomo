pub mod comparison;

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Foundation::Metadata::ApiInformation;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{GetLastError, HWND, POINT, RECT, WAIT_FAILED, WAIT_TIMEOUT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11Resource, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsWindow};
use windows::core::{Error as WinError, HSTRING, Interface};

use crate::core::{Error, error, with_detail};
use crate::features::scan::capture::comparison::ComparisonState;
use crate::features::scan::state::{EventHandle, ScanControl, WorkerContext};
use crate::features::scan::types::BoxRect;
use crate::vision::{BgrImage, Rect};

const FRAME_POOL_SIZE: i32 = 2;

#[derive(Debug, Clone, Copy, Default)]
pub struct Settings {
    pub width: i32,
    pub height: i32,
    pub comparison_rect: BoxRect,
    pub stable_seconds: f64,
    /// 0 for exact bit-level comparison; >0 for per-channel (0..=255) tolerance.
    pub channel_tolerance: u8,
    /// Fraction of pixels in `comparison_rect` allowed to exceed `channel_tolerance`.
    pub max_diff_fraction: f64,
}

#[derive(Debug, Clone)]
pub struct Frame {
    pub source_time: i64,
    pub bgr: BgrImage,
}

/// Scoped read-only D3D11 resource mapping that always calls `Unmap` on drop.
pub(super) struct MappedRead<'a> {
    context: &'a ID3D11DeviceContext,
    resource: &'a ID3D11Resource,
    mapped: D3D11_MAPPED_SUBRESOURCE,
}

impl<'a> MappedRead<'a> {
    pub(super) fn map(
        context: &'a ID3D11DeviceContext,
        resource: &'a ID3D11Resource,
    ) -> windows::core::Result<Self> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { context.Map(resource, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }?;
        Ok(Self {
            context,
            resource,
            mapped,
        })
    }

    pub(super) fn row_pitch(&self) -> usize {
        self.mapped.RowPitch as usize
    }

    pub(super) fn as_bytes(&self, len: usize) -> Option<&[u8]> {
        if self.mapped.pData.is_null() {
            return None;
        }
        Some(unsafe { std::slice::from_raw_parts(self.mapped.pData as *const u8, len) })
    }

    pub(super) fn read_u32(&self) -> Option<u32> {
        if self.mapped.pData.is_null() {
            return None;
        }
        Some(unsafe { std::ptr::read_unaligned(self.mapped.pData as *const u32) })
    }
}

impl Drop for MappedRead<'_> {
    fn drop(&mut self) {
        unsafe { self.context.Unmap(self.resource, 0) };
    }
}

#[derive(Default)]
pub struct CaptureState {
    pub hwnd: HWND,
    pub settings: Settings,
    pub last_source_time: i64,
    pub awaiting_target_size: bool,
    pub frame_ready: Option<Arc<EventHandle>>,
    pub frame_token: Option<i64>,
    pub pool_size: SizeInt32,
    // Drop capture dependents before the underlying D3D11/WinRT devices.
    pub session: Option<GraphicsCaptureSession>,
    pub pool: Option<Direct3D11CaptureFramePool>,
    pub item: Option<GraphicsCaptureItem>,
    pub comparison: ComparisonState,
    pub staging: Option<ID3D11Texture2D>,
    pub context: Option<ID3D11DeviceContext>,
    pub runtime_device: Option<IDirect3DDevice>,
    pub device: Option<ID3D11Device>,
}

fn win_err(op: &str, err: WinError) -> Error {
    with_detail(
        error("error.unexpected"),
        format!("{op}: {}", err.message()),
    )
}

fn client_box(
    hwnd: HWND,
    frame_width: i32,
    frame_height: i32,
    width: i32,
    height: i32,
) -> Result<Option<Rect>, Error> {
    if frame_width == width && frame_height == height {
        return Ok(Some(Rect::new(0, 0, width, height)));
    }
    let mut origin = POINT::default();
    if !unsafe { ClientToScreen(hwnd, &mut origin) }.as_bool() {
        return Err(with_detail(
            error("error.window.control_failed"),
            "client_origin_failed",
        ));
    }

    let mut bounds = Vec::with_capacity(2);
    let mut rect = RECT::default();
    if unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut c_void,
            size_of::<RECT>() as u32,
        )
    }
    .is_ok()
    {
        bounds.push(rect);
    }
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() {
        bounds.push(rect);
    }

    for b in bounds {
        let x = origin.x - b.left;
        let y = origin.y - b.top;
        if b.right - b.left == frame_width
            && b.bottom - b.top == frame_height
            && x >= 0
            && y >= 0
            && x + width <= frame_width
            && y + height <= frame_height
        {
            return Ok(Some(Rect::new(x, y, width, height)));
        }
    }
    Ok(None)
}

fn process_frame<F>(
    capture: &mut CaptureState,
    frame: &mut Option<Direct3D11CaptureFrame>,
    deadline: Instant,
    check: &F,
) -> Result<Option<Frame>, Error>
where
    F: Fn() -> Result<(), Error>,
{
    let settings = capture.settings;
    let frame_ref = frame.as_ref().unwrap();
    let source = frame_ref
        .SystemRelativeTime()
        .map_err(|e| win_err("capture_read", e))?
        .duration;
    let content = frame_ref
        .ContentSize()
        .map_err(|e| win_err("capture_read", e))?;
    if content.Width <= 0 || content.Height <= 0 {
        return Ok(None);
    }

    if capture.awaiting_target_size
        && (content.Width != capture.pool_size.Width || content.Height != capture.pool_size.Height)
    {
        if let Some(f) = frame.take() {
            f.Close().map_err(|e| win_err("capture_read", e))?;
        }
        let runtime_device = capture.runtime_device.as_ref().unwrap();
        let pool = capture.pool.as_ref().unwrap();
        pool.Recreate(
            runtime_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            FRAME_POOL_SIZE,
            content,
        )
        .map_err(|e| win_err("capture_read", e))?;
        capture.pool_size = content;
        return Ok(None);
    }

    let surface = frame_ref
        .Surface()
        .map_err(|e| win_err("capture_read", e))?;
    let access: IDirect3DDxgiInterfaceAccess =
        surface.cast().map_err(|e| win_err("capture_read", e))?;
    let texture: ID3D11Texture2D =
        unsafe { access.GetInterface() }.map_err(|e| win_err("capture_read", e))?;

    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };
    if content.Width > desc.Width as i32 || content.Height > desc.Height as i32 {
        return Ok(None);
    }

    let Some(area) = client_box(
        capture.hwnd,
        content.Width,
        content.Height,
        settings.width,
        settings.height,
    )?
    else {
        if !capture.awaiting_target_size {
            return Err(with_detail(
                error("error.scan.interrupted"),
                "client_region_unknown",
            ));
        }
        return Ok(None);
    };
    capture.awaiting_target_size = false;

    let client = RECT {
        left: area.x,
        top: area.y,
        right: area.x + area.width,
        bottom: area.y + area.height,
    };

    let Some(changed) = comparison::update(capture, &texture, client, deadline, check)? else {
        return Ok(None);
    };

    let gpu = &mut capture.comparison;
    gpu.last_accepted_source = source;
    if changed {
        gpu.awaiting_change = false;
        gpu.stable_since_source = source;
        gpu.stable_since_wall = Some(Instant::now());
    } else if gpu.awaiting_change {
        return Ok(None);
    } else if gpu.stable_since_source == 0 {
        gpu.stable_since_source = source;
        gpu.stable_since_wall = Some(Instant::now());
    }

    let stable_seconds = (source - gpu.stable_since_source) as f64 / 10_000_000.0;
    if source == gpu.stable_since_source || stable_seconds < settings.stable_seconds {
        return Ok(None);
    }

    readback_texture(capture, &texture, client, source, deadline, check)
}

fn readback_texture<F>(
    capture: &CaptureState,
    texture: &ID3D11Texture2D,
    client: RECT,
    source: i64,
    deadline: Instant,
    check: &F,
) -> Result<Option<Frame>, Error>
where
    F: Fn() -> Result<(), Error>,
{
    let settings = capture.settings;
    {
        let context = capture.context.as_ref().unwrap();
        let staging = capture.staging.as_ref().unwrap();
        let src_box = D3D11_BOX {
            left: client.left as u32,
            top: client.top as u32,
            front: 0,
            right: client.right as u32,
            bottom: client.bottom as u32,
            back: 1,
        };
        unsafe {
            context.CopySubresourceRegion(staging, 0, 0, 0, 0, texture, 0, Some(&src_box));
        }
    }

    if !comparison::finish(capture, deadline, check)? {
        return Ok(None);
    }

    let context = capture.context.as_ref().unwrap();
    let staging = capture.staging.as_ref().unwrap();
    let mapped = MappedRead::map(context, staging).map_err(|e| win_err("capture_read", e))?;

    let width = settings.width as usize;
    let height = settings.height as usize;
    let row_pitch = mapped.row_pitch();
    let min_pitch = width
        .checked_mul(4)
        .ok_or_else(|| with_detail(error("error.unexpected"), "capture_pitch_overflow"))?;
    let total_bytes = row_pitch
        .checked_mul(height)
        .filter(|_| row_pitch >= min_pitch)
        .ok_or_else(|| with_detail(error("error.unexpected"), "capture_invalid_pitch"))?;
    let src_slice = mapped
        .as_bytes(total_bytes)
        .ok_or_else(|| with_detail(error("error.unexpected"), "capture_null_map"))?;
    let bgr = BgrImage::from_bgra_pitched(width, height, src_slice, row_pitch);
    drop(mapped);

    Ok(Some(Frame {
        source_time: source,
        bgr,
    }))
}

pub fn read_reference<F>(
    capture: &CaptureState,
    deadline: Instant,
    check: &F,
) -> Result<Option<Frame>, Error>
where
    F: Fn() -> Result<(), Error>,
{
    if !capture.comparison.reference_valid {
        return Ok(None);
    }
    let reference = capture
        .comparison
        .reference
        .as_ref()
        .ok_or_else(|| with_detail(error("error.unexpected"), "capture_not_started"))?;
    let client = RECT {
        left: 0,
        top: 0,
        right: capture.settings.width,
        bottom: capture.settings.height,
    };
    readback_texture(
        capture,
        reference,
        client,
        capture.comparison.last_accepted_source,
        deadline,
        check,
    )
}

fn read_frame<F>(
    capture: &mut CaptureState,
    after_source_time: i64,
    deadline: Instant,
    check: &F,
) -> Result<(bool, Option<Frame>), Error>
where
    F: Fn() -> Result<(), Error>,
{
    let mut frame = match capture.pool.as_ref().unwrap().TryGetNextFrame() {
        Ok(f) => Some(f),
        Err(err) if err.code().is_ok() => None,
        Err(err) => {
            // TryGetNextFrame returns S_OK with null ABI (mapped to Error::empty) when no frame is ready.
            if err.code().0 == 0 {
                None
            } else {
                return Err(win_err("capture_read", err));
            }
        }
    };

    let had_frame = frame.is_some();
    let mut result: Result<Option<Frame>, Error> = Ok(None);
    if let Some(f) = frame.as_ref() {
        match f.SystemRelativeTime() {
            Ok(ts) => {
                let relative = ts.duration;
                if relative > after_source_time.max(capture.last_source_time) {
                    capture.last_source_time = relative;
                    result = process_frame(capture, &mut frame, deadline, check);
                }
            }
            Err(err) => {
                result = Err(win_err("capture_read", err));
            }
        }
    }

    if let Some(f) = frame.take()
        && let Err(close_err) = f.Close().map_err(|e| win_err("capture_read", e))
    {
        match &mut result {
            Ok(_) => result = Err(close_err),
            Err(existing) => existing.related.push(close_err),
        }
    }

    result.map(|out| (had_frame, out))
}

pub fn source_time() -> i64 {
    let mut counter = 0i64;
    let mut frequency = 1i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut counter);
        let _ = QueryPerformanceFrequency(&mut frequency);
    }
    const TICKS_PER_SECOND: i128 = 10_000_000;
    let secs = (counter / frequency) as i128 * TICKS_PER_SECOND;
    let rem = (counter % frequency) as i128 * TICKS_PER_SECOND / (frequency as i128);
    (secs + rem) as i64
}

pub fn start(ctx: &mut WorkerContext, hwnd: HWND, settings: Settings) -> Result<(), Error> {
    if ctx.capture.session.is_some() || ctx.capture.pool.is_some() || ctx.capture.item.is_some() {
        return Err(with_detail(
            error("error.unexpected"),
            "capture_already_started",
        ));
    }

    let area = settings.comparison_rect;
    if settings.width <= 0
        || settings.height <= 0
        || settings.width > 16384
        || settings.height > 16384
        || area[0] < 0
        || area[1] < 0
        || area[2] <= area[0]
        || area[3] <= area[1]
        || area[2] > settings.width
        || area[3] > settings.height
        || !settings.stable_seconds.is_finite()
        || settings.stable_seconds <= 0.0
    {
        return Err(with_detail(
            error("error.unexpected"),
            "capture_invalid_settings",
        ));
    }

    let result: Result<(), Error> = (|| {
        if !GraphicsCaptureSession::IsSupported().map_err(|e| win_err("capture_start", e))? {
            return Err(with_detail(
                error("error.system.unsupported"),
                "wgc_unsupported",
            ));
        }

        let has_cursor_control = ApiInformation::IsPropertyPresent(
            &HSTRING::from("Windows.Graphics.Capture.GraphicsCaptureSession"),
            &HSTRING::from("IsCursorCaptureEnabled"),
        )
        .map_err(|e| win_err("capture_start", e))?;
        if !has_cursor_control {
            return Err(with_detail(
                error("error.system.unsupported"),
                "cursor_control_unsupported",
            ));
        }

        let frame_ready =
            Arc::new(EventHandle::create_auto_reset().map_err(|e| win_err("capture_start", e))?);
        let callback_signal = Arc::clone(&frame_ready);

        ctx.capture.frame_ready = Some(Arc::clone(&frame_ready));
        *ctx.control.frame_ready.lock().unwrap() = Some(frame_ready);
        ctx.capture.hwnd = hwnd;
        ctx.capture.settings = settings;
        ctx.capture.awaiting_target_size = true;

        let levels = [D3D_FEATURE_LEVEL_11_0];
        let mut device = None;
        let mut context = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(|e| win_err("capture_start", e))?;

        ctx.capture.device = device;
        ctx.capture.context = context;

        comparison::initialize(&mut ctx.capture)?;

        let dxgi: IDXGIDevice = ctx
            .capture
            .device
            .as_ref()
            .unwrap()
            .cast()
            .map_err(|e| win_err("capture_start", e))?;
        let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .map_err(|e| win_err("capture_start", e))?;
        let runtime_device: IDirect3DDevice = inspectable
            .cast()
            .map_err(|e| win_err("capture_start", e))?;
        ctx.capture.runtime_device = Some(runtime_device.clone());

        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| win_err("capture_start", e))?;
        let item: GraphicsCaptureItem =
            unsafe { interop.CreateForWindow(hwnd) }.map_err(|e| win_err("capture_start", e))?;
        let pool_size = item.Size().map_err(|e| win_err("capture_start", e))?;
        ctx.capture.pool_size = pool_size;
        ctx.capture.item = Some(item.clone());

        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &runtime_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            FRAME_POOL_SIZE,
            pool_size,
        )
        .map_err(|e| win_err("capture_start", e))?;
        ctx.capture.pool = Some(pool.clone());

        let handler = TypedEventHandler::new(move |_, _| {
            callback_signal.signal();
            Ok(())
        });
        let frame_token = pool
            .FrameArrived(&handler)
            .map_err(|e| win_err("capture_start", e))?;
        ctx.capture.frame_token = Some(frame_token);

        let session = pool
            .CreateCaptureSession(&item)
            .map_err(|e| win_err("capture_start", e))?;
        ctx.capture.session = Some(session.clone());
        session
            .SetIsCursorCaptureEnabled(false)
            .map_err(|e| win_err("capture_start", e))?;
        session
            .StartCapture()
            .map_err(|e| win_err("capture_start", e))?;
        Ok(())
    })();

    if let Err(mut failure) = result {
        if let Err(stop_err) = stop(&mut ctx.capture, &ctx.control) {
            failure.related.push(stop_err);
        }
        return Err(failure);
    }
    Ok(())
}

pub fn wait_stable_frame<F>(
    capture: &mut CaptureState,
    after_source_time: i64,
    deadline: Instant,
    check: F,
    require_change: bool,
) -> Result<Option<Frame>, Error>
where
    F: Fn() -> Result<(), Error>,
{
    if capture.session.is_none() {
        return Err(with_detail(
            error("error.unexpected"),
            "capture_not_started",
        ));
    }
    let frame_ready = Arc::clone(
        capture
            .frame_ready
            .as_ref()
            .ok_or_else(|| with_detail(error("error.unexpected"), "capture_not_started"))?,
    );

    capture.comparison.stable_since_source = 0;
    capture.comparison.stable_since_wall = None;
    capture.comparison.awaiting_change = require_change;

    loop {
        check()?;
        if !unsafe { IsWindow(Some(capture.hwnd)) }.as_bool() {
            return Err(with_detail(
                error("error.game.not_running"),
                "capture_window_closed",
            ));
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }

        // Always drain any frame already queued in the WGC pool before waiting on `frame_ready`.
        let (had_frame, frame) = read_frame(capture, after_source_time, deadline, &check)?;
        if let Some(frame) = frame {
            check()?;
            if Instant::now() >= deadline {
                return Ok(None);
            }
            return Ok(Some(frame));
        }
        if had_frame {
            continue;
        }

        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(50));
        let millis = remaining.as_millis().max(1) as u32;
        let waited = unsafe { WaitForSingleObject(frame_ready.raw(), millis) };
        if waited == WAIT_TIMEOUT {
            // Remote streams (e.g. Moonlight) pause frame delivery once the image stops changing.
            let idle_ready = !capture.comparison.awaiting_change
                && capture.comparison.reference_valid
                && capture.comparison.last_accepted_source > after_source_time
                && capture.comparison.stable_since_wall.is_some_and(|since| {
                    since.elapsed().as_secs_f64() >= capture.settings.stable_seconds
                });
            if idle_ready {
                return read_reference(capture, deadline, &check);
            }
            continue;
        }
        if waited == WAIT_FAILED {
            let code = unsafe { GetLastError().0 };
            return Err(with_detail(
                error("error.unexpected"),
                format!("WaitForSingleObject(frame_ready): Win32={code}"),
            ));
        }
    }
}

pub fn stop(capture: &mut CaptureState, ctrl: &ScanControl) -> Result<(), Error> {
    let mut failure: Option<Error> = None;
    let mut record = |res: Result<(), WinError>| {
        if let Err(err) = res {
            let wrapped = win_err("capture_stop", err);
            match &mut failure {
                None => failure = Some(wrapped),
                Some(first) => first.related.push(wrapped),
            }
        }
    };

    if let Some(session) = capture.session.take() {
        record(session.Close());
    }
    if let Some(pool) = capture.pool.take() {
        if let Some(token) = capture.frame_token.take() {
            record(pool.RemoveFrameArrived(token));
        }
        record(pool.Close());
    }
    capture.frame_token = None;

    capture.item = None;
    capture.comparison = ComparisonState::default();
    capture.staging = None;
    capture.context = None;
    capture.runtime_device = None;
    capture.device = None;
    capture.pool_size = SizeInt32::default();
    capture.hwnd = HWND::default();
    capture.settings = Settings::default();
    capture.last_source_time = 0;
    capture.awaiting_target_size = false;

    {
        let mut guard = ctrl.frame_ready.lock().unwrap();
        *guard = None;
    }
    capture.frame_ready = None;

    match failure {
        Some(err) => Err(err),
        None => Ok(()),
    }
}
