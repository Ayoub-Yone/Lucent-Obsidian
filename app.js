"use strict";

/* Paste the Patreon page here when it exists: the Premium card and the bar's icon become links. */
const PATREON = "";

const REPO = "Ayoub-Yone/Lucent-Obsidian";
const { water } = window; // missing or null: the page shows its photograph
const root = document.documentElement;
const $ = (s, from = document) => from.querySelector(s);
const $$ = (s, from = document) => [...from.querySelectorAll(s)];
const calm = matchMedia("(prefers-reduced-motion: reduce)");
const phone = matchMedia("(pointer: coarse)").matches && !/Windows/.test(navigator.userAgent);

/* The app's own theme ids and colours. "" = glass, which the stylesheet draws. */
const FINISHES = [
  ["transparent", "Transparent", ""], ["liquid-glass", "Liquid Glass", ""], ["matte-glass", "Matte Glass", ""],
  ["obsidian", "Obsidian", "#18191D"], ["black", "Black", "#000000"], ["cobalt", "Cobalt", "#192339"], ["cerulean", "Cerulean", "#1D445B"],
  ["teal", "Teal", "#152B2A"], ["frost", "Frost", "#C6C8CB"], ["beige", "Beige", "#6C6151"], ["orange", "Orange", "#8E4115"], ["rose", "Rose", "#532B32"], ["purple", "Purple", "#302438"],
];
/* Two dots are pictures: a gradient in a circle makes a browser that has never drawn one stop for 160 ms in the middle of the scroll. */
const GLASS = { "transparent": "url(assets/img/dot-transparent.png)", "liquid-glass": "url(assets/img/dot-liquid-glass.png)", "matte-glass": "#9a9da5" };
const EDGES = [["bottom", "Bottom"], ["top", "Top"], ["left", "Left"], ["right", "Right"]];
const SIZES = [["large", "Large", 58], ["medium", "Medium", 48], ["compact", "Small", 40], ["xs", "Extra small", 34]];
const me = { finish: "liquid-glass", edge: "bottom", size: "large" };

/* ---- Choices: every group of radios is the same three facts, seen twice on the page ---- */

function radios(box, name, list, mark) {
  box.innerHTML = list.map((o) => `<label title="${o[1]}"${mark === "dot" ? ` style="--c:${o[2] || GLASS[o[0]]}"` : ""}><input type="radio" name="${name}" value="${o[0]}">${mark === "dot" ? `<span class="sr">${o[1]}</span>` : `${o[1]}<span>${o[2] ? o[2] + " px" : ""}</span>`}</label>`).join("");
}
radios($('[data-radios="finish"]'), "finish", FINISHES, "dot");
radios($('[data-radios="shop-finish"]'), "shop-finish", FINISHES, "dot");
radios($('[data-options="shop-edge"]'), "shop-edge", EDGES);
radios($('[data-options="shop-size"]'), "shop-size", SIZES);

/* The stone under the page (water.js). Where it cannot be drawn, or no longer can, the first screen keeps its photograph. */
const land = () => { if (!root.hasAttribute("data-gone")) water?.land(); };
const photo = () => { $("#halt").hidden = true; $(".hero").insertAdjacentHTML("afterbegin", $(".hero noscript").textContent); };
if (water && !water.over) {
  water.ended = photo;
  water.slow = () => { root.dataset.lite = ""; lens(); };
  setTimeout(land, calm.matches ? 0 : 1000);
  const halt = $("#halt"); halt.hidden = calm.matches;
  halt.addEventListener("click", () => { const on = halt.ariaPressed !== "true"; halt.ariaPressed = on; water.halt(on); });
} else photo();

/** Puts one finish's photograph in `box`, faded over the one before it once it is ready. */
async function show(box, id, name) {
  const pic = document.createElement("picture");
  const tall = box.id === "stage" ? `<source media="(max-aspect-ratio: 3/2)" type="image/avif" srcset="assets/img/tall-${id}.avif"><source media="(max-aspect-ratio: 3/2)" srcset="assets/img/tall-${id}.jpg">` : "";
  pic.innerHTML = `${tall}<source type="image/avif" srcset="assets/img/wide-${id}.avif"><img src="assets/img/wide-${id}.jpg" width="2560" height="1280" alt="Lucent Obsidian in ${name}, over a black mirror, in front of poured black glass">`;
  box.want = id;
  const img = $("img", pic);
  await img.decode().catch(() => {});
  if (box.want !== id) return; // another one was picked while this one loaded
  if (box.childElementCount) img.className = "new";
  box.append(pic);
  setTimeout(() => { while (box.childElementCount > 1 && box.lastElementChild !== box.firstElementChild) box.firstElementChild.remove(); }, 200);
}

const boxes = [$("#stage"), $("#shot")];
/* Every finish and player is fetched one screen ahead, so a click has nothing to wait for. */
const fetchAll = (urls) => { if (!navigator.connection?.saveData) for (const u of urls) new Image().src = `assets/img/${u}.avif`; };
const soon = (el, urls) => { const o = new IntersectionObserver(([e]) => { if (e.isIntersecting) { o.disconnect(); fetchAll(urls()); } }, { rootMargin: "100% 0px" }); o.observe(el); };
soon(boxes[0], () => FINISHES.map(([id]) => `${matchMedia("(max-aspect-ratio: 3/2)").matches ? "tall" : "wide"}-${id}`));
soon(boxes[1], () => FINISHES.map(([id]) => `wide-${id}`));
soon($("#music"), () => ["player-2", "player-3"]);
function finish(id) {
  const [, name, colour] = FINISHES.find((f) => f[0] === id);
  if (id !== me.finish) for (const box of boxes) show(box, id, name);
  me.finish = root.dataset.finish = id;
  $(".start img").src = `assets/img/start-${colour ? id : "transparent"}.png`;
  const light = id === "frost";
  const set = (k, v) => (v ? root.style.setProperty(k, v) : root.style.removeProperty(k));
  set("--f-bg", colour); set("--bar-fx", colour && "none");
  set("--f-ink", light && "#111113"); set("--f-mute", light && "rgb(17 17 19 / .72)"); set("--f-tile", light && "rgb(0 0 0 / .1)");
  $(".chosen").textContent = name;
  sync(); lens(); water?.ring();
}

function edge(to) {
  if (to === me.edge) return;
  me.edge = to; sync();
  [$("#way").textContent, $("#place").textContent] = { bottom: ["down", "at the bottom"], top: ["up", "at the top"], left: ["left", "on the left"], right: ["right", "on the right"] }[to];
  root.dataset.edge = to; // at once: a click is answered on the next frame
  if (!calm.matches) bar.animate({ opacity: [0, 1] }, 120);
  land();
}

function size(to) {
  me.size = to;
  root.style.setProperty("--k", SIZES.find((s) => s[0] === to)[2] / 58);
  sync(); water?.ring(.6);
}

function sync() {
  for (const [group, v] of [["finish", me.finish], ["shop-finish", me.finish], ["edge", me.edge], ["shop-edge", me.edge], ["shop-size", me.size]]) $(`input[name="${group}"][value="${v}"]`).checked = true;
  $('[data-out="finish"]').value = FINISHES.find((f) => f[0] === me.finish)[1];
  $('[data-out="edge"]').value = EDGES.find((e) => e[0] === me.edge)[1];
  $('[data-out="size"]').value = SIZES.find((s) => s[0] === me.size)[1];
}

document.addEventListener("change", ({ target: { name, value } }) => {
  if (/finish$/.test(name)) finish(value);
  else if (/edge$/.test(name)) edge(value);
  else if (name === "shop-size") size(value);
  else if (name === "song") song(value);
});

/* ---- The bar ---- */

const bar = $("#bar");
const clock = $(".clock");
function tick() {
  const now = new Date();
  $("b", clock).textContent = now.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  $("small", clock).textContent = now.toLocaleDateString([], { day: "2-digit", month: "2-digit", year: "numeric" });
  setTimeout(tick, 60_000 - (now % 60_000));
}
tick();

/* Icons grow under the pointer and their neighbours make room, with the app's own proportions. */
const strip = $(".apps", bar);
const icons = $$(".app", strip);
const grow = (d) => (d < 1 ? 1.34 - .44 * d : d < 2 ? .9 + .06 * (d - 1) : Math.min(1, .96 + .04 * (d - 2)));
strip.addEventListener("pointermove", (e) => {
  if (e.pointerType !== "mouse" || phone || calm.matches) return;
  const side = me.edge === "left" || me.edge === "right";
  const sizes = icons.map((i) => { const r = i.parentElement.getBoundingClientRect(); return r.width ? grow(Math.abs(side ? e.clientY - r.top - r.height / 2 : e.clientX - r.left - r.width / 2) / r.width).toFixed(3) : 1; });
  icons.forEach((i, n) => i.style.setProperty("--m", sizes[n]));
});
strip.addEventListener("pointerleave", () => icons.forEach((i) => i.style.removeProperty("--m")));

const menu = $("#menu");
menu.addEventListener("beforetoggle", () => {
  const r = bar.getBoundingClientRect();
  menu.style.setProperty("--mx", `${Math.max(12, Math.min(r.left, innerWidth - 280))}px`);
  menu.style.setProperty("--my", `${Math.max(12, Math.min(r.top, innerHeight - 560))}px`);
});
menu.addEventListener("click", (e) => { if (e.target.closest("a")) menu.hidePopover?.(); });

/* Real glass bends what is behind its rim. Only Chromium can bend a backdrop, so the others keep the plain blur. */
const bends = navigator.userAgentData?.brands.some((b) => b.brand === "Chromium") && !phone && (navigator.hardwareConcurrency || 8) > 4;
const rims = {}; // drawn once per bar size
function lens() {
  $("#lens")?.closest("svg").remove();
  bar.style.removeProperty("--bar-fx");
  if (!bends || me.finish !== "liquid-glass" || root.dataset.mode || root.dataset.lite !== undefined) return; // with music the bar is all but opaque
  const w = bar.offsetWidth, h = bar.offsetHeight, map = rims[[w, h]] ??= bend(w, h);
  bar.insertAdjacentHTML("afterend", `<svg width="0" height="0" style="position:absolute" aria-hidden="true"><filter id="lens" x="0" y="0" width="${w}" height="${h}" filterUnits="userSpaceOnUse" primitiveUnits="userSpaceOnUse" color-interpolation-filters="sRGB"><feImage href="${map}" x="0" y="0" width="${w}" height="${h}" result="m"/><feDisplacementMap in="SourceGraphic" in2="m" scale="46" xChannelSelector="R" yChannelSelector="G"/></filter></svg>`);
  bar.style.setProperty("--bar-fx", "blur(1.5px) url(#lens) saturate(1.5) brightness(.9)");
}
function bend(w, h, r = 17, rim = 15) {
  const c = Object.assign(document.createElement("canvas"), { width: w, height: h }), g = c.getContext("2d", { willReadFrequently: true }), px = g.createImageData(w, h);
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) {
    const ax = Math.abs(x + .5 - w / 2) - w / 2 + r, ay = Math.abs(y + .5 - h / 2) - h / 2 + r, ox = Math.max(ax, 0), oy = Math.max(ay, 0), l = Math.hypot(ox, oy) || 1;
    const deep = r - (l > 1 || ox + oy ? Math.hypot(ox, oy) : 0) - Math.min(Math.max(ax, ay), 0), t = Math.max(0, 1 - deep / rim), push = (1 - Math.sqrt(1 - t * t)) * .5;
    const [nx, ny] = ox + oy > 0 ? [ox / l, oy / l] : ax > ay ? [1, 0] : [0, 1], i = (y * w + x) * 4;
    px.data.set([127.5 - 255 * push * nx * Math.sign(x + .5 - w / 2), 127.5 - 255 * push * ny * Math.sign(y + .5 - h / 2), 128, 255], i);
  }
  g.putImageData(px, 0, 0);
  return c.toDataURL();
}

/* The song tile and the side edges change its shape. It is plain meanwhile, and the glass is cut again once it has settled. */
let cut;
new ResizeObserver(() => { root.dataset.cut = ""; clearTimeout(cut); cut = setTimeout(() => { delete root.dataset.cut; lens(); }, 200); }).observe(bar);

/* ---- What the page does as it goes by ---- */

const seen = (els, fn, opt) => { const o = new IntersectionObserver((l) => l.forEach((e) => fn(e.target, e.isIntersecting)), opt); els.forEach((e) => o.observe(e)); };

/* Films run while they are on screen, and never for someone who asked for calm. */
const still = calm.matches || navigator.connection?.saveData;
function watch(video) {
  if (still) { video.controls = true; return; }
  seen([video], (v, on) => { if (on) { if (!v.done) v.play().catch((e) => { v.controls ||= e.name === "NotAllowedError"; }); } else v.pause(); }, { threshold: .3 });
}
$$("video[data-play]").forEach(watch);
/* Their still pictures load one screen ahead, so the first screen has the connection to itself. */
const ahead = new IntersectionObserver((l) => l.forEach((e) => { if (e.isIntersecting) { e.target.poster = e.target.dataset.poster; ahead.unobserve(e.target); } }), { rootMargin: "100% 50%" });
$$("video[data-poster]").forEach((v) => ahead.observe(v));

const film = $(".film video"), again = $(".replay");
film.addEventListener("ended", () => { film.done = true; again.hidden = false; });
again.addEventListener("click", () => { film.done = false; again.hidden = true; film.currentTime = 0; film.play(); });

/* The song: the room, the player and the bar change together; the words follow the player's film. */
const SONGS = {
  1: ["Low Tide", "The water learns your name", "and says it to the shore", "I count the lights from here"],
  2: ["Slow Burn", "Keep the window open", "let the evening in", "Everything is glowing"],
  3: ["First Light", "Morning on the rooftops", "gold on every wire", "Nobody is speaking"],
};
const disc = $("#disc"), tile = $(".song", bar);
function song(n) {
  $("#music").dataset.song = root.dataset.song = n;
  const v = Object.assign(document.createElement("video"), { muted: true, loop: true, playsInline: true, preload: "none", poster: `assets/img/player-${n}.avif`, src: `assets/video/player-${n}.mp4`, width: 1020, height: 624 });
  v.setAttribute("aria-label", `The Lucent player with ${SONGS[n][0]} and its lyrics`);
  const word = () => {
    const line = SONGS[n][v.currentTime < 2 ? 1 : v.currentTime < 5.4 ? 2 : 3], now = $("span", tile);
    if (now.textContent !== line) { now.textContent = line; water?.ring(.7); } // every new line sends a gleam across the stone
  };
  v.addEventListener("timeupdate", word);
  $("img", tile).src = `assets/img/cover-${n}.jpg`;
  $("b", tile).textContent = SONGS[n][0];
  word(); disc.replaceChildren(v); watch(v);
}
song("1");

seen([$("#music")], (_, on) => { if (on) root.dataset.mode = "music"; else delete root.dataset.mode; }, { rootMargin: "-55% 0px -40% 0px" });
seen([$("#games")], (_, on) => { if (root.toggleAttribute("data-gone", on)) water?.leave(); else if (water?.away) setTimeout(land, 200); }, { rootMargin: "-45% 0px -45% 0px" });
seen([$("#order")], (_, on) => { if (on) root.dataset.over = "light"; else delete root.dataset.over; }, { rootMargin: "-94% 0px 0px 0px" });

/* Words and rows below the first screen arrive as they scroll in, one after the other when several do at once.
   Films and pictures do not: fading something that large makes the browser stop to prepare it. */
if (!calm.matches) {
  const come = new IntersectionObserver((l) => l.filter((e) => e.isIntersecting).forEach(({ target }, n) => {
    target.style.setProperty("--n", n); target.classList.replace("wait", "come"); come.unobserve(target);
  }), { rootMargin: "0px 0px -8% 0px" });
  for (const e of $$("section:not(.hero) :is(h2, .lead, .covers, .figures > div, .table > div, .links li, details)"))
    if (e.getBoundingClientRect().top > innerHeight) { e.classList.add("wait"); come.observe(e); }
}

/* The notch's film holds four moments: a button jumps to its own, and the one playing is marked. */
const notch = $("#notch-film"), moments = $$("[data-at]");
const moment = (now) => moments.forEach((b) => b.setAttribute("aria-pressed", b === now));
moments.forEach((b) => b.addEventListener("click", () => {
  const go = () => { notch.currentTime = b.dataset.at; };
  moment(b);
  if (notch.readyState) go(); else { notch.addEventListener("loadedmetadata", go, { once: true }); notch.preload = "auto"; }
  if (!still) notch.play().catch(() => {});
}));
notch.addEventListener("timeupdate", () => { if (!notch.seeking) moment(moments.filter((b) => b.dataset.at - .5 <= notch.currentTime).pop()); });

/* ---- Taking it home ---- */

const toast = $("#toast");
let hush;
function say(text, ms = 3200) { toast.textContent = text; toast.classList.add("on"); clearTimeout(hush); hush = setTimeout(() => toast.classList.remove("on"), ms); }

async function send() {
  const url = location.href.split("#")[0];
  /* Browsers inside other apps may refuse one, or both. */
  try { if (navigator.share) return await navigator.share({ title: "Lucent Obsidian", text: "Lucent Obsidian for my PC", url }); } catch (e) { if (e.name === "AbortError") return; }
  try { await navigator.clipboard.writeText(url); say("Link copied. Open it on your PC."); } catch { say(url, 9000); }
}
$$("[data-send]").forEach((b) => b.addEventListener("click", send));

const gets = $$("[data-download]");
if (phone) {
  for (const a of gets) {
    a.addEventListener("click", (e) => { e.preventDefault(); send(); });
    if (a.classList.contains("cta")) a.textContent = "Send to my PC"; else { $("b", a).textContent = "Get it"; $("small", a).textContent = "for your PC"; }
  }
} else {
  /* The newest installer is looked up only when someone reaches for the button; until then the link opens the release page. */
  let asked;
  const ask = () => (asked ??= fetch(`https://api.github.com/repos/${REPO}/releases/latest`).then((r) => r.json()).then((r) => {
    const exe = r.assets.find((a) => a.name.endsWith("-setup.exe"));
    if (!exe?.browser_download_url.startsWith(`https://github.com/${REPO}/`)) return;
    gets.forEach((a) => { a.href = exe.browser_download_url; });
    $("[data-release]").textContent = `Version ${r.tag_name.replace(/^v/, "")}, ${(exe.size / 1e6).toFixed(1)} MB, Windows 10 and 11`;
  }).catch(() => {}));
  gets.forEach((a) => ["pointerenter", "focus"].forEach((t) => a.addEventListener(t, ask, { once: true })));
  gets.forEach((a) => a.addEventListener("click", () => say("If Windows shows a blue warning, choose More info, then Run anyway.", 9000)));
}

/* The same file the app writes from "Save or share your bar", holding only the three choices. */
function setup() {
  return JSON.stringify({ schema_version: 2, exported_at: new Date().toISOString(), app_version: "website", settings: { schema: 11, theme: me.finish, position: me.edge, size: me.size } }, null, 2);
}
$("#save").addEventListener("click", () => {
  const a = Object.assign(document.createElement("a"), { href: URL.createObjectURL(new Blob([setup()], { type: "application/json" })), download: "lucent-bar.json" });
  a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 1000);
  say("Saved as lucent-bar.json");
});
$("#shop").addEventListener("submit", (e) => e.preventDefault());

if (PATREON) {
  const a = Object.assign(document.createElement("a"), { className: "cta", href: PATREON, rel: "noopener", textContent: "Join on Patreon" });
  $("[data-patreon]").replaceWith(a);
  $("#bar .patreon").href = PATREON;
}

/* A PC that cannot keep up loses the glass, not the page: the middle frame of the first second decides. */
if (matchMedia("(prefers-reduced-transparency: reduce)").matches) root.dataset.lite = "";
root.dataset.edge = "bottom";
finish(me.finish);
size(me.size);
if (!water) setTimeout(() => {
  const gaps = []; let last;
  requestAnimationFrame(function f(t) {
    if (last) gaps.push(t - last); last = t;
    if (gaps.length < 50) return requestAnimationFrame(f);
    if (document.visibilityState === "visible" && gaps.sort((a, b) => a - b)[25] > 26) { root.dataset.lite = ""; lens(); }
  });
}, 2500);
