//! What a bar needs beside its windows: room at the screen's edge, small pictures on top of a window, and keys pressed for
//! the user (paste). The last one is KWin's, for a program whose menu entry asks for it.

use std::collections::HashMap;

use lucent_win::Win32::Foundation::RECT;
use smithay_client_toolkit::compositor::{CompositorState, Region};
use smithay_client_toolkit::shm::Shm;
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_shm::Format;
use wayland_client::protocol::wl_subcompositor::WlSubcompositor;
use wayland_client::protocol::wl_subsurface::WlSubsurface;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{QueueHandle, delegate_noop};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols_plasma::fake_input::client::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{Anchor, ZwlrLayerSurfaceV1};

use crate::wl::State;

struct Band {
    id: isize,
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    viewport: Option<WpViewport>,
    buffer: Option<Buffer>,
}

struct Picture {
    surface: WlSurface,
    sub: WlSubsurface,
    viewport: WpViewport,
    buffer: Option<Buffer>,
    at: (i32, i32, i32, i32),
}

#[derive(Default)]
pub(crate) struct Extra {
    keys: Option<OrgKdeKwinFakeInput>,
    subs: Option<WlSubcompositor>,
    pool: Option<SlotPool>,
    bands: Vec<Band>,
    /// With their place on the screens, px, and its scale.
    edges: Vec<(Band, RECT, f64)>,
    next: isize,
    pictures: HashMap<(isize, isize), Picture>,
}

impl Extra {
    pub(crate) fn bind(globals: &GlobalList, qh: &QueueHandle<State>) -> Extra {
        let keys: Option<OrgKdeKwinFakeInput> = globals.bind(qh, 4..=5, ()).ok();
        if let Some(k) = &keys {
            k.authenticate("Lucent Obsidian".into(), "Paste from the clipboard history".into());
        }
        Extra { keys, subs: globals.bind(qh, 1..=1, ()).ok(), ..Default::default() }
    }

    pub(crate) fn press(&self, keys: &[u32]) {
        let Some(k) = &self.keys else {
            eprintln!("lucent: KWin does not let Lucent press keys (is its menu entry installed?)");
            return;
        };
        keys.iter().for_each(|c| k.keyboard_key(*c, 1));
        keys.iter().rev().for_each(|c| k.keyboard_key(*c, 0));
    }

    fn pool(&mut self, shm: &Shm) -> Option<&mut SlotPool> {
        if self.pool.is_none() {
            self.pool = SlotPool::new(1 << 20, shm).ok();
        }
        self.pool.as_mut()
    }

    /// (screen, ABE_* edge, logical px)
    pub(crate) fn set_bands(&mut self, bands: Vec<(WlOutput, u32, i32)>, shell: &ZwlrLayerShellV1, compositor: &CompositorState, qh: &QueueHandle<State>) {
        for b in self.bands.drain(..) {
            b.end();
        }
        for (output, edge, thickness) in bands {
            self.next -= 1;
            let surface = compositor.create_surface(qh);
            // Under everything, takes no click.
            if let Ok(none) = Region::new(compositor) {
                surface.set_input_region(Some(none.wl_region()));
            }
            let layer = shell.get_layer_surface(&surface, Some(&output), Layer::Bottom, "lucent-obsidian-room".into(), qh, self.next);
            let (side, across) = (Anchor::Top | Anchor::Bottom, Anchor::Left | Anchor::Right);
            let (anchor, size) = match edge {
                0 => (side | Anchor::Left, (thickness, 0)),
                1 => (across | Anchor::Top, (0, thickness)),
                2 => (side | Anchor::Right, (thickness, 0)),
                _ => (across | Anchor::Bottom, (0, thickness)),
            };
            layer.set_anchor(anchor);
            layer.set_size(size.0 as u32, size.1 as u32);
            layer.set_exclusive_zone(thickness);
            surface.commit();
            self.bands.push(Band { id: self.next, surface, layer, viewport: None, buffer: None });
        }
    }

    /// (screen, its corner in px, scale, the strip in px): a hidden bar comes back when the pointer is there.
    pub(crate) fn set_edges(&mut self, edges: Vec<(WlOutput, (i32, i32), f64, RECT)>, shell: &ZwlrLayerShellV1, compositor: &CompositorState, qh: &QueueHandle<State>) {
        for (b, ..) in self.edges.drain(..) {
            b.end();
        }
        for (output, corner, scale, r) in edges {
            self.next -= 1;
            let surface = compositor.create_surface(qh);
            let layer = shell.get_layer_surface(&surface, Some(&output), Layer::Overlay, "lucent-obsidian-edge".into(), qh, self.next);
            let px = |v: i32| (v as f64 / scale).round() as i32;
            layer.set_anchor(Anchor::Top | Anchor::Left);
            layer.set_exclusive_zone(-1);
            layer.set_size(px(r.right - r.left).max(1) as u32, px(r.bottom - r.top).max(1) as u32);
            layer.set_margin(px(r.top - corner.1), 0, 0, px(r.left - corner.0));
            surface.commit();
            self.edges.push((Band { id: self.next, surface, layer, viewport: None, buffer: None }, r, scale));
        }
    }

    /// Where on the screens the point `at` of an edge strip is.
    pub(crate) fn on_edge(&self, surface: &WlSurface, at: (f64, f64)) -> Option<(f64, f64)> {
        self.edges.iter().find(|(b, ..)| b.surface == *surface).map(|(_, r, s)| (r.left as f64 + at.0 * s, r.top as f64 + at.1 * s))
    }

    fn find(&mut self, id: isize) -> Option<&mut Band> {
        self.bands.iter_mut().chain(self.edges.iter_mut().map(|e| &mut e.0)).find(|b| b.id == id)
    }

    pub(crate) fn band_configured(&mut self, id: isize, w: u32, h: u32, shm: &Shm, viewporter: &WpViewporter, qh: &QueueHandle<State>) {
        let Some(empty) = self.find(id).map(|b| b.buffer.is_none()) else { return };
        if empty {
            let Some((buffer, px)) = self.pool(shm).and_then(|p| p.create_buffer(1, 1, 4, Format::Argb8888).ok()) else { return };
            px.fill(0);
            let Some(b) = self.find(id) else { return };
            let _ = buffer.attach_to(&b.surface);
            b.buffer = Some(buffer);
            b.viewport = Some(viewporter.get_viewport(&b.surface, qh, ()));
        }
        let Some(b) = self.find(id) else { return };
        if let Some(v) = &b.viewport {
            v.set_destination(w.max(1) as i32, h.max(1) as i32);
        }
        b.surface.commit();
    }

    /// Its screen is gone; the dock asks again for the ones left.
    pub(crate) fn band_closed(&mut self, id: isize) {
        if let Some(i) = self.bands.iter().position(|b| b.id == id) {
            self.bands.swap_remove(i).end();
        }
        if let Some(i) = self.edges.iter().position(|e| e.0.id == id) {
            self.edges.swap_remove(i).0.end();
        }
    }

    /// `r`: px in the window `over`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn picture(&mut self, key: (isize, isize), over: &WlSurface, scale: f64, r: RECT, (w, h): (u32, u32), bgra: &[u8], (compositor, viewporter, shm): (&CompositorState, &WpViewporter, &Shm), qh: &QueueHandle<State>) {
        let Some(subs) = self.subs.clone().filter(|_| w > 0 && h > 0 && bgra.len() == (w * h * 4) as usize) else { return };
        let Some((buffer, px)) = self.pool(shm).and_then(|p| p.create_buffer(w as i32, h as i32, w as i32 * 4, Format::Argb8888).ok()) else { return };
        px[..bgra.len()].copy_from_slice(bgra);
        let p = self.pictures.entry(key).or_insert_with(|| {
            let surface = compositor.create_surface(qh);
            // Clicks go through to the window.
            if let Ok(none) = Region::new(compositor) {
                surface.set_input_region(Some(none.wl_region()));
            }
            let sub = subs.get_subsurface(&surface, over, qh, ());
            sub.set_desync();
            Picture { viewport: viewporter.get_viewport(&surface, qh, ()), surface, sub, buffer: None, at: (0, 0, 0, 0) }
        });
        let px = |v: i32| (v as f64 / scale).round() as i32;
        let at = (px(r.left), px(r.top), px(r.right) - px(r.left), px(r.bottom) - px(r.top));
        if p.at != at {
            p.sub.set_position(at.0, at.1);
            p.viewport.set_destination(at.2.max(1), at.3.max(1));
        }
        let _ = buffer.attach_to(&p.surface);
        p.surface.damage_buffer(0, 0, w as i32, h as i32);
        p.surface.commit();
        p.buffer = Some(buffer);
        if p.at != at {
            p.at = at;
            // The place of a surface comes with its parent's next commit.
            over.commit();
        }
    }

    pub(crate) fn keep(&mut self, dest: isize, ids: &[isize]) {
        self.drop_if(|k| k.0 == dest && !ids.contains(&k.1));
    }

    pub(crate) fn hide(&mut self, gone: impl Fn(isize) -> bool) {
        if !self.pictures.is_empty() {
            self.drop_if(|k| gone(k.0));
        }
    }

    fn drop_if(&mut self, f: impl Fn(&(isize, isize)) -> bool) {
        self.pictures.retain(|k, p| {
            let gone = f(k);
            if gone {
                p.viewport.destroy();
                p.sub.destroy();
                p.surface.destroy();
            }
            !gone
        });
    }
}

impl Band {
    fn end(self) {
        if let Some(v) = &self.viewport {
            v.destroy();
        }
        self.layer.destroy();
        self.surface.destroy();
    }
}

delegate_noop!(State: ignore OrgKdeKwinFakeInput);
delegate_noop!(State: WlSubcompositor);
delegate_noop!(State: WlSubsurface);
