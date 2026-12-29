use crate::video::Frame;
use windows::Win32::{
    Foundation::{HMODULE, HWND},
    Graphics::{
        Direct3D::D3D_DRIVER_TYPE_HARDWARE,
        Direct3D11::*,
        Dxgi::{Common::*, *},
    },
};
pub struct Renderer {
    swap: IDXGISwapChain,
    context: ID3D11DeviceContext,
    pub size: (u32, u32),
}
impl Renderer {
    pub fn new(
        window: windows_sys::Win32::Foundation::HWND,
        f: &Frame,
    ) -> windows::core::Result<Self> {
        let desc = DXGI_SWAP_CHAIN_DESC {
            BufferDesc: DXGI_MODE_DESC {
                Width: f.w,
                Height: f.h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                ..Default::default()
            },
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            OutputWindow: HWND(window),
            Windowed: true.into(),
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            ..Default::default()
        };
        let (mut swap, mut context, mut device) = (None, None, None);
        unsafe {
            D3D11CreateDeviceAndSwapChain(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&desc),
                Some(&mut swap),
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        Ok(Self {
            swap: swap.unwrap(),
            context: context.unwrap(),
            size: (f.w, f.h),
        })
    }
    pub fn show(&self, f: &Frame) -> windows::core::Result<()> {
        unsafe {
            let target: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            self.context
                .UpdateSubresource(&target, 0, None, f.pixels.as_ptr().cast(), f.w * 4, 0);
            self.swap.Present(0, DXGI_PRESENT(0)).ok()
        }
    }
}
