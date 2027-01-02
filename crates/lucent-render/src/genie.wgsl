// Window minimize / restore on a 64 x 64 vertex grid:
// * mode == 0 (Genie): each grid row j is placed by rows[j] = (screen y, left x, right x, source v),
//   computed per frame on the CPU from lucent-core's genie `Shape` (smooth S-curve funnel with dock-edge clipping).
// * mode == 1 (Suction): true 2D cloth-like vertex displacement toward the dock icon computed directly on the GPU.

struct GenieU {
    // Target size (px), the overall opacity, rounded-corner radius in source px (0 = square).
    size_alpha: vec4<f32>,
    // Resting window rect (l, t, r, b) in overlay px (for the landing drop shadow).
    shadow_rect: vec4<f32>,
    shadow_param: vec4<f32>,
    mode_param: vec4<f32>,
    // Window rect (l, t, r, b) in overlay px (used by mode == 1).
    win_rect: vec4<f32>,
    suction: vec4<f32>,
    rows: array<vec4<f32>, 64>,
};

@group(0) @binding(0) var snap: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> u: GenieU;
@group(0) @binding(3) var landing: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) mesh_uv: vec2<f32>,
};

struct ShadowOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) px: vec2<f32>,
};

fn rounded_box_sdf(p: vec2<f32>, rect: vec4<f32>, r: f32) -> f32 {
    let center = 0.5 * (rect.xy + rect.zw);
    let half_sz = 0.5 * (rect.zw - rect.xy);
    let rad = min(max(r, 0.0), min(half_sz.x, half_sz.y));
    let q = abs(p - center) - (half_sz - vec2<f32>(rad));
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - rad;
}

@vertex
fn vs_shadow(@builtin(vertex_index) vid: u32) -> ShadowOut {
    let pad = 3.2 * u.shadow_param.y + abs(u.shadow_param.z) + 2.0;
    let l = u.shadow_rect.x - pad;
    let t = u.shadow_rect.y - pad;
    let r = u.shadow_rect.z + pad;
    let b = u.shadow_rect.w + pad;
    var p = vec2<f32>(l, t);
    switch vid {
        case 1u, 3u: { p = vec2<f32>(r, t); }
        case 2u, 5u: { p = vec2<f32>(l, b); }
        case 4u: { p = vec2<f32>(r, b); }
        default: {}
    }
    var out: ShadowOut;
    out.pos = vec4<f32>(p.x / u.size_alpha.x * 2.0 - 1.0, 1.0 - p.y / u.size_alpha.y * 2.0, 0.0, 1.0);
    out.px = p;
    return out;
}

@fragment
fn fs_shadow(in: ShadowOut) -> @location(0) vec4<f32> {
    let d_win = rounded_box_sdf(in.px, u.shadow_rect, u.size_alpha.w);
    if (d_win <= -0.5) {
        return vec4<f32>(0.0);
    }
    let shifted = u.shadow_rect + vec4<f32>(0.0, u.shadow_param.z, 0.0, u.shadow_param.z);
    let d_sh = rounded_box_sdf(in.px, shifted, u.size_alpha.w);
    let sigma = max(u.shadow_param.y, 1.0);
    let t = max(d_sh, 0.0) / sigma;
    let falloff = exp(-0.5 * t * t);
    let out_mask = clamp(d_win + 0.5, 0.0, 1.0);
    let lower = smoothstep(u.shadow_rect.w - sigma, u.shadow_rect.w, in.px.y);
    let a = clamp(mix(u.shadow_param.x, u.shadow_param.w, lower) * falloff * out_mask, 0.0, 1.0);
    return vec4<f32>(0.0, 0.0, 0.0, a);
}

@vertex
fn vs_genie(@builtin(vertex_index) vid: u32) -> VsOut {
    let i = vid % 64u;
    let j = vid / 64u;
    let s = f32(i) / 63.0;
    let tj = f32(j) / 63.0;
    var out: VsOut;

    if (u.mode_param.x < 0.5) {
        let row = u.rows[j];
        let x = mix(row.y, row.z, s);
        let sideways = u.mode_param.z > 0.5;
        let pt = select(vec2<f32>(x, row.x), vec2<f32>(row.x, x), sideways);
        out.pos = vec4<f32>(pt.x / u.size_alpha.x * 2.0 - 1.0, 1.0 - pt.y / u.size_alpha.y * 2.0, 0.0, 1.0);
        out.uv = select(vec2<f32>(s, row.w), vec2<f32>(row.w, s), sideways);
        out.mesh_uv = vec2<f32>(s, tj);
        return out;
    }

    let delta = mix(u.win_rect.xy, u.win_rect.zw, vec2<f32>(s, tj)) - u.suction.xy;
    let radius = max(length(delta), 0.0001);
    let gap = radius - u.suction.z;
    let softness = u.suction.w;
    var remaining = max(gap, 0.0);
    if abs(gap) < softness {
        remaining = (gap + softness) * (gap + softness) / (4.0 * softness);
    }
    let pos = u.suction.xy + delta * (remaining / radius);

    out.pos = vec4<f32>(pos.x / u.size_alpha.x * 2.0 - 1.0, 1.0 - pos.y / u.size_alpha.y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(s, tj);
    out.mesh_uv = vec2<f32>(s, tj);
    return out;
}

@fragment
fn fs_genie(in: VsOut) -> @location(0) vec4<f32> {
    // Trilinear: the mip follows how hard the neck squeezes the picture (no shimmer on text squeezed 20x).
    var c = textureSample(snap, samp, in.uv);
    if u.mode_param.y > 0.0 {
        c = mix(c, textureSampleLevel(landing, samp, in.uv, 0.0), u.mode_param.y);
    }
    // Analytic edge coverage over the last screen pixel of the curved sides and top / clipped bottom edges.
    let du = max(fwidth(in.mesh_uv.x), 1e-5);
    let dv = max(fwidth(in.mesh_uv.y), 1e-5);
    var edge = clamp(min(in.mesh_uv.x, 1.0 - in.mesh_uv.x) / du + 0.5, 0.0, 1.0) * clamp(min(in.mesh_uv.y, 1.0 - in.mesh_uv.y) / dv + 0.5, 0.0, 1.0);
    // Match native Windows 11 rounded corners so the restore hand-off has no square-to-round corner pop.
    let cr = u.size_alpha.w;
    if (cr > 0.5) {
        let tex = vec2<f32>(textureDimensions(snap));
        let half_sz = 0.5 * tex;
        let r = min(cr, min(half_sz.x, half_sz.y));
        let q = abs((in.uv - 0.5) * tex) - (half_sz - vec2<f32>(r));
        let d = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
        let fw = max(fwidth(d), 1e-3);
        edge = min(edge, clamp(0.5 - d / fw, 0.0, 1.0));
    }
    let a = u.size_alpha.z * edge;
    // Premultiplied for DirectComposition; the snapshot itself is opaque.
    return vec4<f32>(c.rgb * a, a);
}
