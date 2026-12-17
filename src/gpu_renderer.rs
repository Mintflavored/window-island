use skia_safe::{
    gpu::{
        d3d::{BackendContext, TextureResourceInfo},
        surfaces, BackendRenderTarget, DirectContext, Protected, SurfaceOrigin,
    },
    ColorType, Surface,
};
use windows::{
    core::Interface,
    Win32::{
        Foundation::HWND,
        Graphics::{
            Direct3D::D3D_FEATURE_LEVEL_11_0,
            Direct3D12::{D3D12CreateDevice, ID3D12Device, D3D12_RESOURCE_STATE_COMMON},
            DirectComposition::{
                DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget,
                IDCompositionVisual,
            },
            Dxgi::{
                Common::{
                    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
                    DXGI_STANDARD_MULTISAMPLE_QUALITY_PATTERN,
                },
                CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIFactory4, IDXGISwapChain3,
                DXGI_ADAPTER_FLAG, DXGI_ADAPTER_FLAG_NONE, DXGI_ADAPTER_FLAG_SOFTWARE,
                DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                DXGI_USAGE_RENDER_TARGET_OUTPUT,
            },
        },
    },
};
const COUNT: usize = 2;
pub(super) const WARM_PANEL_FRAMES: usize = 18;
const WARM_PANEL_BATCH: usize = 3;

pub(super) enum GpuWarmup {
    MusicNotice,
    Panel(std::ops::Range<usize>),
}

pub struct D3dGpu {
    swap: IDXGISwapChain3,
    context: DirectContext,
    lost: bool,
    panel_warm_at: Option<std::time::Instant>,
    notice_warmed: bool,
    panel_warm_frame: usize,
    surfaces: [(Surface, BackendRenderTarget); COUNT],
    _composition: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
}
impl D3dGpu {
    pub fn new(
        hwnd: *mut std::ffi::c_void,
        width: u32,
        height: u32,
    ) -> windows::core::Result<Self> {
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
            let mut found: Option<(IDXGIAdapter1, ID3D12Device)> = None;
            for i in 0.. {
                let Ok(adapter) = factory.EnumAdapters1(i) else {
                    break;
                };
                let Ok(desc) = adapter.GetDesc1() else { continue };
                if (DXGI_ADAPTER_FLAG(desc.Flags as _) & DXGI_ADAPTER_FLAG_SOFTWARE)
                    != DXGI_ADAPTER_FLAG_NONE
                {
                    continue;
                }
                let mut device: Option<ID3D12Device> = None;
                if D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).is_ok() {
                    if let Some(device) = device {
                        found = Some((adapter, device));
                        break;
                    }
                }
            }
            let (adapter, device) = found.ok_or_else(|| windows::core::Error::empty())?;
            let queue = device.CreateCommandQueue(&Default::default())?;
            let backend = BackendContext {
                adapter,
                device,
                queue,
                memory_allocator: None,
                protected_context: Protected::No,
            };
            let mut context = DirectContext::new_d3d(&backend, None).ok_or_else(windows::core::Error::empty)?;
            let swap: IDXGISwapChain3 = factory
                .CreateSwapChainForComposition(
                    &backend.queue,
                    &DXGI_SWAP_CHAIN_DESC1 {
                        Width: width,
                        Height: height,
                        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                        BufferCount: COUNT as u32,
                        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        ..Default::default()
                    },
                    None,
                )?
                .cast()?;
            let composition: IDCompositionDevice = DCompositionCreateDevice(None::<&IDXGIDevice>)?;
            let target = composition.CreateTargetForHwnd(HWND(hwnd), true)?;
            let visual = composition.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            composition.Commit()?;
            let mut wrap_buffer = |i| -> windows::core::Result<_> {
                let resource = swap.GetBuffer(i)?;
                let rt = BackendRenderTarget::new_d3d(
                    (width as i32, height as i32),
                    &TextureResourceInfo {
                        resource,
                        alloc: None,
                        resource_state: D3D12_RESOURCE_STATE_COMMON,
                        format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        sample_count: 1,
                        level_count: 0,
                        sample_quality_pattern: DXGI_STANDARD_MULTISAMPLE_QUALITY_PATTERN,
                        protected: Protected::No,
                    },
                );
                let surface = surfaces::wrap_backend_render_target(
                    &mut context,
                    &rt,
                    SurfaceOrigin::TopLeft,
                    ColorType::RGBA8888,
                    None,
                    None,
                )
                .ok_or_else(windows::core::Error::empty)?;
                Ok((surface, rt))
            };
            let surfaces = [wrap_buffer(0)?, wrap_buffer(1)?];
            Ok(Self {
                swap,
                context,
                lost: false,
                panel_warm_at: Some(std::time::Instant::now() + std::time::Duration::from_millis(250)),
                notice_warmed: false,
                panel_warm_frame: 0,
                surfaces,
                _composition: composition,
                _target: target,
                _visual: visual,
            })
        }
    }
    pub fn canvas(&mut self) -> &skia_safe::Canvas {
        let i = unsafe { self.swap.GetCurrentBackBufferIndex() } as usize;
        self.surfaces[i].0.canvas()
    }
    fn warm_panel(&mut self, draw: impl FnOnce(&skia_safe::Canvas, GpuWarmup)) {
        if self.panel_warm_at.take().is_none() {
            return;
        }
        let stage = if !self.notice_warmed {
            self.notice_warmed = true;
            GpuWarmup::MusicNotice
        } else if self.panel_warm_frame < WARM_PANEL_FRAMES {
            let start = self.panel_warm_frame;
            self.panel_warm_frame = (start + WARM_PANEL_BATCH).min(WARM_PANEL_FRAMES);
            GpuWarmup::Panel(start..self.panel_warm_frame)
        } else {
            return;
        };
        let index = unsafe { self.swap.GetCurrentBackBufferIndex() } as usize;
        // Prepare the same render programs on an unpresented swap-chain buffer.
        let surface = &mut self.surfaces[index].0;
        draw(surface.canvas(), stage);
        self.context.flush_and_submit_surface(surface, None);
        if self.panel_warm_frame < WARM_PANEL_FRAMES {
            // Return to the message loop between submissions so input can interrupt warmup.
            self.panel_warm_at = Some(std::time::Instant::now() + std::time::Duration::from_millis(32));
        }
    }

    pub fn present(&mut self) -> windows::core::Result<()> {
        let i = unsafe { self.swap.GetCurrentBackBufferIndex() } as usize;
        #[cfg(test)]
        let submit_started = std::time::Instant::now();
        self.context.flush_and_submit_surface(&mut self.surfaces[i].0, None);
        #[cfg(test)]
        let present_started = std::time::Instant::now();
        let result = unsafe { self.swap.Present(1, DXGI_PRESENT::default()).ok() };
        #[cfg(test)]
        crate::memory_probe::record_frame_present(present_started.duration_since(submit_started), present_started.elapsed());
        if result.is_err() {
            self.context.abandon();
            self.lost = true;
        }
        result
    }
}

impl Drop for D3dGpu {
    fn drop(&mut self) {
        if !self.lost {
            self.context.flush_and_submit();
            self.context.submit(skia_safe::gpu::SyncCpu::Yes);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RendererMode {
    Gpu,
    Light,
}

impl RendererMode {
    pub(super) fn load() -> Self {
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};
        let value = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\WindowIsland")
            .and_then(|key| key.get_value::<u32, _>("RendererMode"));
        if matches!(value, Ok(1)) { Self::Light } else { Self::Gpu }
    }

    pub(super) fn save(self) -> std::io::Result<()> {
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};
        let value = u32::from(self == Self::Light);
        RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(r"Software\WindowIsland")
            .and_then(|(key, _)| key.set_value("RendererMode", &value))
    }
}

pub(super) enum Gpu {
    D3d(Box<D3dGpu>),
    Raster(super::raster_renderer::Raster),
}

impl Gpu {
    pub(super) fn new(
        hwnd: *mut std::ffi::c_void,
        width: u32,
        height: u32,
        mode: RendererMode,
    ) -> windows::core::Result<Self> {
        match mode {
            RendererMode::Gpu => D3dGpu::new(hwnd, width, height).map(|gpu| Self::D3d(Box::new(gpu))),
            RendererMode::Light => super::raster_renderer::Raster::new(
                HWND(hwnd), width as i32, height as i32,
            ).map(Self::Raster),
        }
    }

    pub(super) fn canvas(&mut self) -> &skia_safe::Canvas {
        match self {
            Self::D3d(gpu) => gpu.canvas(),
            Self::Raster(raster) => raster.canvas(),
        }
    }

    pub(super) fn panel_warm_at(&self) -> Option<std::time::Instant> {
        match self {
            Self::D3d(gpu) => gpu.panel_warm_at,
            Self::Raster(_) => None,
        }
    }

    pub(super) fn warm_panel(&mut self, draw: impl FnOnce(&skia_safe::Canvas, GpuWarmup)) {
        if let Self::D3d(gpu) = self {
            gpu.warm_panel(draw);
        }
    }

    pub(super) fn panel_drawn(&mut self) {
        if let Self::D3d(gpu) = self {
            gpu.panel_warm_frame = WARM_PANEL_FRAMES;
            if gpu.notice_warmed {
                gpu.panel_warm_at = None;
            }
        }
    }

    pub(super) fn present(&mut self) -> windows::core::Result<()> {
        match self {
            Self::D3d(gpu) => gpu.present(),
            Self::Raster(raster) => {
                #[cfg(test)]
                let started = std::time::Instant::now();
                let result = raster.present();
                #[cfg(test)]
                crate::memory_probe::record_frame_present(std::time::Duration::ZERO, started.elapsed());
                result
            }
        }
    }
}

#[cfg(test)]
impl Gpu {
    pub(super) fn memory_probe_cache(&self) -> Option<(usize, usize, usize)> {
        let Self::D3d(gpu) = self else {
            return None;
        };
        Some((
            gpu.context.resource_cache_usage().resource_bytes,
            gpu.context.resource_cache_purgeable_bytes(),
            gpu.context.resource_cache_limit(),
        ))
    }

    pub(super) fn memory_probe_limit(&mut self, bytes: usize) {
        if let Self::D3d(gpu) = self {
            gpu.context.set_resource_cache_limit(bytes);
        }
    }

    pub(super) fn memory_probe_cleanup(&mut self, age: std::time::Duration) {
        if let Self::D3d(gpu) = self {
            gpu.context.perform_deferred_cleanup(age, None);
        }
    }
}
