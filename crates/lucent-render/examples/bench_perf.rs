//! Pure-Rust DX12 shader & CPU microbenchmark comparing the upstream `7682985`
//! baseline shaders against the optimized Lucent Obsidian shaders.
//!
//! Run with:
//!   cargo run --release --example bench_perf -p lucent-render -- --json bench-out/dx12-bench.json
//!
//! Measures real GPU/WARP shader completion times (synchronized via `device.poll`),
//! pixel-by-pixel visual fidelity (max channel diff, MAE, PSNR dB), and CPU math cost.

use std::hint::black_box;
use std::path::PathBuf;
use std::time::Instant;

const NEW_WGSL: &str = include_str!("../src/glass.wgsl");

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct OldBlurU {
    halfpixel: [f32; 2],
    offset: f32,
    sigma: f32,
    dir: [f32; 2],
    _pad: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct NewBlurU {
    halfpixel: [f32; 2],
    offset: f32,
    center_w: f32,
    dir: [f32; 2],
    pairs: u32,
    _pad: u32,
    taps: [[f32; 4]; 9],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct CompU {
    size: [f32; 2],
    pad: [f32; 2],
    inner: [f32; 4],
    tint: [f32; 4],
    body: [f32; 4],
    amb: [[f32; 4]; 3],
    p0: [f32; 4],
    p1: [f32; 4],
    p2: [f32; 4],
    p3: [f32; 4],
    geo: [f32; 4],
    blob: [f32; 4],
    fx: [f32; 4],
}

/// Exact copy of `gaussian_pairs` in `crates/lucent-render/src/lib.rs`.
fn gaussian_pairs(sigma: f32) -> (f32, u32, [[f32; 4]; 9]) {
    let sigma = sigma.max(0.5);
    let k = -0.5 / (sigma * sigma);
    let taps = (3.5 * sigma).ceil().clamp(1.0, 12.0) as usize;
    let mut texel_w = [0.0f32; 19]; // indices 1..=18 (max 1.5 * 12 = 18)
    let mut wsum = 1.0f32;
    let mut max_idx = 0usize;
    for i in 1..=taps {
        let x = i as f32;
        let w = (k * x * x).exp();
        wsum += 2.0 * w;
        if i % 2 == 1 {
            let m = (3 * i - 1) / 2;
            texel_w[m] += 0.5 * w;
            texel_w[m + 1] += 0.5 * w;
            max_idx = max_idx.max(m + 1);
        } else {
            let m = (3 * i) / 2;
            texel_w[m] += w;
            max_idx = max_idx.max(m);
        }
    }
    let mut out = [[0.0f32; 4]; 9];
    let mut pairs = 0usize;
    let mut idx = 1usize;
    while idx <= max_idx {
        let wa = texel_w[idx];
        let wb = if idx + 1 <= max_idx { texel_w[idx + 1] } else { 0.0 };
        let wp = wa + wb;
        if wp > 0.0 {
            let offset = (idx as f32 * wa + (idx + 1) as f32 * wb) / wp;
            out[pairs] = [offset, wp / wsum, 0.0, 0.0];
            pairs += 1;
        }
        idx += 2;
    }
    (1.0 / wsum, pairs as u32, out)
}

/// Normalize CRLF -> LF so exact string replacements work identically on Windows and Unix.
fn build_baseline_wgsl() -> String {
    let mut s = NEW_WGSL.replace("\r\n", "\n");

    let new_blur_u = "\
struct BlurU {
    halfpixel: vec2f, // 0.5 / input size
    offset: f32,      // Kawase offset in half texels
    center_w: f32,    // normalized center weight for linear-sampled Gaussian
    dir: vec2f,       // Gaussian texel step along one axis
    pairs: u32,       // active bilinear tap pairs (1..=9)
    _pad: u32,
    taps: array<vec4f, 9>, // (offset_in_texels, normalized_weight, 0, 0)
}";
    let old_blur_u = "\
struct BlurU {
    halfpixel: vec2f, // 0.5 / input size
    offset: f32,      // Kawase offset in half texels
    sigma: f32,       // Gaussian sigma in taps
    dir: vec2f,       // Gaussian texel step along one axis
    _pad: vec2f,
}";
    assert!(s.contains(new_blur_u), "BlurU block mismatch");
    s = s.replace(new_blur_u, old_blur_u);

    let new_gauss = "\
@fragment
fn fs_gauss(v: VsOut) -> @location(0) vec4f {
    var sum = tap(v.uv) * bu.center_w;
    let count = min(bu.pairs, 9u);
    for (var i = 0u; i < count; i++) {
        let t = bu.taps[i];
        let step = bu.dir * t.x;
        sum += (tap(v.uv + step) + tap(v.uv - step)) * t.y;
    }
    return sum;
}";
    let old_gauss = "\
@fragment
fn fs_gauss(v: VsOut) -> @location(0) vec4f {
    var sum = tap(v.uv);
    var wsum = 1.0;
    let k = -0.5 / (bu.sigma * bu.sigma);
    // Beyond 3.5 sigma, Gaussian weight is < 0.0022 (< 1/255 in 8-bit colour); skip zero-weight taps.
    let taps = clamp(i32(ceil(3.5 * bu.sigma)), 1, 12);
    for (var i = 1; i <= taps; i++) {
        let x = f32(i);
        let w = exp(k * x * x);
        sum += (tap(v.uv + bu.dir * x) + tap(v.uv - bu.dir * x)) * w;
        wsum += 2.0 * w;
    }
    return sum / wsum;
}";
    assert!(s.contains(new_gauss), "fs_gauss block mismatch");
    s = s.replace(new_gauss, old_gauss);

    let new_sd = "\
    let k = r * (1.0 + 0.528 * t);
    let q = abs(p) - b + k;
    let outside = max(q, vec2f(0.0));
    if (k <= 1e-3 || outside.x == 0.0 || outside.y == 0.0) {
        return length(outside) + min(max(q.x, q.y), 0.0) - k;
    }
    let n = 2.0 + 3.0 * t;
    let a = outside / max(k, 1e-4);
    let corner = k * pow(pow(a.x, n) + pow(a.y, n) + 1e-12, 1.0 / n);
    return corner + min(max(q.x, q.y), 0.0) - k;";
    let old_sd = "\
    let n = 2.0 + 3.0 * t;
    let k = r * (1.0 + 0.528 * t);
    let q = abs(p) - b + k;
    let a = max(q, vec2f(0.0)) / max(k, 1e-4);
    let corner = k * pow(pow(a.x, n) + pow(a.y, n) + 1e-12, 1.0 / n);
    return select(length(max(q, vec2f(0.0))), corner, k > 1e-3) + min(max(q.x, q.y), 0.0) - k;";
    assert!(s.contains(new_sd), "sdRoundedBox block mismatch");
    s = s.replace(new_sd, old_sd);

    s
}

/// Deterministic rich wallpaper pattern (gradients + high-frequency grid + sharp edges).
fn make_wallpaper(w: u32, h: u32) -> Vec<u8> {
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next_u8 = || -> u8 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state & 0xFF) as u8
    };
    for y in 0..h {
        let fy = y as f32 / h.max(1) as f32;
        for x in 0..w {
            let fx = x as f32 / w.max(1) as f32;
            let checker = if ((x / 16) + (y / 16)) % 2 == 0 { 1.0 } else { 0.82 };
            let bar = if (x % 97) < 4 || (y % 53) < 2 { 1.0 } else { 0.0 };
            let noise = (next_u8() as f32 - 128.0) * 0.08;
            let r = ((25.0 + 205.0 * fx) * checker + 70.0 * bar + noise).clamp(0.0, 255.0) as u8;
            let g = ((40.0 + 180.0 * (1.0 - fy)) * checker + 40.0 * bar + noise).clamp(0.0, 255.0) as u8;
            let b = ((90.0 + 160.0 * ((fx + fy) * 0.5)) * checker + 100.0 * bar + noise).clamp(0.0, 255.0) as u8;
            data.extend_from_slice(&[r, g, b, 255]);
        }
    }
    data
}

fn make_tex(device: &wgpu::Device, w: u32, h: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages, label: &str) -> (wgpu::Texture, wgpu::TextureView) {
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
    (tex, view)
}

fn make_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::BindGroupLayout,
    entry: &str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(entry),
        bind_group_layouts: &[Some(layout)],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(&pl),
        vertex: wgpu::VertexState { module: shader, entry_point: Some("vs_main"), buffers: &[], compilation_options: Default::default() },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry),
            targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
            compilation_options: Default::default(),
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn read_texture(device: &wgpu::Device, queue: &wgpu::Queue, tex: &wgpu::Texture, w: u32, h: u32) -> Vec<u8> {
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let unpadded_bpr = w * 4;
    let padded_bpr = unpadded_bpr.div_ceil(align) * align;
    let buf_size = (padded_bpr * h) as u64;
    let read_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: buf_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read_buf,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded_bpr), rows_per_image: Some(h) },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read_buf.map_async(wgpu::MapMode::Read, .., move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = read_buf.get_mapped_range(..).unwrap();
    let mut out = Vec::with_capacity((unpadded_bpr * h) as usize);
    for row in 0..h {
        let start = (row * padded_bpr) as usize;
        out.extend_from_slice(&mapped[start..start + unpadded_bpr as usize]);
    }
    drop(mapped);
    read_buf.unmap();
    out
}

struct DiffStats {
    max_diff: u8,
    mae: f64,
    psnr_db: f64,
    exact_pct: f64,
    within_1lsb_pct: f64,
}

fn diff_images(a: &[u8], b: &[u8]) -> DiffStats {
    assert_eq!(a.len(), b.len());
    let n_channels = a.len();
    let n_pixels = n_channels / 4;
    let mut max_diff = 0u8;
    let mut sum_abs = 0u64;
    let mut sum_sq = 0u64;
    let mut exact_px = 0usize;
    let mut within1_px = 0usize;
    for (pa, pb) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        let mut pmax = 0u8;
        for c in 0..4 {
            let d = pa[c].abs_diff(pb[c]);
            max_diff = max_diff.max(d);
            pmax = pmax.max(d);
            sum_abs += d as u64;
            sum_sq += (d as u64) * (d as u64);
        }
        if pmax == 0 {
            exact_px += 1;
        }
        if pmax <= 1 {
            within1_px += 1;
        }
    }
    let mse = sum_sq as f64 / n_channels as f64;
    let psnr_db = if mse <= 1e-12 { 99.99 } else { 10.0 * ((255.0 * 255.0) / mse).log10() };
    DiffStats {
        max_diff,
        mae: sum_abs as f64 / n_channels as f64,
        psnr_db,
        exact_pct: (exact_px as f64 / n_pixels as f64) * 100.0,
        within_1lsb_pct: (within1_px as f64 / n_pixels as f64) * 100.0,
    }
}

struct TimingStats {
    avg_ms: f64,
    p95_ms: f64,
    min_ms: f64,
}

fn summarize_ms(samples: &mut [f64]) -> TimingStats {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let avg = samples.iter().sum::<f64>() / samples.len() as f64;
    let p95_idx = ((samples.len() as f64 * 0.95).ceil() as usize).saturating_sub(1).min(samples.len() - 1);
    TimingStats { avg_ms: avg, p95_ms: samples[p95_idx], min_ms: samples[0] }
}

fn bench_gauss(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    old_shader: &wgpu::ShaderModule,
    new_shader: &wgpu::ShaderModule,
    sampler: &wgpu::Sampler,
    blur_layout: &wgpu::BindGroupLayout,
    w: u32,
    h: u32,
    sigma: f32,
    warmup: usize,
    iters: usize,
) -> (TimingStats, TimingStats, DiffStats) {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC;
    let src_data = make_wallpaper(w, h);
    let (src_tex, src_view) = make_tex(device, w, h, format, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST, "src");
    queue.write_texture(
        src_tex.as_image_copy(),
        &src_data,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );

    let (_mid_tex, mid_view) = make_tex(device, w, h, format, usage, "mid");
    let (out_old_tex, out_old_view) = make_tex(device, w, h, format, usage, "out_old");
    let (out_new_tex, out_new_view) = make_tex(device, w, h, format, usage, "out_new");

    let old_pipe = make_pipeline(device, old_shader, blur_layout, "fs_gauss", format, None);
    let new_pipe = make_pipeline(device, new_shader, blur_layout, "fs_gauss", format, None);

    let make_u_buf = |bytes: &[u8], label: &str| {
        let b = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&b, 0, bytes);
        b
    };

    let old_h_u = make_u_buf(bytemuck::bytes_of(&OldBlurU { halfpixel: [0.5 / w as f32, 0.5 / h as f32], offset: 1.0, sigma, dir: [1.5 / w as f32, 0.0], _pad: [0.0; 2] }), "old_h");
    let old_v_u = make_u_buf(bytemuck::bytes_of(&OldBlurU { halfpixel: [0.5 / w as f32, 0.5 / h as f32], offset: 1.0, sigma, dir: [0.0, 1.5 / h as f32], _pad: [0.0; 2] }), "old_v");

    let (center_w, pairs, taps) = gaussian_pairs(sigma);
    let new_h_u = make_u_buf(bytemuck::bytes_of(&NewBlurU { halfpixel: [0.5 / w as f32, 0.5 / h as f32], offset: 1.0, center_w, dir: [1.0 / w as f32, 0.0], pairs, _pad: 0, taps }), "new_h");
    let new_v_u = make_u_buf(bytemuck::bytes_of(&NewBlurU { halfpixel: [0.5 / w as f32, 0.5 / h as f32], offset: 1.0, center_w, dir: [0.0, 1.0 / h as f32], pairs, _pad: 0, taps }), "new_v");

    let make_bg = |view: &wgpu::TextureView, buf: &wgpu::Buffer, label: &str| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: blur_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: buf.as_entire_binding() },
            ],
        })
    };

    let old_bg_h = make_bg(&src_view, &old_h_u, "old_bg_h");
    let old_bg_v = make_bg(&mid_view, &old_v_u, "old_bg_v");
    let new_bg_h = make_bg(&src_view, &new_h_u, "new_bg_h");
    let new_bg_v = make_bg(&mid_view, &new_v_u, "new_bg_v");

    let run_once = |pipe: &wgpu::RenderPipeline, bg_h: &wgpu::BindGroup, bg_v: &wgpu::BindGroup, out_v: &wgpu::TextureView| {
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        for (target_v, bg) in [(&mid_view, bg_h), (out_v, bg_v)] {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gauss"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_v,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, bg, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit([enc.finish()]);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    };

    // Correctness readback first (also ensures both pipelines are hot).
    run_once(&old_pipe, &old_bg_h, &old_bg_v, &out_old_view);
    let img_old = read_texture(device, queue, &out_old_tex, w, h);
    run_once(&new_pipe, &new_bg_h, &new_bg_v, &out_new_view);
    let img_new = read_texture(device, queue, &out_new_tex, w, h);
    let diff = diff_images(&img_old, &img_new);

    for _ in 0..warmup {
        run_once(&old_pipe, &old_bg_h, &old_bg_v, &out_old_view);
        run_once(&new_pipe, &new_bg_h, &new_bg_v, &out_new_view);
    }

    // Interleave A/B rounds to cancel out thermal/turbo drift on the runner.
    let mut old_ms = Vec::with_capacity(iters);
    let mut new_ms = Vec::with_capacity(iters);
    for i in 0..iters {
        if i % 2 == 0 {
            let t0 = Instant::now();
            run_once(&old_pipe, &old_bg_h, &old_bg_v, &out_old_view);
            old_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t1 = Instant::now();
            run_once(&new_pipe, &new_bg_h, &new_bg_v, &out_new_view);
            new_ms.push(t1.elapsed().as_secs_f64() * 1000.0);
        } else {
            let t1 = Instant::now();
            run_once(&new_pipe, &new_bg_h, &new_bg_v, &out_new_view);
            new_ms.push(t1.elapsed().as_secs_f64() * 1000.0);

            let t0 = Instant::now();
            run_once(&old_pipe, &old_bg_h, &old_bg_v, &out_old_view);
            old_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
    }

    (summarize_ms(&mut old_ms), summarize_ms(&mut new_ms), diff)
}

fn bench_composite(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    old_shader: &wgpu::ShaderModule,
    new_shader: &wgpu::ShaderModule,
    sampler: &wgpu::Sampler,
    comp_layout: &wgpu::BindGroupLayout,
    w: u32,
    h: u32,
    warmup: usize,
    iters: usize,
) -> (TimingStats, TimingStats, DiffStats) {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC;
    let src_data = make_wallpaper(w, h);
    let (blur_tex, blur_view) = make_tex(device, w, h, format, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST, "blur");
    let (sharp_tex, sharp_view) = make_tex(device, w, h, format, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST, "sharp");
    for tex in [&blur_tex, &sharp_tex] {
        queue.write_texture(
            tex.as_image_copy(),
            &src_data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }

    let (out_old_tex, out_old_view) = make_tex(device, w, h, format, usage, "comp_old");
    let (out_new_tex, out_new_view) = make_tex(device, w, h, format, usage, "comp_new");

    let old_pipe = make_pipeline(device, old_shader, comp_layout, "fs_composite", format, None);
    let new_pipe = make_pipeline(device, new_shader, comp_layout, "fs_composite", format, None);

    let pad_x = 40.0f32;
    let pad_y = 40.0f32;
    let pill_hw = (w as f32 * 0.5) - pad_x;
    let pill_hh = (h as f32 * 0.5) - pad_y;
    let cu = CompU {
        size: [w as f32, h as f32],
        pad: [pad_x, pad_y],
        inner: [0.0, 1.0, 1.0, -1.0],
        tint: [0.10, 0.11, 0.14, 0.55],
        body: [0.08, 0.08, 0.10, 0.0],
        amb: [[0.35, 0.55, 0.95, 0.0], [0.55, 0.35, 0.90, 0.0], [0.25, 0.78, 0.85, 0.0]],
        p0: [24.0, 1.0, 18.0, 0.35],
        p1: [0.85, 1.25, 0.45, 1.0],
        p2: [w as f32 * 0.5, 0.0, 180.0, 65.0],
        p3: [1.0, 0.25, 0.12, 0.0],
        geo: [pill_hw, pill_hh, 0.0, 0.0],
        blob: [0.0, 0.0, 0.0, 0.0],
        fx: [1.0, 0.0, 0.0, 0.0],
    };
    let cu_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("comp_u"),
        size: std::mem::size_of::<CompU>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&cu_buf, 0, bytemuck::bytes_of(&cu));

    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("comp_bg"),
        layout: comp_layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&blur_view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&sharp_view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: cu_buf.as_entire_binding() },
        ],
    });

    let run_once = |pipe: &wgpu::RenderPipeline, out_v: &wgpu::TextureView| {
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: out_v,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit([enc.finish()]);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    };

    run_once(&old_pipe, &out_old_view);
    let img_old = read_texture(device, queue, &out_old_tex, w, h);
    run_once(&new_pipe, &out_new_view);
    let img_new = read_texture(device, queue, &out_new_tex, w, h);
    let diff = diff_images(&img_old, &img_new);

    for _ in 0..warmup {
        run_once(&old_pipe, &out_old_view);
        run_once(&new_pipe, &out_new_view);
    }

    let mut old_ms = Vec::with_capacity(iters);
    let mut new_ms = Vec::with_capacity(iters);
    for i in 0..iters {
        if i % 2 == 0 {
            let t0 = Instant::now();
            run_once(&old_pipe, &out_old_view);
            old_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t1 = Instant::now();
            run_once(&new_pipe, &out_new_view);
            new_ms.push(t1.elapsed().as_secs_f64() * 1000.0);
        } else {
            let t1 = Instant::now();
            run_once(&new_pipe, &out_new_view);
            new_ms.push(t1.elapsed().as_secs_f64() * 1000.0);

            let t0 = Instant::now();
            run_once(&old_pipe, &out_old_view);
            old_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
    }

    (summarize_ms(&mut old_ms), summarize_ms(&mut new_ms), diff)
}

#[inline(never)]
fn sd_rounded_box_old(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let m = bx.min(by);
    let t = ((m - r) / (0.528 * r).max(1e-4)).clamp(0.0, 1.0);
    let n = 2.0 + 3.0 * t;
    let k = r * (1.0 + 0.528 * t);
    let qx = px.abs() - bx + k;
    let qy = py.abs() - by + k;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    let ax = ox / k.max(1e-4);
    let ay = oy / k.max(1e-4);
    let corner = k * (ax.powf(n) + ay.powf(n) + 1e-12).powf(1.0 / n);
    let chosen = if k > 1e-3 { corner } else { (ox * ox + oy * oy).sqrt() };
    chosen + qx.max(qy).min(0.0) - k
}

#[inline(never)]
fn sd_rounded_box_new(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let m = bx.min(by);
    let t = ((m - r) / (0.528 * r).max(1e-4)).clamp(0.0, 1.0);
    let k = r * (1.0 + 0.528 * t);
    let qx = px.abs() - bx + k;
    let qy = py.abs() - by + k;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    if k <= 1e-3 || ox == 0.0 || oy == 0.0 {
        return (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - k;
    }
    let n = 2.0 + 3.0 * t;
    let ax = ox / k.max(1e-4);
    let ay = oy / k.max(1e-4);
    let corner = k * (ax.powf(n) + ay.powf(n) + 1e-12).powf(1.0 / n);
    corner + qx.max(qy).min(0.0) - k
}

fn bench_cpu() -> (f64, f64, f32, f64) {
    let (w, h) = (1600usize, 90usize);
    let (bx, by, r) = (760.0f32, 34.0f32, 22.0f32);
    let mut max_err = 0.0f32;
    for y in 0..h {
        let py = y as f32 - h as f32 * 0.5;
        for x in 0..w {
            let px = x as f32 - w as f32 * 0.5;
            let d0 = sd_rounded_box_old(px, py, bx, by, r);
            let d1 = sd_rounded_box_new(px, py, bx, by, r);
            max_err = max_err.max((d0 - d1).abs());
        }
    }

    let passes = 50usize;
    let t0 = Instant::now();
    let mut acc0 = 0.0f32;
    for _ in 0..passes {
        for y in 0..h {
            let py = y as f32 - h as f32 * 0.5;
            for x in 0..w {
                let px = x as f32 - w as f32 * 0.5;
                acc0 += sd_rounded_box_old(black_box(px), black_box(py), black_box(bx), black_box(by), black_box(r));
            }
        }
    }
    let old_us = t0.elapsed().as_secs_f64() * 1_000_000.0 / passes as f64;
    black_box(acc0);

    let t1 = Instant::now();
    let mut acc1 = 0.0f32;
    for _ in 0..passes {
        for y in 0..h {
            let py = y as f32 - h as f32 * 0.5;
            for x in 0..w {
                let px = x as f32 - w as f32 * 0.5;
                acc1 += sd_rounded_box_new(black_box(px), black_box(py), black_box(bx), black_box(by), black_box(r));
            }
        }
    }
    let new_us = t1.elapsed().as_secs_f64() * 1_000_000.0 / passes as f64;
    black_box(acc1);

    let calls = 500_000usize;
    let t2 = Instant::now();
    let mut g_acc = 0.0f32;
    for _ in 0..calls {
        let (cw, p, taps) = gaussian_pairs(black_box(3.5));
        g_acc += cw + p as f32 + taps[0][0];
    }
    let pairs_ns = t2.elapsed().as_secs_f64() * 1_000_000_000.0 / calls as f64;
    black_box(g_acc);

    (old_us, new_us, max_err, pairs_ns)
}

fn json_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn main() {
    let mut json_path: Option<PathBuf> = None;
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--json" && i + 1 < args.len() {
            json_path = Some(PathBuf::from(&args[i + 1]));
            i += 2;
        } else {
            i += 1;
        }
    }

    let instance = lucent_render::instance();
    let all = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::DX12));
    let adapter = all
        .into_iter()
        .find(|a| a.get_info().device_type != wgpu::DeviceType::Cpu)
        .or_else(|| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..Default::default()
            }))
            .ok()
        })
        .expect("No DX12 adapter (hardware or WARP) available");

    let info = adapter.get_info();
    let is_cpu = info.device_type == wgpu::DeviceType::Cpu;
    let (warmup, iters) = if is_cpu { (10, 100) } else { (20, 250) };

    println!("Adapter: {} ({:?}, {:?})", info.name, info.device_type, info.backend);
    println!("Warmup={warmup} Iters={iters} | Shader compiler=FXC (matches production)");

    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("bench"),
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..Default::default()
    }))
    .expect("request_device failed");

    let baseline_wgsl = build_baseline_wgsl();
    let old_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("glass_baseline.wgsl"),
        source: wgpu::ShaderSource::Wgsl(baseline_wgsl.into()),
    });
    let new_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("glass_optimized.wgsl"),
        source: wgpu::ShaderSource::Wgsl(NEW_WGSL.into()),
    });

    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("linear clamp"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let sampler_entry = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    };
    let uniform_entry = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    };
    let blur_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("blur"),
        entries: &[tex_entry(0), sampler_entry(1), uniform_entry(2)],
    });
    let comp_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("composite"),
        entries: &[tex_entry(0), tex_entry(1), sampler_entry(2), uniform_entry(3)],
    });

    let pct_delta = |old_v: f64, new_v: f64| -> f64 { ((old_v - new_v) / old_v) * 100.0 };

    println!("\n=== DX12 fs_gauss H+V (sigma=3.5: 12 taps (1.5 stride) -> 9 exact bilinear pairs (1.0 lattice), 24 exp() -> 0) ===");
    let mut gauss_json = Vec::new();
    for (label, w, h) in [("800x90 (1600x180 half)", 800u32, 90u32), ("1280x120 (2560x240 half)", 1280u32, 120u32)] {
        let (old_t, new_t, diff) = bench_gauss(&device, &queue, &old_shader, &new_shader, &sampler, &blur_layout, w, h, 3.5, warmup, iters);
        let gain = pct_delta(old_t.avg_ms, new_t.avg_ms);
        println!(
            "  {label:24} | old avg={:.4}ms (p95={:.4}ms) | new avg={:.4}ms (p95={:.4}ms) | gain={:+.1}% | maxDiff={}/255 mae={:.4} psnr={:.2}dB <=1LSB={:.2}%",
            old_t.avg_ms, old_t.p95_ms, new_t.avg_ms, new_t.p95_ms, gain, diff.max_diff, diff.mae, diff.psnr_db, diff.within_1lsb_pct
        );
        gauss_json.push(format!(
            "    {{\"label\":\"{}\",\"width\":{w},\"height\":{h},\"sigma\":3.5,\"baseline_avg_ms\":{:.5},\"optimized_avg_ms\":{:.5},\"baseline_p95_ms\":{:.5},\"optimized_p95_ms\":{:.5},\"baseline_min_ms\":{:.5},\"optimized_min_ms\":{:.5},\"speedup_pct\":{:.2},\"max_channel_diff\":{},\"mae\":{:.6},\"psnr_db\":{:.2},\"exact_match_pct\":{:.2},\"within_1lsb_pct\":{:.2}}}",
            json_escape(label), old_t.avg_ms, new_t.avg_ms, old_t.p95_ms, new_t.p95_ms, old_t.min_ms, new_t.min_ms, gain, diff.max_diff, diff.mae, diff.psnr_db, diff.exact_pct, diff.within_1lsb_pct
        ));
    }

    println!("\n=== DX12 fs_composite (sdRoundedBox early-out) ===");
    let mut comp_json = Vec::new();
    for (label, w, h) in [("1600x180 (user dock)", 1600u32, 180u32), ("2560x240 (QHD dock)", 2560u32, 240u32)] {
        let (old_t, new_t, diff) = bench_composite(&device, &queue, &old_shader, &new_shader, &sampler, &comp_layout, w, h, warmup, iters);
        let gain = pct_delta(old_t.avg_ms, new_t.avg_ms);
        println!(
            "  {label:24} | old avg={:.4}ms (p95={:.4}ms) | new avg={:.4}ms (p95={:.4}ms) | gain={:+.1}% | maxDiff={}/255 mae={:.4} psnr={:.2}dB exact={:.2}%",
            old_t.avg_ms, old_t.p95_ms, new_t.avg_ms, new_t.p95_ms, gain, diff.max_diff, diff.mae, diff.psnr_db, diff.exact_pct
        );
        comp_json.push(format!(
            "    {{\"label\":\"{}\",\"width\":{w},\"height\":{h},\"baseline_avg_ms\":{:.5},\"optimized_avg_ms\":{:.5},\"baseline_p95_ms\":{:.5},\"optimized_p95_ms\":{:.5},\"baseline_min_ms\":{:.5},\"optimized_min_ms\":{:.5},\"speedup_pct\":{:.2},\"max_channel_diff\":{},\"mae\":{:.6},\"psnr_db\":{:.2},\"exact_match_pct\":{:.2}}}",
            json_escape(label), old_t.avg_ms, new_t.avg_ms, old_t.p95_ms, new_t.p95_ms, old_t.min_ms, new_t.min_ms, gain, diff.max_diff, diff.mae, diff.psnr_db, diff.exact_pct
        ));
    }

    println!("\n=== CPU Math Microbenchmarks (1600x90 = 144,000 px/pass, 50 passes) ===");
    let (old_us, new_us, max_err, pairs_ns) = bench_cpu();
    let cpu_gain = pct_delta(old_us, new_us);
    println!("  sdRoundedBox 1600x90     | old={old_us:.1}us | new={new_us:.1}us | gain={cpu_gain:+.1}% | max_abs_err={max_err:.3e}");
    println!("  gaussian_pairs(3.5) CPU  | {pairs_ns:.2} ns/call (runs only when blur_key changes)");

    let json = format!(
        "{{\n  \"adapter\": \"{}\",\n  \"device_type\": \"{:?}\",\n  \"backend\": \"{:?}\",\n  \"compiler\": \"FXC\",\n  \"warmup\": {warmup},\n  \"iters\": {iters},\n  \"gauss\": [\n{}\n  ],\n  \"composite\": [\n{}\n  ],\n  \"cpu\": {{\n    \"sd_rounded_box_pixels\": 144000,\n    \"baseline_us\": {old_us:.2},\n    \"optimized_us\": {new_us:.2},\n    \"speedup_pct\": {cpu_gain:.2},\n    \"max_abs_err\": {max_err:.6e},\n    \"gaussian_pairs_ns\": {pairs_ns:.2}\n  }}\n}}\n",
        json_escape(&info.name),
        info.device_type,
        info.backend,
        gauss_json.join(",\n"),
        comp_json.join(",\n"),
    );

    if let Some(path) = json_path {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&path, &json).expect("write json");
        println!("\nWrote JSON report to {}", path.display());
    }
}
