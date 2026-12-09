use std::path::Path;

use windows::Win32::Foundation::{E_INVALIDARG, E_UNEXPECTED, GENERIC_WRITE};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat24bppBGR,
    IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapEncoderNoCache,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{PCWSTR, Result as WinResult};

use crate::core::{Error, error, with_detail};
use crate::utils::string::{path_utf8, to_wide_os};
use crate::vision::BgrImage;

pub fn load_memory(bytes: &[u8], name: &str) -> Result<BgrImage, Error> {
    let loaded: WinResult<BgrImage> = (|| unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        let decoder = factory.CreateDecoderFromStream(
            &stream,
            std::ptr::null(),
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &frame,
            &GUID_WICPixelFormat24bppBGR,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;

        let mut width = 0u32;
        let mut height = 0u32;
        converter.GetSize(&mut width, &mut height)?;
        if width == 0
            || height == 0
            || width > i32::MAX as u32
            || height > i32::MAX as u32
            || (width as u64) * (height as u64) * 3 > u32::MAX as u64
        {
            return Err(E_INVALIDARG.into());
        }

        let stride = width * 3;
        let mut data = vec![0u8; (stride as usize) * (height as usize)];
        converter.CopyPixels(std::ptr::null(), stride, &mut data)?;
        Ok(BgrImage::from_raw(width as usize, height as usize, data))
    })();

    loaded.map_err(|err| {
        with_detail(
            error("error.app.corrupted"),
            format!("load_memory {name}: {:08x}", err.code().0 as u32),
        )
    })
}

pub fn save_png(path: &Path, bgr: &BgrImage) -> Result<(), Error> {
    if bgr.is_empty() {
        return Err(with_detail(
            error("error.storage.write_failed"),
            "save_png: empty image",
        ));
    }

    let wide = to_wide_os(path.as_os_str());
    let saved: WinResult<()> = (|| unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromFilename(PCWSTR(wide.as_ptr()), GENERIC_WRITE.0)?;

        let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;

        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or(E_UNEXPECTED)?;
        frame.Initialize(None)?;
        frame.SetSize(bgr.width() as u32, bgr.height() as u32)?;

        let mut format = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut format)?;
        if format != GUID_WICPixelFormat24bppBGR {
            return Err(E_UNEXPECTED.into());
        }

        let stride = (bgr.width() * 3) as u32;
        frame.WritePixels(bgr.height() as u32, stride, bgr.as_bytes())?;
        frame.Commit()?;
        encoder.Commit()?;
        Ok(())
    })();

    saved.map_err(|err| {
        with_detail(
            error("error.storage.write_failed"),
            format!("save_png {}: {:08x}", path_utf8(path), err.code().0 as u32),
        )
    })
}
