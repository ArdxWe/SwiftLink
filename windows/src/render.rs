use crate::video::Frame;
use std::{cell::Cell, mem::ManuallyDrop};
use windows::{
    Win32::{
        Foundation::{HMODULE, HWND},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
    },
    core::Interface,
};

enum UploadPath {
    /// Direct `D3D11_USAGE_DYNAMIC` upload with `WRITE_DISCARD` (zero extra GPU copy).
    Dynamic(ID3D11Texture2D),
    /// Double-buffered `STAGING` ring -> `DEFAULT` NV12 copy (avoids stalling on GPU).
    DoubleStaging {
        staging: [ID3D11Texture2D; 2],
        nv12: ID3D11Texture2D,
        next: Cell<usize>,
    },
}

pub struct Renderer {
    swap: IDXGISwapChain,
    context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    upload: UploadPath,
    input_view: ID3D11VideoProcessorInputView,
    pub size: (u32, u32),
    pub full_range: bool,
    pub bt709: bool,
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
        let swap = swap.unwrap();
        let device = device.unwrap();
        let context = context.unwrap();

        let video_device: ID3D11VideoDevice = device.cast()?;
        let video_context: ID3D11VideoContext = context.cast()?;

        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL {
                Numerator: 60,
                Denominator: 1,
            },
            InputWidth: f.w,
            InputHeight: f.h,
            OutputFrameRate: DXGI_RATIONAL {
                Numerator: 60,
                Denominator: 1,
            },
            OutputWidth: f.w,
            OutputHeight: f.h,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let enumerator = unsafe { video_device.CreateVideoProcessorEnumerator(&content_desc)? };
        let processor = unsafe { video_device.CreateVideoProcessor(&enumerator, 0)? };

        unsafe {
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            // Bit 2: YCbCr_Matrix (0 = BT.601, 1 = BT.709), Bits 4..5: Nominal_Range (1 = 16..235, 2 = 0..255).
            let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (u32::from(f.bt709) << 2) | ((if f.full_range { 2 } else { 1 }) << 4),
            };
            let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 2 << 4 };
            video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &in_cs);
            video_context.VideoProcessorSetOutputColorSpace(&processor, &out_cs);
        }

        let base_desc = D3D11_TEXTURE2D_DESC {
            Width: f.w,
            Height: f.h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_DECODER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
        };
        let input_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
        };

        // Prefer zero-copy DYNAMIC + WRITE_DISCARD when the driver supports it;
        // otherwise fall back to double-buffered STAGING to avoid CPU/GPU stalls.
        let mut dynamic_tex = None;
        let mut dynamic_view = None;
        let dynamic_ok = unsafe {
            device
                .CreateTexture2D(&base_desc, None, Some(&mut dynamic_tex))
                .is_ok()
                && dynamic_tex.as_ref().is_some_and(|tex| {
                    video_device
                        .CreateVideoProcessorInputView(
                            tex,
                            &enumerator,
                            &input_desc,
                            Some(&mut dynamic_view),
                        )
                        .is_ok()
                })
        };

        let (upload, input_view) = if dynamic_ok {
            (
                UploadPath::Dynamic(dynamic_tex.unwrap()),
                dynamic_view.unwrap(),
            )
        } else {
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..base_desc
            };
            let mut s0 = None;
            let mut s1 = None;
            unsafe {
                device.CreateTexture2D(&staging_desc, None, Some(&mut s0))?;
                device.CreateTexture2D(&staging_desc, None, Some(&mut s1))?;
            }
            let nv12_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: 0,
                CPUAccessFlags: 0,
                ..base_desc
            };
            let mut nv12 = None;
            unsafe { device.CreateTexture2D(&nv12_desc, None, Some(&mut nv12))? };
            let nv12 = nv12.unwrap();
            let mut view = None;
            unsafe {
                video_device.CreateVideoProcessorInputView(
                    &nv12,
                    &enumerator,
                    &input_desc,
                    Some(&mut view),
                )?;
            }
            (
                UploadPath::DoubleStaging {
                    staging: [s0.unwrap(), s1.unwrap()],
                    nv12,
                    next: Cell::new(0),
                },
                view.unwrap(),
            )
        };

        Ok(Self {
            swap,
            context,
            video_device,
            video_context,
            enumerator,
            processor,
            upload,
            input_view,
            size: (f.w, f.h),
            full_range: f.full_range,
            bt709: f.bt709,
        })
    }

    pub fn show(&self, f: &Frame) -> windows::core::Result<()> {
        let (w, h) = (f.w as usize, f.h as usize);
        let y_len = w * h;
        let uv_w = w / 2;
        let uv_h = h / 2;
        let uv_len = uv_w * uv_h;
        if f.pixels.len() < y_len + uv_len * 2 {
            return Ok(());
        }
        unsafe {
            let (upload_tex, map_type, copy_to) = match &self.upload {
                UploadPath::Dynamic(tex) => (tex, D3D11_MAP_WRITE_DISCARD, None),
                UploadPath::DoubleStaging {
                    staging,
                    nv12,
                    next,
                } => {
                    let idx = next.get();
                    next.set(idx ^ 1);
                    (&staging[idx], D3D11_MAP_WRITE, Some(nv12))
                }
            };
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(upload_tex, 0, map_type, 0, Some(&mut mapped))?;
            let pitch = mapped.RowPitch as usize;
            let dst = mapped.pData.cast::<u8>();

            // Copy Y plane (single memcpy when GPU row pitch matches width).
            let y_src = f.pixels.as_ptr();
            if pitch == w {
                std::ptr::copy_nonoverlapping(y_src, dst, y_len);
            } else {
                for row in 0..h {
                    std::ptr::copy_nonoverlapping(y_src.add(row * w), dst.add(row * pitch), w);
                }
            }

            // Interleave planar U and V into NV12 UV plane in 8-pair chunks for auto-vectorization.
            let uv_dst = dst.add(pitch * h);
            let u_src = &f.pixels[y_len..y_len + uv_len];
            let v_src = &f.pixels[y_len + uv_len..y_len + uv_len * 2];
            for row in 0..uv_h {
                let u_row = &u_src[row * uv_w..(row + 1) * uv_w];
                let v_row = &v_src[row * uv_w..(row + 1) * uv_w];
                let out_row = std::slice::from_raw_parts_mut(uv_dst.add(row * pitch), w);
                let mut col = 0;
                while col + 8 <= uv_w {
                    let o = col * 2;
                    for k in 0..8 {
                        out_row[o + k * 2] = u_row[col + k];
                        out_row[o + k * 2 + 1] = v_row[col + k];
                    }
                    col += 8;
                }
                while col < uv_w {
                    out_row[col * 2] = u_row[col];
                    out_row[col * 2 + 1] = v_row[col];
                    col += 1;
                }
            }
            self.context.Unmap(upload_tex, 0);
            if let Some(nv12) = copy_to {
                self.context.CopyResource(nv12, upload_tex);
            }

            let target: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut output_view = None;
            self.video_device.CreateVideoProcessorOutputView(
                &target,
                &self.enumerator,
                &out_desc,
                Some(&mut output_view),
            )?;
            let output_view = output_view.unwrap();

            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(Some(self.input_view.clone())),
                ..Default::default()
            };
            let blt_res = self.video_context.VideoProcessorBlt(
                &self.processor,
                &output_view,
                0,
                std::slice::from_ref(&stream),
            );
            ManuallyDrop::drop(&mut stream.pInputSurface);
            drop(output_view);
            drop(target);
            blt_res?;
            self.swap.Present(0, DXGI_PRESENT(0)).ok()
        }
    }
}
