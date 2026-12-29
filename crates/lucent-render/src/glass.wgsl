// WGSL port of src/components/LiquidGlassCanvas.tsx (WebGL2). Same passes, same constants:
//   fs_down / fs_up   dual-Kawase pyramid (the BGRA swizzle is gone: a Bgra8Unorm texture samples as RGBA)
//   fs_gauss          separable 1 + 2x12 tap Gaussian at half resolution
//   fs_composite      the deformed capsule SDF: meniscus refraction, prism rim, droplet, Fresnel, veil, shadow
// Every texture is non-sRGB, so all maths runs on gamma-encoded values exactly like the WebGL canvas.
// Orientation: `uv` is top-left origin (wgpu). The composite flips it to GL's bottom-left `uv_gl` so `p.y`
// still points up (top lip, sheen, drop shadow below); the texture side of that flip is folded into
// `inner` (its y scale is negative), so `frost(uv)` / `clear(uv)` read the same texels as WebGL did.

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
}

// One oversized triangle covering clip space.
@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    var o: VsOut;
    o.pos = vec4f(p, 0.0, 1.0);
    o.uv = vec2f(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return o;
}

// ------------------------------------------------------------------ blur passes

struct BlurU {
    halfpixel: vec2f, // 0.5 / input size
    offset: f32,      // Kawase offset in half texels
    sigma: f32,       // Gaussian sigma in taps
    dir: vec2f,       // Gaussian texel step along one axis
    _pad: vec2f,
}

@group(0) @binding(0) var t_in: texture_2d<f32>;
@group(0) @binding(1) var s_lin: sampler;
@group(0) @binding(2) var<uniform> bu: BlurU;

fn tap(uv: vec2f) -> vec4f {
    return textureSampleLevel(t_in, s_lin, uv, 0.0);
}

@fragment
fn fs_down(v: VsOut) -> @location(0) vec4f {
    let hp = bu.halfpixel * bu.offset;
    var sum = tap(v.uv) * 4.0;
    sum += tap(v.uv - hp);
    sum += tap(v.uv + hp);
    sum += tap(v.uv + vec2f(hp.x, -hp.y));
    sum += tap(v.uv - vec2f(hp.x, -hp.y));
    return vec4f(sum.rgb / 8.0, 1.0);
}

@fragment
fn fs_up(v: VsOut) -> @location(0) vec4f {
    let hp = bu.halfpixel * bu.offset;
    var sum = tap(v.uv + vec2f(-hp.x * 2.0, 0.0));
    sum += tap(v.uv + vec2f(-hp.x, hp.y)) * 2.0;
    sum += tap(v.uv + vec2f(0.0, hp.y * 2.0));
    sum += tap(v.uv + vec2f(hp.x, hp.y)) * 2.0;
    sum += tap(v.uv + vec2f(hp.x * 2.0, 0.0));
    sum += tap(v.uv + vec2f(hp.x, -hp.y)) * 2.0;
    sum += tap(v.uv + vec2f(0.0, -hp.y * 2.0));
    sum += tap(v.uv + vec2f(-hp.x, -hp.y)) * 2.0;
    return sum / 12.0;
}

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
}

// ------------------------------------------------------------------ composite

struct CompU {
    size: vec2f,  // canvas size in device px
    pad: vec2f,   // device px of empty canvas left/right (x) and above/below (y) the pill
    inner: vec4f, // pill rect inside the captured frame: xy = offset, zw = scale (uv; y scale negative)
    tint: vec4f,  // veil colour + base opacity
    body: vec4f,  // rgb = solid theme surface, w = pure (1 = flat body)
    bodyEnd: vec4f, // the body's other colour, w = 1 + slide of the gradient (0 = one flat colour)
    amb0: vec4f,  // live ambient palette (rgb), [0] tints highlights
    amb1: vec4f,  // w = the smoke over light parts of the backdrop (0 = even)
    amb2: vec4f,
    p0: vec4f,    // radius, dpr, refract, clarity
    p1: vec4f,    // rim, vibrancy, lum, hoverActive
    p2: vec4f,    // hoverX, hoverY, hoverVel, hoverRadius
    p3: vec4f,    // edgeDir, ambientMix, tintFill, music wave height (CSS px)
    geo: vec4f,   // pill half extents (device px), pill centre minus the clipped viewport's centre (GL px)
    blob: vec4f,  // metaball centre from the pill centre (GL px), radius, smooth-union width; r = 0: none
    fx: vec4f,    // opacity, hollow (1 = hairline only, « Transparent »), drop half-width, music wave phase
    mate: vec4f,  // the shape this one is joined to: centre from the pill centre (GL px), half extents
    join: vec4f,  // its radius, width of the neck (> 0: this is the card, < 0: the bar, 0: not joined), middle of the neck
}

@group(0) @binding(0) var t_blur: texture_2d<f32>;  // frosted desktop
@group(0) @binding(1) var t_sharp: texture_2d<f32>; // first pyramid level: barely blurred, seen through the rim
@group(0) @binding(2) var s_comp: sampler;
@group(0) @binding(3) var<uniform> cu: CompU;

fn u_radius() -> f32 { return cu.p0.x; }
fn u_dpr() -> f32 { return cu.p0.y; }
fn u_refract() -> f32 { return cu.p0.z; }
fn u_clarity() -> f32 { return cu.p0.w; }
fn u_rim() -> f32 { return cu.p1.x; }
fn u_vibrancy() -> f32 { return cu.p1.y; }
fn u_lum() -> f32 { return cu.p1.z; }
fn u_hoverActive() -> f32 { return cu.p1.w; }
fn u_hoverX() -> f32 { return cu.p2.x; }
fn u_hoverY() -> f32 { return cu.p2.y; }
fn u_hoverVel() -> f32 { return cu.p2.z; }
fn u_hoverRadius() -> f32 { return cu.p2.w; }
fn u_edgeDir() -> f32 { return cu.p3.x; }
fn u_ambientMix() -> f32 { return cu.p3.y; }
fn u_tintFill() -> f32 { return cu.p3.z; }

// GLSL pow(0, y) is 0 in practice; WGSL leaves it to exp2(y * log2(x)), so keep the base positive.
fn pw(x: f32, y: f32) -> f32 {
    return pow(max(x, 1e-6), y);
}

// One layer of the music tint (ellipse 42% x 150% of the resting pill, clear at 72%).
fn ambLayer(uv: vec2f, cx: f32, k: f32) -> f32 {
    return k * max(0.0, 1.0 - length((uv - vec2f(cx, 0.5)) / vec2f(0.42, 1.5)) / 0.72);
}

fn sdRoundedBox(p: vec2f, b: vec2f, r: f32) -> f32 {
    // Apple continuous corner (squircle): a superellipse (n = 5) over 1.528 r instead of a circle over r, easing back
    // to a circle as the shape becomes a pill (no room for the longer corner).
    let m = min(b.x, b.y);
    let t = clamp((m - r) / max(0.528 * r, 1e-4), 0.0, 1.0);
    let n = 2.0 + 3.0 * t;
    let k = r * (1.0 + 0.528 * t);
    let q = abs(p) - b + k;
    // Along the straight sides and inside, no curve to work out: most pixels stop here.
    if (min(q.x, q.y) <= 0.0) {
        return max(q.x, q.y) - k;
    }
    if (k <= 1e-3) {
        return length(q) - k;
    }
    let a = q / k;
    return k * pow(pow(a.x, n) + pow(a.y, n), 1.0 / n) - k;
}

fn toOklab(c: vec3f) -> vec3f {
    let l = select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045));
    let k = pow(max(vec3f(
        dot(l, vec3f(0.41222147, 0.53633254, 0.05144599)),
        dot(l, vec3f(0.2119035, 0.6806995, 0.10739696)),
        dot(l, vec3f(0.08830246, 0.28171884, 0.6299787))), vec3f(0.0)), vec3f(1.0 / 3.0));
    return vec3f(dot(k, vec3f(0.21045426, 0.7936178, -0.004072047)), dot(k, vec3f(1.9779985, -2.4285922, 0.4505937)), dot(k, vec3f(0.025904037, 0.7827718, -0.8086758)));
}

fn fromOklab(c: vec3f) -> vec3f {
    let k = vec3f(dot(c, vec3f(1.0, 0.39633778, 0.21580376)), dot(c, vec3f(1.0, -0.105561346, -0.06385417)), dot(c, vec3f(1.0, -0.08948418, -1.2914855)));
    let q = k * k * k;
    let l = clamp(vec3f(dot(q, vec3f(4.0767417, -3.3077116, 0.23096994)), dot(q, vec3f(-1.268438, 2.6097574, -0.34131938)), dot(q, vec3f(-0.004196086, -0.7034186, 1.7076147))), vec3f(0.0), vec3f(1.0));
    return select(1.055 * pow(l, vec3f(1.0 / 2.4)) - 0.055, 12.92 * l, l <= vec3f(0.0031308));
}

// The solid themes' colour at `uv`: flat, or a gradient along the capsule's long side, mixed in OKLab (no grey middle)
// and dithered by half a step (a long bar between two close colours showed bands).
fn bodyColour(uv: vec2f, size: vec2f, px: vec2f) -> vec3f {
    if (cu.bodyEnd.w < 0.01) {
        return cu.body.rgb;
    }
    let along = select(1.0 - uv.y, uv.x + 0.12 * (0.5 - uv.y) * size.y / max(size.x, 1.0), size.x > size.y);
    let t = smoothstep(0.0, 1.0, clamp(along + cu.bodyEnd.w - 1.0, 0.0, 1.0));
    let noise = fract(52.9829189 * fract(dot(px, vec2f(0.06711056, 0.00583715)))) - 0.5;
    return fromOklab(mix(toOklab(cu.body.rgb), toOklab(cu.bodyEnd.rgb), t)) + noise / 255.0;
}

// Pill-space uv -> captured-frame uv (the frame has a capture margin around the pill).
fn frost(uv: vec2f) -> vec3f { return textureSampleLevel(t_blur, s_comp, cu.inner.xy + uv * cu.inner.zw, 0.0).rgb; }
fn clearTex(uv: vec2f) -> vec3f { return textureSampleLevel(t_sharp, s_comp, cu.inner.xy + uv * cu.inner.zw, 0.0).rgb; }

fn sigma() -> f32 { return max(u_hoverRadius(), 1.0); }
// Cursor x in canvas-centred device px.
fn cursorX() -> f32 { return u_hoverX() - cu.pad.x - cu.geo.x; }

// Outward swell of the rim (device px): Gaussian droplet minus a wider Gaussian (capillary pinches);
// the motion leans it.
fn dropletPx(x: f32) -> f32 {
    if (u_hoverActive() <= 0.0001) {
        return 0.0;
    }
    let dx = x - cursorX();
    let lean = clamp(u_hoverVel() / 1400.0, -1.0, 1.0);
    // Clamped: D3D's tanh is (e^2x - 1) / (e^2x + 1), NaN past x ≈ 44 (inf / inf). A droplet resting far from a
    // column (no cursor yet: x = -10065) made the whole capsule SDF NaN and painted the pad as a solid band.
    let R = sigma() * (1.0 - 0.3 * lean * tanh(clamp(1.5 * dx / sigma(), -8.0, 8.0)));
    let u2 = dx * dx / (R * R);
    return u_hoverActive() * u_dpr() * (13.71 * exp(-0.5 * u2) - 5.21 * exp(-0.125 * u2));
}

// The music wave along the whole capsule. Faded over the rounded ends.
fn wavePx(x: f32, hp: vec2f) -> f32 {
    let amp = cu.p3.w;
    if (amp <= 0.0) {
        return 0.0;
    }
    let dpr = u_dpr();
    let ph = cu.fx.w;
    // Mirrored from the centre like an audio waveform: tallest in the middle, spiky crests falling off to the ends.
    // Smooth |x| (rounded over ~40 px): a plain abs made a sharp kink, a spike, right in the middle.
    let ax = sqrt(x * x / (dpr * dpr) + 1600.0);
    // Wide, soft crests (smooth sines, no cusps): a relaxed swell rather than a tight comb.
    let w1 = 0.5 + 0.5 * sin(ax / 30.0 - 2.3 * ph);
    let w2 = 0.5 + 0.5 * sin(ax / 62.0 + 1.1 * ph);
    let spikes = 0.6 * w1 * w1 + 0.4 * w2;
    let env = 0.25 + 0.75 * exp(-pow(abs(x) / (0.38 * hp.x), 2.0));
    let ends = smoothstep(hp.x, hp.x - 1.5 * hp.y, abs(x));
    // `amp` is the tallest crest (dock.rs `wave_height` keeps it inside the window).
    return dpr * amp * spikes * env * ends;
}

// The capsule deformed by the droplet and the music wave. hp = resting half extents.
fn sdPill(p: vec2f, hp: vec2f, r: f32) -> f32 {
    let b = dropletPx(p.x) + wavePx(p.x, hp);
    let riding = smoothstep(0.1, 0.9, -u_hoverY());
    let bc = b * (1.0 - 0.25 * riding);
    let be = b * 0.32 * riding;
    let bTop = select(be, bc, u_edgeDir() > 0.0);
    let bBot = select(bc, be, u_edgeDir() > 0.0);
    let cx = cursorX();
    let reach = 2.5 * sigma();
    let sR = u_hoverActive() * 3.0 * u_dpr() * smoothstep(hp.x - reach, hp.x, cx);
    let sL = u_hoverActive() * 3.0 * u_dpr() * smoothstep(hp.x - reach, hp.x, -cx);
    let hb = vec2f(hp.x + 0.5 * (sL + sR), hp.y + 0.5 * (bTop + bBot));
    let c = vec2f(0.5 * (sR - sL), 0.5 * (bTop - bBot));
    return sdRoundedBox(p - c, hb, clamp(r + 0.5 * (bTop + bBot), 0.0, hb.y));
}

// Polynomial smooth minimum (Quilez): the neck between the capsule and a widget drop pulled off / merged back.
fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / max(k, 1e-4), 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}

// This draw's own shape: the capsule, plus the widget drop while one is added or removed.
fn sdOwn(p: vec2f, hp: vec2f, r: f32) -> f32 {
    let d = sdPill(p, hp, r);
    if (cu.blob.z <= 0.0) {
        return d;
    }
    let drop = sdRoundedBox(p - cu.blob.xy, vec2f(cu.blob.z + cu.fx.z, cu.blob.z), cu.blob.z);
    return smin(d, drop, cu.blob.w);
}

fn sdMate(p: vec2f) -> f32 { return sdRoundedBox(p - cu.mate.xy, cu.mate.zw, cu.join.x); }

// Width of the neck at `p`: the two hold around its middle only (a card runs along the whole bar).
fn neck(p: vec2f) -> f32 {
    let k = abs(cu.join.y);
    let q = (p - cu.join.zw) / (1.3 * k);
    return k * exp(-dot(q, q));
}

// `both`: the shape it is joined to is near enough to bend the outline here.
fn sdShape(p: vec2f, hp: vec2f, r: f32, both: bool) -> f32 {
    let d = sdOwn(p, hp, r);
    if (!both) {
        return d;
    }
    return smin(d, sdMate(p), neck(p));
}

// How firmly the two hold together, 0 (let go) .. 1.
fn held() -> f32 { return clamp(abs(cu.join.y) / (16.0 * u_dpr()), 0.0, 1.0); }

// How much of the glass at `p` is this draw's: the bar paints its half and a little more, the card fades in over it.
// As they let go, each goes back to its own shape. `own`, `mate`, `d`: distances to this shape, the other, both as one.
fn share(own: f32, mate: f32, d: f32) -> f32 {
    let px = u_dpr();
    let soft = 7.0 * px;
    let nearer = mate - own;
    let mine = select(smoothstep(-soft - px, -soft, nearer), smoothstep(-soft, soft, nearer), cu.join.y > 0.0);
    let inside = max(mine, (1.0 - held()) * (1.0 - smoothstep(-px, px, own)));
    return mix(mix(1.0, mine, held()), inside, 1.0 - smoothstep(-px, px, d));
}

// Two-layer drop shadow from the same deformed capsule (light from above): alpha outside it.
fn dropShadow(p: vec2f, hp: vec2f, r: f32, steep: f32) -> f32 {
    let dpr = u_dpr();
    // A loop, like the gradient in `fs_composite`: FXC inlines every call of `sdOwn`.
    var far = array<f32, 2>();
    for (var i = 0; i < 2; i++) {
        far[i] = sdOwn(p + vec2f(0.0, select(2.0, 5.0, i == 1) * dpr), hp, r) / steep;
    }
    let ds = far[0];
    let dsw = far[1];
    let contact = 0.13 * (1.0 - smoothstep(-1.0 * dpr, 5.0 * dpr, ds));
    let penumbra = 1.0 - smoothstep(-4.0 * dpr, 16.0 * dpr, dsw);
    return contact + 0.1 * penumbra * penumbra - contact * 0.1 * penumbra * penumbra;
}

// The shadow under the music glow.
fn withGlow(shadow: f32, glow: f32) -> f32 { return shadow + glow - shadow * glow; }

fn musicGlow(d: f32) -> f32 { return 0.55 * u_ambientMix() * (1.0 - smoothstep(-6.0 * u_dpr(), 20.0 * u_dpr(), d)); }

@fragment
fn fs_composite(v: VsOut) -> @location(0) vec4f {
    let uv_gl = vec2f(v.uv.x, 1.0 - v.uv.y);
    let dpr = u_dpr();
    let half_size = cu.size * 0.5;
    let hp = cu.geo.xy;
    let pill_size = hp * 2.0;
    let p = uv_gl * cu.size - half_size - cu.geo.zw;
    let r = min(u_radius(), min(hp.x, hp.y));
    var d0 = sdOwn(p, hp, r);
    let own = d0;
    var mine = 1.0;
    var both = false;
    var mate = 0.0;
    if (cu.join.y != 0.0) {
        let k = neck(p);
        mate = sdMate(p);
        d0 = smin(own, mate, k);
        mine = share(own, mate, d0);
        if (mine <= 0.0 && held() >= 1.0) {
            return vec4f(0.0);
        }
        both = mate - own < k + 3.0 * dpr;
    }
    let op = cu.fx.x * mine;
    let amb = cu.amb0.rgb;
    // Near a widget drop the glass turns thick crystal, like the reference: deep lens, wide prism, bright rim.
    var dropW = 0.0;
    if (cu.blob.z >= 0.001) {
        let dd = sdRoundedBox(p - cu.blob.xy, vec2f(cu.blob.z + cu.fx.z, cu.blob.z), cu.blob.z);
        dropW = 1.0 - smoothstep(0.0, 14.0 * dpr, dd);
    }

    // Outward unit normal from the SDF gradient (follows the droplet's curve).
    // One `sdShape` in a loop, not four calls: FXC inlines each of them, and compiling them was half of Lucent's start.
    var n = vec2f(0.0);
    for (var i = 0; i < 4; i++) {
        let dir = vec2f(f32(i == 0) - f32(i == 1), f32(i == 2) - f32(i == 3));
        n += sdShape(p + dir, hp, r, both) * dir;
    }
    // Tall music crests are steep there: the distance is brought back to pixels, or their edges turn jagged and thin.
    let steep = max(1.0, 0.5 * length(n));
    let d = d0 / steep;
    n = normalize(n + vec2f(1e-6));

    // Where the other shape is on its own already, this one still drops its shadow.
    let under = select(0.0, cu.fx.x * (1.0 - mine) * (1.0 - held()), cu.join.y > 0.0);
    // Strictly inside the opaque capsule (alpha == 1), or hollow: no other shadow to evaluate.
    var shadow = 0.0;
    var shade = 0.0;
    if ((d > -1.0 * dpr || under > 0.0) && cu.fx.y <= 0.5) {
        shadow = dropShadow(p, hp, r, steep);
        shade = withGlow(shadow, musicGlow(d));
    }

    // Outside the anti-aliased capsule edge (alpha == 0): only the drop shadow and the music glow, no glass at all.
    if (d >= 1.0 * dpr) {
        if (cu.fx.y > 0.5) {
            return vec4f(0.0);
        }
        return op * vec4f(musicGlow(d) * amb, shade);
    }

    let dxc = p.x - cursorX();
    let prox = u_hoverActive() * exp(-0.5 * dxc * dxc / (sigma() * sigma()));
    let puv = (p + hp) / pill_size;

    // Curved meniscus: glass height rises from 0 at the rim to 1 on the flat, 26px in.
    let s = clamp(-d / (26.0 * dpr * (1.0 + 0.5 * dropW)), 0.0, 1.0);
    let h = sqrt(max(0.0, 1.0 - (1.0 - s) * (1.0 - s)));
    let rimF = 1.0 - h;
    let bend = pw(rimF, 1.85);

    // Rays through the tilted rim bend inward, so the rim shows the desktop further inside.
    var uv = puv - n * bend * max(u_refract(), 14.0 * dpr * dropW) * (1.0 + 0.35 * prox + 0.5 * dropW) / pill_size;
    let dropC = (cu.blob.xy + hp) / pill_size;
    uv = dropC + (uv - dropC) * (1.0 - 0.07 * dropW * h);

    // Liquid lens under the cursor: radial magnification toward the droplet centre.
    let lensCenter = vec2f((u_hoverX() - cu.pad.x) / pill_size.x, 0.5);
    let toC = uv - lensCenter;
    let lens = 0.12 * prox * (1.0 - 0.5 * clamp(length(toC * vec2f(pill_size.x / pill_size.y, 1.0)) * 0.5, 0.0, 1.0));
    uv = lensCenter + toC * (1.0 - lens);

    // Prism rim: R and B pulled apart along the normal, outermost 3px bevel only, none under the droplet.
    let bevel2 = smoothstep(-mix(3.0, 12.0, dropW) * dpr, 0.0, d);
    let disp = n * mix(0.0018 * (1.0 - prox), 0.0035, dropW) * bevel2 * vec2f(1.0, pill_size.x / pill_size.y);
    let centreSharp = 0.55 * (1.0 - smoothstep(0.4, 0.8, u_lum()));
    let sharpMix = u_clarity() * mix(centreSharp, 1.0, pw(rimF, 0.8));
    var col: vec3f;
    if (bevel2 > 0.0) {
        if (sharpMix > 0.001) {
            col.r = mix(frost(uv + disp).r, clearTex(uv + disp).r, sharpMix);
            col.g = mix(frost(uv).g, clearTex(uv).g, sharpMix);
            col.b = mix(frost(uv - disp).b, clearTex(uv - disp).b, sharpMix);
        } else {
            col = vec3f(frost(uv + disp).r, frost(uv).g, frost(uv - disp).b);
        }
    } else if (sharpMix > 0.001) {
        col = mix(frost(uv), clearTex(uv), sharpMix);
    } else {
        col = frost(uv);
    }

    // Vibrancy: luminance-preserving saturation boost.
    let luma = dot(col, vec3f(0.2126, 0.7152, 0.0722));
    col = max(mix(vec3f(luma), col, u_vibrancy()), vec3f(0.0));

    // Adaptive veil from the scene luminance, then a faint white lift.
    let veil = clamp(0.26 * cu.tint.a + 0.07 * smoothstep(0.35, 0.95, u_lum()) + 0.04 * smoothstep(0.55, 0.98, luma), 0.0, 0.9);
    col = mix(col, cu.tint.rgb, veil);
    col = mix(col, vec3f(1.0), 0.02 + 0.2 * cu.tint.a);

    // Chosen glass tint sweeping left -> right across the palette.
    let sweep = mix(mix(cu.amb0.rgb, cu.amb1.rgb, clamp(puv.x * 2.0, 0.0, 1.0)), cu.amb2.rgb, clamp(puv.x * 2.0 - 1.0, 0.0, 1.0));
    col = mix(col, mix(col * sweep * 1.7, sweep, 0.5), 0.6 * u_tintFill());

    // Soft inner ambient shadow, heavier along the bottom.
    let innerSh = smoothstep(-16.0 * dpr, 0.0, d);
    col *= 1.0 - 0.07 * innerSh * innerSh * (0.55 + 0.45 * clamp(-n.y, 0.0, 1.0));

    let hl = mix(vec3f(1.0), amb, 0.62 * u_ambientMix());
    col += amb * pw(rimF, 2.0) * 0.14 * u_ambientMix();

    let top = smoothstep(0.0, 0.95, n.y);
    let bottom = smoothstep(0.25, 0.9, -n.y);
    // Layer 1: crisp 1px Fresnel edge, brightest on top.
    let fresnel = smoothstep(-1.0 * dpr, 0.0, d) * (1.0 - smoothstep(0.0, 0.6 * dpr, d));
    col = mix(col, hl, min(fresnel * max(u_rim(), dropW) * (0.18 + 0.34 * top + 0.12 * bottom) * (1.0 + 1.6 * dropW), 1.0));
    // Definition line just inside the rim, only over bright desktops.
    let defLine = smoothstep(-2.4 * dpr, -1.6 * dpr, d) * (1.0 - smoothstep(-1.2 * dpr, -0.8 * dpr, d));
    col *= 1.0 - defLine * 0.2 * smoothstep(0.45, 0.95, u_lum()) * step(0.001, u_rim());
    // Layer 2: thick-glass top lip lit from above.
    col = mix(col, hl, pw(rimF, 1.3) * top * (1.0 - fresnel) * 0.34 * u_rim());
    // Polished sheen over the upper glass.
    col = mix(col, hl, smoothstep(0.05, 1.0, p.y / hp.y) * (1.0 - fresnel) * 0.11 * u_rim());
    // Caustic along the bottom inside edge.
    col = mix(col, hl, pw(rimF, 1.6) * bottom * (1.0 - fresnel) * 0.14 * u_rim());
    // Specular glint gliding along the warped rim with the cursor.
    let centreSide = select(smoothstep(0.0, 0.95, -n.y), top, u_edgeDir() > 0.0);
    let band = smoothstep(-5.0 * dpr, -0.5 * dpr, d) * (1.0 - smoothstep(-0.5 * dpr, 0.6 * dpr, d));
    let glint = u_hoverActive() * exp(-dxc * dxc / (1.44 * sigma() * sigma())) * band;
    let glintCol = mix(vec3f(1.0), amb, 0.55 * u_ambientMix());
    col = mix(col, glintCol, glint * u_rim() * (0.38 * centreSide + 0.10));

    // Music tint over the whole glass.
    col = mix(col, cu.amb2.rgb, ambLayer(puv, 0.92, 0.34) * u_ambientMix());
    col = mix(col, cu.amb1.rgb, ambLayer(puv, 0.52, 0.30) * u_ambientMix());
    col = mix(col, cu.amb0.rgb, ambLayer(puv, 0.10, 0.40) * u_ambientMix());

    var cover = cu.body.w;
    // Light patches behind a card take more smoke than dark ones: clear glass that still holds white type.
    cover = max(cover, mix(cover, cu.amb1.w, smoothstep(0.25, 0.75, dot(col, vec3f(0.2126, 0.7152, 0.0722)))));
    // And its lit edge stays out of the smoke.
    cover *= 1.0 - 0.85 * fresnel * step(0.001, cu.amb1.w);
    if (cu.join.y > 0.0) {
        // The card's smoke thins toward the bar it hangs from: there the glass is as clear as the bar's.
        cover *= mix(1.0, smoothstep(-8.0 * dpr, 60.0 * dpr, mate), held());
    }
    col = mix(col, bodyColour(puv, pill_size, v.pos.xy), cover);
    let alpha = 1.0 - smoothstep(-1.0 * dpr, 1.0 * dpr, d);
    if (cu.fx.y > 0.5) {
        // « Transparent »: no fill, a 1 px white hairline (brighter on the top lip) and the droplet still bends it.
        let line = smoothstep(-1.25 * dpr, -0.25 * dpr, d) * (1.0 - smoothstep(0.0, 0.75 * dpr, d));
        let a = line * (0.18 + 0.12 * top) * op;
        return vec4f(vec3f(a), a);
    }
    let bodyCol = clamp(col, vec3f(0.0), vec3f(1.0));
    if (d <= -1.0 * dpr) {
        // Over the other shape the glow is this one's own, in its colour: the joined distance is negative there and gave
        // it all, as black.
        let glow = musicGlow(own);
        return op * vec4f(bodyCol, 1.0) + under * vec4f(glow * amb, withGlow(shadow, glow));
    }
    return op * vec4f(bodyCol * alpha + (1.0 - alpha) * musicGlow(d) * amb, alpha + (1.0 - alpha) * shade);
}
