//! Pictures of the real interface, drawn by the real renderer in a hidden window: nothing shows on screen and no
//! setting is touched. `LUCENT_SHOTS=<folder> cargo test -p lucent-app shots -- --ignored --nocapture`.

use lucent_render::{Frost, GlassDraw, GlassRenderer, Gpu, Hover, Look, Rgba, frost_preset};
use serde_json::json;
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP};
use windows::core::w;

use super::*;
use crate::dock::{Dock, PAD};
use crate::ui::icons::{Layers, Pictures};
use crate::ui::paint::Painter;
use crate::ui::theme::Theme;
use crate::widgets::{CxParts, Span};

const SCALE: f32 = 2.0;

struct Stage {
    hwnd: HWND,
    renderer: Option<GlassRenderer>,
}

impl Stage {
    fn new(w: f32, h: f32) -> Stage {
        let (w, h) = ((w * SCALE) as u32, (h * SCALE) as u32);
        let hwnd = unsafe { CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!(""), WS_POPUP, 0, 0, w as i32, h as i32, None, None, None, None) }.unwrap();
        let instance = lucent_render::instance();
        let surface = lucent_render::surface_of(&instance, hwnd.0 as isize).unwrap();
        let gpu = Gpu::new(&instance, &surface, None).unwrap();
        Stage { hwnd, renderer: Some(GlassRenderer::new(&gpu, surface, w, h, "en").unwrap()) }
    }

    fn r(&mut self) -> &mut GlassRenderer {
        self.renderer.as_mut().unwrap()
    }

    /// Over a mid-grey desktop.
    fn save(&mut self, name: &str, glass: &GlassDraw, quads: &[Quad], texts: &[lucent_render::TextDraw]) {
        self.save_layers(name, glass, quads, texts, (quads.len(), texts.len()));
    }

    fn save_layers(&mut self, name: &str, glass: &GlassDraw, quads: &[Quad], texts: &[lucent_render::TextDraw], over: (usize, usize)) {
        let (w, h, px) = self.r().snapshot(glass, &[], quads, texts, over).unwrap();
        let rgb: Vec<u8> = px.chunks_exact(4).flat_map(|p| [0, 1, 2].map(|i| (f32::from(p[i]) + 96.0 * (1.0 - f32::from(p[3]) / 255.0)).min(255.0) as u8)).collect();
        let to = std::path::Path::new(&std::env::var("LUCENT_SHOTS").expect("LUCENT_SHOTS")).join(format!("{name}.png"));
        image::RgbImage::from_raw(w, h, rgb).unwrap().save(to).unwrap();
    }

    /// Over the desktop picture (BGRA, the size of the stage) the glass refracts, menu layer apart.
    /// Written by a thread of its own: a debug build takes a second or two per picture.
    fn save_over(&mut self, name: &str, back: &std::sync::Arc<Vec<u8>>, glass: &GlassDraw, cards: &[GlassDraw], f: &crate::dock::Frame) -> std::thread::JoinHandle<()> {
        let (w, h, px) = self.r().snapshot(glass, cards, &f.quads, &f.texts, f.over).unwrap();
        let (back, to) = (back.clone(), std::path::Path::new(&std::env::var("LUCENT_SHOTS").expect("LUCENT_SHOTS")).join(format!("{name}.png")));
        std::thread::spawn(move || {
            let rgb: Vec<u8> = px.as_chunks::<4>().0.iter().zip(back.as_chunks::<4>().0).flat_map(|(p, b)| [0, 1, 2].map(|i| (u32::from(p[i]) + u32::from(b[2 - i]) * (255 - u32::from(p[3])) / 255).min(255) as u8)).collect();
            image::RgbImage::from_raw(w, h, rgb).unwrap().save(to).unwrap();
        })
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        self.renderer = None;
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

fn load(keys: Vec<String>, layers: &mut Layers, r: &mut GlassRenderer) {
    for key in keys {
        let mips = if let Some((side, src)) = key.strip_prefix(crate::ui::wallpaper::THUMB).and_then(|k| k.split_once('|')) {
            // Each picture is read once for every page (a debug build takes a second per 4K file).
            static SEEN: std::sync::Mutex<Option<HashMap<String, Option<[Vec<Vec<u8>>; 2]>>>> = std::sync::Mutex::new(None);
            let mut seen = SEEN.lock().unwrap();
            seen.get_or_insert_default().entry(src.into()).or_insert_with(|| crate::ui::wallpaper::thumb(src)).as_ref().map(|h| h[usize::from(side == "1")].clone())
        } else {
            let (style, of) = crate::ui::iconpack::split(&key).map_or((None, key.as_str()), |(s, of)| (Some(s), of));
            crate::read_icon(style, of)
        };
        if let Some(m) = mips {
            let layer = layers.assign(&key);
            r.set_icon(layer, &m);
        }
    }
}

fn look(t: &Theme, frost: Frost, radius: f32, pad: f32, shift: f32) -> Look {
    Look {
        frost: Frost { pure: 1.0, ..frost },
        radius,
        pad,
        dpr: SCALE,
        lum: 0.0,
        body: [t.surface[0], t.surface[1], t.surface[2]],
        body_end: t.surface_end.map(|c: Rgba| [c[0], c[1], c[2]]),
        body_shift: shift,
        bulge: 0.0,
        edge_dir: 1.0,
        ambient: [[1.0; 3]; 3],
        ambient_mix: 0.0,
        tint_fill: 0.0,
        opacity: 1.0,
        hollow: false,
        blob: [0.0; 4],
        blob_ext: 0.0,
        reach: 0.0,
        join: None,
    }
}

fn trends() -> serde_json::Value {
    json!([{ "title": "pleine lune noël", "searches": 20000 }, { "title": "france - maroc", "searches": 10000 }, { "title": "météo neige", "searches": 5000 },
        { "title": "horaires supermarché 24 décembre", "searches": 2000 }, { "title": "film de noël", "searches": 1000 }, { "title": "résultat loto", "searches": 200 }])
}

#[test]
#[ignore = "needs a GPU and LUCENT_SHOTS"]
fn shots_of_the_bar() {
    let apps = lucent_core::win32::apps_enum::list_apps();
    let looks = [
        ("black", "original", false), ("black", "bar", true), ("custom/#5B1A2E/#D98A4B", "original", false), ("custom/#5B1A2E/#D98A4B", "bar", false),
        ("custom/#0E2A3C/#3C8C86", "glyph", true), ("custom/#EBD9C2/#D9A58C", "tint", false), ("custom/#EBD9C2", "shape", false), ("beige", "accent", false),
    ];
    for (i, (theme_id, pack, legacy)) in looks.into_iter().enumerate() {
        let mut s = Settings::default();
        (s.theme, s.icon_pack, s.legacy_mode, s.size, s.start_button_width) = (theme_id.into(), pack.into(), legacy, "medium".into(), 1.0);
        s.apps_max = 0;
        let mut d = Dock::new(s, Lang::Fr);
        let h = d.window_height();
        d.set_window(1500.0, h);
        d.set_layout([("trends", Span::Two), ("apps", Span::Auto), ("clock", Span::Two), ("volume", Span::One)].map(|(id, span)| Item { instance: id.into(), widget: id.into(), span }).to_vec());
        let mut keys = d.set_apps(apps.clone());
        d.widgets.data.apply("trends", trends());
        let mut stage = Stage::new(1500.0, h);
        stage.r().upload(32, 16, &[60, 60, 60, 255].repeat(32 * 16));
        let mut frame = d.frame(1.0 / 60.0, stage.r().text(), SCALE);
        for _ in 0..90 {
            keys.append(&mut frame.load_icons);
            load(std::mem::take(&mut keys), &mut d.icons, stage.r());
            frame = d.frame(1.0 / 30.0, stage.r().text(), SCALE);
        }
        let p = frame.pill;
        let glass = GlassDraw {
            look: look(&d.theme, frost_preset(&d.theme.id, 0.2), d.radius(), PAD, d.colour_shift()),
            hover: Hover::default(),
            viewport: [(p[0] - PAD) * SCALE, (p[1] - PAD) * SCALE, (p[2] + 2.0 * PAD) * SCALE, (p[3] + 2.0 * PAD) * SCALE],
            inner: [0.0, 0.0, 32.0, 16.0],
        };
        stage.save(&format!("bar-{i}"), &glass, &frame.quads, &frame.texts);
    }
}

#[test]
#[ignore = "needs a GPU and LUCENT_SHOTS"]
fn shots_of_settings() {
    let mut data = Data::default();
    for (name, tab, lang, scroll) in [("wallpaper", Tab::Wallpaper, Lang::Fr, 0.0), ("wallpaper-2", Tab::Wallpaper, Lang::En, 460.0), ("look", Tab::Appearance, Lang::Fr, 0.0), ("look-2", Tab::Appearance, Lang::Fr, 520.0), ("look-3", Tab::Appearance, Lang::En, 1040.0), ("look-ar", Tab::Appearance, Lang::Ar, 0.0), ("sections", Tab::Appearance, Lang::En, 520.0), ("sections-ar", Tab::General, Lang::Ar, 0.0), ("dictation", Tab::AiChat, Lang::Fr, 9000.0), ("dictation-api", Tab::AiChat, Lang::De, 9000.0)] {
        let mut s = Settings::default();
        (s.theme, s.icon_pack) = ("custom/#5B1A2E/#D98A4B".into(), "bar".into());
        s.dictation.enabled = name.starts_with("dictation");
        s.dictation.source = if name.ends_with("api") { "api" } else { "local" }.into();
        let dark = theme::theme("obsidian", &s.accent);
        let size = theme::size("medium");
        let mut stage = Stage::new(W + 2.0 * PAD, H + 2.0 * PAD);
        stage.r().upload(32, 16, &[30, 30, 30, 255].repeat(32 * 16));
        let (mut icons, pictures) = (Layers::default(), Pictures::default());
        let mut st = State::new(tab, Vec::new(), 0);
        let mut input = crate::widgets::ui::Input::default();
        let mut p = Painter::new(SCALE, (W + 2.0 * PAD, H + 2.0 * PAD));
        for n in 0..12 {
            // The pointer on the dashes beside the page: their list is open.
            if name.starts_with("sections") {
                input.cursor = (PAD + if lang.is_rtl() { W - SIDE + 3.0 } else { SIDE - 3.0 }, PAD + 80.0);
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            icons.set_pack(crate::ui::iconpack::prefix(&s.icon_pack, &dark));
            p = Painter::new(SCALE, (W + 2.0 * PAD, H + 2.0 * PAD));
            let (mut acts, mut pending) = (Vec::new(), Pending::default());
            let keys = {
                let parts = CxParts { settings: &s, theme: &dark, size: &size, lang, now: chrono::Local::now(), card_radius: RADIUS - 8.0, icons: &icons, pictures: &pictures };
                let cx = parts.cx(&data, "panel");
                let mut ui = Ui::new(&mut p, stage.r().text(), &mut input, &mut acts, &cx, 1.0);
                if n == 1 {
                    let id = ui.id(PANE);
                    ui.input.scroll.insert(id, scroll);
                }
                let mut edited = s.clone();
                st.paint(&mut ui, [PAD, PAD, W, H], &mut edited, &data, &mut pending, lang);
                std::mem::take(&mut ui.icons)
            };
            input.end_frame();
            if n == 0 && tab == Tab::Wallpaper {
                let mut walls = crate::widgets::act::wallpapers();
                walls["before"] = true.into();
                data.apply("wallpapers", walls);
            }
            let keys = keys.iter().filter_map(|k| icons.ask(k)).collect();
            load(keys, &mut icons, stage.r());
        }
        let glass = GlassDraw {
            look: look(&dark, frost_preset("obsidian", 0.2), RADIUS, PAD, 0.0),
            hover: Hover::default(),
            viewport: [0.0, 0.0, (W + 2.0 * PAD) * SCALE, (H + 2.0 * PAD) * SCALE],
            inner: [0.0, 0.0, 32.0, 16.0],
        };
        stage.save_layers(&format!("settings-{name}"), &glass, &p.quads, &p.texts, p.over.unwrap_or((p.quads.len(), p.texts.len())));
    }
}

/// A colourful desktop, BGRA: soft colour fields with thin light lines, so refraction and blur show.
fn desktop(w: u32, h: u32) -> Vec<u8> {
    let field = |x: f32, y: f32, cx: f32, cy: f32, r: f32| (-((x - cx).powi(2) + (y - cy).powi(2)) / (r * r)).exp();
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x as f32 / w as f32 * 3.0, y as f32 / h as f32, x, y)))
        .flat_map(|(u, v, x, y)| {
            let (a, b, c) = (field(u, v, 0.5, 0.9, 0.7), field(u, v, 1.6, 0.6, 0.6), field(u, v, 2.6, 1.0, 0.7));
            let line = if (x + 2 * y) % 190 < 3 { 60.0 } else { 0.0 };
            let of = |k: [f32; 3]| (18.0 + 190.0 * (k[0] * a + k[1] * b + k[2] * c) + line).min(255.0) as u8;
            [of([0.9, 0.3, 0.1]), of([0.35, 0.2, 0.7]), of([0.1, 0.85, 0.5]), 255]
        })
        .collect()
}

/// A page of text lines, light on dark or dark on light, with two colour blocks: what a menu usually opens over.
fn page(w: u32, h: u32, light: bool) -> Vec<u8> {
    let (paper, ink) = if light { ([250, 250, 250], [40, 40, 46]) } else { ([24, 24, 27], [205, 205, 212]) };
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let (line, word) = (y / 44, x / 14);
            let written = y % 44 < 16 && x % 14 < 10 && (word * 7 + line * 13) % 9 > 1 && word < 30 + (line * 37) % 60;
            let [r, g, b] = match (x * 10 / w, y * 10 / h) {
                (1..=3, 6..=7) => [226, 74, 58],
                (6..=8, 2..=3) => [52, 120, 246],
                _ if written => ink,
                _ => paper,
            };
            [b, g, r, 255]
        })
        .collect()
}

/// The Start menu over a light page, a dark one and a colourful desktop, in the glass themes and two solid ones.
#[test]
#[ignore = "needs a GPU and LUCENT_SHOTS"]
fn shots_of_the_start_menu() {
    let (w, h) = (660.0, 730.0);
    let (bw, bh) = ((w * SCALE) as u32, (h * SCALE) as u32);
    let backs = [("light", 0.85, page(bw, bh, true)), ("dark", 0.15, page(bw, bh, false)), ("colour", 0.35, desktop(bw, bh))].map(|(n, lum, b)| (n, lum, std::sync::Arc::new(b)));
    let sys = |exe: &str| format!(r"C:\Windows\System32\{exe}.exe");
    let pins: Vec<_> = ["notepad", "mspaint", "calc", "charmap", "cmd", "taskmgr", "msinfo32", "mmc", "cleanmgr", "dxdiag", "magnify", "osk", "perfmon", "resmon"]
        .map(|n| json!({ "name": n, "path": sys(n), "iconKey": sys(n) }))
        .into();
    let mut stage = Stage::new(w, h);
    let mut writers = Vec::new();
    for theme in ["liquid-glass", "matte-glass", "transparent", "obsidian", "frost"] {
        let mut s = Settings::default();
        (s.theme, s.size, s.apps_max) = (theme.into(), "medium".into(), 0);
        let mut d = Dock::new(s, Lang::Fr);
        d.set_window(w, h);
        d.set_layout([("clock", Span::One), ("volume", Span::One)].map(|(id, span)| Item { instance: id.into(), widget: id.into(), span }).to_vec());
        d.widgets.data.apply("dock:pins", json!(pins));
        let live = d.theme.body == crate::ui::theme::Body::Live;
        let mut keys = Vec::new();
        d.toggle_start();
        for (name, lum, back) in &backs {
            stage.r().upload(bw, bh, back);
            d.widgets.glass = crate::widgets::ui::CardGlass { shown: f32::from(u8::from(live)), smoke: crate::card_smoke(*lum, true), painted: live };
            let mut f = d.frame(1.0 / 60.0, stage.r().text(), SCALE);
            for _ in 0..40 {
                keys.append(&mut f.load_icons);
                load(std::mem::take(&mut keys), &mut d.icons, stage.r());
                f = d.frame(1.0 / 30.0, stage.r().text(), SCALE);
                // The grid's cells glide by the clock.
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            let mut l = look(&d.theme, frost_preset(theme, 0.2), d.radius(), PAD, 0.0);
            (l.lum, l.hollow) = (*lum, theme == "transparent");
            if live {
                l.frost.pure = 0.0;
            }
            let at = |r: [f32; 4], look| GlassDraw { look, hover: Hover::default(), viewport: [(r[0] - PAD) * SCALE, (r[1] - PAD) * SCALE, (r[2] + 2.0 * PAD) * SCALE, (r[3] + 2.0 * PAD) * SCALE], inner: r.map(|v| v * SCALE) };
            let menu = d.theme.menu;
            let mut deep = Look { frost: crate::card_frost(theme, 0.2, *lum, true), body: [menu[0], menu[1], menu[2]], ..l };
            deep.frost.pure = d.widgets.glass.fill(menu[3].max(0.94));
            let cards: Vec<GlassDraw> = f.cards.iter().filter(|_| live).map(|c| at(c.rect, Look { opacity: c.alpha, radius: c.radius, ..deep })).collect();
            writers.push(stage.save_over(&format!("start-{theme}-{name}"), back, &at(f.pill, l), &cards, &f));
        }
    }
    writers.into_iter().for_each(|w| w.join().unwrap());
}

/// The live glass bar over a colourful desktop: `cargo test --release -p lucent-app shots_of_the_motion -- --ignored`.
#[test]
#[ignore = "needs a GPU and LUCENT_SHOTS"]
fn shots_of_the_motion() {
    let mut s = Settings::default();
    (s.theme, s.size, s.apps_max, s.icon_magnify) = ("liquid-glass".into(), "60".into(), 0, true);
    let mut d = Dock::new(s, Lang::Fr);
    let (w, h) = (1300.0, 700.0);
    d.set_window(w, h);
    d.set_layout([("apps", Span::Auto), ("volume", Span::One), ("clock", Span::One), ("hidden-tray", Span::Auto)].map(|(id, span)| Item { instance: id.into(), widget: id.into(), span }).to_vec());
    let mut keys = d.set_apps(lucent_core::win32::apps_enum::list_apps());
    let mut stage = Stage::new(w, h);
    let (bw, bh) = ((w * SCALE) as u32, (h * SCALE) as u32);
    let back = std::sync::Arc::new(desktop(bw, bh));
    stage.r().upload(bw, bh, &back);
    let writers = std::cell::RefCell::new(Vec::new());
    let mut frame = d.frame(1.0 / 60.0, stage.r().text(), SCALE);
    for _ in 0..60 {
        keys.append(&mut frame.load_icons);
        load(std::mem::take(&mut keys), &mut d.icons, stage.r());
        frame = d.frame(1.0 / 30.0, stage.r().text(), SCALE);
    }
    d.widgets.glass = crate::widgets::ui::CardGlass { shown: 1.0, smoke: 0.6, painted: true };
    let shot = |stage: &mut Stage, d: &Dock, f: &crate::dock::Frame, name: &str| {
        let mut l = look(&d.theme, frost_preset(&d.theme.id, 0.2), d.radius(), PAD, 0.0);
        (l.frost.pure, l.bulge, l.lum) = (0.0, 1.0, 0.35);
        let p = f.pill;
        let at = |r: [f32; 4], look, hover| GlassDraw { look, hover, viewport: [(r[0] - PAD) * SCALE, (r[1] - PAD) * SCALE, (r[2] + 2.0 * PAD) * SCALE, (r[3] + 2.0 * PAD) * SCALE], inner: r.map(|v| v * SCALE) };
        let mut glass = at(p, l, f.hover);
        // As main.rs draws them.
        let (menu, mut deep) = (d.theme.menu, Look { frost: frost_preset(&d.theme.id, 0.62), bulge: 0.0, body: [d.theme.menu[0], d.theme.menu[1], d.theme.menu[2]], ..l });
        deep.frost.pure = d.widgets.glass.fill(menu[3].max(0.94));
        let mut cards: Vec<GlassDraw> = f.cards.iter().map(|c| at(c.rect, Look { opacity: c.alpha, radius: c.radius, ..deep }, Hover::default())).collect();
        if let Some((c, card)) = f.cards.iter().zip(&mut cards).find(|(c, _)| c.neck.1 > 0.0) {
            lucent_render::join(&mut glass, card, c.neck.0.map(|v| v * SCALE), c.neck.1 * SCALE);
        }
        let mut writers = writers.borrow_mut();
        writers.push(stage.save_over(name, &back, &glass, &cards, f));
        if writers.len() >= 7 {
            writers.remove(0).join().unwrap();
        }
    };
    shot(&mut stage, &d, &frame, "icons-rest");
    let apps: Vec<[f32; 4]> = d.window_icons().into_iter().map(|(_, r)| r).collect();
    let r = apps[apps.len() / 2];
    d.pointer_move((r[0] + r[2] / 2.0, r[1] + r[3] / 2.0));
    for _ in 0..60 {
        frame = d.frame(1.0 / 120.0, stage.r().text(), SCALE);
    }
    shot(&mut stage, &d, &frame, "icons-hover");
    // 60 pictures a second: the clock's calendar out and back in, then the bar's own menu.
    let film = |stage: &mut Stage, d: &mut Dock, name: &str, n: usize, load_too: bool| {
        for i in 0..n {
            let mut f = d.frame(1.0 / 60.0, stage.r().text(), SCALE);
            if load_too {
                load(std::mem::take(&mut f.load_icons), &mut d.icons, stage.r());
            }
            if i % 2 == 0 {
                shot(stage, d, &f, &format!("{name}-{i:02}"));
            }
        }
    };
    d.pointer_move((10.0, 10.0));
    d.widgets.open_widget("clock");
    film(&mut stage, &mut d, "clock-open", 22, true);
    d.widgets.close();
    film(&mut stage, &mut d, "clock-close", 14, false);
    let p = (d.pill()[0] + 130.0, d.pill()[1] + 30.0);
    d.pointer_move(p);
    d.pointer_down(crate::dock::Button::Right, p, None);
    d.pointer_up(crate::dock::Button::Right, p, stage.r().text(), SCALE);
    film(&mut stage, &mut d, "menu-open", 22, true);
    d.dismiss();
    film(&mut stage, &mut d, "menu-close", 14, false);
    // The other edges: under a top bar, beside a side one.
    for position in ["top", "left", "right"] {
        d.settings.position = position.into();
        d.set_window(w, h);
        d.pointer_move((w / 2.0, h / 2.0));
        for _ in 0..40 {
            d.frame(1.0 / 30.0, stage.r().text(), SCALE);
        }
        d.widgets.open_widget("clock");
        film(&mut stage, &mut d, &format!("{position}-clock"), 24, true);
        d.widgets.close();
        for _ in 0..30 {
            d.frame(1.0 / 60.0, stage.r().text(), SCALE);
        }
        let r = d.window_icons()[1].1;
        let p = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        d.pointer_move(p);
        d.pointer_down(crate::dock::Button::Right, p, None);
        d.pointer_up(crate::dock::Button::Right, p, stage.r().text(), SCALE);
        film(&mut stage, &mut d, &format!("{position}-menu"), 24, true);
        d.dismiss();
    }
    writers.into_inner().into_iter().for_each(|w| w.join().unwrap());
}

/// The AI chat: a conversation, the list of them, one about to be deleted, one being renamed.
#[test]
#[ignore = "needs a GPU and LUCENT_SHOTS"]
fn shots_of_the_chat() {
    let click = |stage: &mut Stage, d: &mut Dock, p: (f32, f32)| {
        d.pointer_move(p);
        d.frame(1.0 / 60.0, stage.r().text(), SCALE);
        d.pointer_down(crate::dock::Button::Left, p, None);
        d.pointer_up(crate::dock::Button::Left, p, stage.r().text(), SCALE);
    };
    for (theme_id, lang) in [("black", Lang::Fr), ("beige", Lang::En), ("black", Lang::Ar)] {
        let mut s = Settings::default();
        (s.theme, s.size, s.apps_max) = (theme_id.into(), "medium".into(), 0);
        let mut d = Dock::new(s, lang);
        let (w, h) = (560.0, 620.0);
        d.set_window(w, h);
        d.set_layout([("ai-chat", Span::Two)].map(|(id, span)| Item { instance: id.into(), widget: id.into(), span }).to_vec());
        let now = chrono::Local::now().timestamp_millis();
        const HOUR: i64 = 3_600_000;
        let chats = json!([
            { "id": 3, "title": "Une recette avec du poulet et des citrons", "at": now }, { "id": 2, "title": "Translate my cover letter into English, keep it short and polite please", "at": now - 26 * HOUR },
            { "id": 1, "title": "Idées de noms pour mon chat", "at": now - 200 * HOUR },
        ]);
        let turns = json!([
            ["user", "Une recette avec du poulet et des citrons ?"],
            ["local:gemma3:4b", "Poulet rôti au citron :\n\n1. Coupez deux citrons en rondelles.\n2. Frottez le poulet avec de l'huile, du sel et du thym.\n3. Une heure au four à 190 °C, en arrosant deux fois."],
            ["user", "Et sans four ?"], ["claude", "À la cocotte : 45 minutes à feu doux."],
        ]);
        for (topic, v) in [("chat:ais", json!(["claude", "local:gemma3:4b"])), ("note:ai-chats", chats.to_string().into()), ("note:ai-chat:3", turns.to_string().into())] {
            d.widgets.data.apply(topic, v);
        }
        let mut stage = Stage::new(w, h);
        stage.r().upload(32, 16, &[60, 60, 60, 255].repeat(32 * 16));
        d.widgets.open_widget("ai-chat");
        let settle = |stage: &mut Stage, d: &mut Dock, name: &str| {
            let mut f = d.frame(1.0 / 60.0, stage.r().text(), SCALE);
            for _ in 0..60 {
                load(std::mem::take(&mut f.load_icons), &mut d.icons, stage.r());
                std::thread::sleep(std::time::Duration::from_millis(8));
                f = d.frame(1.0 / 30.0, stage.r().text(), SCALE);
            }
            let p = f.pill;
            let glass = GlassDraw { look: look(&d.theme, frost_preset(&d.theme.id, 0.2), d.radius(), PAD, 0.0), hover: Hover::default(), viewport: [(p[0] - PAD) * SCALE, (p[1] - PAD) * SCALE, (p[2] + 2.0 * PAD) * SCALE, (p[3] + 2.0 * PAD) * SCALE], inner: [0.0, 0.0, 32.0, 16.0] };
            stage.save(&format!("chat-{theme_id}-{lang:?}-{name}"), &glass, &f.quads, &f.texts);
            f
        };
        // The buttons drawn with this picture, top to bottom.
        let find = |f: &crate::dock::Frame, g: char| f.texts.iter().filter(|t| t.text == g.to_string()).map(|t| ((t.x + t.style.size / 2.0) / SCALE, (t.y + t.style.size / 2.0) / SCALE)).collect::<Vec<_>>();
        let f = settle(&mut stage, &mut d, "talk");
        let copies = find(&f, glyph::COPY);
        assert_eq!(copies.len(), 2, "one per reply");
        click(&mut stage, &mut d, copies[1]);
        click(&mut stage, &mut d, find(&f, glyph::HISTORY)[0]);
        let f = settle(&mut stage, &mut d, "list");
        click(&mut stage, &mut d, find(&f, glyph::DELETE)[1]);
        settle(&mut stage, &mut d, "delete");
        click(&mut stage, &mut d, find(&f, '\u{E70F}')[2]);
        settle(&mut stage, &mut d, "rename");
    }
}

/// What a frame costs while a menu comes out of the bar, the GPU's work included, at 100 % on a 2560 px screen:
/// `cargo test --release -p lucent-app cost_of_an_opening_menu -- --ignored --nocapture`.
#[test]
#[ignore = "needs a GPU"]
fn cost_of_an_opening_menu() {
    use crate::widgets::ui::Card;
    let (w, h) = (2560u32, 720u32);
    let mut stage = Stage::new(w as f32 / SCALE, h as f32 / SCALE);
    stage.r().upload(w, h, &desktop(w, h));
    let t = crate::ui::theme::theme("liquid-glass", "blue");
    let mut l = look(&t, frost_preset("liquid-glass", 0.2), 24.0, PAD, 0.0);
    (l.frost.pure, l.dpr) = (0.0, 1.0);
    let at = |r: [f32; 4], look| GlassDraw { look, hover: Hover::default(), viewport: [r[0] - PAD, r[1] - PAD, r[2] + 2.0 * PAD, r[3] + 2.0 * PAD], inner: r };
    let (bar, full) = ([600.0, 630.0, 1300.0, 60.0], [1500.0, 60.0, 360.0, 560.0]);
    // On screen (held to its rhythm), then off screen: there the copy back is the same for all, what differs is the GPU's.
    let mut time = |name: &str, card: &dyn Fn(usize) -> Option<Card>, joined: bool| {
        const N: usize = 720;
        let (cpu, mut on, mut off) = (cpu_ms(false), Vec::new(), Vec::new());
        for i in 0..N + 144 {
            let mut glass = at(bar, l);
            let mut cards = Vec::new();
            if let Some(c) = card(i) {
                let mut deep = Look { radius: c.radius, ..l };
                (deep.frost, deep.frost.pure) = (frost_preset("liquid-glass", 0.62), 0.6);
                let mut g = at(c.rect, deep);
                if joined {
                    lucent_render::join(&mut glass, &mut g, c.neck.0, c.neck.1);
                }
                cards.push(g);
            }
            let start = Instant::now();
            if i < N {
                stage.r().render(&glass, &cards, &[], &[], (0, 0));
                stage.r().finish();
                on.push(start.elapsed().as_secs_f64() * 1e3);
            } else {
                stage.r().snapshot(&glass, &cards, &[], &[], (0, 0)).unwrap();
                off.push(start.elapsed().as_secs_f64() * 1e3);
            }
        }
        on.sort_by(f64::total_cmp);
        off.sort_by(f64::total_cmp);
        println!("{name:30} {:.2} ms CPU; on screen median {:.2}, 90 % {:.2}, worst {:.2} ms, {} of {N} late; off screen median {:.2}, best {:.2} ms", (cpu_ms(false) - cpu) / (N + 144) as f64, on[N / 2], on[N * 9 / 10], on[N - 1], on.iter().filter(|t| **t > 6.0).count(), off[72], off[0]);
    };
    let button = [1650.0, 636.0, 80.0, 48.0];
    time("the bar alone", &|_| None, false);
    time("an open menu", &|_| Some(Card::still(full, 1.0)), false);
    time("a menu growing, not joined", &|i| Some(Card::grown(button, full, (i % 72) as f32 / 72.0)), false);
    time("a menu coming out", &|i| Some(Card::grown(button, full, (i % 72) as f32 / 72.0)), true);
}

/// CPU this thread, or the whole process (the graphics driver's threads too), has used, ms. Counted in cycles:
/// `GetThreadTimes` moves in steps of 15.6 ms, far too coarse for a wave frame.
fn cpu_ms(process: bool) -> f64 {
    use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
        fn QueryProcessCycleTime(process: HANDLE, cycles: *mut u64) -> i32;
    }
    fn cycles(process: bool) -> u64 {
        let mut n = 0;
        let ok = unsafe { if process { QueryProcessCycleTime(GetCurrentProcess(), &mut n) } else { QueryThreadCycleTime(GetCurrentThread(), &mut n) } };
        assert!(ok != 0);
        n
    }
    // How many a millisecond of work counts: one spin, the first time.
    static PER_MS: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    let per_ms = PER_MS.get_or_init(|| {
        let (from, start) = (cycles(false), Instant::now());
        while start.elapsed().as_millis() < 200 {
            std::hint::spin_loop();
        }
        (cycles(false) - from) as f64 / (start.elapsed().as_secs_f64() * 1e3)
    });
    cycles(process) as f64 / per_ms
}

/// What one refresh of the glass costs over a moving wallpaper, part by part:
/// `cargo test --release -p lucent-app cost_of_a_refresh -- --ignored --nocapture`.
#[test]
#[ignore = "needs a GPU"]
fn cost_of_a_refresh() {
    let mut s = Settings::default();
    (s.theme, s.size, s.apps_max) = ("liquid-glass".into(), "60".into(), 0);
    let mut d = Dock::new(s, Lang::Fr);
    let h = d.window_height();
    d.set_window(1920.0, h);
    d.set_layout([("apps", Span::Auto), ("volume", Span::One), ("clock", Span::One), ("ai-chat", Span::Two), ("hidden-tray", Span::Auto)].map(|(id, span)| Item { instance: id.into(), widget: id.into(), span }).to_vec());
    let mut keys = d.set_apps(lucent_core::win32::apps_enum::list_apps());
    let mut stage = Stage::new(1920.0 / SCALE, h / SCALE);
    let (w, hh) = (1100u32, 200u32);
    let mut back: Vec<u8> = (0..w * hh * 4).map(|i| (i * 7 % 251) as u8).collect();
    stage.r().upload(w, hh, &back);
    let mut frame = d.frame(1.0 / 60.0, stage.r().text(), 1.0);
    for _ in 0..60 {
        keys.append(&mut frame.load_icons);
        load(std::mem::take(&mut keys), &mut d.icons, stage.r());
        frame = d.frame(1.0 / 30.0, stage.r().text(), 1.0);
    }
    let p = frame.pill;
    let mut glass = GlassDraw { look: look(&d.theme, frost_preset(&d.theme.id, 0.2), d.radius(), PAD, 0.0), hover: Hover::default(), viewport: [p[0] - PAD, p[1] - PAD, p[2] + 2.0 * PAD, p[3] + 2.0 * PAD], inner: [64.0, 64.0, w as f32 - 128.0, hh as f32 - 128.0] };
    glass.look.frost.pure = 0.0;
    glass.look.dpr = 1.0;
    const N: usize = 1200;
    let time = |name: &str, f: &mut dyn FnMut(usize)| {
        let (cpu, wall) = (cpu_ms(false), Instant::now());
        (0..N).for_each(&mut *f);
        println!("{name:34} {:.3} ms CPU, {:.3} ms", (cpu_ms(false) - cpu) / N as f64, wall.elapsed().as_secs_f64() * 1e3 / N as f64);
    };
    println!("{} quads, {} texts, pill {:?}", frame.quads.len(), frame.texts.len(), p);
    time("brightness of what is behind", &mut |_| {
        std::hint::black_box(crate::pill_luminance(&back, w, [64, 64, w - 128, hh - 128]));
    });
    time("laying the bar out (Dock::frame)", &mut |_| {
        std::hint::black_box(d.frame(1.0 / 30.0, stage.r().text(), 1.0));
    });
    time("comparing with the last picture", &mut |_| {
        std::hint::black_box(crate::content_hash(&frame.quads, &frame.texts));
    });
    time("sending the picture to the GPU", &mut |i| {
        back[i] ^= 1;
        stage.r().upload(w, hh, &back);
    });
    time("draw, same picture behind", &mut |_| {
        std::hint::black_box(stage.r().render(&glass, &[], &frame.quads, &frame.texts, (frame.quads.len(), frame.texts.len())));
    });
    let mut drawn = 0;
    time("send + draw (blur included)", &mut |i| {
        back[i] ^= 1;
        stage.r().upload(w, hh, &back);
        drawn += usize::from(stage.r().render(&glass, &[], &frame.quads, &frame.texts, (frame.quads.len(), frame.texts.len())));
    });
    println!("{drawn} of {N} drawn");
    // The sound wave: only the glass moves.
    glass.look.reach = 70.0;
    glass.viewport = [glass.viewport[0], glass.viewport[1] - 70.0, glass.viewport[2], glass.viewport[3] + 140.0];
    let over = (frame.quads.len(), frame.texts.len());
    let wave = |i: usize| GlassDraw { hover: Hover { wave: 12.0 + 8.0 * (i as f32 * 0.3).sin(), phase: i as f32 * 0.2, ..Default::default() }, ..glass };
    time("wave frame, everything again", &mut |i| {
        std::hint::black_box(stage.r().render(&wave(i), &[], &frame.quads, &frame.texts, over));
    });
    time("wave frame, the glass alone", &mut |i| {
        std::hint::black_box(stage.r().render_glass(&wave(i)));
    });
    // At its real rhythm, over a picture that changes 30 times a second. Before: each of those was a draw of its own.
    for light in [false, true, false, true] {
        let (cpu, start, mut draws) = (cpu_ms(true), Instant::now(), 0);
        for tick in 0..360usize {
            let picture = tick % 2 == 0;
            if picture {
                back[tick] ^= 1;
                stage.r().upload(w, hh, &back);
            }
            draws += 1 + usize::from(picture && !light);
            if light {
                stage.r().render_glass(&wave(tick));
            } else {
                stage.r().render(&wave(tick), &[], &frame.quads, &frame.texts, over);
                if picture {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    stage.r().render(&wave(tick), &[], &frame.quads, &frame.texts, over);
                }
            }
            std::thread::sleep((start + std::time::Duration::from_micros(16_667 * (tick as u64 + 1))).saturating_duration_since(Instant::now()));
        }
        let took = start.elapsed().as_secs_f64();
        println!("60 fps wave, light={light}: {:.2} % of a core, {:.0} draws/s", (cpu_ms(true) - cpu) / took / 10.0, draws as f64 / took);
    }
    // The real rhythm: how long the UI thread is held by one draw. Alone, then next to a second bar redrawn flat out.
    let mut other = Stage::new(1920.0 / SCALE, h / SCALE);
    other.r().upload(w, hh, &back);
    for busy in [false, true] {
        let mut held: Vec<f64> = Vec::new();
        let mut gaps: Vec<f64> = Vec::new();
        let (mut last, start, mut next) = (Instant::now(), Instant::now(), 0);
        while start.elapsed().as_secs() < 5 {
            if start.elapsed().as_millis() >= next {
                next += 33;
                back[0] ^= 1;
                stage.r().upload(w, hh, &back);
                let at = Instant::now();
                stage.r().render(&glass, &[], &frame.quads, &frame.texts, (frame.quads.len(), frame.texts.len()));
                held.push(at.elapsed().as_secs_f64() * 1e3);
            }
            if busy {
                other.r().render(&glass, &[], &frame.quads, &frame.texts, (frame.quads.len(), frame.texts.len()));
                gaps.push(last.elapsed().as_secs_f64() * 1e3);
                last = Instant::now();
            } else {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        for (name, v) in [("a 30 fps draw holds the thread", &mut held), ("frame gap of the animated bar", &mut gaps)] {
            if v.is_empty() {
                continue;
            }
            v.sort_by(f64::total_cmp);
            println!("busy={busy} {name}: median {:.2} ms, 99% {:.2} ms, worst {:.2} ms, {} times", v[v.len() / 2], v[v.len() * 99 / 100], v[v.len() - 1], v.len());
        }
    }
}

/// The music tile under the cursor, one picture per width, and its full-screen button found by clicking along it.
#[test]
#[ignore = "needs a GPU and LUCENT_SHOTS"]
fn shots_of_the_stage_button() {
    for (name, span) in [("one", Span::One), ("two", Span::Two), ("three", Span::Three)] {
        let mut s = Settings::default();
        (s.theme, s.size, s.apps_max) = ("black".into(), "medium".into(), 0);
        let mut d = Dock::new(s, Lang::Fr);
        let h = d.window_height();
        d.set_window(900.0, h);
        d.set_layout([("media", span), ("clock", Span::Two)].map(|(id, span)| Item { instance: id.into(), widget: id.into(), span }).to_vec());
        d.widgets.data.apply("media:state", json!({ "available": true, "title": "Avec moi", "artist": "RnBoi, Nono La Grinta", "status": "Playing", "sourceApp": "Spotify.exe", "positionMs": 40_000, "durationMs": 182_000, "canNext": true, "canPrevious": true, "liked": span != Span::Three }));
        let mut stage = Stage::new(900.0, h);
        stage.r().upload(32, 16, &[60, 60, 60, 255].repeat(32 * 16));
        let mut frame = d.frame(1.0 / 60.0, stage.r().text(), SCALE);
        for _ in 0..60 {
            load(std::mem::take(&mut frame.load_icons), &mut d.icons, stage.r());
            frame = d.frame(1.0 / 30.0, stage.r().text(), SCALE);
        }
        let p = frame.pill;
        let y = p[1] + p[3] / 2.0;
        let glass = GlassDraw {
            look: look(&d.theme, frost_preset(&d.theme.id, 0.2), d.radius(), PAD, 0.0),
            hover: Hover::default(),
            viewport: [(p[0] - PAD) * SCALE, (p[1] - PAD) * SCALE, (p[2] + 2.0 * PAD) * SCALE, (p[3] + 2.0 * PAD) * SCALE],
            inner: [0.0, 0.0, 32.0, 16.0],
        };
        stage.save(&format!("stage-button-{name}-rest"), &glass, &frame.quads, &frame.texts);
        d.pointer_move((p[0] + 60.0, y));
        for _ in 0..30 {
            frame = d.frame(1.0 / 60.0, stage.r().text(), SCALE);
        }
        stage.save(&format!("stage-button-{name}"), &glass, &frame.quads, &frame.texts);
        let mut opened = Vec::new();
        for x in (p[0] as i32..(p[0] + p[2]) as i32).step_by(4) {
            let at = (x as f32, y);
            d.pointer_move(at);
            d.frame(1.0 / 60.0, stage.r().text(), SCALE);
            d.pointer_down(crate::dock::Button::Left, at, None);
            d.pointer_up(crate::dock::Button::Left, at, stage.r().text(), SCALE);
            for _ in 0..2 {
                if d.frame(1.0 / 60.0, stage.r().text(), SCALE).acts.iter().any(|a| matches!(a, crate::widgets::Act::Stage)) {
                    opened.push(x);
                }
            }
            d.dismiss();
        }
        eprintln!("{name}: pill {p:?}, opens at {opened:?}");
    }
}
