//! iOS-27 Liquid Water Glass D3D11 shader + DXGI Desktop Duplication engine.
//! Captures the desktop behind `smooth` (excluding `smooth` itself via `WDA_EXCLUDEFROMCAPTURE`)
//! and renders real-time squircle SDF refraction, RGB chromatic dispersion, Gaussian blur, and directional specular caustics.

use std::cell::{Cell, RefCell};

use windows::core::*;
use windows::Win32::Foundation::{HMODULE, RECT};

use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

const VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/glass.vs"));
const PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/glass.ps"));

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassParams {
    pub refraction: f32,
    pub edge_rim: f32,
    pub chroma: f32,
    pub blur: f32,
    pub thickness: f32,
    pub adaptive: f32,
    pub split: [f32; 4],
    pub pointer: [f32; 4],
    pub accent: [f32; 4],
    pub tint: f32,
    pub underlay: f32,
    pub curved: bool,
    pub context: bool,
    pub material: u8,
    pub borders: bool,
    pub depth: bool,
    pub adaptive_backdrop: bool,
}

impl Default for GlassParams {
    fn default() -> Self {
        Self {
            refraction: 33.0,
            edge_rim: 1.25,
            chroma: 2.0,
            blur: 7.0,
            underlay: 0.78,
            curved: false,
            context: false,
            material: 0,
            borders: false,
            depth: false,
            adaptive_backdrop: true,
            thickness: 1.0,
            adaptive: 0.0,
            split: [0.; 4],
            pointer: [0.; 4],
            accent: [0.; 4],
            tint: 0.132,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ShaderParams {
    rect: [f32; 4],
    screen: [f32; 4],
    glass: [f32; 4],
    tint: [f32; 4],
    backdrop: [f32; 4],
    accent: [f32; 4],
    pointer: [f32; 4],
    split: [f32; 4],
}

struct TargetCache {
    w: u32,
    h: u32,
    rt_tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    staging: ID3D11Texture2D,
}

/// A mapped BGRA staging texture. The driver may pad rows, even at 100% scale.
/// Only visible pixels are exposed as slices. Unmap before reusing the target.
pub struct GlassFrame<'a> {
    ctx: &'a ID3D11DeviceContext,
    target: &'a TargetCache,
    map: D3D11_MAPPED_SUBRESOURCE,
}

impl GlassFrame<'_> {
    pub fn rows(&self) -> impl Iterator<Item = &[u8]> {
        (0..self.target.h as usize).map(|y| {
            // SAFETY: the mapping stays live for the borrow, and row padding is excluded.
            unsafe { std::slice::from_raw_parts(self.map.pData.cast::<u8>().add(y * self.map.RowPitch as usize), self.target.w as usize * 4) }
        })
    }

    pub(crate) fn draw(&self, painter: &crate::Painter) {
        // SAFETY: Direct2D copies the mapped pixels synchronously using the driver's pitch.
        unsafe { painter.raw_strided(self.target.w, self.target.h, self.map.pData.cast(), self.map.RowPitch) }
    }
}
impl Drop for GlassFrame<'_> {
    fn drop(&mut self) {
        unsafe { self.ctx.Unmap(&self.target.staging, 0) }
    }
}

pub struct LiquidEngine {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dupl: RefCell<Option<IDXGIOutputDuplication>>,
    output: Option<IDXGIOutput1>,
    desktop_tex: RefCell<Option<(ID3D11Texture2D, ID3D11ShaderResourceView, u32, u32)>>,
    frame_seq: Cell<u64>,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cbuf: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    target: RefCell<Option<TargetCache>>,
    large_target: Cell<bool>,
    pub monitor_origin: (i32, i32),
}

impl LiquidEngine {
    /// Create a DXGI Desktop Duplication + D3D11 iOS-27 Liquid Glass shader engine for the monitor at `(mx, my)`.
    pub fn new(mx: i32, my: i32) -> Option<Self> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            let mut chosen: Option<(IDXGIAdapter1, IDXGIOutput1, RECT)> = None;
            let mut ai = 0;
            while let Ok(adapter) = factory.EnumAdapters1(ai) {
                ai += 1;
                let mut oi = 0;
                while let Ok(out) = adapter.EnumOutputs(oi) {
                    oi += 1;
                    if let Ok(desc) = out.GetDesc() {
                        let r = desc.DesktopCoordinates;
                        if r.left == mx && r.top == my {
                            if let Ok(o1) = out.cast::<IDXGIOutput1>() {
                                chosen = Some((adapter.clone(), o1, r));
                                break;
                            }
                        }
                        if chosen.is_none() {
                            if let Ok(o1) = out.cast::<IDXGIOutput1>() {
                                chosen = Some((adapter.clone(), o1, r));
                            }
                        }
                    }
                }
                if chosen.as_ref().is_some_and(|(_, _, r)| r.left == mx && r.top == my) {
                    break;
                }
            }
            let (adapter, output, mon_rect) = chosen?;
            let mut dev = None;
            let mut ctx = None;
            D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx)).ok()?;
            let device = dev?;
            let ctx = ctx?;
            let dupl = output.DuplicateOutput(&device).ok()?;

            Self::pipeline(device, ctx, Some(output), Some(dupl), (mon_rect.left, mon_rect.top))
        }
    }

    fn pipeline(device: ID3D11Device, ctx: ID3D11DeviceContext, output: Option<IDXGIOutput1>, dupl: Option<IDXGIOutputDuplication>, monitor_origin: (i32, i32)) -> Option<Self> {
        unsafe {
            let (vs_bytes, ps_bytes) = (VS, PS);
            let mut vs = None;
            device.CreateVertexShader(vs_bytes, None, Some(&mut vs)).ok()?;
            let mut ps = None;
            device.CreatePixelShader(ps_bytes, None, Some(&mut ps)).ok()?;

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<ShaderParams>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut cbuf = None;
            device.CreateBuffer(&cb_desc, None, Some(&mut cbuf)).ok()?;

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&samp_desc, Some(&mut sampler)).ok()?;

            Some(Self {
                device,
                ctx,
                dupl: RefCell::new(dupl),
                output,
                desktop_tex: RefCell::new(None),
                frame_seq: Cell::new(0),
                vs: vs?,
                ps: ps?,
                cbuf: cbuf?,
                sampler: sampler?,
                target: RefCell::new(None),
                large_target: Cell::new(false),
                monitor_origin,
            })
        }
    }

    pub fn frame_seq(&self) -> u64 {
        self.frame_seq.get()
    }

    /// Grab the latest desktop frame if available (non-blocking).
    pub fn capture(&self) -> bool {
        unsafe {
            let mut dupl_slot = self.dupl.borrow_mut();
            if dupl_slot.is_none() {
                *dupl_slot = self.output.as_ref().and_then(|output| output.DuplicateOutput(&self.device).ok());
            }
            let Some(dupl) = dupl_slot.as_ref() else {
                return false;
            };
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res = None;
            match dupl.AcquireNextFrame(0, &mut info, &mut res) {
                Ok(()) => {
                    if let Some(tex) = res.and_then(|r| r.cast::<ID3D11Texture2D>().ok()) {
                        let mut desc = D3D11_TEXTURE2D_DESC::default();
                        tex.GetDesc(&mut desc);
                        let mut slot = self.desktop_tex.borrow_mut();
                        // Pointer-only DXGI frames have no changed desktop pixels.
                        if info.LastPresentTime == 0 && slot.is_some() {
                            let _ = dupl.ReleaseFrame();
                            return true;
                        }
                        let need_new = slot.as_ref().is_none_or(|(_, _, w, h)| *w != desc.Width || *h != desc.Height);
                        if need_new {
                            let copy_desc = D3D11_TEXTURE2D_DESC { BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, Usage: D3D11_USAGE_DEFAULT, CPUAccessFlags: 0, MiscFlags: 0, ..desc };
                            let mut dst = None;
                            if self.device.CreateTexture2D(&copy_desc, None, Some(&mut dst)).is_ok() {
                                if let Some(dst) = dst {
                                    let mut srv = None;
                                    if self.device.CreateShaderResourceView(&dst, None, Some(&mut srv)).is_ok() {
                                        if let Some(srv) = srv {
                                            *slot = Some((dst, srv, desc.Width, desc.Height));
                                        }
                                    }
                                }
                            }
                        }
                        if let Some((dst, _, _, _)) = slot.as_ref() {
                            self.ctx.CopyResource(dst, &tex);
                            self.frame_seq.set(self.frame_seq.get().wrapping_add(1));
                        }
                    }
                    let _ = dupl.ReleaseFrame();
                    true
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => self.desktop_tex.borrow().is_some(),
                Err(_) => {
                    *dupl_slot = None;
                    false
                }
            }
        }
    }

    /// Bound render targets retain a device reference even after the Rust cache is dropped.
    pub fn trim(&self) {
        if self.target.borrow_mut().take().is_some() {
            unsafe {
                self.ctx.OMSetRenderTargets(None, None);
                // Submit deferred releases once, after the last panel animation completes.
                // Keep small hover and notification transitions on the fast path.
                if self.large_target.replace(false) {
                    self.ctx.Flush();
                    if let Ok(device) = self.device.cast::<IDXGIDevice3>() {
                        device.Trim();
                    }
                }
            }
        }
    }

    /// Also release the full-screen desktop capture texture & duplication handle when the bar is hidden.
    pub fn release_desktop(&self) {
        self.trim();
        if self.desktop_tex.borrow_mut().take().is_some() {
            unsafe {
                self.ctx.PSSetShaderResources(0, Some(&[None]));
            }
        }
        *self.dupl.borrow_mut() = None;
    }

    /// Render a single glass rectangle at `(x, y, w, h)` in monitor-local physical pixels,
    /// borrowing the mapped staging texture only for the duration of the callback.
    pub fn render_rect_with<R>(&self, (x, y): (f32, f32), (w, h): (u32, u32), radius: f32, dark: bool, p: GlassParams, consume: impl FnOnce(&GlassFrame) -> R) -> Option<R> {
        self.band((x, y), (w, h), radius, dark, p, (0, h), consume)
    }

    // Retain full-resolution desktop coordinates and normals. Reuse one small render
    // target, staging texture and upload band instead of three panel-sized copies.
    pub(crate) fn paint_glass(&self, layer: &crate::Layer, origin: (f32, f32), (w, h): (u32, u32), radius: f32, dark: bool, p: GlassParams) -> Result<bool> {
        let height = h.min((192 * 1024 / w.max(1)).max(32));
        if height == 0 || w == 0 {
            return Ok(false);
        }
        let mut complete = true;
        layer.paint(w as f32, h as f32, 1., |painter| {
            for y in (0..h).step_by(height as usize) {
                if self
                    .band(origin, (w, h), radius, dark, p, (y, height), |px| {
                        painter.inner(smooth_shapes::rect(0., y as f32, w as f32, height as f32), |part| px.draw(part));
                    })
                    .is_none()
                {
                    complete = false;
                    break;
                }
            }
        })?;
        Ok(complete)
    }

    #[allow(clippy::too_many_arguments)]
    fn band<R>(&self, (x, y): (f32, f32), (w, h): (u32, u32), radius: f32, dark: bool, p: GlassParams, (row, rows): (u32, u32), consume: impl FnOnce(&GlassFrame) -> R) -> Option<R> {
        if w == 0 || h == 0 {
            return None;
        }
        let desktop = self.desktop_tex.borrow();
        let (_, srv, sw, sh) = desktop.as_ref()?;
        unsafe {
            let mut cache = self.target.borrow_mut();
            let rebuild = cache.as_ref().is_none_or(|c| c.w != w || c.h != rows);
            if rebuild {
                let rt_desc = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: rows,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..Default::default()
                };
                let mut rt_tex = None;
                self.device.CreateTexture2D(&rt_desc, None, Some(&mut rt_tex)).ok()?;
                let rt_tex = rt_tex?;
                let mut rtv = None;
                self.device.CreateRenderTargetView(&rt_tex, None, Some(&mut rtv)).ok()?;
                let rtv = rtv?;

                let st_desc = D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..rt_desc };
                let mut staging = None;
                self.device.CreateTexture2D(&st_desc, None, Some(&mut staging)).ok()?;
                *cache = Some(TargetCache { w, h: rows, rt_tex, rtv, staging: staging? });
                if u64::from(w) * u64::from(h) >= 256 * 1024 {
                    self.large_target.set(true);
                }
            }
            let c = cache.as_ref()?;

            let params = ShaderParams {
                rect: [x, y, w as f32, h as f32],
                screen: [*sw as f32, *sh as f32, radius, if dark { 1.0 } else { 0.0 }],
                glass: [p.refraction, p.chroma, p.blur, p.edge_rim],
                accent: [p.accent[0], p.accent[1], p.accent[2], (p.curved as u8 + 2 * p.context as u8) as f32],
                pointer: p.pointer,
                split: p.split,
                tint: [p.tint, p.thickness, p.adaptive, p.underlay],
                backdrop: [if p.adaptive_backdrop { 1. } else { 0. }, p.material as f32, p.borders as u8 as f32, p.depth as u8 as f32],
            };
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&self.cbuf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)).ok()?;
            std::ptr::copy_nonoverlapping(&params, mapped.pData.cast(), 1);
            self.ctx.Unmap(&self.cbuf, 0);

            let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: -(row as f32), Width: w as f32, Height: h as f32, MinDepth: 0.0, MaxDepth: 1.0 };
            self.ctx.RSSetViewports(Some(&[vp]));
            self.ctx.OMSetRenderTargets(Some(&[Some(c.rtv.clone())]), None);
            self.ctx.ClearRenderTargetView(&c.rtv, &[0.0, 0.0, 0.0, 0.0]);
            self.ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.PSSetShader(&self.ps, None);
            self.ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            self.ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
            self.ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            self.ctx.Draw(3, 0);

            self.ctx.CopyResource(&c.staging, &c.rt_tex);
            let mut read = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&c.staging, 0, D3D11_MAP_READ, 0, Some(&mut read)).ok()?;
            let frame = GlassFrame { ctx: &self.ctx, target: c, map: read };
            Some(consume(&frame))
        }
    }
}

#[cfg(test)]
fn test_engine(data: &[u32]) -> LiquidEngine {
    assert_eq!(data.len(), 96 * 96);
    unsafe {
        let (mut dev, mut ctx) = (None, None);
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx)).unwrap();
        let engine = LiquidEngine::pipeline(dev.unwrap(), ctx.unwrap(), None, None, (0, 0)).unwrap();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 96,
            Height: 96,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };

        let init = D3D11_SUBRESOURCE_DATA { pSysMem: data.as_ptr().cast(), SysMemPitch: 384, SysMemSlicePitch: 0 };
        let mut tex = None;
        engine.device.CreateTexture2D(&desc, Some(&init), Some(&mut tex)).unwrap();
        let tex = tex.unwrap();
        let mut srv = None;
        engine.device.CreateShaderResourceView(&tex, None, Some(&mut srv)).unwrap();
        *engine.desktop_tex.borrow_mut() = Some((tex, srv.unwrap(), 96, 96));

        engine
    }
}

#[test]
fn backdrop_preserves_contrast_on_light_dark_and_striped_desktops() {
    // WARP runs the real shader without requiring access to an interactive desktop.
    for pattern in 0..3 {
        let data: Vec<u32> = (0..96 * 96).map(|i| if pattern == 0 || (pattern == 2 && i % 4 < 2) { 0xff000000 } else { 0xffffffff }).collect();
        let engine = test_engine(&data);
        for material in 0..=6 {
            for dark in [true, false] {
                for (underlay, blur) in [(0., 3.5), (0.6, 6.), (0.78, 9.), (0.86, 16.)] {
                    let params = GlassParams { curved: material > 0, context: material > 0, material, borders: material > 0, depth: material > 0, underlay, blur, tint: 0., ..Default::default() };
                    engine
                        .render_rect_with((0., 0.), (96, 96), 16., dark, params, |pixels| {
                            for pixel in pixels.rows().nth(48).unwrap()[32 * 4..64 * 4].as_chunks::<4>().0 {
                                assert_eq!(pixel[3], 255);
                                assert!(pixel[..3].iter().all(|&v| if dark { v <= 85 } else { v >= 180 }), "{pixel:?}");
                            }
                        })
                        .unwrap();
                }
            }
        }
    }
}

#[test]
fn glass_neck_separates_and_bands_match_the_full_frame() {
    let engine = test_engine(&vec![0xff887766; 96 * 96]);
    let draw = |progress: f32| {
        let p = GlassParams { split: [60., 10., progress, 0.], ..Default::default() };
        let full = engine.render_rect_with((0., 0.), (180, 44), 22., true, p, |frame| frame.rows().flatten().copied().collect::<Vec<_>>()).unwrap();
        let mut strips = Vec::new();
        for y in (0..44).step_by(13) {
            engine
                .band((0., 0.), (180, 44), 22., true, p, (y, 13), |frame| {
                    for row in frame.rows().take((44 - y) as usize) {
                        strips.extend_from_slice(row);
                    }
                })
                .unwrap();
        }
        assert!(full.iter().zip(&strips).all(|(a, b)| a.abs_diff(*b) <= 1));
        assert_eq!(full[(22 * 180 + 151) * 4 + 3], 255);
        full[(22 * 180 + 115) * 4 + 3]
    };
    assert_eq!(draw(0.), 255);
    assert_eq!(draw(1.), 0);
    assert_eq!(draw(0.45), 255);
}
#[test]
fn layered_material_compiles_for_d3d11() {
    assert_eq!(std::mem::size_of::<ShaderParams>(), 8 * 16);
    assert!(VS.starts_with(b"DXBC") && PS.starts_with(b"DXBC"));
}

#[test]
#[ignore = "Run alone for process memory measurements"]
fn glass_memory_profile() {
    use windows::Win32::System::{ProcessStatus::*, Threading::GetCurrentProcess, WinRT::*};
    unsafe {
        RoInitialize(RO_INIT_SINGLETHREADED).unwrap();
        let _queue =
            CreateDispatcherQueueController(DispatcherQueueOptions { dwSize: size_of::<DispatcherQueueOptions>() as u32, threadType: DQTYPE_THREAD_CURRENT, apartmentType: DQTAT_COM_STA }).unwrap();
        let gfx = crate::Gfx::new().unwrap();
        let engine = test_engine(&vec![0xff887766; 96 * 96]);
        let sample = |phase: &str| {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
            GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut m).cast(), size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32).unwrap();
            println!("RAM {phase} {} {} {}", m.WorkingSetSize, m.PrivateUsage, m.PeakWorkingSetSize);
        };
        let draw = |layer: &crate::Layer, w: u32, h: u32| {
            assert!(engine.paint_glass(layer, (0., 0.), (w, h), 28., true, GlassParams::default()).unwrap());
        };
        let bar = gfx.layer().unwrap();
        draw(&bar, 484, 64);
        sample("bar");
        let panel = gfx.layer().unwrap();
        for _ in 0..3 {
            draw(&panel, 1441, 986);
        }
        sample("panel");
        drop(panel);
        engine.trim();
        gfx.trim();
        draw(&bar, 484, 64);
        sample("idle");
        // Check the strided upload against the original packed representation after sampling.
        engine
            .render_rect_with((0., 0.), (137, 91), 21., true, GlassParams::default(), |frame| {
                let packed: Vec<u8> = frame.rows().flatten().copied().collect();
                let direct = gfx.offscreen(137, 91, 1., |p| frame.draw(p)).unwrap();
                let reference = gfx.offscreen(137, 91, 1., |p| p.raw(137, 91, &packed)).unwrap();
                assert!(direct == reference);
            })
            .unwrap();
    }
}
