//! Other programs' windows, as KWin tells the taskbar about them. KWin offers this only to a program whose menu entry
//! asks for it (`X-KDE-Wayland-Interfaces`, see scripts/linux); without it Lucent runs, blind to the other windows.

use std::collections::HashMap;

use lucent_win::desk::{self, Op, Window};
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols_plasma::plasma_window_management::client::org_kde_plasma_stacking_order::{self, OrgKdePlasmaStackingOrder};
use wayland_protocols_plasma::plasma_window_management::client::org_kde_plasma_window::{self, OrgKdePlasmaWindow};
use wayland_protocols_plasma::plasma_window_management::client::org_kde_plasma_window_management::{self, OrgKdePlasmaWindowManagement, State as Flags};

use crate::wl::{State, find};

struct Entry {
    proxy: OrgKdePlasmaWindow,
    info: Window,
    /// Compositor px.
    at: (i32, i32, i32, i32),
    ready: bool,
}

#[derive(Default)]
pub(crate) struct Kwin {
    manager: Option<OrgKdePlasmaWindowManagement>,
    windows: HashMap<isize, Entry>,
    next: isize,
    order: Vec<String>,
    order_next: Vec<String>,
    dirty: bool,
}

impl Kwin {
    pub(crate) fn bind(globals: &GlobalList, qh: &QueueHandle<State>) -> Kwin {
        let manager: Option<OrgKdePlasmaWindowManagement> = globals.bind(qh, 13..=18, ()).ok();
        desk::set_managed(manager.is_some());
        Kwin { manager, ..Default::default() }
    }

    /// The screens moved: the windows' px are counted again.
    pub(crate) fn moved(&mut self) {
        self.dirty = true;
    }

    pub(crate) fn publish(&mut self) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let me = std::process::id();
        let list = self
            .windows
            .iter()
            .filter(|(_, e)| e.ready && e.info.pid != me)
            .map(|(&id, e)| {
                let mut w = e.info.clone();
                w.rect = desk::to_physical(e.at.0, e.at.1, e.at.2, e.at.3);
                w.order = self.order.iter().position(|u| *u == w.uuid).unwrap_or(0);
                (id, w)
            })
            .collect();
        desk::set_windows(list);
    }

    /// Carries out what is about other programs' windows; gives the rest back.
    pub(crate) fn obey(&mut self) -> Vec<Op> {
        let mut rest = Vec::new();
        for op in desk::take_ops() {
            let set = |id: isize, flag: Flags, on: bool| {
                if let Some(e) = self.windows.get(&id) {
                    e.proxy.set_state(flag as u32, if on { flag as u32 } else { 0 });
                }
            };
            match op {
                Op::Activate(id) => {
                    if self.windows.get(&id).is_some_and(|e| e.info.minimized) {
                        set(id, Flags::Minimized, false);
                    }
                    set(id, Flags::Active, true);
                }
                Op::Minimize(id, on) => set(id, Flags::Minimized, on),
                Op::Maximize(id, on) => set(id, Flags::Maximized, on),
                Op::Close(id) => {
                    if let Some(e) = self.windows.get(&id) {
                        e.proxy.close();
                    }
                }
                Op::Icon(id, own, r) => {
                    if let (Some(e), Some(w)) = (self.windows.get(&id), find(own)) {
                        let (at, s) = (w.rect(), w.scale());
                        let px = |v: i32| (v.max(0) as f64 / s).round() as u32;
                        e.proxy.set_minimized_geometry(w.surface(), px(r.left - at.left), px(r.top - at.top), px(r.right - r.left), px(r.bottom - r.top));
                    }
                }
                Op::ShowDesktop(on) => {
                    if let Some(m) = &self.manager {
                        m.show_desktop(on as u32);
                    }
                }
                op => rest.push(op),
            }
        }
        rest
    }

    pub(crate) fn send_to(&self, id: isize, screen: &WlOutput) {
        // Older compositors do not know this request.
        if let Some(e) = self.windows.get(&id).filter(|e| e.proxy.version() >= 15) {
            e.proxy.send_to_output(screen);
        }
    }

    fn entry(&mut self, p: &OrgKdePlasmaWindow) -> Option<&mut Entry> {
        self.dirty = true;
        self.windows.values_mut().find(|e| e.proxy == *p)
    }
}

impl Dispatch<OrgKdePlasmaWindowManagement, ()> for State {
    fn event(s: &mut Self, m: &OrgKdePlasmaWindowManagement, e: org_kde_plasma_window_management::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        use org_kde_plasma_window_management::Event;
        let k = &mut s.kwin;
        match e {
            Event::WindowWithUuid { uuid, .. } => {
                let proxy = m.get_window_by_uuid(uuid.clone(), qh, ());
                k.next += 1;
                let info = Window { uuid, ..Default::default() };
                k.windows.insert(desk::FOREIGN + k.next, Entry { proxy, info, at: (0, 0, 0, 0), ready: false });
            }
            Event::StackingOrderUuidChanged { uuids } => {
                k.order = uuids.split(';').map(String::from).collect();
                k.dirty = true;
            }
            Event::StackingOrderChanged2 => {
                m.get_stacking_order(qh, ());
            }
            Event::ShowDesktopChanged { state } => desk::set_desktop_shown(state != 0),
            _ => {}
        }
    }
}

impl Dispatch<OrgKdePlasmaStackingOrder, ()> for State {
    fn event(s: &mut Self, _: &OrgKdePlasmaStackingOrder, e: org_kde_plasma_stacking_order::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use org_kde_plasma_stacking_order::Event;
        match e {
            Event::Window { uuid } => s.kwin.order_next.push(uuid),
            Event::Done => {
                s.kwin.order = std::mem::take(&mut s.kwin.order_next);
                s.kwin.dirty = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<OrgKdePlasmaWindow, ()> for State {
    fn event(s: &mut Self, p: &OrgKdePlasmaWindow, e: org_kde_plasma_window::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use org_kde_plasma_window::Event;
        let k = &mut s.kwin;
        if matches!(e, Event::Unmapped) {
            k.windows.retain(|_, e| e.proxy != *p);
            k.dirty = true;
            p.destroy();
            return;
        }
        let Some(w) = k.entry(p) else { return };
        match e {
            Event::TitleChanged { title } => w.info.title = title,
            Event::AppIdChanged { app_id } => w.info.app_id = app_id,
            Event::PidChanged { pid } => w.info.pid = pid,
            Event::ThemedIconNameChanged { name } => w.info.icon_name = name,
            Event::Geometry { x, y, width, height } => w.at = (x, y, width as i32, height as i32),
            Event::InitialState => w.ready = true,
            Event::VirtualDesktopEntered { id } => w.info.desktops.push(id),
            Event::VirtualDesktopLeft { is } => w.info.desktops.retain(|d| *d != is),
            Event::StateChanged { flags } => {
                let has = |f: Flags| flags & f as u32 != 0;
                let i = &mut w.info;
                (i.active, i.minimized, i.maximized, i.fullscreen) = (has(Flags::Active), has(Flags::Minimized), has(Flags::Maximized), has(Flags::Fullscreen));
                (i.attention, i.skip_taskbar) = (has(Flags::DemandsAttention), has(Flags::Skiptaskbar));
            }
            _ => {}
        }
    }
}

