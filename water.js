"use strict";
/* The surface under the page: liquid obsidian. One picture, a small fluid simulation that carries it, and two lights.
   A hand stirs it, a press melts it, and what glows cools back to black glass. Left alone, it finds its first shape again.
   Null without a graphics card, or with the high contrast of Windows: the page then shows its photograph. */
window.water = (() => {
  const canvas = Object.assign(document.createElement("canvas"), { id: "water" });
  canvas.setAttribute("aria-hidden", "true");
  const gl = canvas.getContext("webgl2", { alpha: false, antialias: false, depth: false, failIfMajorPerformanceCaveat: true });
  if (!gl || matchMedia("(forced-colors: active)").matches) return null;
  const { TEXTURE_2D: TEX, FRAMEBUFFER: FB } = gl;
  if (!gl.getExtension("EXT_color_buffer_float") && !gl.getExtension("EXT_color_buffer_half_float")) return null;

  /* Everywhere: s is the place on the screen, 0 to 1 from the top left. Lengths count in heights of the screen, q = s * R. */
  const HEAD = `#version 300 es
precision highp float; precision highp sampler2D;
uniform vec2 R; uniform float dt; in vec2 s; out vec4 o;
float bell(vec2 d, float r) { return exp(-dot(d, d) / (r * r)); }`;
  const HANDS = 4;
  const PROGRAMS = {
    /* The liquid slows down by itself; hands push it. H: place, speed. K: reach, swirl, heat. */
    push: `uniform sampler2D V; uniform vec4 H[${HANDS}]; uniform vec3 K[${HANDS}];
void main() {
  vec2 q = s * R, v = texture(V, s - texture(V, s).xy * dt / R).xy * exp(-1.1 * dt);
  for (int i = 0; i < ${HANDS}; i++) if (K[i].x > 0.) {
    vec2 d = q - H[i].xy; float b = bell(d, K[i].x);
    v = mix(v, H[i].zw, b * min(1., length(H[i].zw) * 40.) * (1. - exp(-9. * dt))) + vec2(-d.y, d.x) / K[i].x * b * K[i].y;
  }
  vec2 e = min(s, 1. - s) * R; v *= smoothstep(0., .16, min(e.x, e.y)); /* nothing flows out of the screen */
  o = vec4(v, 0, 1);
}`,
    /* A liquid cannot be squeezed: what would pile up is found, spread out as pressure, and taken away. */
    pile: `uniform sampler2D V, P; uniform vec2 px;
void main() { o = vec4(texture(P, s).x * .8, .5 * (texture(V, s + vec2(px.x, 0)).x - texture(V, s - vec2(px.x, 0)).x + texture(V, s + vec2(0, px.y)).y - texture(V, s - vec2(0, px.y)).y), 0, 1); }`,
    even: `uniform sampler2D P; uniform vec2 px;
void main() { o = vec4((texture(P, s + vec2(px.x, 0)).x + texture(P, s - vec2(px.x, 0)).x + texture(P, s + vec2(0, px.y)).x + texture(P, s - vec2(0, px.y)).x - texture(P, s).y) * .25, texture(P, s).y, 0, 1); }`,
    free: `uniform sampler2D V, P; uniform vec2 px;
void main() { o = vec4(texture(V, s).xy - .5 * vec2(texture(P, s + vec2(px.x, 0)).x - texture(P, s - vec2(px.x, 0)).x, texture(P, s + vec2(0, px.y)).x - texture(P, s - vec2(0, px.y)).x), 0, 1); }`,
    /* What the liquid carries: how far each point has come (xy), and its heat (z). B, M: the bar, and the heat it gives off. */
    carry: `uniform sampler2D V, C; uniform vec4 H[${HANDS}], B; uniform vec3 K[${HANDS}]; uniform float M;
void main() {
  vec2 q = s * R, v = texture(V, s).xy; vec4 c = texture(C, s - v * dt / R);
  c.xy = (c.xy + v * dt) * exp(-.34 * dt); c.z *= exp(-(.5 + .22 / (.25 + c.z)) * dt);
  for (int i = 0; i < ${HANDS}; i++) if (K[i].x > 0.) c.z += bell(q - H[i].xy, K[i].x) * K[i].z;
  c.z = min(1.3, c.z + M * bell(max(abs(q - B.xy) - B.zw, 0.), .085));
  o = c;
}`,
    /* Once: the slope of the picture's folds, smooth, so a light can move over them. */
    slope: `uniform sampler2D P;
void main() {
  vec2 n = vec2(0); float all = 0.;
  for (int y = -6; y < 7; y++) for (int x = -6; x < 7; x++) {
    vec2 d = vec2(x, y); float b = exp(-dot(d, d) / 11.); n += d * b * dot(textureLod(P, s + d * vec2(3. / 2000., 3. / 1125.), 1.).rgb, vec3(.33)); all += b;
  }
  o = vec4(n / all * 1.1, 0, 1);
}`,
    /* The picture, carried by the liquid and lit. */
    show: `uniform sampler2D C, P, N; uniform vec2 G, S; uniform vec3 L; uniform vec2 E; uniform float I;
const float A = 16. / 9., END = .985;
void main() {
  vec2 z = vec2(s.x, 1. - s.y), q = z * R; vec3 c = texture(C, z).xyz;
  /* The picture covers the screen with a little to spare, and slides through it as the page goes by. */
  float tall = max(R.x / A, 1.) * 1.12; vec2 size = vec2(tall * A, tall);
  vec2 at = vec2(.5 + (S.x - .5) * .5 * (1. - R.x / size.x) + (q.x - R.x * .5) / size.x, mix(q.y / tall, END - (1. - q.y) / tall, S.x)) - c.xy / size;
  at = 1. - abs(1. - abs(at)); at.y = min(at.y, END);
  vec3 k = texture(P, at).rgb; float lum = dot(k, vec3(.3, .4, .3));

  /* L: the light in the hand, and how strong it is. */
  vec2 n = texture(N, at).xy;
  float calm = G.x * G.x * G.x; /* where people read, the lamp and the heat stay low */
  vec2 to = L.xy - q; float far = length(to), near = exp(-far * far * 5.) * mix(.45, 1., smoothstep(-.35, .3, dot(q - R * .5, E) / dot(R * .5, abs(E)))); /* softer behind the words */
  float facing = dot(n, to / (far + .12)) * 7.;
  float edge = dot(q - R * .5, E) / dot(R * .5, abs(E)); /* 1 on the bar's side */
  float light = G.x * .4 + G.y * .62 * smoothstep(-.15, .95, edge + .22 * sin(q.x * 1.7 + S.y * .35) * sin(S.y * .21 + q.x));
  light += near * L.z * (.5 + .75 * clamp(facing, -.5, 1.4)) * calm;
  k *= light; k += vec3(.8, .88, 1) * pow(clamp(facing, 0., 1.), 3.) * near * L.z * calm * lum * .5;

  /* Heat: the ridges glow first and longest, the hollows stay black. I: the first seconds, when it is all still lava. */
  float heat = min(1., c.z * mix(.12, 1., calm) + I * smoothstep(-.35, .35, edge * .9 + 1.25 - 2.6 * (1. - I) + lum * .5));
  float T = heat * (.05 + 1.35 * lum + 1.9 * length(n));
  k = k * (1. - min(.92, heat * 1.6)) + vec3(1., .23, .02) * T + vec3(.75, .34, .1) * T * T * T;
  o = vec4(k + (fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(.06711056, .00583715)))) - .5) / 255., 1);
}`,
  };
  const later = gl.getExtension("KHR_parallel_shader_compile"), shader = (type, text) => { const x = gl.createShader(type); gl.shaderSource(x, text); gl.compileShader(x); return x; };
  const corner = shader(gl.VERTEX_SHADER, "#version 300 es\nout vec2 s; void main() { vec2 a = vec2(gl_VertexID & 1, gl_VertexID >> 1) * 2.; s = a; gl_Position = vec4(a * 2. - 1., 0, 1); }"); // one triangle, larger than the view
  for (const name in PROGRAMS) {
    const run = gl.createProgram(); gl.attachShader(run, corner); gl.attachShader(run, shader(gl.FRAGMENT_SHADER, HEAD + PROGRAMS[name]));
    gl.linkProgram(run); PROGRAMS[name] = { run, u: {} };
  }
  /** Draws one program into `target` (null: the page). Numbers and arrays become uniforms, textures are bound in turn. */
  function pass(name, target, values) {
    const { run, u } = PROGRAMS[name]; let unit = 0;
    gl.useProgram(run); gl.bindFramebuffer(FB, target?.fb ?? null); gl.viewport(0, 0, target?.w ?? canvas.width, target?.h ?? canvas.height);
    for (const k in values) {
      const v = values[k], at = u[k] ??= gl.getUniformLocation(run, k);
      if (v.tex) { gl.activeTexture(gl.TEXTURE0 + unit); gl.bindTexture(TEX, v.tex); gl.uniform1i(at, unit++); }
      else if (v.length === undefined) gl.uniform1f(at, v);
      else gl[`uniform${k === "K" ? 3 : k === "H" ? 4 : v.length}fv`](at, v);
    }
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }
  const picture = Object.assign(new Image(), { src: "assets/img/obsidian.webp" }), P = {};
  let gw = 0, gh = 0, pools = {}, N;
  function texture(filter) {
    const tex = gl.createTexture(); gl.bindTexture(TEX, tex);
    for (const [k, v] of [[gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE], [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE], [gl.TEXTURE_MAG_FILTER, gl.LINEAR], [gl.TEXTURE_MIN_FILTER, filter]]) gl.texParameteri(TEX, k, v);
    return tex;
  }
  /* Speed, pressure and what is carried: each has a page to read and a page to write. */
  function fill() {
    for (const k in pools) for (const x of pools[k]) { gl.deleteTexture(x.tex); gl.deleteFramebuffer(x.fb); }
    const s = Math.min(1, 200 / Math.max(w, h)); gw = Math.max(48, Math.round(w * s)); gh = Math.max(48, Math.round(h * s));
    for (const k of ["V", "Q", "C"]) pools[k] = [sheet(gw, gh), sheet(gw, gh)];
  }
  function sheet(w, h) {
    const tex = texture(gl.LINEAR), fb = gl.createFramebuffer(); gl.texImage2D(TEX, 0, gl.RGBA16F, w, h, 0, gl.RGBA, gl.HALF_FLOAT, null);
    gl.bindFramebuffer(FB, fb); gl.framebufferTexture2D(FB, gl.COLOR_ATTACHMENT0, TEX, tex, 0); gl.clearColor(0, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); return { tex, fb, w, h };
  }
  const step = (name, k, values) => { pass(name, pools[k][1], values); pools[k].reverse(); };

  /** The graphics driver prepares the programs in its own time; the page does not wait for it. */
  function start(time) {
    const all = Object.values(PROGRAMS);
    if (later && all.some((p) => !gl.getProgramParameter(p.run, later.COMPLETION_STATUS_KHR))) return requestAnimationFrame(start);
    if (all.some((p) => !gl.getProgramParameter(p.run, gl.LINK_STATUS))) { console.warn(gl.getShaderInfoLog(corner), ...all.map((p) => gl.getProgramInfoLog(p.run))); return api.end(); }
    P.tex = texture(gl.LINEAR_MIPMAP_LINEAR);
    try { gl.texImage2D(TEX, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, picture); } catch { return api.end(); } // opened from a folder, browsers refuse it
    gl.generateMipmap(TEX); N = sheet(1000, 562); pass("slope", N, { P });
    if (scrollY < h / 2 && !calm.matches) lava = 1;
    begun = last = time; ready = true; resize(); frame(time);
  }

  const root = document.documentElement, bar = document.getElementById("bar");
  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  const TOWARDS = { bottom: 90, left: 180, top: 270, right: 0 }; // degrees, the bar's edge seen from the middle

  /* The stone behind each part of the page: light everywhere, light by the bar. In between, two parts mix. */
  const READING = [.46, .03];
  const ROOMS = [["#top", 1, 1], [".film", 0, 0], ["#made .split", ...READING], ["#stage", 0, 0], ["#music", 1, .8], ["#notch", ...READING], ["#widgets", ...READING], ["#edges", .55, .15],
    ["#games", .6, .1], ["#specs", ...READING], ["#order", 1, .9], ["#support", ...READING], ["#faq", ...READING], ["footer", ...READING]];
  let stops = [], long = 1;
  const measure = () => { long = root.scrollHeight - innerHeight || 1; stops = ROOMS.map(([s, ...room]) => { const r = document.querySelector(s).getBoundingClientRect(); return [r.top + scrollY + r.height / 2, ...room]; }); };
  function room(y) {
    const i = stops.findIndex((s) => s[0] > y), b = stops.at(i), a = i < 0 ? b : stops[Math.max(0, i - 1)];
    const m = Math.min(1, Math.max(0, (y - a[0]) / (b[0] - a[0] || 1))), s = m * m * (3 - 2 * m);
    return [1, 2].map((n) => a[n] + (b[n] - a[n]) * s);
  }

  let w, h, share = 1, ready = false, was = ""; // share of the points a fast PC draws
  function resize() {
    w = canvas.clientWidth; h = canvas.clientHeight;
    const scale = Math.min(devicePixelRatio, 1.5, Math.sqrt(2.2e6 / (w * h))) * Math.sqrt(share);
    canvas.width = Math.round(w * scale); canvas.height = Math.round(h * scale);
    if (ready && was !== (was = `${w} ${h}`)) fill();
    here(); measure(); seen = "";
  }
  let at = [0, 0, 0, 0], away = true, seen = "";
  const here = () => { at = [bar.offsetLeft + bar.offsetWidth / 2, bar.offsetTop + bar.offsetHeight / 2, bar.offsetWidth / 2, bar.offsetHeight / 2].map((v) => v / h); };

  let dark = false, t = 0, last = 0, lava = 0, warm = 0, angle = 90, soft = 0, sharp = 0, slid = -1, halt = false, begun = 0, gaps = [], spent = 0, every = 1, turn = 0, before = 0, settled = false;
  const ease = (from, to, speed, dt) => from + (to - from) * (1 - Math.exp(-speed * dt));
  /* The hand: where it is, how fast it goes, and whether it has just pressed. The light follows it, a little late. */
  const hand = { x: 0, y: 0, vx: 0, vy: 0, on: 0, seen: -9, press: 0 }, lamp = [.9, .6, 0];

  function frame(time) {
    if (api.over) return;
    requestAnimationFrame(frame);
    const gap = time - last; last = time;
    if (time - begun > 1500 && !settled) pace(Math.min(gap, 400));
    if (turn++ % every) return;
    const still = halt || calm.matches, dt = still ? 9 : Math.min(.05, gap * every / 1000), y = scrollY;
    if (!still) t += dt;
    let [a, b] = room(y + innerHeight / 2);
    /* The light goes down where gleaming stone runs behind words: on a phone held sideways, and from any other edge than the bottom, except on a first screen with room to move its words away (style.css). */
    if (h < 500 || TOWARDS[root.dataset.edge ?? "bottom"] !== 90 && (y > 90 || bar.offsetHeight > bar.offsetWidth && w < 1000)) { a = Math.min(a, .45); b = Math.min(b, .05); }
    soft = ease(soft, a, 5, dt); sharp = ease(sharp, b, 5, dt);
    if (soft < .004) { if (!dark) { gl.bindFramebuffer(FB, null); gl.clear(gl.COLOR_BUFFER_BIT); dark = true; } return; } // lights out: the black page shows, and the graphics card rests
    dark = false;
    slid = slid < 0 ? y / long : ease(slid, y / long, 7, dt);
    const to = TOWARDS[root.dataset.edge] ?? 90; angle += (((to - angle + 540) % 360) - 180) * (1 - Math.exp(-3.4 * dt));
    if (still) { const key = [soft, sharp, angle, y].join(); if (key === seen) return; seen = key; }
    else flow(dt);
    const turned = angle * Math.PI / 180;
    pass("show", null, { C: pools.C[0], P, N, R: [w / h, 1], G: [soft, sharp], S: [slid, t], L: still ? [0, 0, 0] : lamp, E: [Math.cos(turned), Math.sin(turned)], I: still ? 0 : lava });
  }
  function flow(dt) {
    const R = [w / h, 1], px = [1 / gw, 1 / gh], H = new Float32Array(4 * HANDS), K = new Float32Array(3 * HANDS), speed = Math.hypot(hand.vx, hand.vy);
    /* Two unseen hands never stop stirring, slowly, so the stone is alive before anyone touches it. */
    for (const [i, a, b, c] of [[0, .19, .27, 0], [1, .23, .16, 2.4]]) {
      H.set([R[0] * (.5 + .42 * Math.sin(t * a + c)), .5 + .4 * Math.sin(t * b + 1.3 * c), .055 * Math.cos(t * a * 2 + c), .05 * Math.cos(t * b * 2.3 + c)], i * 4); K.set([.3, 0, 0], i * 3);
    }
    if (speed > .01) { const s = Math.min(1, 1.1 / speed) * .55; H.set([hand.x, hand.y, hand.vx * s, hand.vy * s], 8); K.set([.085, 0, Math.min(.9, speed * .35) * dt * hand.on], 6); }
    if (hand.press > 0) { H.set([hand.x, hand.y, 0, 0], 12); K.set([.125, (hand.turn ? 1 : -1) * 2.8 * dt, 4.6 * dt], 9); hand.press -= dt; }
    hand.vx *= Math.exp(-14 * dt); hand.vy *= Math.exp(-14 * dt);
    step("push", "V", { V: pools.V[0], R, dt, H, K });
    step("pile", "Q", { V: pools.V[0], P: pools.Q[0], px });
    for (let i = 0; i < 14; i++) step("even", "Q", { P: pools.Q[0], px });
    step("free", "V", { V: pools.V[0], P: pools.Q[0], px });
    step("carry", "C", { V: pools.V[0], C: pools.C[0], R, dt, H, K, B: at, M: warm * dt });
    warm = ease(warm, 0, 3.2, dt); lava = Math.max(0, lava - dt / 3.2);
    const held = t - hand.seen < 2.5;
    lamp[0] = ease(lamp[0], held ? hand.x : R[0] * (.5 + .4 * Math.sin(t * .33)), held ? 7 : 1.2, dt);
    lamp[1] = ease(lamp[1], held ? hand.y : .62 + .2 * Math.sin(t * .47), held ? 7 : 1.2, dt);
    lamp[2] = ease(lamp[2], held ? 1 : .55, 2.5, dt);
  }

  /* A slower PC draws fewer points, at worst none. When fewer points change nothing, the browser is holding back by itself (a battery saver) and it stays at that. */
  function pace(gap) {
    if (soft < .2) return;
    spent += gap;
    if (gaps.push(gap) < 45 && (spent < 1500 || gaps.length < 8)) return;
    const mid = gaps.sort((a, b) => a - b)[gaps.length >> 1]; gaps = []; spent = 0;
    every = mid < 5.6 ? 2 : 1; // past 180 Hz, every second frame is plenty for a slow liquid
    if (mid < 20) { settled = share < 1; return; }
    if (before && mid > before * .9) settled = true;
    else { before = mid; share *= mid > 70 ? .2 : .45; }
    if (share < .1) return api.end();
    resize();
    if (settled && mid > 26) api.slow?.();
  }

  const api = {
    /** The bar arrives, still hot. */
    land() { away = false; here(); api.ring(1); },
    leave() { away = true; },
    get away() { return away; },
    /** The bar warms the stone around it. */
    ring(heat = .7) { warm = heat * 3; },
    halt(on) { halt = on; seen = ""; },
    /** Gives the page back to its photograph. */
    end() { canvas.remove(); api.over = true; api.ended?.(); },
  };
  canvas.addEventListener("webglcontextlost", api.end);

  document.body.prepend(canvas);
  addEventListener("resize", resize);
  new ResizeObserver(() => { here(); seen = ""; }).observe(bar);
  new ResizeObserver(measure).observe(document.body);
  resize();
  picture.decode().then(() => requestAnimationFrame(start), () => api.end());

  /* A hand on the stone: it stirs as it moves, and a press melts. Fingers count while they scroll, too. */
  let when = 0;
  function move(x, y, heat) {
    const now = performance.now(), gap = Math.max(.004, (now - when) / 1000); x /= h; y /= h;
    if (gap < .12) { hand.vx += ((x - hand.x) / gap - hand.vx) * .5; hand.vy += ((y - hand.y) / gap - hand.vy) * .5; }
    Object.assign(hand, { x, y, on: heat, seen: t }); when = now;
  }
  addEventListener("pointermove", (e) => { if (e.pointerType === "mouse") move(e.clientX, e.clientY, 1); }, { passive: true });
  addEventListener("touchmove", (e) => move(e.touches[0].clientX, e.touches[0].clientY, .5), { passive: true });
  addEventListener("pointerdown", (e) => { when = 0; move(e.clientX, e.clientY, 1); hand.press = .28; hand.turn = !hand.turn; }, { passive: true });
  return api;
})();
