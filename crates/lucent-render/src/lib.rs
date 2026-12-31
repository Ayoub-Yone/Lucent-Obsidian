//! wgpu side of the native dock: a DirectComposition swapchain (per-pixel premultiplied alpha), the DXGI
//! frame upload, the multi-pass WGSL liquid glass (`glass.wgsl`, a port of LiquidGlassCanvas.tsx), the dock UI
//! quads (`ui`) and text (`text`) on top of it.
//!
//! Nothing here runs on its own: the app calls `upload` when DXGI publishes a frame and `render` when it
//! wants a frame on screen. The blur chain only re-runs for a new frame or new optics (`blur_key`); a cursor
//! move re-runs the composite pass alone (limited to the capsule's viewport), and an idle desktop submits
//! nothing at all.

pub mod frost;
#[cfg(windows)]
pub mod genie;
pub mod text;
pub mod ui;

pub use frost::{Frost, bright_diffusion, frost_preset};
pub use text::{DISPLAY, FONTS, Text, TextDraw, TextStyle, set_font};
pub use ui::{ICON_LAYERS, ICON_MIPS, ICON_SIZE, NO_CLIP, PICTURE_LAYERS, PICTURE_MIPS, PICTURE_SIZE, Quad, Rgba};

/// Uniform slot stride for the blur passes (the minimum dynamic-offset alignment wgpu guarantees).
const SLOT: u64 = 512;
/// 6 levels down + 5 up + 2 Gaussian passes.
const MAX_PASSES: u64 = 13;
/// Glass shapes drawn in one frame: the capsule and the open cards over it (a flyout, a menu).
const MAX_GLASS: usize = 3;

/// The glass hover state (port of `GlassHover` in src/lib/magnify.ts), all in CSS px.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hover {
    /// 0..1 envelope.
    pub active: f32,
    /// Spring-smoothed cursor X from the pill's left edge.
    pub x: f32,
    /// Velocity of `x`, px/s (leans the droplet).
    pub vel: f32,
    /// −1 at the screen-edge rim .. +1 at the screen-centre rim.
    pub y: f32,
    /// Droplet sigma.
    pub radius: f32,
    /// The music: the tallest crest along the capsule (0 = none).
    pub wave: f32,
    /// Where those bulges are, radians (advances with the music).
    pub phase: f32,
}

/// Everything the composite pass needs besides the hover.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub frost: Frost,
    /// Corner radius, CSS px.
    pub radius: f32,
    /// Transparent canvas around the pill on every side, CSS px (droplet, stretch, shadow room).
    pub pad: f32,
    pub dpr: f32,
    /// Eased mean luminance behind the pill, 0..1.
    pub lum: f32,
    /// Solid surface colour painted when `frost.pure` is 1.
    pub body: [f32; 3],
    /// The body runs from `body` to this colour along the capsule's long side; `body_shift` slides it (0 = at rest).
    pub body_end: Option<[f32; 3]>,
    pub body_shift: f32,
    /// 0 keeps the capsule rigid (« Effet de bulle » off).
    pub bulge: f32,
    /// +1 docked at the bottom, −1 at the top.
    pub edge_dir: f32,
    /// Ambient palette (Ambiance Musique) and how much of it shows; white / 0 when off.
    pub ambient: [[f32; 3]; 3],
    pub ambient_mix: f32,
    pub tint_fill: f32,
    /// 0..1, the whole glass (auto-hide « Fondu »).
    pub opacity: f32,
    /// « Transparent »: no fill at all, only the 1 px rim.
    pub hollow: bool,
    /// A widget drop melting out of / into the capsule: centre from the pill centre (CSS px, y down), radius and the
    /// smooth-union width; radius 0 = none. `GlassDraw::viewport` must reach it (`reach`).
    pub blob: [f32; 4],
    /// Extra half-width of the drop (CSS px): 0 = round, else a capsule as wide as the pulled widget.
    pub blob_ext: f32,
    /// Extra room above and below the capsule in `viewport` (CSS px), for the drop.
    pub reach: f32,
    /// Joined to another shape (`join`).
    pub join: Option<Join>,
}

/// The other half of two glass shapes drawn as one, from this shape's centre (px, y up).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Join {
    center: [f32; 2],
    half: [f32; 2],
    radius: f32,
    width: f32,
    at: [f32; 2],
}

/// The bar and an open card as one piece of glass, held by a neck `width` px wide around `at` (px in the target).
pub fn join(bar: &mut GlassDraw, card: &mut GlassDraw, at: [f32; 2], width: f32) {
    if width <= 0.0 {
        return;
    }
    // (centre, half size) of a shape inside its viewport.
    let shape = |g: &GlassDraw| {
        let [x, y, w, h] = g.viewport;
        ([x + w / 2.0, y + h / 2.0], [w / 2.0 - g.look.pad * g.look.dpr, h / 2.0 - (g.look.pad + g.look.reach) * g.look.dpr])
    };
    let (b, c) = (shape(bar), shape(card));
    let half = |(_, half): ([f32; 2], [f32; 2]), look: &Look, me: [f32; 2], other: [f32; 2], width| Join {
        center: [other[0] - me[0], me[1] - other[1]],
        half,
        radius: (look.radius * look.dpr).min(half[0].min(half[1])).max(0.0),
        width,
        at: [at[0] - me[0], me[1] - at[1]],
    };
    let (for_bar, for_card) = (half(c, &card.look, b.0, c.0, -width), half(b, &bar.look, c.0, b.0, width));
    bar.look.join = Some(for_bar);
    card.look.join = Some(for_card);
}

/// Where the glass goes this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassDraw {
    pub look: Look,
    pub hover: Hover,
    /// The capsule plus `look.pad` on every side, `[x, y, w, h]` px in the target.
    pub viewport: [f32; 4],
    /// The capsule inside the uploaded frame, `[x, y, w, h]` source px.
    pub inner: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BlurU {
    halfpixel: [f32; 2],
    offset: f32,
    sigma: f32,
    dir: [f32; 2],
    _pad: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct CompU {
    size: [f32; 2],
    pad: [f32; 2],
    inner: [f32; 4],
    tint: [f32; 4],
    body: [f32; 4],
    body_end: [f32; 4],
    amb: [[f32; 4]; 3],
    p0: [f32; 4],
    p1: [f32; 4],
    p2: [f32; 4],
    p3: [f32; 4],
    geo: [f32; 4],
    blob: [f32; 4],
    fx: [f32; 4],
    mate: [f32; 4],
    join: [f32; 4],
}

#[derive(Clone)]
struct Target {
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    w: u32,
    h: u32,
}

/// The frosted copies of the backdrop for one depth of blur.
struct Blur {
    uniforms: wgpu::Buffer,
    /// Output of each pass: `levels` down, `levels - 1` up, then two half-res Gaussian ones. Some share a texture.
    chain: Vec<Target>,
    levels: u32,
    /// Input of each pass (the source, then the previous target).
    groups: Vec<wgpu::BindGroup>,
    comp_group: Option<wgpu::BindGroup>,
    key: Option<(u64, u32, u32, u32)>,
}

impl Blur {
    /// Drop everything that reads the capture.
    fn clear(&mut self) {
        self.comp_group = None;
        self.groups.clear();
        self.chain.clear();
        self.levels = 0;
        self.key = None;
    }
}

/// The upsweep can overwrite each smaller downsample once it has been read. Keep the first
/// half-resolution image for the composite's sharp sample, and use two more half-resolution
/// targets for the final upsample and the Gaussian ping-pong.
fn blur_chain<T: Clone>(levels: u32, mut allocate: impl FnMut(u32) -> T) -> Vec<T> {
    let mut passes: Vec<_> = (1..=levels).map(&mut allocate).collect();
    for index in (1..levels as usize - 1).rev() {
        passes.push(passes[index].clone());
    }
    let half = allocate(1);
    passes.push(half.clone());
    passes.push(allocate(1));
    passes.push(half);
    passes
}

pub struct GlassRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    /// Horizontal scale the compositor gives the picture (1 but on a stretched screen).
    narrow: f32,
    sampler: wgpu::Sampler,
    blur_layout: wgpu::BindGroupLayout,
    comp_layout: wgpu::BindGroupLayout,
    down: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
    gauss: wgpu::RenderPipeline,
    comp: wgpu::RenderPipeline,
    comp_uniforms: wgpu::Buffer,
    /// Raw capture (BGRA), reused until the captured region changes size.
    source: Option<Target>,
    /// The capsule's frost, and the cards' (deeper, made only while one is open).
    blurs: [Blur; 2],
    frame_seq: u64,
    /// Bytes handed to `write_texture` since the last submit. Each upload sits in a staging buffer until a submit: a
    /// bar that draws nothing (behind a fullscreen game) while its captures keep coming filled the GPU and froze the PC.
    staged: u64,
    /// How far below the window's top the picture starts (px).
    drop: i32,
    ui: ui::UiPipeline,
    /// First quad of the top layer and how many there are, as last prepared (None: they must be prepared again).
    layers: Option<(u32, u32)>,
    text_cache: glyphon::Cache,
    text: Text,
}

/// A DX12 instance whose swapchains are made for a DirectComposition visual (`CreateSwapChainForComposition`):
/// the only presentation path with per-pixel alpha on a `WS_EX_NOREDIRECTIONBITMAP` window.
///
/// Uses OS-native FXC (`D3DCompiler_47.dll` in System32, SM 5.1) instead of `Dx12Compiler::DynamicDxc`:
/// `DynamicDxc` calls `LoadLibraryW("dxcompiler.dll")` which searches `PATH` and can hijack incompatible
/// third-party builds (e.g. Obsidian.md's Google Dawn `dxcompiler.dll`), crashing with `0xC000001D`.
#[cfg(windows)]
pub fn instance() -> wgpu::Instance {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = BACKENDS;
    desc.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
    desc.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::Fxc;
    wgpu::Instance::new(desc)
}

/// The graphics API the bars are drawn with.
#[cfg(windows)]
const BACKENDS: wgpu::Backends = wgpu::Backends::DX12;
#[cfg(not(windows))]
const BACKENDS: wgpu::Backends = wgpu::Backends::VULKAN;

/// Vulkan on Wayland: the compositor blends the premultiplied picture itself.
#[cfg(not(windows))]
pub fn instance() -> wgpu::Instance {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = BACKENDS;
    wgpu::Instance::new(desc)
}

/// A surface on a window known by its handle only (it must outlive the surface).
#[cfg(windows)]
pub fn surface_of(instance: &wgpu::Instance, hwnd: isize) -> Result<wgpu::Surface<'static>, String> {
    let handle = wgpu::rwh::Win32WindowHandle::new(std::num::NonZeroIsize::new(hwnd).ok_or("no window")?);
    let target = wgpu::SurfaceTargetUnsafe::RawHandle {
        raw_display_handle: Some(wgpu::rwh::RawDisplayHandle::Windows(wgpu::rwh::WindowsDisplayHandle::new())),
        raw_window_handle: wgpu::rwh::RawWindowHandle::Win32(handle),
    };
    unsafe { instance.create_surface_unsafe(target) }.map_err(|e| format!("surface: {e}"))
}

fn target(device: &wgpu::Device, w: u32, h: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages, label: &str) -> Target {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    Target { tex, view, w, h }
}

/// The GPU device is gone (driver reset, wake from sleep): nothing can be drawn on it again.
static DEVICE_LOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True once the device was lost: the app starts again with a new one.
pub fn device_lost() -> bool {
    DEVICE_LOST.load(std::sync::atomic::Ordering::Relaxed)
}

/// Where a GPU error goes (the app's exit.log); set once at start.
pub static ERROR_LOG: std::sync::OnceLock<fn(&str)> = std::sync::OnceLock::new();

/// Which adapter the docks and their overlays must be built on (Settings › Avancé › « GPU »).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GpuChoice {
    /// The adapter scanning out each monitor (no cross-adapter copy), else the low-power default.
    #[default]
    Auto,
    /// Force the integrated GPU: every dock renders on the iGPU, even over a discrete card.
    Integrated,
    /// Force the discrete GPU.
    Discrete,
}

static CHOICE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

static DESKTOP_PC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// This PC has no battery: the automatic choice may use the dedicated card (see `Gpu::new`).
pub fn set_desktop_pc(desktop: bool) {
    DESKTOP_PC.store(desktop, std::sync::atomic::Ordering::Relaxed);
}

/// What every `Gpu::new` asks for from now on (the docks are rebuilt when the setting changes).
pub fn set_gpu_choice(choice: GpuChoice) {
    use std::sync::atomic::Ordering;
    CHOICE.store(match choice { GpuChoice::Auto => 0, GpuChoice::Integrated => 1, GpuChoice::Discrete => 2 }, Ordering::Relaxed);
}

/// The adapter preference in force.
pub fn gpu_choice() -> GpuChoice {
    use std::sync::atomic::Ordering;
    match CHOICE.load(Ordering::Relaxed) {
        1 => GpuChoice::Integrated,
        2 => GpuChoice::Discrete,
        _ => GpuChoice::Auto,
    }
}

/// One wgpu device shared by every dock window and the genie overlay (one per scan-out GPU): N monitors cost N
/// surfaces, never N devices.
#[derive(Clone)]
pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// PCI (vendor, device) of the adapter.
    pub ids: (u32, u32),
    /// True if backed by Microsoft Basic Render Driver (WARP CPU fallback).
    pub is_software: bool,
    /// The preference this device was made for (a forced choice ignores the monitor's scan-out GPU).
    pub choice: GpuChoice,
    /// The integrated GPU this device stands in for (see `new`).
    avoided: Option<(u32, u32)>,
    text_cache: glyphon::Cache,
    ui_cache: std::sync::Arc<[std::sync::OnceLock<ui::Shared>; 2]>,
}

fn watch_errors(device: &wgpu::Device) {
    // wgpu's default answer to an error is a panic, which took the whole bar down (« Out of Memory » behind a game):
    // the error is written down and the next frame tries again.
    device.on_uncaptured_error(std::sync::Arc::new(|e: wgpu::Error| {
        let line = format!("lucent-obsidian: GPU error: {e}");
        eprintln!("{line}");
        static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if let Some(log) = ERROR_LOG.get().filter(|_| LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 20) {
            log(&line);
        }
    }));
    // A lost device draws nothing forever: the bar stayed invisible after sleep while Lucent kept the Win key.
    device.set_device_lost_callback(|reason, msg| {
        if reason == wgpu::DeviceLostReason::Unknown {
            DEVICE_LOST.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(log) = ERROR_LOG.get() {
                log(&format!("lucent-obsidian: GPU device lost: {msg}"));
            }
        }
    });
}

impl Gpu {
    /// The GPU for `surface` (from `instance()`): `scanout`, the PCI (vendor, device) of the GPU driving the window's
    /// monitor, when that adapter can present to it, else the low-power default.
    pub fn new(instance: &wgpu::Instance, surface: &wgpu::Surface<'static>, scanout: Option<(u32, u32)>) -> Result<Gpu, String> {
        // shortcut: two identical cards match the first one; match the LUID if that ever matters.
        let all: Vec<wgpu::Adapter> = pollster::block_on(instance.enumerate_adapters(BACKENDS)).into_iter().filter(|a| a.is_surface_supported(surface)).collect();
        // Tried in order: the GPU scanning out this monitor, the low-power default, every other GPU, and last Windows'
        // software renderer (WARP). A device the driver refuses or loses at creation (hybrid laptops: « Parent device is
        // lost »; GPUs older than Direct3D 12: a blank bar) no longer stops the app on the first adapter.
        let mut candidates: Vec<wgpu::Adapter> = Vec::new();
        let push = |a: wgpu::Adapter, list: &mut Vec<wgpu::Adapter>| {
            let i = a.get_info();
            if !list.iter().any(|b| {
                let j = b.get_info();
                (j.vendor, j.device, &j.name, j.device_type) == (i.vendor, i.device, &i.name, i.device_type)
            }) {
                list.push(a);
            }
        };
        // AMD's integrated GPUs lose ~260 KB in D3D12Core at every DirectComposition present (#163): a desktop PC with
        // another card draws on that one. Not a laptop: it would keep its big GPU awake on battery.
        let is_amd_igpu = |a: &wgpu::Adapter| a.get_info().vendor == 0x1002 && a.get_info().device_type == wgpu::DeviceType::IntegratedGpu;
        let avoided = (gpu_choice() == GpuChoice::Auto && DESKTOP_PC.load(std::sync::atomic::Ordering::Relaxed) && all.iter().any(|a| a.get_info().device_type == wgpu::DeviceType::DiscreteGpu))
            .then(|| all.iter().find(|a| is_amd_igpu(a)).map(|a| (a.get_info().vendor, a.get_info().device)))
            .flatten();
        if let Some((vendor, device)) = scanout {
            if let Some(a) = all.iter().find(|a| (a.get_info().vendor, a.get_info().device) == (vendor, device)) {
                push(a.clone(), &mut candidates);
            }
        }
        if let Ok(a) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(surface),
            ..Default::default()
        })) {
            push(a, &mut candidates);
        }
        let (soft, hard): (Vec<_>, Vec<_>) = all.into_iter().partition(|a| a.get_info().device_type == wgpu::DeviceType::Cpu);
        hard.into_iter().chain(soft).for_each(|a| push(a, &mut candidates));
        if !candidates.iter().any(|a| a.get_info().device_type == wgpu::DeviceType::Cpu) {
            if let Ok(a) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { force_fallback_adapter: true, compatible_surface: Some(surface), ..Default::default() })) {
                push(a, &mut candidates);
            }
        }
        // Settings › Avancé › « GPU »: a forced processor is tried first. The scan-out match, the rest of the cards and
        // Windows' software renderer stay behind it as fallbacks, so a driver that refuses the chosen card still gives
        // a bar (a forced iGPU must never leave the docks without a device).
        let choice = gpu_choice();
        let forced = match choice {
            GpuChoice::Auto => None,
            GpuChoice::Integrated => Some(wgpu::DeviceType::IntegratedGpu),
            GpuChoice::Discrete => Some(wgpu::DeviceType::DiscreteGpu),
        };
        if let Some(wanted) = forced {
            candidates.sort_by_key(|a| a.get_info().device_type != wanted);
        } else if avoided.is_some() {
            // Still ahead of the software renderer, as a fallback.
            candidates.sort_by_key(|a| (a.get_info().device_type == wgpu::DeviceType::Cpu, is_amd_igpu(a)));
        }
        // `LUCENT_SOFTWARE_GPU=1`: WARP first, for a GPU whose driver accepts the device but draws nothing right.
        if std::env::var_os("LUCENT_SOFTWARE_GPU").is_some_and(|v| v == "1") {
            candidates.sort_by_key(|a| a.get_info().device_type != wgpu::DeviceType::Cpu);
        }
        let mut errors = Vec::new();
        let mut found = None;
        let mut blank = None;
        'adapters: for adapter in candidates {
            // DX12 sizes its shader-visible view heap from max_non_sampler_bindings (default 1 000 000 descriptors,
            // tens of MB of committed memory); the docks bind a few dozen each. Some drivers refuse that reduced
            // set: the adapter's own limits are tried next.
            let reduced = wgpu::Limits { max_non_sampler_bindings: 4096, ..wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()) };
            for limits in [reduced, adapter.limits()] {
                match pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { label: Some("lucent"), required_limits: limits, memory_hints: wgpu::MemoryHints::MemoryUsage, ..Default::default() })) {
                    Ok((device, queue)) => {
                        watch_errors(&device);
                        let ui = ui::Shared::new(&device, wgpu::TextureFormat::Bgra8Unorm);
                        let software = adapter.get_info().device_type == wgpu::DeviceType::Cpu;
                        // Some old cards take every command and draw nothing: a bar with no icon on it, or no bar at all
                        // (#133, #141). Tried on one rectangle, off screen; kept only if nothing else draws either.
                        if !software && ui::draws(&device, &queue, &ui) == Some(false) {
                            let line = format!("{}: accepts Direct3D 12 and draws nothing", adapter.get_info().name);
                            if let Some(log) = ERROR_LOG.get() {
                                log(&format!("lucent-obsidian: {line}"));
                            }
                            errors.push(line);
                            blank.get_or_insert((adapter, device, queue, ui));
                            continue 'adapters;
                        }
                        found = Some((adapter, device, queue, ui));
                        break 'adapters;
                    }
                    Err(e) => errors.push(format!("{}: {e}", adapter.get_info().name)),
                }
            }
        }
        let Some((adapter, device, queue, ui)) = found.or(blank) else {
            return Err(if errors.is_empty() { "no DX12 adapter can draw on this screen".into() } else { format!("request_device: {}", errors.join("; ")) });
        };
        if !errors.is_empty() {
            eprintln!("lucent-obsidian: GPU fallback to {} after: {}", adapter.get_info().name, errors.join("; "));
        }
        let info = adapter.get_info();
        let is_software = info.device_type == wgpu::DeviceType::Cpu;
        let text_cache = glyphon::Cache::new(&device);
        let ui_cache = std::sync::Arc::new([std::sync::OnceLock::from(ui), std::sync::OnceLock::new()]);
        Ok(Gpu { text_cache, ui_cache, instance: instance.clone(), ids: (info.vendor, info.device), choice, avoided, adapter, device, queue, is_software })
    }

    /// This device can drive a window on the monitor scanned out by `scanout` without a cross-adapter copy.
    pub fn serves(&self, scanout: Option<(u32, u32)>, surface: &wgpu::Surface<'static>) -> bool {
        // A forced processor is the same on every monitor, whatever scans it out; an automatic one must own the
        // monitor's output (no cross-adapter copy per present), but for the one `new` steps around.
        let ids_match = self.choice != GpuChoice::Auto || scanout.is_none_or(|ids| ids == self.ids || Some(ids) == self.avoided);
        ids_match && self.adapter.is_surface_supported(surface)
    }
}

impl GlassRenderer {
    /// `surface` must come from `gpu.instance`. `width` / `height`: the window's client size in physical px.
    /// `locale`: the UI language's BCP 47 tag (CJK font fallback).
    pub fn new(gpu: &Gpu, surface: wgpu::Surface<'static>, width: u32, height: u32, locale: &str) -> Result<GlassRenderer, String> {
        let (adapter, device, queue) = (&gpu.adapter, gpu.device.clone(), gpu.queue.clone());

        let caps = surface.get_capabilities(adapter);
        // Non-sRGB on purpose: the WebGL canvas never linearised, the glass maths is tuned on gamma values.
        let format = [wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureFormat::Rgba8Unorm]
            .into_iter()
            .find(|f| caps.formats.contains(f))
            .ok_or_else(|| format!("no 8-bit UNORM surface format in {:?}", caps.formats))?;
        if !caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
            return Err(format!("no premultiplied alpha on this surface ({:?}): DirectComposition presentation unavailable", caps.alpha_modes));
        }
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.max(1),
            height: height.max(1),
            // Wayland: the window paces itself on frame callbacks; FIFO would block on a window that is covered.
            present_mode: if cfg!(windows) || !caps.present_modes.contains(&wgpu::PresentMode::Mailbox) { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::Mailbox },
            desired_maximum_frame_latency: 1,
            alpha_mode: wgpu::CompositeAlphaMode::PreMultiplied,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("glass.wgsl"), source: wgpu::ShaderSource::Wgsl(include_str!("glass.wgsl").into()) });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear clamp"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let sampler_entry = |binding| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None };
        let uniform_entry = |binding, dynamic| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: dynamic, min_binding_size: None },
            count: None,
        };
        let blur_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("blur"), entries: &[tex_entry(0), sampler_entry(1), uniform_entry(2, true)] });
        let comp_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("composite"), entries: &[tex_entry(0), tex_entry(1), sampler_entry(2), uniform_entry(3, true)] });
        let pipeline = |layout: &wgpu::BindGroupLayout, entry: &str, format: wgpu::TextureFormat, blend: Option<wgpu::BlendState>| {
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(entry), bind_group_layouts: &[Some(layout)], ..Default::default() });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pl),
                vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_main"), buffers: &[], compilation_options: Default::default() },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let chain_format = wgpu::TextureFormat::Rgba8Unorm;
        let down = pipeline(&blur_layout, "fs_down", chain_format, None);
        let up = pipeline(&blur_layout, "fs_up", chain_format, None);
        let gauss = pipeline(&blur_layout, "fs_gauss", chain_format, None);
        // Premultiplied: a card's shadow falls on the capsule under it.
        let comp = pipeline(&comp_layout, "fs_composite", format, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING));
        let blurs = std::array::from_fn(|_| Blur {
            uniforms: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("blur uniforms"),
                size: SLOT * MAX_PASSES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            chain: Vec::new(),
            levels: 0,
            groups: Vec::new(),
            comp_group: None,
            key: None,
        });
        let comp_uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("composite uniforms"),
            size: SLOT * MAX_GLASS as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let slot = usize::from(format == wgpu::TextureFormat::Rgba8Unorm);
        let shared = gpu.ui_cache[slot].get_or_init(|| ui::Shared::new(&device, format));
        let ui = ui::UiPipeline::new(&device, &queue, shared);
        let text_cache = gpu.text_cache.clone();
        let text = Text::with_cache(&device, &queue, format, locale, &text_cache);
        Ok(GlassRenderer {
            ui,
            layers: None,
            text_cache,
            text,
            device,
            queue,
            surface,
            config,
            narrow: 1.0,
            sampler,
            blur_layout,
            comp_layout,
            down,
            up,
            gauss,
            comp,
            comp_uniforms,
            source: None,
            blurs,
            frame_seq: 0,
            staged: 0,
            drop: 0,
        })
    }

    /// New window size (physical px): resize, DPI change, other monitor. `squeeze`: on a stretched screen the picture is
    /// drawn `width / squeeze` wide, in its real shape, and the compositor narrows it to the window.
    pub fn resize(&mut self, width: u32, height: u32, squeeze: f64) {
        self.resize_in(width, height, squeeze, height, 0);
    }

    /// `resize` for a picture `drop` px below the top of its window, on a surface `tall` px high whatever the picture's
    /// height. A surface that changes size is empty until its next picture, and a window that moves does not wait for it:
    /// the bar was gone for a frame. `drop` changes together with the next picture, and the window cuts what is below it.
    pub fn resize_in(&mut self, width: u32, height: u32, squeeze: f64, tall: u32, drop: i32) {
        let (width, height) = (width.max(1), height.max(1));
        let drawn = ((width as f64 / squeeze).round() as u32).max(1);
        let narrow = width as f32 / drawn as f32;
        let tall = tall.max(height);
        let moved = std::mem::replace(&mut self.drop, drop) != drop;
        if (drawn, tall, narrow) != (self.config.width, self.config.height, self.narrow) {
            self.config.width = drawn;
            self.config.height = tall;
            self.narrow = narrow;
            self.layers = None;
            self.configure();
        } else if moved {
            self.seat();
        }
    }

    fn configure(&self) {
        self.surface.configure(&self.device, &self.config);
        self.seat();
    }

    /// `drop` and `narrow`, from the next picture on.
    #[cfg(windows)]
    fn seat(&self) {
        use windows::Win32::Graphics::Dxgi::DXGI_MATRIX_3X2_F;
        let transform = DXGI_MATRIX_3X2_F { _11: self.narrow, _22: 1.0, _32: self.drop as f32, ..Default::default() };
        // SAFETY: the swapchain is only given its transform, wgpu keeps owning it.
        if let Some(chain) = unsafe { self.surface.as_hal::<wgpu::hal::api::Dx12>() }.and_then(|s| s.swap_chain()) {
            if let Err(e) = unsafe { chain.SetMatrixTransform(&transform) } {
                eprintln!("lucent-render: swapchain transform: {e}");
            }
        }
    }

    /// Wayland has no swapchain transform: the glass, quads and texts are moved down by `drop` when they are drawn.
    #[cfg(not(windows))]
    fn seat(&self) {}

    /// Block (at most 50 ms) until the GPU has finished the last submitted frame (the timing checks).
    pub fn finish(&self) {
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: Some(std::time::Duration::from_millis(50)) });
    }

    /// A new backdrop: tightly packed BGRA rows (`width * height * 4`). The texture is reused while the size
    /// stays; a new size also drops the blur chain.
    pub fn upload(&mut self, width: u32, height: u32, bgra: &[u8]) {
        if width == 0 || height == 0 || bgra.len() != (width * height * 4) as usize {
            return;
        }
        if self.source.as_ref().is_none_or(|s| (s.w, s.h) != (width, height)) {
            // The bind groups retain the old capture and its blur textures.
            // A hidden dock may not present another frame for some time.
            self.blurs.iter_mut().for_each(Blur::clear);
            self.source = Some(target(&self.device, width, height, wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST, "source"));
        }
        let source = self.source.as_ref().expect("source texture");
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &source.tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            bgra,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: Some(height) },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.frame_seq += 1;
        self.staged(bgra.len());
    }

    /// Submit the uploads waiting for a frame once they pass 16 MB, so their staging memory is given back even when
    /// nothing is drawn.
    fn staged(&mut self, bytes: usize) {
        self.staged += bytes as u64;
        if self.staged > 16 << 20 {
            self.queue.submit(std::iter::empty());
            let _ = self.device.poll(wgpu::PollType::Poll);
            self.staged = 0;
        }
    }

    pub fn has_frame(&self) -> bool {
        self.source.is_some()
    }

    /// Text measurement for layout (same shaping as what `render` draws).
    pub fn text(&mut self) -> &mut Text {
        &mut self.text
    }

    /// The UI language changed: a new font system for its CJK fallback (the window and its GPU state stay).
    pub fn set_locale(&mut self, locale: &str) {
        self.text = Text::with_cache(&self.device, &self.queue, self.config.format, locale, &self.text_cache);
        self.layers = None;
    }

    /// Drop scratch resources for a hidden dock. Keep the captured input and live
    /// image layers so the very first frame after a game has the correct contents.
    pub fn release_transient(&mut self) {
        self.layers = None;
        self.text.release_layouts();
        self.ui.release_transient(&self.device);
        self.blurs.iter_mut().for_each(|b| b.clear());
        if self.staged > 0 {
            self.queue.submit(std::iter::empty());
            self.staged = 0;
        }
    }

    /// Fill icon layer `layer` (see `ui::UiPipeline::set_icon`).
    pub fn set_icon(&mut self, layer: u32, mips: &[Vec<u8>]) {
        self.ui.set_icon(&self.device, &self.queue, layer, mips);
        self.staged(mips.iter().map(Vec::len).sum());
    }

    /// The Start button picture, premultiplied RGBA8.
    /// A widget picture layer (album art, image frame), mips from `PICTURE_SIZE` down.
    pub fn set_picture(&mut self, layer: u32, mips: &[Vec<u8>]) {
        self.ui.set_picture(&self.device, &self.queue, layer, mips);
        self.staged(mips.iter().map(Vec::len).sum());
    }

    pub fn set_media(&mut self, w: u32, h: u32, pixels: &[u8]) {
        self.ui.set_media(&self.device, &self.queue, w, h, pixels);
        self.staged(pixels.len());
    }

    /// (Re)build the pyramid for `levels` and the bind groups that read it. Same sizes as the WebGL version.
    fn ensure_chain(&mut self, b: usize, levels: u32) {
        if self.blurs[b].levels == levels && !self.blurs[b].chain.is_empty() {
            return;
        }
        let source = self.source.as_ref().expect("source texture");
        let (sw, sh) = (source.w, source.h);
        let size = |level: u32| ((sw as f32 / 2f32.powi(level as i32)).round().max(1.0) as u32, (sh as f32 / 2f32.powi(level as i32)).round().max(1.0) as u32);
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let blur = &mut self.blurs[b];
        blur.chain = blur_chain(levels, |level| {
            let (w, h) = size(level);
            target(&self.device, w, h, wgpu::TextureFormat::Rgba8Unorm, usage, "glass chain")
        });
        let inputs: Vec<&wgpu::TextureView> = std::iter::once(&source.view).chain(blur.chain.iter().map(|t| &t.view)).take(blur.chain.len()).collect();
        blur.groups = inputs
            .into_iter()
            .map(|view| {
                self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("blur pass"),
                    layout: &self.blur_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &blur.uniforms, offset: 0, size: wgpu::BufferSize::new(std::mem::size_of::<BlurU>() as u64) }),
                        },
                    ],
                })
            })
            .collect();
        let blurred = &blur.chain[blur.chain.len() - 1].view;
        let sharp = &blur.chain[0].view;
        blur.comp_group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("composite"),
            layout: &self.comp_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(blurred) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(sharp) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &self.comp_uniforms, offset: 0, size: wgpu::BufferSize::new(std::mem::size_of::<CompU>() as u64) }),
                },
            ],
        }));
        blur.levels = levels;
        blur.key = None;
    }

    /// Record blur chain `b` when the frame or the optics changed since the last one.
    fn encode_blur(&mut self, b: usize, encoder: &mut wgpu::CommandEncoder, frost: &Frost) {
        let levels = frost.levels.clamp(2, 6);
        let key = (self.frame_seq, levels, frost.offset.to_bits(), frost.gauss.to_bits());
        self.ensure_chain(b, levels);
        if self.blurs[b].key == Some(key) {
            return;
        }
        self.blurs[b].key = Some(key);
        let blur = &self.blurs[b];
        let source = self.source.as_ref().expect("source texture");
        let passes = blur.chain.len();
        let mut slots = [0u8; (SLOT * MAX_PASSES) as usize];
        for k in 0..passes {
            let (in_w, in_h) = if k == 0 { (source.w, source.h) } else { (blur.chain[k - 1].w, blur.chain[k - 1].h) };
            let gauss = k + 2 >= passes;
            let horizontal = k + 2 == passes;
            let u = BlurU {
                halfpixel: [0.5 / in_w as f32, 0.5 / in_h as f32],
                offset: frost.offset,
                sigma: frost.gauss.max(0.5),
                dir: if !gauss {
                    [0.0, 0.0]
                } else if horizontal {
                    [1.5 / in_w as f32, 0.0]
                } else {
                    [0.0, 1.5 / in_h as f32]
                },
                _pad: [0.0; 2],
            };
            let at = k * SLOT as usize;
            slots[at..at + std::mem::size_of::<BlurU>()].copy_from_slice(bytemuck::bytes_of(&u));
        }
        self.queue.write_buffer(&blur.uniforms, 0, &slots[..passes * SLOT as usize]);
        let levels = levels as usize;
        for k in 0..passes {
            let pipeline = if k < levels {
                &self.down
            } else if k < 2 * levels - 1 {
                &self.up
            } else {
                &self.gauss
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("blur"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &blur.chain[k].view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &blur.groups[k], &[(k as u64 * SLOT) as u32]);
            pass.draw(0..3, 0..1);
        }
    }

    /// Where `glass` is drawn in the target and its uniforms.
    fn uniforms(&self, glass: &GlassDraw) -> ([f32; 4], CompU) {
        let (look, hover) = (&glass.look, &glass.hover);
        let source = self.source.as_ref().expect("source texture");
        // The composite covers the capsule's viewport only; the rest of the (large) window stays cleared.
        let (tw, th) = (self.config.width as f32, self.config.height as f32);
        let [vx0, vy0, vw0, vh0] = glass.viewport;
        let [vx, vy] = [vx0.clamp(0.0, tw - 1.0), vy0.clamp(0.0, th - 1.0)];
        // Clipped to the window (a full-width bar's pad, a drop near the edge): the pill keeps its centre.
        let (w, h) = ((vx0 + vw0).min(tw) - vx, (vy0 + vh0).min(th) - vy);
        let (w, h) = (w.max(1.0), h.max(1.0));
        let (sw, sh) = (source.w as f32, source.h as f32);
        let [ix, iy, iw, ih] = glass.inner;
        let dpr = look.dpr;
        let f = &look.frost;
        let a = look.ambient;
        let u = CompU {
            size: [w, h],
            pad: [look.pad * dpr, look.pad * dpr],
            // Top-down texture: the pill's bottom row is at (iy + ih); the negative y scale walks up from it.
            inner: [ix / sw, (iy + ih) / sh, iw / sw, -ih / sh],
            tint: [f.tint_rgb[0], f.tint_rgb[1], f.tint_rgb[2], f.tint],
            body: [look.body[0], look.body[1], look.body[2], f.pure],
            body_end: look.body_end.map_or([0.0; 4], |[r, g, b]| [r, g, b, 1.0 + look.body_shift.clamp(-0.5, 0.5)]),
            amb: [[a[0][0], a[0][1], a[0][2], 0.0], [a[1][0], a[1][1], a[1][2], f.pure_light], [a[2][0], a[2][1], a[2][2], 0.0]],
            p0: [look.radius * dpr, dpr, f.refraction * dpr, f.clarity],
            p1: [f.rim, f.vibrancy, look.lum.max(0.0), hover.active * look.bulge],
            p2: [(hover.x + look.pad) * dpr, hover.y, hover.vel, hover.radius * dpr],
            p3: [look.edge_dir, look.ambient_mix, look.tint_fill, hover.wave],
            geo: [
                vw0 / 2.0 - look.pad * dpr,
                vh0 / 2.0 - (look.pad + look.reach) * dpr,
                (vx0 + vw0 / 2.0) - (vx + w / 2.0),
                (vy + h / 2.0) - (vy0 + vh0 / 2.0),
            ],
            // y down (CSS) -> y up (GL).
            blob: [look.blob[0] * dpr, -look.blob[1] * dpr, look.blob[2] * dpr, look.blob[3] * dpr],
            fx: [look.opacity.clamp(0.0, 1.0), if look.hollow { 1.0 } else { 0.0 }, look.blob_ext * dpr, hover.phase],
            mate: look.join.map_or([0.0; 4], |j| [j.center[0], j.center[1], j.half[0], j.half[1]]),
            join: look.join.map_or([0.0; 4], |j| [j.radius, j.width, j.at[0], j.at[1]]),
        };
        ([vx, vy, w, h], u)
    }

    /// Draw the glass, then the glass of the open `cards` (menus, flyouts: all with the first one's frost), then `quads`
    /// and `texts` over it, and present. `over`: the first quad and the first text of the
    /// top layer (a menu): texts are drawn after the quads of their layer, so one layer's card never covers its own
    /// texts, and everything under the top one is covered by it. False when there is nothing to draw yet
    /// (no backdrop) or the surface is unavailable this time (minimised, occluded, lost: reconfigured for the
    /// next call).
    pub fn render(&mut self, glass: &GlassDraw, cards: &[GlassDraw], quads: &[Quad], texts: &[TextDraw], over: (usize, usize)) -> bool {
        let drawn = self.present(|r, view| r.encode(view, glass, cards, quads, texts, over));
        if drawn {
            self.text.trim();
        }
        drawn
    }

    /// The quads and texts of the last `render` are still on the GPU: `render_glass` can draw them.
    pub fn holds_items(&self) -> bool {
        self.layers.is_some()
    }

    /// Only the glass changed (the music wave): the quads and texts of the last `render`, as they are, over it.
    pub fn render_glass(&mut self, glass: &GlassDraw) -> bool {
        self.present(|r, view| r.encode_glass(view, glass, &[]))
    }

    fn present(&mut self, encode: impl FnOnce(&mut Self, &wgpu::TextureView) -> wgpu::CommandEncoder) -> bool {
        if self.source.is_none() {
            return false;
        }
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.configure();
                return false;
            }
            _ => return false,
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let commands = encode(self, &view).finish();
        self.queue.submit([commands]);
        self.staged = 0;
        self.queue.present(frame);
        let _ = self.device.poll(wgpu::PollType::Poll);
        true
    }

    /// The same picture read back instead of shown (premultiplied RGBA): what the visual checks look at.
    pub fn snapshot(&mut self, glass: &GlassDraw, cards: &[GlassDraw], quads: &[Quad], texts: &[TextDraw], over: (usize, usize)) -> Result<(u32, u32, Vec<u8>), String> {
        self.read_back(|r, view| r.encode(view, glass, cards, quads, texts, over))
    }

    fn read_back(&mut self, encode: impl FnOnce(&mut Self, &wgpu::TextureView) -> wgpu::CommandEncoder) -> Result<(u32, u32, Vec<u8>), String> {
        let (w, h) = (self.config.width, self.config.height);
        let size = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("snapshot"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("snapshot"), size: u64::from(row) * u64::from(h), usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut encoder = encode(self, &tex.create_view(&Default::default()));
        encoder.copy_texture_to_buffer(tex.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } }, size);
        self.queue.submit([encoder.finish()]);
        self.staged = 0;
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| e.to_string())?;
        let mapped = buffer.slice(..).get_mapped_range().map_err(|e| e.to_string())?;
        let mut out: Vec<u8> = mapped.chunks_exact(row as usize).flat_map(|line| line[..w as usize * 4].iter().copied()).collect();
        if self.config.format == wgpu::TextureFormat::Bgra8Unorm {
            out.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
        }
        Ok((w, h, out))
    }

    fn encode(&mut self, view: &wgpu::TextureView, glass: &GlassDraw, cards: &[GlassDraw], quads: &[Quad], texts: &[TextDraw], over: (usize, usize)) -> wgpu::CommandEncoder {
        self.ui.prepare(&self.device, &self.queue, [self.config.width as f32, self.config.height as f32], quads);
        self.text.prepare(&self.device, &self.queue, [self.config.width, self.config.height], texts, over.1);
        self.layers = Some((over.0 as u32, quads.len() as u32));
        self.encode_glass(view, glass, cards)
    }

    /// The glass, then the quads and texts last prepared.
    fn encode_glass(&mut self, view: &wgpu::TextureView, glass: &GlassDraw, cards: &[GlassDraw]) -> wgpu::CommandEncoder {
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("glass") });
        self.encode_blur(0, &mut encoder, &glass.look.frost);
        let cards = &cards[..cards.len().min(MAX_GLASS - 1)];
        match cards.first() {
            Some(c) => self.encode_blur(1, &mut encoder, &c.look.frost),
            None if self.blurs[1].levels != 0 => self.blurs[1].clear(),
            None => {}
        }
        let (tw, th) = (self.config.width as f32, self.config.height as f32);
        // Windows moves the whole swapchain down (`seat`); elsewhere the picture is drawn lower.
        let drop = if cfg!(windows) { 0.0 } else { self.drop as f32 };
        let mut slots = [0u8; SLOT as usize * MAX_GLASS];
        let views: Vec<[f32; 4]> = std::iter::once(glass)
            .chain(cards)
            .enumerate()
            .map(|(i, g)| {
                let (view, u) = self.uniforms(g);
                let at = i * SLOT as usize;
                slots[at..at + std::mem::size_of::<CompU>()].copy_from_slice(bytemuck::bytes_of(&u));
                view
            })
            .collect();
        self.queue.write_buffer(&self.comp_uniforms, 0, &slots);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.comp);
            for (i, [x, y, w, h]) in views.into_iter().enumerate() {
                pass.set_viewport(x, y + drop, w, h, 0.0, 1.0);
                pass.set_bind_group(0, self.blurs[i.min(1)].comp_group.as_ref(), &[(i as u64 * SLOT) as u32]);
                pass.draw(0..3, 0..1);
            }
            pass.set_viewport(0.0, drop, tw, th, 0.0, 1.0);
            let (split, end) = self.layers.unwrap_or_default();
            for (layer, range) in [0..split, split..end].into_iter().enumerate() {
                self.ui.draw(&mut pass, range);
                self.text.draw(&mut pass, layer);
            }
        }
        encoder
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn blur_reuses_targets_without_changing_pass_sizes_or_overwriting_the_sharp_sample() {
        for levels in 2..=6 {
            let mut allocations = 0;
            let passes = super::blur_chain(levels, |level| {
                allocations += 1;
                (allocations, level)
            });
            let original_levels = (1..=levels).chain((1..levels).rev()).chain([1, 1]);
            assert!(passes.iter().map(|&(_, level)| level).eq(original_levels));
            assert_eq!(allocations, levels + 2);
            assert!(passes.windows(2).all(|pair| pair[0].0 != pair[1].0));
            assert!(passes[1..].iter().all(|pass| pass.0 != passes[0].0));
        }
    }

    #[test]
    fn the_glass_shader_validates() {
        let module = naga::front::wgsl::parse_str(include_str!("glass.wgsl")).unwrap_or_else(|e| panic!("{}", e.emit_to_string(include_str!("glass.wgsl"))));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty()).validate(&module).expect("valid WGSL");
        for entry in ["vs_main", "fs_down", "fs_up", "fs_gauss", "fs_composite"] {
            assert!(module.entry_points.iter().any(|e| e.name == entry), "{entry}");
        }
    }

    /// A hidden window: nothing shows on screen.
    #[cfg(windows)]
    #[test]
    #[ignore = "requires a Windows DX12 adapter"]
    fn a_stretched_screens_picture_is_drawn_wide_and_narrowed_by_the_compositor() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP};
        use windows::core::w;
        let hwnd = unsafe { CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 1440, 200, None, None, None, None) }.unwrap();
        let instance = super::instance();
        let surface = super::surface_of(&instance, hwnd.0 as isize).unwrap();
        let gpu = super::Gpu::new(&instance, &surface, None).unwrap();
        let mut r = super::GlassRenderer::new(&gpu, surface, 1440, 200, "en").unwrap();
        // (width given to the window, squeeze, width drawn)
        for (w, squeeze, drawn) in [(1440, 0.75, 1920), (1080, 0.75, 1440), (1080, 1.0, 1080)] {
            r.resize(w, 200, squeeze);
            assert_eq!((r.config.width, r.config.height), (drawn, 200));
            let chain = unsafe { r.surface.as_hal::<wgpu::hal::api::Dx12>() }.and_then(|s| s.swap_chain()).expect("a swapchain");
            let mut m = Default::default();
            unsafe { chain.GetMatrixTransform(&mut m) }.unwrap();
            assert_eq!((m._11, m._22, m._31), (squeeze as f32, 1.0, 0.0));
        }
        drop(r);
        unsafe { DestroyWindow(hwnd) }.unwrap();
    }

    /// The sound wave's light path draws exactly what a whole redraw does, icons and texts included.
    #[cfg(windows)]
    #[test]
    #[ignore = "requires a Windows DX12 adapter"]
    fn the_glass_alone_redraws_the_same_picture() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP};
        use windows::core::w;
        let hwnd = unsafe { CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 900, 260, None, None, None, None) }.unwrap();
        let instance = super::instance();
        let surface = super::surface_of(&instance, hwnd.0 as isize).unwrap();
        let gpu = super::Gpu::new(&instance, &surface, None).unwrap();
        let mut r = super::GlassRenderer::new(&gpu, surface, 900, 260, "en").unwrap();
        r.upload(900, 200, &(0..900 * 200 * 4u32).map(|i| (i * 7 % 251) as u8).collect::<Vec<_>>());
        let look = super::Look {
            frost: super::frost_preset("liquid-glass", 0.2),
            radius: 30.0,
            pad: 22.0,
            dpr: 1.0,
            lum: 0.4,
            body: [0.0; 3],
            body_end: None,
            body_shift: 0.0,
            bulge: 1.0,
            edge_dir: 1.0,
            ambient: [[1.0; 3]; 3],
            ambient_mix: 0.0,
            tint_fill: 0.0,
            opacity: 1.0,
            hollow: false,
            blob: [0.0; 4],
            blob_ext: 0.0,
            reach: 70.0,
            join: None,
        };
        let glass = |wave, phase| super::GlassDraw { look, hover: super::Hover { wave, phase, ..Default::default() }, viewport: [28.0, 8.0, 844.0, 244.0], inner: [50.0, 70.0, 800.0, 60.0] };
        let style = super::TextStyle { size: 18.0, weight: 600, icons: false };
        let text = |t: &str, x| super::TextDraw { text: t.into(), style, x, y: 118.0, color: [1.0; 4], clip: [0.0, 0.0, 900.0, 260.0] };
        let quads = [super::Quad::new(120.0, 110.0, 40.0, 40.0, [0.9, 0.3, 0.2, 1.0]), super::Quad::new(400.0, 105.0, 90.0, 50.0, [0.1, 0.1, 0.1, 0.8]).radius(12.0)];
        let texts = [text("13:52", 600.0), text("Menu", 420.0)];
        let over = (1, 1);
        assert!(!r.holds_items());
        let first = r.snapshot(&glass(4.0, 0.3), &[], &quads, &texts, over).unwrap();
        for (wave, phase) in [(18.0, 1.1), (40.0, 2.7), (0.0, 0.0)] {
            assert!(r.holds_items());
            let light = r.read_back(|r, view| r.encode_glass(view, &glass(wave, phase), &[])).unwrap();
            let whole = r.snapshot(&glass(wave, phase), &[], &quads, &texts, over).unwrap();
            assert!(light == whole && light != first, "wave {wave}");
        }
        // An open card letting go of a bar lit by the music: its shadow on the bar, never a dark block (#314).
        let lit = super::Look { ambient: [[0.4, 0.3, 1.0]; 3], ambient_mix: 1.0, reach: 0.0, ..look };
        let mut bar = super::GlassDraw { look: lit, viewport: [28.0, 158.0, 844.0, 94.0], inner: [50.0, 180.0, 800.0, 50.0], ..glass(0.0, 0.0) };
        let mut card = super::GlassDraw { look: lit, viewport: [300.0, 20.0, 300.0, 180.0], inner: [322.0, 42.0, 256.0, 136.0], ..bar };
        let alone = r.snapshot(&bar, &[], &[], &[], (0, 0)).unwrap();
        super::join(&mut bar, &mut card, [450.0, 179.0], 0.5);
        let both = r.snapshot(&bar, &[card], &[], &[], (0, 0)).unwrap();
        // On the bar, below the card and inside its viewport.
        let light = |(_, _, p): &(u32, u32, Vec<u8>)| (190..198).map(|y| p[(y * 900 + 450) * 4..][..3].iter().map(|&v| v as u32).sum::<u32>()).sum::<u32>();
        assert!(light(&both) * 10 > light(&alone) * 7, "{} of {}", light(&both), light(&alone));
        r.release_transient();
        assert!(!r.holds_items());
        drop(r);
        unsafe { DestroyWindow(hwnd) }.unwrap();
    }

    #[test]
    fn every_tanh_is_clamped() {
        // D3D's tanh overflows to NaN for large arguments (the dark band above the dock at start-up).
        let src = include_str!("glass.wgsl");
        assert!(src.matches("tanh(").count() > 0 && src.matches("tanh(").count() == src.matches("tanh(clamp(").count());
    }

    #[test]
    fn uniform_blocks_match_the_wgsl_layouts() {
        let module = naga::front::wgsl::parse_str(include_str!("glass.wgsl")).expect("parse");
        let span = |name: &str| module.types.iter().find(|(_, t)| t.name.as_deref() == Some(name)).map(|(_, t)| match t.inner {
            naga::TypeInner::Struct { span, .. } => span as usize,
            _ => 0,
        });
        assert_eq!(span("BlurU"), Some(std::mem::size_of::<super::BlurU>()));
        assert_eq!(span("CompU"), Some(std::mem::size_of::<super::CompU>()));
    }
}
