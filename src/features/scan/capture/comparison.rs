use std::ffi::c_void;
use std::mem::size_of;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_ENABLE_STRICTNESS, D3DCompile};
use windows::Win32::Graphics::Direct3D::{D3D_SRV_DIMENSION_TEXTURE2D, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_ASYNC_GETDATA_DONOTFLUSH, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BIND_UNORDERED_ACCESS, D3D11_BOX, D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_READ,
    D3D11_FORMAT_SUPPORT_SHADER_LOAD, D3D11_QUERY_DESC, D3D11_QUERY_EVENT,
    D3D11_RESOURCE_MISC_BUFFER_STRUCTURED, D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_TEX2D_SRV,
    D3D11_TEXTURE2D_DESC, D3D11_UAV_DIMENSION_BUFFER, D3D11_UNORDERED_ACCESS_VIEW_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, ID3D11Buffer, ID3D11ComputeShader, ID3D11Query,
    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11UnorderedAccessView,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::core::{BOOL, Error as WinError, s};

use crate::core::{Error, error, with_detail};
use crate::features::scan::capture::{CaptureState, MappedRead};

const SHADER_SOURCE: &str = r#"
Texture2D<float4> current : register(t0);
Texture2D<float4> previous : register(t1);
RWStructuredBuffer<uint> changed : register(u0);

cbuffer Comparison : register(b0) {
    uint2 source_origin;
    uint2 comparison_origin;
    uint2 extent;
    uint tolerance;
    uint padding;
};

groupshared uint differences[256];

[numthreads(16, 16, 1)]
void main(uint3 position : SV_DispatchThreadID, uint index : SV_GroupIndex) {
    uint different = 0;
    if (all(position.xy < extent)) {
        uint2 pixel = comparison_origin + position.xy;
        float3 curr_rgb = current.Load(int3(source_origin + pixel, 0)).rgb;
        float3 prev_rgb = previous.Load(int3(pixel, 0)).rgb;
        if (tolerance == 0) {
            different = any(curr_rgb != prev_rgb) ? 1 : 0;
        } else {
            float3 diff = abs(curr_rgb - prev_rgb) * 255.0;
            different = (max(diff.r, max(diff.g, diff.b)) > (float)tolerance) ? 1 : 0;
        }
    }
    differences[index] = different;
    GroupMemoryBarrierWithGroupSync();
    for (uint stride = 128; stride > 0; stride >>= 1) {
        if (index < stride) {
            differences[index] += differences[index + stride];
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (index == 0 && differences[0] != 0) {
        InterlockedAdd(changed[0], differences[0]);
    }
}
"#;

#[repr(C)]
struct Constants {
    source_origin: [u32; 2],
    comparison_origin: [u32; 2],
    extent: [u32; 2],
    tolerance: u32,
    padding: u32,
}

const _: () = assert!(size_of::<Constants>() == 32);

#[derive(Default)]
pub struct ComparisonState {
    // Drop views before their backing texture/buffer resources.
    pub reference_view: Option<ID3D11ShaderResourceView>,
    pub reference: Option<ID3D11Texture2D>,
    pub shader: Option<ID3D11ComputeShader>,
    pub constants: Option<ID3D11Buffer>,
    pub changed_view: Option<ID3D11UnorderedAccessView>,
    pub changed: Option<ID3D11Buffer>,
    pub changed_readback: Option<ID3D11Buffer>,
    pub completed: Option<ID3D11Query>,
    pub reference_valid: bool,
    pub awaiting_change: bool,
    pub stable_since_source: i64,
    pub stable_since_wall: Option<Instant>,
    pub last_accepted_source: i64,
}

fn gpu_error(err: WinError) -> Error {
    with_detail(error("error.unexpected"), format!("gpu: {}", err.message()))
}

fn blob_bytes(blob: &ID3DBlob) -> Option<&[u8]> {
    let ptr = unsafe { blob.GetBufferPointer() } as *const u8;
    let len = unsafe { blob.GetBufferSize() };
    if ptr.is_null() || len == 0 {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(ptr, len) })
}

pub fn initialize(capture: &mut CaptureState) -> Result<(), Error> {
    let device = capture
        .device
        .as_ref()
        .ok_or_else(|| with_detail(error("error.unexpected"), "capture_not_started"))?;

    let support =
        unsafe { device.CheckFormatSupport(DXGI_FORMAT_B8G8R8A8_UNORM) }.map_err(gpu_error)?;
    if (support & D3D11_FORMAT_SUPPORT_SHADER_LOAD.0 as u32) == 0 {
        return Err(with_detail(
            error("error.system.unsupported"),
            "shader_input_unsupported",
        ));
    }

    let mut bytecode: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let compiled = unsafe {
        D3DCompile(
            SHADER_SOURCE.as_ptr() as *const c_void,
            SHADER_SOURCE.len(),
            None,
            None,
            None,
            s!("main"),
            s!("cs_5_0"),
            D3DCOMPILE_ENABLE_STRICTNESS,
            0,
            &mut bytecode,
            Some(&mut errors),
        )
    };
    if compiled.is_err() {
        let mut failure = with_detail(error("error.unexpected"), "shader_compile_failed");
        if let Some(blob) = errors
            && let Some(slice) = blob_bytes(&blob)
        {
            failure.detail = String::from_utf8_lossy(slice).into_owned();
        }
        return Err(failure);
    }
    let bytecode =
        bytecode.ok_or_else(|| with_detail(error("error.unexpected"), "shader_compile_failed"))?;

    let shader_slice = blob_bytes(&bytecode)
        .ok_or_else(|| with_detail(error("error.unexpected"), "shader_compile_failed"))?;
    let mut shader = None;
    unsafe { device.CreateComputeShader(shader_slice, None, Some(&mut shader)) }
        .map_err(gpu_error)?;

    let mut tex_desc = D3D11_TEXTURE2D_DESC {
        Width: capture.settings.width as u32,
        Height: capture.settings.height as u32,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        ..Default::default()
    };
    let mut reference = None;
    unsafe { device.CreateTexture2D(&tex_desc, None, Some(&mut reference)) }.map_err(gpu_error)?;
    let reference = reference.unwrap();

    let mut reference_view = None;
    unsafe { device.CreateShaderResourceView(&reference, None, Some(&mut reference_view)) }
        .map_err(gpu_error)?;

    tex_desc.Usage = D3D11_USAGE_STAGING;
    tex_desc.BindFlags = 0;
    tex_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    let mut staging = None;
    unsafe { device.CreateTexture2D(&tex_desc, None, Some(&mut staging)) }.map_err(gpu_error)?;

    let mut buf_desc = D3D11_BUFFER_DESC {
        ByteWidth: size_of::<Constants>() as u32,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        ..Default::default()
    };
    let mut constants = None;
    unsafe { device.CreateBuffer(&buf_desc, None, Some(&mut constants)) }.map_err(gpu_error)?;

    buf_desc.ByteWidth = size_of::<u32>() as u32;
    buf_desc.BindFlags = D3D11_BIND_UNORDERED_ACCESS.0 as u32;
    buf_desc.MiscFlags = D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32;
    buf_desc.StructureByteStride = size_of::<u32>() as u32;
    let mut changed = None;
    unsafe { device.CreateBuffer(&buf_desc, None, Some(&mut changed)) }.map_err(gpu_error)?;
    let changed = changed.unwrap();

    let mut uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
        ViewDimension: D3D11_UAV_DIMENSION_BUFFER,
        ..Default::default()
    };
    uav_desc.Anonymous.Buffer.NumElements = 1;
    let mut changed_view = None;
    unsafe { device.CreateUnorderedAccessView(&changed, Some(&uav_desc), Some(&mut changed_view)) }
        .map_err(gpu_error)?;

    buf_desc.Usage = D3D11_USAGE_STAGING;
    buf_desc.BindFlags = 0;
    buf_desc.MiscFlags = 0;
    buf_desc.StructureByteStride = 0;
    buf_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    let mut changed_readback = None;
    unsafe { device.CreateBuffer(&buf_desc, None, Some(&mut changed_readback)) }
        .map_err(gpu_error)?;

    let query_desc = D3D11_QUERY_DESC {
        Query: D3D11_QUERY_EVENT,
        MiscFlags: 0,
    };
    let mut completed = None;
    unsafe { device.CreateQuery(&query_desc, Some(&mut completed)) }.map_err(gpu_error)?;

    capture.staging = staging;
    capture.comparison = ComparisonState {
        reference: Some(reference),
        reference_view,
        shader,
        constants,
        changed: Some(changed),
        changed_view,
        changed_readback,
        completed,
        reference_valid: false,
        awaiting_change: false,
        stable_since_source: 0,
        stable_since_wall: None,
        last_accepted_source: 0,
    };
    Ok(())
}

pub fn finish<F>(capture: &CaptureState, deadline: Instant, check: &F) -> Result<bool, Error>
where
    F: Fn() -> Result<(), Error>,
{
    let context = capture
        .context
        .as_ref()
        .ok_or_else(|| with_detail(error("error.unexpected"), "capture_not_started"))?;
    let completed_query = capture
        .comparison
        .completed
        .as_ref()
        .ok_or_else(|| with_detail(error("error.unexpected"), "capture_not_started"))?;

    let mut interrupted: Option<Error> = None;
    let mut timed_out = false;

    unsafe {
        context.End(completed_query);
        context.Flush();
    }

    loop {
        if interrupted.is_none() {
            if let Err(err) = check() {
                interrupted = Some(err);
            } else if Instant::now() >= deadline {
                timed_out = true;
            }
        }

        let mut completed = BOOL(0);
        let status = unsafe {
            context.GetData(
                completed_query,
                Some(&mut completed as *mut BOOL as *mut c_void),
                size_of::<BOOL>() as u32,
                D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
            )
        };
        if let Err(err) = status {
            let err = gpu_error(err);
            if let Some(mut first) = interrupted {
                first.related.push(err);
                return Err(first);
            }
            return Err(err);
        }
        if completed.as_bool() {
            if let Some(err) = interrupted {
                return Err(err);
            }
            return Ok(!timed_out);
        }

        thread::sleep(Duration::from_millis(1));
    }
}

pub fn update<F>(
    capture: &mut CaptureState,
    source: &ID3D11Texture2D,
    client: RECT,
    deadline: Instant,
    check: &F,
) -> Result<Option<bool>, Error>
where
    F: Fn() -> Result<(), Error>,
{
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { source.GetDesc(&mut desc) };
    if (desc.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32) == 0
        || desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
        || desc.ArraySize != 1
        || desc.SampleDesc.Count != 1
    {
        return Err(with_detail(
            error("error.system.unsupported"),
            "shader_input_unsupported",
        ));
    }

    let mut different = !capture.comparison.reference_valid;
    if capture.comparison.reference_valid {
        {
            let device = capture.device.as_ref().unwrap();
            let context = capture.context.as_ref().unwrap();
            let gpu = &capture.comparison;

            let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: desc.Format,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous:
                    windows::Win32::Graphics::Direct3D11::D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_SRV {
                            MostDetailedMip: 0,
                            MipLevels: 1,
                        },
                    },
            };
            let mut current = None;
            unsafe { device.CreateShaderResourceView(source, Some(&srv_desc), Some(&mut current)) }
                .map_err(gpu_error)?;

            let area = capture.settings.comparison_rect;
            let constants = Constants {
                source_origin: [client.left as u32, client.top as u32],
                comparison_origin: [area[0] as u32, area[1] as u32],
                extent: [(area[2] - area[0]) as u32, (area[3] - area[1]) as u32],
                tolerance: capture.settings.channel_tolerance as u32,
                padding: 0,
            };
            let constants_buf = gpu.constants.as_ref().unwrap();
            let changed_view = gpu.changed_view.as_ref().unwrap();

            unsafe {
                context.UpdateSubresource(
                    constants_buf,
                    0,
                    None,
                    &constants as *const Constants as *const c_void,
                    0,
                    0,
                );
                context.ClearUnorderedAccessViewUint(changed_view, &[0, 0, 0, 0]);

                let inputs = [current, gpu.reference_view.clone()];
                let outputs = [Some(changed_view.clone())];
                let buffers = [Some(constants_buf.clone())];

                context.CSSetShader(gpu.shader.as_ref().unwrap(), None);
                context.CSSetShaderResources(0, Some(&inputs));
                context.CSSetUnorderedAccessViews(0, 1, Some(outputs.as_ptr()), None);
                context.CSSetConstantBuffers(0, Some(&buffers));

                context.Dispatch(
                    constants.extent[0].div_ceil(16),
                    constants.extent[1].div_ceil(16),
                    1,
                );

                let no_inputs: [Option<ID3D11ShaderResourceView>; 2] = [None, None];
                let no_outputs: [Option<ID3D11UnorderedAccessView>; 1] = [None];
                let no_buffers: [Option<ID3D11Buffer>; 1] = [None];
                context.CSSetShaderResources(0, Some(&no_inputs));
                context.CSSetUnorderedAccessViews(0, 1, Some(no_outputs.as_ptr()), None);
                context.CSSetConstantBuffers(0, Some(&no_buffers));
                context.CSSetShader(None, None);

                context.CopyResource(
                    gpu.changed_readback.as_ref().unwrap(),
                    gpu.changed.as_ref().unwrap(),
                );
            }
        }

        if !finish(capture, deadline, check)? {
            return Ok(None);
        }

        let context = capture.context.as_ref().unwrap();
        let readback = capture.comparison.changed_readback.as_ref().unwrap();
        let mapped = MappedRead::map(context, readback).map_err(gpu_error)?;
        let value = mapped
            .read_u32()
            .ok_or_else(|| with_detail(error("error.unexpected"), "gpu_null_map"))?;
        drop(mapped);
        if capture.settings.channel_tolerance == 0 {
            different = value != 0;
        } else {
            let area = capture.settings.comparison_rect;
            let total = ((area[2] - area[0]) as u64) * ((area[3] - area[1]) as u64);
            let frac = if total > 0 {
                value as f64 / total as f64
            } else {
                0.0
            };
            different = frac > capture.settings.max_diff_fraction;
        }
    }

    if different {
        {
            let context = capture.context.as_ref().unwrap();
            let reference = capture.comparison.reference.as_ref().unwrap();
            let src_box = D3D11_BOX {
                left: client.left as u32,
                top: client.top as u32,
                front: 0,
                right: client.right as u32,
                bottom: client.bottom as u32,
                back: 1,
            };
            unsafe {
                context.CopySubresourceRegion(reference, 0, 0, 0, 0, source, 0, Some(&src_box));
            }
        }
        if !finish(capture, deadline, check)? {
            return Ok(None);
        }
        capture.comparison.reference_valid = true;
    }

    Ok(Some(different))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_shader_compiles_under_strictness() {
        let mut bytecode: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        let compiled = unsafe {
            D3DCompile(
                SHADER_SOURCE.as_ptr() as *const c_void,
                SHADER_SOURCE.len(),
                None,
                None,
                None,
                s!("main"),
                s!("cs_5_0"),
                D3DCOMPILE_ENABLE_STRICTNESS,
                0,
                &mut bytecode,
                Some(&mut errors),
            )
        };
        assert!(
            compiled.is_ok(),
            "HLSL compile failed: {:?}",
            compiled.err()
        );
        let blob = bytecode.expect("missing shader bytecode");
        assert!(unsafe { blob.GetBufferSize() } > 0);
    }
}
