use thiserror::Error;

/// Errors returned by the video surface layer.
#[derive(Debug, Error)]
pub enum SurfaceError {
    #[error("D3D11 video surface is only supported on Windows")]
    UnsupportedPlatform,
    #[error("failed to create D3D11 device: {0}")]
    DeviceCreation(String),
    #[error("failed to create D3D11 texture: {0}")]
    TextureCreation(String),
    #[error("failed to map staging texture for CPU readback: {0}")]
    MapFailed(String),
    #[error("invalid surface dimensions: {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },
}

/// CPU-accessible video frame in tightly packed RGBA8 byte order.
#[derive(Clone)]
pub struct CpuFrame {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8 pixel data (`width * height * 4` bytes).
    pub pixels: Vec<u8>,
}

impl std::fmt::Debug for CpuFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CpuFrame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.pixels.len())
            .finish()
    }
}

/// Which presentation backend produced the current frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceBackend {
    /// libmpv renders on the GPU via `MPV_RENDER_API_TYPE_D3D11` (d3d11va hwdec).
    /// Zero-copy into GPUI requires the `draw_surfaces` patch; until then we
    /// read back via a staging texture while keeping decoding/scaling on the iGPU.
    D3d11,
    /// libmpv renders on the CPU via `MPV_RENDER_API_TYPE_SW` (universal fallback).
    Software,
}

#[cfg(target_os = "windows")]
mod d3d11 {
    use std::ffi::c_void;

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
        D3D11_RESOURCE_MISC_SHARED, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
        D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::IDXGIResource;
    use windows::core::Interface;

    use crate::{CpuFrame, SurfaceError};

    /// Owns a multithread-safe D3D11 device, a GPU render-target texture for
    /// libmpv's D3D11 render API, and a lazy staging texture for CPU readback
    /// until GPUI's Windows `draw_surfaces` patch is applied.
    pub struct D3d11Surface {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        render_tex: Option<ID3D11Texture2D>,
        staging_tex: Option<ID3D11Texture2D>,
        shared_handle: Option<HANDLE>,
        width: u32,
        height: u32,
        is_warp: bool,
    }

    // D3D11 devices created without `D3D11_CREATE_DEVICE_SINGLETHREADED` are
    // thread-safe when accessed under external synchronization (and mpv enables
    // ID3D10Multithread protection for d3d11va decode).
    unsafe impl Send for D3d11Surface {}

    impl D3d11Surface {
        /// Creates a hardware D3D11 device (falling back to WARP if no GPU adapter
        /// is available, such as on headless CI runners).
        pub fn new() -> Result<Self, SurfaceError> {
            let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;

            let (device, context, is_warp) =
                match create_device(D3D_DRIVER_TYPE_HARDWARE, &feature_levels, flags) {
                    Ok((dev, ctx, level)) => {
                        tracing::info!(?level, "created hardware D3D11 device");
                        (dev, ctx, false)
                    }
                    Err(hw_err) => {
                        tracing::warn!(
                            error = %hw_err,
                            "hardware D3D11 device unavailable; trying WARP"
                        );
                        let (dev, ctx, level) =
                            create_device(D3D_DRIVER_TYPE_WARP, &feature_levels, flags)?;
                        tracing::info!(?level, "created WARP D3D11 device");
                        (dev, ctx, true)
                    }
                };

            Ok(Self {
                device,
                context,
                render_tex: None,
                staging_tex: None,
                shared_handle: None,
                width: 0,
                height: 0,
                is_warp,
            })
        }

        /// Returns whether the surface fell back to the WARP software rasterizer.
        pub fn is_warp(&self) -> bool {
            self.is_warp
        }

        /// Raw `ID3D11Device*` for `mpv_d3d11_init_params.device`.
        pub fn raw_device(&self) -> *mut c_void {
            self.device.as_raw()
        }

        /// Raw `ID3D11Texture2D*` for `mpv_d3d11_fbo.tex`.
        pub fn raw_render_texture(&self) -> Option<*mut c_void> {
            self.render_tex.as_ref().map(|t| t.as_raw())
        }

        /// DXGI legacy shared handle for cross-device texture adoption (Path A).
        pub fn shared_handle(&self) -> Option<HANDLE> {
            self.shared_handle
        }

        /// Current texture dimensions in pixels.
        pub fn size(&self) -> (u32, u32) {
            (self.width, self.height)
        }

        /// Ensures render-target and staging textures match `width x height`.
        pub fn ensure_size(&mut self, width: u32, height: u32) -> Result<(), SurfaceError> {
            if width == 0 || height == 0 {
                return Err(SurfaceError::InvalidDimensions { width, height });
            }
            if self.width == width && self.height == height && self.render_tex.is_some() {
                return Ok(());
            }

            let rt_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
            };

            let mut render_tex = None;
            unsafe {
                self.device
                    .CreateTexture2D(&rt_desc, None, Some(&mut render_tex))
                    .map_err(|e| SurfaceError::TextureCreation(e.to_string()))?;
            }
            let render_tex = render_tex.ok_or_else(|| {
                SurfaceError::TextureCreation("CreateTexture2D returned None".into())
            })?;

            let shared_handle = render_tex
                .cast::<IDXGIResource>()
                .ok()
                .and_then(|res| unsafe { res.GetSharedHandle().ok() });

            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };

            let mut staging_tex = None;
            unsafe {
                self.device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging_tex))
                    .map_err(|e| SurfaceError::TextureCreation(e.to_string()))?;
            }

            self.render_tex = Some(render_tex);
            self.staging_tex = staging_tex;
            self.shared_handle = shared_handle;
            self.width = width;
            self.height = height;
            Ok(())
        }

        /// Copies the current D3D11 render target into a tightly packed RGBA8
        /// buffer for display through GPUI's `RenderImage` fallback path.
        ///
        /// Note: `mpv_render_context_render()` must not run concurrently on the
        /// immediate context while this method executes.
        pub fn readback_rgba(&self) -> Result<CpuFrame, SurfaceError> {
            let (Some(render_tex), Some(staging_tex)) = (&self.render_tex, &self.staging_tex)
            else {
                return Err(SurfaceError::InvalidDimensions {
                    width: self.width,
                    height: self.height,
                });
            };

            let width = self.width as usize;
            let height = self.height as usize;
            let mut pixels = vec![0u8; width * height * 4];

            unsafe {
                self.context.CopyResource(staging_tex, render_tex);

                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(staging_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(|e| SurfaceError::MapFailed(e.to_string()))?;

                let src_base = mapped.pData as *const u8;
                let src_pitch = mapped.RowPitch as usize;
                let dst_stride = width * 4;

                for y in 0..height {
                    let src_row =
                        std::slice::from_raw_parts(src_base.add(y * src_pitch), dst_stride);
                    let dst_row = &mut pixels[y * dst_stride..(y + 1) * dst_stride];
                    // Convert BGRA8 -> RGBA8 with opaque alpha.
                    for (src_px, dst_px) in src_row
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                    {
                        dst_px[0] = src_px[2];
                        dst_px[1] = src_px[1];
                        dst_px[2] = src_px[0];
                        dst_px[3] = 255;
                    }
                }

                self.context.Unmap(staging_tex, 0);
            }

            Ok(CpuFrame {
                width: self.width,
                height: self.height,
                pixels,
            })
        }
    }

    fn create_device(
        driver_type: windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE,
        feature_levels: &[D3D_FEATURE_LEVEL],
        flags: windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_FLAG,
    ) -> Result<(ID3D11Device, ID3D11DeviceContext, D3D_FEATURE_LEVEL), SurfaceError> {
        let mut device = None;
        let mut context = None;
        let mut actual_level = D3D_FEATURE_LEVEL::default();

        unsafe {
            D3D11CreateDevice(
                None,
                driver_type,
                windows::Win32::Foundation::HMODULE::default(),
                flags,
                Some(feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut actual_level),
                Some(&mut context),
            )
            .map_err(|e| SurfaceError::DeviceCreation(e.to_string()))?;
        }

        let device = device.ok_or_else(|| {
            SurfaceError::DeviceCreation("D3D11CreateDevice returned no device".into())
        })?;
        let context = context.ok_or_else(|| {
            SurfaceError::DeviceCreation("D3D11CreateDevice returned no context".into())
        })?;

        Ok((device, context, actual_level))
    }
}

#[cfg(target_os = "windows")]
pub use d3d11::D3d11Surface;

#[cfg(not(target_os = "windows"))]
pub struct D3d11Surface;

#[cfg(not(target_os = "windows"))]
impl D3d11Surface {
    pub fn new() -> Result<Self, SurfaceError> {
        Err(SurfaceError::UnsupportedPlatform)
    }
    pub fn is_warp(&self) -> bool {
        false
    }
    pub fn raw_device(&self) -> *mut std::ffi::c_void {
        std::ptr::null_mut()
    }
    pub fn raw_render_texture(&self) -> Option<*mut std::ffi::c_void> {
        None
    }
    pub fn size(&self) -> (u32, u32) {
        (0, 0)
    }
    pub fn ensure_size(&mut self, _width: u32, _height: u32) -> Result<(), SurfaceError> {
        Err(SurfaceError::UnsupportedPlatform)
    }
    pub fn readback_rgba(&self) -> Result<CpuFrame, SurfaceError> {
        Err(SurfaceError::UnsupportedPlatform)
    }
}
