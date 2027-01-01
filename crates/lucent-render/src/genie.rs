//! GPU genie: the window's snapshot (with its mip chain) on a 64 x 64 vertex grid deformed row by row, presented in a
//! short-lived DirectComposition overlay window. The app owns the window and the timing (lucent-core's genie thread
//! paces frames on `DwmFlush`); this module only turns rows into pixels, on the docks' shared device.

use std::sync::OnceLock;
use std::time::Instant;

use crate::Gpu;

/// Opt-in frame timing (LUCENT_PERF=1): the app's perf log, same file, so one run reads as one story.
fn perf(line: &str) {
    if std::env::var_os("LUCENT_PERF").is_none() {
        return;
    }
    static F: OnceLock<Option<std::fs::File>> = OnceLock::new();
    let f = F.get_or_init(|| {
        let dir = std::path::PathBuf::from(std::env::var_os("APPDATA")?).join("lucent-obsidian");
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::OpenOptions::new().create(true).append(true).open(dir.join("perf.log")).ok()
    });
    use std::io::Write;
    if let Some(f) = f {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let _ = writeln!(&*f, "{at} {line}");
    }
}

/// Tier the environment picked for the overlay swapchain (tests on a real machine: 1 / 2 frames in flight).
fn frame_latency() -> u32 {
    std::env::var("LUCENT_GENIE_LATENCY").ok().and_then(|v| v.parse::<u32>().ok()).map_or(2, |v| v.clamp(1, 3))
}

/// `AutoVsync` when LUCENT_GENIE_VSYNC=1, else the default no-vsync (paced by DwmFlush).
fn present_mode() -> wgpu::PresentMode {
    if std::env::var_os("LUCENT_GENIE_VSYNC").is_some() { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync }
}

/// Grid vertices per side.
pub const GRID: usize = 64;

/// One grid row: screen `y`, the walls `l` / `r` (px in the overlay) and the source row `v` (0 top .. 1 bottom).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Row {
    pub y: f32,
    pub l: f32,
    pub r: f32,
    pub v: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GenieU {
    size_alpha: [f32; 4],
    shadow_rect: [f32; 4],
    shadow_param: [f32; 4],
    mode_param: [f32; 4],
    win_rect: [f32; 4],
    suction: [f32; 4],
    rows: [Row; GRID],
}

/// Triangle list over the grid: two triangles per cell.
fn grid_indices() -> Vec<u16> {
    let n = GRID as u16;
    let mut out = Vec::with_capacity((GRID - 1) * (GRID - 1) * 6);
    for j in 0..n - 1 {
        for i in 0..n - 1 {
            let a = j * n + i;
            out.extend_from_slice(&[a, a + 1, a + n, a + 1, a + n + 1, a + n]);
        }
    }
    out
}

/// Pipeline and sampler, built once per device.
pub struct GeniePipeline {
    gpu: Gpu,
    pipeline: wgpu::RenderPipeline,
    shadow_pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    indices: wgpu::Buffer,
}

/// One overlay: its surface, the snapshot texture and the per-frame uniforms.
pub struct GenieSurface {
    gpu: Gpu,
    pipeline: wgpu::RenderPipeline,
    shadow_pipeline: wgpu::RenderPipeline,
    indices: wgpu::Buffer,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    uniforms: wgpu::Buffer,
    group: wgpu::BindGroup,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    snapshot: wgpu::TextureView,
    landing: std::sync::Arc<OnceLock<wgpu::BindGroup>>,
    blend: std::cell::Cell<f32>,
}

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

impl GeniePipeline {
    pub fn new(gpu: &Gpu) -> GeniePipeline {
        let device = &gpu.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("genie.wgsl"), source: wgpu::ShaderSource::Wgsl(include_str!("genie.wgsl").into()) });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("genie"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("genie"), bind_group_layouts: &[Some(&layout)], ..Default::default() });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("genie"),
            layout: Some(&pl),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_genie"), buffers: &[], compilation_options: Default::default() },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_genie"),
                targets: &[Some(wgpu::ColorTargetState { format: FORMAT, blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            multiview_mask: None,
            cache: None,
        });
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("genie shadow"),
            layout: Some(&pl),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_shadow"), buffers: &[], compilation_options: Default::default() },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_shadow"),
                targets: &[Some(wgpu::ColorTargetState { format: FORMAT, blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("genie trilinear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let data = grid_indices();
        let indices = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("genie grid"),
            size: (data.len() * 2) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue.write_buffer(&indices, 0, bytemuck::cast_slice(&data));
        GeniePipeline { gpu: gpu.clone(), pipeline, shadow_pipeline, layout, sampler, indices }
    }

    /// A surface on `hwnd` (a `WS_EX_NOREDIRECTIONBITMAP` window, `width` x `height` px) showing `levels`: the
    /// snapshot's BGRA mip chain, level 0 first, each `(w, h, pixels)` top-down and half the previous one.
    pub fn surface(&self, hwnd: isize, width: u32, height: u32, levels: &[(u32, u32, &[u8])]) -> Result<GenieSurface, String> {
        let gpu = &self.gpu;
        let max = gpu.device.limits().max_texture_dimension_2d;
        let (w, h) = (width.max(1), height.max(1));
        if w > max || h > max {
            return Err(format!("genie: {w}x{h} exceeds max texture size {max}"));
        }
        let (w0, h0, _) = *levels.first().ok_or("genie: empty snapshot")?;
        if w0 == 0 || h0 == 0 || w0 > max || h0 > max {
            return Err(format!("genie: snapshot {w0}x{h0} exceeds max texture size {max}"));
        }
        // SAFETY: the caller keeps `hwnd` alive until the returned surface is dropped (it destroys the window after).
        let surface = crate::surface_of(&gpu.instance, hwnd)?;
        let caps = surface.get_capabilities(&gpu.adapter);
        if !caps.formats.contains(&FORMAT) || !caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
            return Err("genie: no BGRA premultiplied surface".into());
        }
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: FORMAT,
            width: w,
            height: h,
            // Paced by DwmFlush on the genie thread: a vsynced present would wait a second refresh.
            present_mode: present_mode(),
            desired_maximum_frame_latency: frame_latency(),
            alpha_mode: wgpu::CompositeAlphaMode::PreMultiplied,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&gpu.device, &config);

        let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("genie snapshot"),
            size: wgpu::Extent3d { width: w0, height: h0, depth_or_array_layers: 1 },
            mip_level_count: levels.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        for (level, &(w, h, px)) in levels.iter().enumerate() {
            // Each level must be the size wgpu derives for it (floor halving, as the snapshot's own mips).
            if (w, h) != ((w0 >> level).max(1), (h0 >> level).max(1)) || px.len() != (w * h * 4) as usize {
                return Err(format!("genie: mip {level} is {w}x{h}"));
            }
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: level as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                px,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
        }
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let uniforms = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("genie uniforms"),
            size: std::mem::size_of::<GenieU>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = snapshot_group(gpu, &self.layout, &self.sampler, &uniforms, &view, &view);
        Ok(GenieSurface {
            gpu: gpu.clone(), pipeline: self.pipeline.clone(), shadow_pipeline: self.shadow_pipeline.clone(), indices: self.indices.clone(), surface, config, uniforms, group,
            layout: self.layout.clone(), sampler: self.sampler.clone(), snapshot: view, landing: Default::default(), blend: Default::default(),
        })
    }
}

fn snapshot_group(gpu: &Gpu, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, uniforms: &wgpu::Buffer, view: &wgpu::TextureView, landing: &wgpu::TextureView) -> wgpu::BindGroup {
    gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("genie"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(landing) },
            ],
    })
}

impl GenieSurface {
    pub fn landing_upload(&self) -> impl FnOnce(u32, u32, &[u8]) + Send + 'static + use<> {
        let (gpu, layout, sampler) = (self.gpu.clone(), self.layout.clone(), self.sampler.clone());
        let (uniforms, snapshot, landing) = (self.uniforms.clone(), self.snapshot.clone(), std::sync::Arc::downgrade(&self.landing));
        move |width, height, pixels| {
            let Some(landing) = landing.upgrade() else { return };
            if landing.get().is_some() || width.min(height) == 0 || width.max(height) > gpu.device.limits().max_texture_dimension_2d || pixels.len() != (width * height * 4) as usize { return; }
            let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("genie landing"), size, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST, view_formats: &[], texture_binding_view_dimension: None,
            });
            gpu.queue.write_texture(texture.as_image_copy(), pixels, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: Some(height) }, size);
            let view = texture.create_view(&Default::default());
            let _ = landing.set(snapshot_group(&gpu, &layout, &sampler, &uniforms, &snapshot, &view));
        }
    }

    pub fn landing_progress(&self, phase: f32) {
        if self.landing.get().is_some() {
            let target = (1.0 - phase / 0.24).clamp(0.0, 1.0);
            self.blend.set((target * target * (3.0 - 2.0 * target)).min(self.blend.get() + 0.34));
        }
    }

    /// Draw the genie funnel placed by `rows` at `alpha`, `corner_radius` (source px, 0 = square),
    /// and optional landing drop shadow (`shadow_rect` = resting window `[l, t, r, b]` in overlay px,
    /// `shadow_param` = side opacity, sigma, offset, bottom opacity).
    pub fn draw(&self, rows: &[Row; GRID], sideways: bool, alpha: f32, corner_radius: f32, shadow_rect: [f32; 4], shadow_param: [f32; 4], wait: bool) -> bool {
        let cr = corner_radius.max(0.0);
        let a = alpha.clamp(0.0, 1.0);
        let u = GenieU {
            size_alpha: [self.config.width as f32, self.config.height as f32, a, cr],
            shadow_rect,
            shadow_param,
            mode_param: [0.0, self.blend.get(), f32::from(sideways), 0.0],
            win_rect: [0.0; 4],
            suction: [0.0; 4],
            rows: *rows,
        };
        self.draw_uniform(&u, wait)
    }

    pub fn draw_suck(
        &self,
        win: [f32; 4],
        suction: [f32; 4],
        alpha: f32,
        corner_radius: f32,
        shadow_param: [f32; 4],
        wait: bool,
    ) -> bool {
        let cr = corner_radius.max(0.0);
        let a = alpha.clamp(0.0, 1.0);
        let u = GenieU {
            size_alpha: [self.config.width as f32, self.config.height as f32, a, cr],
            shadow_rect: win,
            shadow_param,
            mode_param: [1.0, self.blend.get(), 0.0, 0.0],
            win_rect: win,
            suction,
            rows: [Row::default(); GRID],
        };
        self.draw_uniform(&u, wait)
    }

    fn draw_uniform(&self, u: &GenieU, wait: bool) -> bool {
        let started = Instant::now();
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.gpu.device, &self.config);
                return false;
            }
            _ => return false,
        };
        self.gpu.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(u));
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("genie") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("genie"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            let group = self.landing.get().unwrap_or(&self.group);
            if u.shadow_param[0] > 0.001 {
                pass.set_pipeline(&self.shadow_pipeline);
                pass.set_bind_group(0, group, &[]);
                pass.draw(0..6, 0..1);
            }
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint16);
            pass.draw_indexed(0..((GRID - 1) * (GRID - 1) * 6) as u32, 0, 0..1);
        }
        let submitted = started.elapsed().as_secs_f32() * 1e3;
        self.gpu.queue.submit([encoder.finish()]);
        let before_present = started.elapsed().as_secs_f32() * 1e3;
        self.gpu.queue.present(frame);
        let presented = started.elapsed().as_secs_f32() * 1e3;
        if wait && self.gpu.device.poll(wgpu::PollType::wait_indefinitely()).is_err() {
            return false;
        }
        perf(&format!("genie gpu acquire={submitted:.2}ms submit={:.2}ms present={:.2}ms wait={}", before_present - submitted, presented - before_present, wait));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_genie_shader_validates_and_matches_its_uniforms() {
        let src = include_str!("genie.wgsl");
        let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty()).validate(&module).expect("valid WGSL");
        let span = module.types.iter().find(|(_, t)| t.name.as_deref() == Some("GenieU")).map(|(_, t)| match t.inner {
            naga::TypeInner::Struct { span, .. } => span as usize,
            _ => 0,
        });
        assert_eq!(span, Some(std::mem::size_of::<GenieU>()));
    }

    #[test]
    fn the_grid_covers_every_cell_with_two_triangles() {
        let idx = grid_indices();
        assert_eq!(idx.len(), 63 * 63 * 6);
        assert_eq!(*idx.iter().max().unwrap() as usize, GRID * GRID - 1);
        // First cell: (0,0) (1,0) (0,1) and (1,0) (1,1) (0,1).
        assert_eq!(&idx[..6], &[0, 1, 64, 1, 65, 64]);
    }
}
