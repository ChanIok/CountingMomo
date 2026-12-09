use windows::Win32::Graphics::Direct2D::{ID2D1Device, ID2D1Factory1};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::DirectComposition::IDCompositionDesktopDevice;
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;

#[derive(Default)]
pub struct State {
    // Drop dependents before the underlying D2D/D3D devices they were created from.
    pub composition: Option<IDCompositionDesktopDevice>,
    pub write: Option<IDWriteFactory>,
    #[allow(dead_code)]
    pub d2d: Option<ID2D1Device>,
    #[allow(dead_code)]
    pub factory: Option<ID2D1Factory1>,
    pub d3d: Option<ID3D11Device>,
}
