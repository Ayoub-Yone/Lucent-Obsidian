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
    @location(9) tex: vec4f,   // kind (0 none, 1 icon layer, 2 media, 3 picture layer), layer, inset px, unused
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

// A horizontal capsule (or a circle when `half` <= `r`) centred on (cx, 0).
fn sd_capsule(p: vec2f, cx: f32, half: f32, r: f32) -> f32 {
    return length(vec2f(max(abs(p.x - cx) - max(half - r, 0.0), 0.0), p.y)) - r;
}

// Smooth union: two shapes closer than about k grow a neck into each other.
fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = max(k - abs(a - b), 0.0) / max(k, 1e-4);
    return min(a, b) - h * h * k * 0.25;
}

// Mode 5 (`Quad::liquid`): three capsules and, while the drop travels, a head, a tail and the thread between them.
// Lengths across are fractions of the quad's width, radii fractions of its height.
fn sd_liquid(v: VsOut) -> vec4f {
    let size = v.rect.zw;
    let p = vec2f(v.local.x, v.local.y - size.y * 0.5);
    let r = size.y * 0.5;
    let k = v.edge1.w * size.y;
    let h0 = v.fill1.y * size.x;
    let h1 = v.fill1.w * size.x;
    let h2 = v.fill2.y * size.x;
    let d0 = sd_capsule(p, v.fill1.x * size.x, h0, min(r, h0));
    let d1 = sd_capsule(p, v.fill1.z * size.x, h1, min(r, h1));
    let d2 = sd_capsule(p, v.fill2.x * size.x, h2, min(r, h2));
    var d = smin(smin(d0, d1, k), d2, k);
    let head = v.fill2.z * size.x;
    let tail = v.edge1.x * size.x;
    let lo = min(head, tail);
    let hi = max(head, tail);
    let thread = length(vec2f(p.x - clamp(p.x, lo, hi), p.y)) - v.edge1.z * size.y;
    let drops = min(length(p - vec2f(head, 0.0)) - v.fill2.w * size.y, length(p - vec2f(tail, 0.0)) - v.edge1.y * size.y);
    d = select(d, smin(d, smin(thread, drops, k), k), v.uv.w > 0.5);
    return vec4f(d, d0, d1, d2);
}

// Fine static noise, -0.5..0.5 per target pixel.
fn grain_at(p: vec2f) -> f32 {
    return fract(sin(dot(floor(p), vec2f(12.9898, 78.233))) * 43758.5453) - 0.5;
}

// Colour at `t` of a gradient with stops at s.y, s.z, s.w (clamped outside them).
fn ramp(t: f32, s: vec4f, c0: vec4f, c1: vec4f, c2: vec4f) -> vec4f {
    let a = clamp((t - s.y) / max(s.z - s.y, 1e-5), 0.0, 1.0);
    let b = clamp((t - s.z) / max(s.w - s.z, 1e-5), 0.0, 1.0);
    return select(mix(c1, c2, b), mix(c0, c1, a), t < s.z);
}

@fragment
fn fs_ui(v: VsOut) -> @location(0) vec4f {
    let size = v.rect.zw;
    let half = size * 0.5;
    let r = min(v.shape.x, min(half.x, half.y));
    var d = sd_round_box(v.local - half, half, r);
    let liquid = v.stops.x > 4.5 && v.stops.x < 5.5;
    var parts = vec3f(0.0);
    if liquid {
        let l = sd_liquid(v);
        d = l.x;
        parts = l.yzw;
    }
    let soft = v.shape.z;
    // Edge antialiasing over one device pixel whatever the units (fwidth), so curved corners never step.
    // 1.5 device px: a 1 px ramp still read as steps on the bar's round corners.
    let px = max(fwidth(d), 1e-4) * 1.5;
    let cover = select(clamp(0.5 - d / px, 0.0, 1.0), 1.0 - smoothstep(-soft, soft, d), soft > 0.0);

    let n = v.local / max(size, vec2f(1.0));
    let t = select(select(n.y, n.x, v.stops.x > 0.5), 0.5 * (n.x + n.y), v.stops.x > 1.5);
    var fill = ramp(t, v.stops, v.fill0, v.fill1, v.fill2);
    if liquid {
        // The colour of each capsule's state. It runs into a neighbour's only where the two are about as near,
        // over a soft band; a capsule on its own is coloured right to its edge.
        let others = vec3f(min(parts.y, parts.z), min(parts.x, parts.z), min(parts.x, parts.y));
        let near = smoothstep(vec3f(-18.0), vec3f(18.0), others - parts);
        let tone = near * v.uv.xyz;
        fill = mix(v.fill0, v.edge2, clamp(max(tone.x, max(tone.y, tone.z)), 0.0, 1.0));
        if soft > 0.0 {
            // The shadow stays outside: under clear glass it would read as dirt.
            fill.a = fill.a * smoothstep(-7.0, 1.0, d);
        } else {
            // Thick clear glass: denser above, a bright lip that runs round the edge, a shade inside the lower
            // edge, the pointer's light (stops.y across, stops.z strength) and a fine grain.
            let y = clamp(v.local.y / max(size.y, 1.0), 0.0, 1.0);
            fill.a = fill.a * mix(1.5, 0.7, y);
            let edge_near = 1.0 - smoothstep(0.0, size.y * 0.22, -d);
            let lip = edge_near * edge_near * mix(0.34, 0.12, smoothstep(0.0, 0.7, y)) + edge_near * edge_near * smoothstep(0.7, 1.0, y) * 0.12;
            let off = (v.local.x / max(size.x, 1.0) - v.stops.y) * size.x / 46.0;
            let glint = exp(-off * off) * v.stops.z * (0.10 + 0.30 * (1.0 - smoothstep(0.0, 0.5, y)));
            let light = clamp(lip + glint, 0.0, 0.6);
            fill = vec4f(mix(fill.rgb, vec3f(1.0), light / max(light + fill.a, 1e-3)), clamp(fill.a + light + grain_at(v.pos.xy) * 0.035, 0.0, 1.0));
        }
    } else if v.stops.x > 5.5 {
        // Mode 6 (`Quad::grain`): the frost's own texture, speckles of the fill colour.
        fill = vec4f(v.fill0.rgb, v.fill0.a * max(grain_at(v.pos.xy) * 2.0, 0.0));
    } else if v.stops.x > 3.5 {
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
    // Below 1, tex.x = 1 - blur / 10: the icon's shadow (`Quad::icon_shadow`), `blur` mip levels down.
    let icon = textureSampleBias(t_icons, s_ui, tuv, i32(v.tex.y + 0.5), select(clamp(1.0 - v.tex.x, -0.5, 0.0), 10.0 - 10.0 * v.tex.x, v.tex.x < 1.0));
    let media = textureSample(t_media, s_ui, tuv);
    // tex.x = 3 + mip bias: a blurred picture (the mini player's backdrop).
    let picture = textureSampleBias(t_pictures, s_ui, tuv, i32(v.tex.y + 0.5), max(v.tex.x - 3.0, 0.0));
    let inside = step(0.0, q.x) * step(q.x, 1.0) * step(0.0, q.y) * step(q.y, 1.0);
    let texel = select(select(picture, media, v.tex.x < 2.5), icon, v.tex.x < 1.5) * inside * step(0.5, v.tex.x);
    if v.tex.w > 0.5 {
        // Mask: the icon's coverage in the fill colour, nothing under it.
        col = col * texel.a;
        if v.tex.x < 1.0 {
            // An icon drawn up to its border has nothing to blur into there: the shadow ends softly by itself.
            let past = length(max(abs(tuv - 0.5) - 0.44, vec2f(0.0))) / 0.14;
            col = col * (1.0 - smoothstep(0.0, 1.0, past));
        }
    } else {
        col = texel + col * (1.0 - texel.a);
    }

    let bw = v.shape.y;
    if bw > 0.0 {
        var edge = ramp(t, v.stops, v.edge0, v.edge1, v.edge2);
        // Mode 5 keeps its shape data in edge1 and edge2.
        if liquid {
            edge = v.edge0;
        }
        let band = clamp((d + bw) / px + 0.5, 0.0, 1.0) * edge.a;
        col = vec4f(edge.rgb * band, band) + col * (1.0 - band);
    }
    // Clip rect (scrolling lists): pixel centres outside it are dropped.
    let at = v.local + v.rect.xy;
    let clip = step(v.clip.x, at.x) * step(at.x, v.clip.z) * step(v.clip.y, at.y) * step(at.y, v.clip.w);
    return col * (cover * v.shape.w * clip);
}
