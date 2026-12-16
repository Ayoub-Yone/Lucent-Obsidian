// Dock UI over the glass: instanced rounded rectangles (one per `Quad` in ui.rs) with a 3-stop gradient fill,
// a 3-stop gradient border, a soft edge for shadows, and an optional texture (app icon layer or the Start
// button picture). Gamma-space maths like CSS; the output is premultiplied (DirectComposition swapchain).

struct Globals {
    size: vec2f, // target size, px
    _pad: vec2f,
}

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var t_icons: texture_2d_array<f32>;
@group(0) @binding(2) var t_media: texture_2d<f32>;
@group(0) @binding(3) var s_ui: sampler;
@group(0) @binding(4) var t_pictures: texture_2d_array<f32>;

struct QuadIn {
    @location(0) rect: vec4f,  // x, y, w, h (px)
    @location(1) shape: vec4f, // corner radius, border width, softness (0 = 1 px antialiased edge), opacity
    @location(2) stops: vec4f, // gradient direction (0 down, 1 right, 2 down-right), stop positions s0 s1 s2
    @location(3) fill0: vec4f, // straight RGBA at each stop
    @location(4) fill1: vec4f,
    @location(5) fill2: vec4f,
    @location(6) edge0: vec4f, // border colour at each stop
    @location(7) edge1: vec4f,
    @location(8) edge2: vec4f,
    @location(9) tex: vec4f,   // kind (-2 liquid glass, 0 none, 1 icon layer, 2 media, 3 picture layer), layer, inset px, unused
    @location(10) uv: vec4f,   // texture u0 v0 u1 v1 across the (inset) rect
    @location(11) clip: vec4f, // left, top, right, bottom (px in the target)
}

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) local: vec2f, // px from the rect's top-left corner
    @location(1) @interpolate(flat) rect: vec4f,
    @location(2) @interpolate(flat) shape: vec4f,
    @location(3) @interpolate(flat) stops: vec4f,
    @location(4) @interpolate(flat) fill0: vec4f,
    @location(5) @interpolate(flat) fill1: vec4f,
    @location(6) @interpolate(flat) fill2: vec4f,
    @location(7) @interpolate(flat) edge0: vec4f,
    @location(8) @interpolate(flat) edge1: vec4f,
    @location(9) @interpolate(flat) edge2: vec4f,
    @location(10) @interpolate(flat) tex: vec4f,
    @location(11) @interpolate(flat) uv: vec4f,
    @location(12) @interpolate(flat) clip: vec4f,
}

@vertex
fn vs_ui(@builtin(vertex_index) i: u32, q: QuadIn) -> VsOut {
    // Triangle strip over the rect, grown by the soft edge (shadows) plus one px of antialiasing.
    let corner = vec2f(f32(i & 1u), f32((i >> 1u) & 1u));
    let grow = 2.0 * q.shape.z + 1.0;
    let px = q.rect.xy - grow + corner * (q.rect.zw + 2.0 * grow);
    var o: VsOut;
    o.pos = vec4f(px.x / g.size.x * 2.0 - 1.0, 1.0 - px.y / g.size.y * 2.0, 0.0, 1.0);
    o.local = px - q.rect.xy;
    o.rect = q.rect;
    o.shape = q.shape;
    o.stops = q.stops;
    o.fill0 = q.fill0;
    o.fill1 = q.fill1;
    o.fill2 = q.fill2;
    o.edge0 = q.edge0;
    o.edge1 = q.edge1;
    o.edge2 = q.edge2;
    o.tex = q.tex;
    o.uv = q.uv;
    o.clip = q.clip;
    return o;
}

fn sd_round_box(p: vec2f, b: vec2f, r: f32) -> f32 {
    // Apple continuous corner (squircle): a superellipse (n = 5) over 1.528 r instead of a circle over r, easing back
    // to a circle as the shape becomes a pill (no room for the longer corner).
    let m = min(b.x, b.y);
    let t = clamp((m - r) / max(0.528 * r, 1e-4), 0.0, 1.0);
    let n = 2.0 + 3.0 * t;
    let k = r * (1.0 + 0.528 * t);
    let q = abs(p) - b + k;
    let a = max(q, vec2f(0.0)) / max(k, 1e-4);
    let corner = k * pow(pow(a.x, n) + pow(a.y, n) + 1e-12, 1.0 / n);
    return select(length(max(q, vec2f(0.0))), corner, k > 1e-3) + min(max(q.x, q.y), 0.0) - k;
}

// Colour at `t` of a gradient with stops at s.y, s.z, s.w (clamped outside them).
fn ramp(t: f32, s: vec4f, c0: vec4f, c1: vec4f, c2: vec4f) -> vec4f {
    let a = clamp((t - s.y) / max(s.z - s.y, 1e-5), 0.0, 1.0);
    let b = clamp((t - s.z) / max(s.w - s.z, 1e-5), 0.0, 1.0);
    return select(mix(c1, c2, b), mix(c0, c1, a), t < s.z);
}

// Refractive Liquid Glass lens (normalized to a 28-unit height):
// - uv = (presence, press_signed, vel_signed, flash)
// - edge0 = backdrop picture UV slice; edge1 = (light_x, light_y, touch_x, touch_y)
// - stops = (ripple, cover_alpha, blur_bias, 0)
// Negative press compresses the gel inward with a tight contact shadow and localized touch-point illumination;
// release rebounds elastically while an internal caustic wave sweeps outward into the prism bevel rim.
fn liquid_lens(v: VsOut) -> vec4f {
    let presence = clamp(v.uv.x, 0.0, 1.15);
    let press = clamp(v.uv.y, -1.05, 0.55);
    let vel = clamp(v.uv.z, -1.0, 1.0);
    let flash = clamp(v.uv.w, 0.0, 1.0);
    let ripple = clamp(v.stops.x, 0.0, 1.0);
    let px = 28.0 / max(v.rect.w, 1.0);

    // Asymmetric velocity lag: trailing body trails subtly behind the moving centre like a liquid droplet.
    let p = (v.local - v.rect.zw * 0.5) * px + vec2f(1.5 * vel, 0.0);
    let half_w = v.rect.z * 0.5 * px;

    let emerge = 0.80 + 0.20 * min(presence, 1.06);
    let compress = max(-press, 0.0);
    let rebound = max(press, 0.0);
    let speed = abs(vel);

    // Volume-conserving press compression + elastic rebound + asymmetric teardrop taper on glide.
    let dir = select(-1.0, 1.0, vel >= 0.0);
    let trail = clamp(-p.x * dir / 18.0, 0.0, 1.0) * speed;
    let radius = 14.0 * emerge - 1.45 * compress + 1.55 * rebound - (1.45 + 0.75 * trail) * speed;
    let segment = max(half_w - 14.0, 0.0) * emerge + 0.85 * compress + 0.85 * rebound + 4.2 * speed;

    let axis = p - vec2f(clamp(p.x, -segment, segment), 0.0);
    let axis_len = length(axis);
    let depth = radius - axis_len;
    let alpha = smoothstep(0.0, 0.72, presence);
    let mask = clamp(0.5 + depth / px, 0.0, 1.0) * alpha;

    let normal = axis / max(axis_len, 0.001);
    let bevel = 1.0 - smoothstep(0.0, 3.0, depth);
    // Magnifying dome + curved bevel fold; refraction deepens gently during compression & glide.
    let refract_k = 0.72 + 0.26 * compress + 0.22 * rebound + 0.16 * speed;
    let bend = (3.2 * smoothstep(0.0, 10.0, axis_len) - (10.8 + 2.2 * compress + 1.8 * rebound) * bevel) * refract_k;

    // Subtle RGB chromatic prism dispersion along the 3-unit bevel (matches glass.wgsl prism rim).
    let disp = (0.65 + 0.75 * flash + 0.45 * speed) * bevel / px;
    let base_local = v.local + normal * (bend / px);
    let inv_size = 1.0 / max(v.rect.zw, vec2f(1.0));
    let uv_span = v.edge0.zw - v.edge0.xy;
    let uv_g = clamp(v.edge0.xy + uv_span * (base_local * inv_size), vec2f(0.002), vec2f(0.998));
    let uv_r = clamp(v.edge0.xy + uv_span * ((base_local + normal * disp) * inv_size), vec2f(0.002), vec2f(0.998));
    let uv_b = clamp(v.edge0.xy + uv_span * ((base_local - normal * disp) * inv_size), vec2f(0.002), vec2f(0.998));
    // With no cover, keep the glass transparent and avoid sampling the picture atlas.
    var pic = vec3f(0.0);
    if v.tex.w > 0.5 {
        let bias = max(v.stops.z - 1.1, 0.4);
        let layer = i32(v.tex.y + 0.5);
        pic = vec3f(textureSampleBias(t_pictures, s_ui, uv_r, layer, bias).r,
                    textureSampleBias(t_pictures, s_ui, uv_g, layer, bias).g,
                    textureSampleBias(t_pictures, s_ui, uv_b, layer, bias).b);
    }

    // Z-coupled physical contact shadow: tightens & darkens when pressed into surface, lifts softly on rebound/glide.
    let z_height = max(0.0, 0.45 - 0.38 * compress + 0.70 * rebound + 0.30 * speed);
    let sy = axis.y - (0.35 + 2.4 * z_height);
    let sdist = max(length(vec2f(axis.x, sy)) - radius, 0.0) / (0.95 + 2.1 * z_height);
    let rim_shadow = (0.13 + 0.09 * compress + 0.06 * rebound) * alpha * (1.0 - smoothstep(0.0, 1.3 * px, abs(depth)));
    let shadow = (0.09 + 0.08 * compress + 0.06 * rebound) * alpha * (1.0 - smoothstep(0.0, 2.3, sdist)) + rim_shadow;
    let under = vec4f(0.0, 0.0, 0.0, clamp(shadow, 0.0, 0.48));

    // Touch-point internal illumination + expanding caustic wave that catches the bevel rim as it arrives.
    let touch = v.edge1.zw;
    let touch_pos = vec2f(touch.x * (segment + radius * 0.55), touch.y * (radius * 0.65));
    let td = length(p - touch_pos);
    let touch_glow = flash * exp(-(td * td) / 150.0) * 0.30;
    let wave_r = ripple * (radius + segment + 5.0);
    let wave_env = (1.0 - ripple) * (1.0 - ripple);
    let d_wave = (td - wave_r) / 3.4;
    let caustic_ring = exp(-(d_wave * d_wave)) * wave_env * (0.14 + 0.44 * bevel);
    let to_touch = max(0.0, dot(normal, touch)) * flash * 0.22;

    let ldir = normalize(v.edge1.xy + vec2f(1e-5, 0.0));
    let light = dot(normal, ldir);
    let rim = 1.0 - smoothstep(0.0, 0.68 + px * 0.54, depth);
    let intensity = 0.78 + 0.22 * flash + 0.20 * rebound + 0.14 * speed;
    let shine = (
        0.022
        + (1.0 - smoothstep(0.0, 2.6, depth)) * (0.085 + 0.20 * light * light)
        + rim * (0.28 + 0.38 * light * light + to_touch)
    ) * intensity + touch_glow + caustic_ring;
    let s = clamp(shine, 0.0, 0.94);

    // Unified premultiplied compositing: refracted cover (at cover_alpha) -> scrim/tint -> specular + touch bloom.
    let has_pic = v.tex.w > 0.5;
    let cover_a = select(0.0, clamp(v.stops.y, 0.0, 1.0), has_pic);
    let refr = clamp(pic * (1.02 - 0.17 * bevel), vec3f(0.0), vec3f(1.0));
    let scrim_a = v.fill0.a * select(0.55 + 0.35 * compress + 0.25 * rebound, 1.0, has_pic);
    let base_rgb = v.fill0.rgb * scrim_a + refr * cover_a * (1.0 - scrim_a);
    let base_a = scrim_a + cover_a * (1.0 - scrim_a);
    let out_rgb = vec3f(s) + base_rgb * (1.0 - s);
    let out_a = clamp(s + base_a * (1.0 - s), 0.0, 1.0);
    let glass = vec4f(min(out_rgb, vec3f(out_a)), out_a);
    return mix(under, glass, mask);
}

@fragment
fn fs_ui(v: VsOut) -> @location(0) vec4f {
    let at = v.local + v.rect.xy;
    let clip = step(v.clip.x, at.x) * step(at.x, v.clip.z) * step(v.clip.y, at.y) * step(at.y, v.clip.w);
    let opacity = v.shape.w * clip;
    if v.tex.x < -1.5 {
        return liquid_lens(v) * opacity;
    }
    let size = v.rect.zw;
    let half = size * 0.5;
    let r = min(v.shape.x, min(half.x, half.y));
    let d = sd_round_box(v.local - half, half, r);
    let soft = v.shape.z;
    // Edge antialiasing over one device pixel whatever the units (fwidth), so curved corners never step.
    // 1.5 device px: a 1 px ramp still read as steps on the bar's round corners.
    let px = max(fwidth(d), 1e-4) * 1.5;
    let cover = select(clamp(0.5 - d / px, 0.0, 1.0), 1.0 - smoothstep(-soft, soft, d), soft > 0.0);

    let n = v.local / max(size, vec2f(1.0));
    let t = select(select(n.y, n.x, v.stops.x > 0.5), 0.5 * (n.x + n.y), v.stops.x > 1.5);
    var fill = ramp(t, v.stops, v.fill0, v.fill1, v.fill2);
    if v.stops.x > 3.5 {
        // Opt-in liquid-light overlay: a broad curved face and a directional
        // caustic-like inner edge. This models light, not background refraction.
        // Evaluate in height-relative units to avoid stretched reflections.
        let delta = (n - v.stops.yz) * size / max(size.y, 1.0);
        let dist = length(delta) / max(v.stops.w, 0.001);
        let pool = 1.0 - smoothstep(0.0, 1.0, dist);
        let face_a = v.fill0.a * pool * pool;
        // Approximate the rounded surface normal from the nearest side/corner.
        // Safe normalization also handles the interior where the normal is zero.
        let local = v.local - half;
        let raw_normal = max(abs(local) - (half - vec2f(r)), vec2f(0.0)) * sign(local);
        let normal = raw_normal / max(length(raw_normal), 0.0001);
        let cursor_dir = (v.stops.yz - vec2f(0.5)) * size / max(size.y, 1.0);
        let light_vec = cursor_dir + vec2f(-0.15, -0.30);
        let light_dir = light_vec / max(length(light_vec), 0.0001);
        let facing = clamp(0.5 + 0.5 * dot(normal, light_dir), 0.0, 1.0);
        let inner = max(-d, 0.0);
        let rim_width = max(min(size.y * 0.115, size.x * 0.18), px);
        let rim_band = 1.0 - smoothstep(0.0, rim_width, inner);
        let proximity = 0.28 + 0.72 * pool;
        let rim_a = v.fill1.a * rim_band * facing * facing * proximity;
        let shade_a = v.fill2.a * rim_band * (1.0 - facing) * (1.0 - facing) * proximity;
        // Compose the three straight-alpha colours as premultiplied layers and
        // convert back once for the existing UI compositing path below.
        var a = face_a;
        var rgb = v.fill0.rgb * a;
        rgb = v.fill2.rgb * shade_a + rgb * (1.0 - shade_a);
        a = shade_a + a * (1.0 - shade_a);
        rgb = v.fill1.rgb * rim_a + rgb * (1.0 - rim_a);
        a = rim_a + a * (1.0 - rim_a);
        fill = vec4f(rgb / max(a, 0.0001), a);
    } else if v.stops.x > 2.5 {
        // Radial sheen, in height-relative units so it remains circular on wide tiles.
        let delta = (n - v.stops.yz) * size / max(size.y, 1.0);
        let dist = length(delta) / max(v.stops.w, 0.001);
        let sheen = 1.0 - smoothstep(0.0, 1.0, dist);
        fill = vec4f(v.fill0.rgb, v.fill0.a * sheen * sheen);
    }
    var col = vec4f(fill.rgb * fill.a, fill.a);

    // Both textures sampled in uniform control flow (mip selection needs the derivatives), then picked.
    let inset = v.tex.z;
    let q = (v.local - inset) / max(size - 2.0 * inset, vec2f(1.0));
    let tuv = mix(v.uv.xy, v.uv.zw, q);
    // tex.x = 1 + sharpening (`ICON_SHARPEN`) for an icon.
    let icon = textureSampleBias(t_icons, s_ui, tuv, i32(v.tex.y + 0.5), clamp(1.0 - v.tex.x, -0.5, 0.0));
    let media = textureSample(t_media, s_ui, tuv);
    // tex.x = 3 + mip bias: a blurred picture (the mini player's backdrop).
    let picture = textureSampleBias(t_pictures, s_ui, tuv, i32(v.tex.y + 0.5), max(v.tex.x - 3.0, 0.0));
    let inside = step(0.0, q.x) * step(q.x, 1.0) * step(0.0, q.y) * step(q.y, 1.0);
    let texel = select(select(picture, media, v.tex.x < 2.5), icon, v.tex.x < 1.5) * inside * step(0.5, v.tex.x);
    if v.tex.w > 0.5 {
        // Mask: the icon's coverage in the fill colour, nothing under it.
        col = col * texel.a;
    } else {
        col = texel + col * (1.0 - texel.a);
    }

    let bw = v.shape.y;
    if bw > 0.0 {
        let edge = ramp(t, v.stops, v.edge0, v.edge1, v.edge2);
        let band = clamp((d + bw) / px + 0.5, 0.0, 1.0) * edge.a;
        col = vec4f(edge.rgb * band, band) + col * (1.0 - band);
    }
    // Clip rect (scrolling lists): pixel centres outside it are dropped.
    return col * (cover * opacity);
}
