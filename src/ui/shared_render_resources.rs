use windows::Win32::Graphics::Direct2D::{ID2D1Device, ID2D1Factory1};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::DirectComposition::IDCompositionDesktopDevice;
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;

#[derive(Default)]
pub struct State {
    pub d3d: Option<ID3D11Device>,
    // Kept alive for the lifetime of the derived DirectComposition device.
    #[allow(dead_code)]
    pub factory: Option<ID2D1Factory1>,
    #[allow(dead_code)]
    pub d2d: Option<ID2D1Device>,
    pub write: Option<IDWriteFactory>,
    pub composition: Option<IDCompositionDesktopDevice>,
}
