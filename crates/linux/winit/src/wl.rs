//! The Wayland side: one connection, one thread (the event loop's), our windows as layer surfaces.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsFd, OwnedFd};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use dpi::{PhysicalPosition, PhysicalSize};
use lucent_win::Win32::Foundation::RECT;
use lucent_win::{desk, dnd};
use parking_lot::{Mutex, RwLock};
use raw_window_handle::{DisplayHandle, HandleError, RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WindowHandle};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
use smithay_client_toolkit::data_device_manager::data_device::{DataDevice, DataDeviceHandler};
use smithay_client_toolkit::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use smithay_client_toolkit::data_device_manager::data_source::{DataSourceHandler, DragSource};
use smithay_client_toolkit::data_device_manager::{DataDeviceManagerState, WritePipe};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{KeyEvent as RawKey, KeyboardHandler, Keysym, Modifiers as RawMods, RawModifiers, RepeatInfo};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler, ThemeSpec, ThemedPointer};
use smithay_client_toolkit::seat::relative_pointer::{RelativeMotionEvent, RelativePointerHandler, RelativePointerState};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_compositor, delegate_data_device, delegate_keyboard, delegate_output, delegate_pointer, delegate_registry, delegate_relative_pointer, delegate_seat, delegate_shm, registry_handlers};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::wl_data_device::WlDataDevice;
use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::wl_data_source::WlDataSource;
use wayland_client::protocol::wl_keyboard::WlKeyboard;
use wayland_client::protocol::wl_output::{Transform, WlOutput};
use wayland_client::protocol::wl_pointer::WlPointer;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::alpha_modifier::v1::client::{wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1, wp_alpha_modifier_v1::WpAlphaModifierV1};
use wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_v1::ZwpRelativePointerV1;
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols_plasma::output_order::v1::client::kde_output_order_v1::{self, KdeOutputOrderV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1};

use crate::extra::Extra;
use crate::kwin::Kwin;
use crate::application::ApplicationHandler;
use crate::event::{DeviceId, ElementState, KeyEvent, Modifiers, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use crate::event_loop::{ControlFlow, EventLoop};
use crate::keyboard::{self, ModifiersState};
use crate::window::{CursorIcon, Window, WindowAttributes, WindowId, WindowLevel};

/// A window that is covered or off gets no frame callback: it draws at this pace instead.
const UNSEEN_FRAME: Duration = Duration::from_millis(100);
/// How long a new size waits for the picture drawn for it.
const SIZE_WAIT: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Focus {
    Never,
    /// Takes the keyboard now; `Click` once it has it.
    Take,
    Click,
}

/// What the program asked for.
#[derive(Clone, Debug)]
pub(crate) struct Want {
    pub rect: RECT,
    pub visible: bool,
    pub level: WindowLevel,
    pub focus: Focus,
    pub click_through: bool,
    pub input: Option<Vec<RECT>>,
    pub clip: Option<RECT>,
    /// A bar stays in place while the others step down.
    pub bar: bool,
}

/// What the compositor was told.
#[derive(Clone, Debug, PartialEq)]
struct Told {
    margin: (i32, i32),
    size: (u32, u32),
    layer: Layer,
    keyboard: KeyboardInteractivity,
    alpha: u32,
    /// Logical px, empty = lets every click through.
    input: Vec<(i32, i32, i32, i32)>,
}

struct Role {
    layer: ZwlrLayerSurfaceV1,
    output: isize,
    told: Option<Told>,
}

pub struct Inner {
    pub(crate) id: isize,
    surface: WlSurface,
    viewport: WpViewport,
    alpha: Option<WpAlphaModifierSurfaceV1>,
    want: Mutex<Want>,
    role: Mutex<Option<Role>>,
    configured: AtomicBool,
    /// Since when a size waits for its picture.
    resized: Mutex<Option<Instant>>,
    redraw: AtomicBool,
    frame: Mutex<Option<Instant>>,
}

/// `sys::set_all_below`.
pub(crate) static BELOW: AtomicBool = AtomicBool::new(false);
static WINDOWS: RwLock<Vec<Arc<Inner>>> = RwLock::new(Vec::new());
static NEXT: AtomicIsize = AtomicIsize::new(0x100);
static EVENTS: Mutex<VecDeque<(isize, WindowEvent)>> = Mutex::new(VecDeque::new());
static WAKE: OnceLock<OwnedFd> = OnceLock::new();
static CONN: OnceLock<Connection> = OnceLock::new();
static QH: OnceLock<QueueHandle<State>> = OnceLock::new();
type DragOut = (Vec<(String, Vec<u8>)>, Sender<bool>);
static DRAG_OUT: Mutex<Option<DragOut>> = Mutex::new(None);

thread_local! {
    static WL: RefCell<Option<Wl>> = const { RefCell::new(None) };
}

struct Wl {
    queue: EventQueue<State>,
    state: State,
}

pub(crate) fn find(id: isize) -> Option<Arc<Inner>> {
    WINDOWS.read().iter().find(|w| w.id == id).cloned()
}

fn of_surface(s: &WlSurface) -> Option<Arc<Inner>> {
    WINDOWS.read().iter().find(|w| w.surface == *s).cloned()
}

fn send(id: isize, e: WindowEvent) {
    EVENTS.lock().push_back((id, e));
}

pub(crate) fn wake() {
    if let Some(fd) = WAKE.get() {
        let _ = rustix::io::write(fd, &1u64.to_ne_bytes());
    }
}

impl Inner {
    pub(crate) fn want(&self) -> Want {
        self.want.lock().clone()
    }

    pub(crate) fn change(&self, f: impl FnOnce(&mut Want)) {
        f(&mut self.want.lock());
        wake();
    }

    pub(crate) fn rect(&self) -> RECT {
        self.want.lock().rect
    }

    pub(crate) fn scale(&self) -> f64 {
        monitor_of(&self.rect()).map_or(1.0, |m| m.scale)
    }

    pub(crate) fn place(&self, r: RECT) {
        let old = std::mem::replace(&mut self.want.lock().rect, r);
        if old == r {
            return;
        }
        desk::set_own(self.id, |o| o.rect = r);
        let size = |r: RECT| (r.right - r.left, r.bottom - r.top);
        if (old.left, old.top) != (r.left, r.top) {
            send(self.id, WindowEvent::Moved(PhysicalPosition::new(r.left, r.top)));
        }
        if size(old) != size(r) {
            self.resized.lock().get_or_insert_with(Instant::now);
            let (w, h) = size(r);
            send(self.id, WindowEvent::Resized(PhysicalSize::new(w.max(0) as u32, h.max(0) as u32)));
        }
        wake();
    }

    pub(crate) fn request_redraw(&self) {
        if !self.redraw.swap(true, Relaxed) {
            wake();
        }
    }

    /// Right before a picture is presented: its place and size go with it, and the next one waits for the screen.
    pub(crate) fn pre_present(&self) {
        *self.resized.lock() = None;
        self.sync(true);
        if let Some(qh) = QH.get() {
            let mut frame = self.frame.lock();
            if frame.is_none() {
                self.surface.frame(qh, self.surface.clone());
            }
            *frame = Some(Instant::now());
        }
    }

    pub(crate) fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let p = NonNull::new(self.surface.id().as_ptr() as *mut std::ffi::c_void).ok_or(HandleError::Unavailable)?;
        // SAFETY: the surface lives as long as `self`.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Wayland(WaylandWindowHandle::new(p))) })
    }

    pub(crate) fn close(&self) {
        WINDOWS.write().retain(|w| w.id != self.id);
        desk::drop_own(self.id);
        dnd::accept(self.id, false);
        if let Some(a) = &self.alpha {
            a.destroy();
        }
        self.viewport.destroy();
        if let Some(r) = self.role.lock().take() {
            r.layer.destroy();
        }
        self.surface.destroy();
        wake();
    }

    pub(crate) fn surface(&self) -> &WlSurface {
        &self.surface
    }

    fn told(want: &Want, m: &desk::Monitor) -> Told {
        let s = m.scale;
        let px = |v: i32| (v as f64 / s).round() as i32;
        let (w, h) = (want.rect.right - want.rect.left, want.rect.bottom - want.rect.top);
        let clip = want.clip.unwrap_or(RECT { left: 0, top: 0, right: w, bottom: h });
        let whole = [RECT { left: 0, top: 0, right: w, bottom: h }];
        let input = if want.click_through || !want.visible { &[][..] } else { want.input.as_deref().unwrap_or(&whole) };
        let input = input
            .iter()
            .map(|r| RECT { left: r.left.max(clip.left), top: r.top.max(clip.top), right: r.right.min(clip.right), bottom: r.bottom.min(clip.bottom) })
            .filter(|r| r.right > r.left && r.bottom > r.top)
            .map(|r| (px(r.left), px(r.top), px(r.right) - px(r.left), px(r.bottom) - px(r.top)))
            .collect();
        Told {
            margin: (px(want.rect.top - m.rect.top), px(want.rect.left - m.rect.left)),
            size: (px(w).max(1) as u32, px(h).max(1) as u32),
            // Hidden: under everything, so that it costs a fullscreen game nothing.
            layer: match want.level {
                _ if !want.visible => Layer::Background,
                _ if BELOW.load(Relaxed) && !want.bar => Layer::Bottom,
                WindowLevel::AlwaysOnTop => Layer::Overlay,
                WindowLevel::Normal => Layer::Top,
                WindowLevel::AlwaysOnBottom => Layer::Bottom,
            },
            keyboard: match want.focus {
                _ if !want.visible || (BELOW.load(Relaxed) && !want.bar) => KeyboardInteractivity::None,
                Focus::Never => KeyboardInteractivity::None,
                Focus::Take => KeyboardInteractivity::Exclusive,
                Focus::Click => KeyboardInteractivity::OnDemand,
            },
            alpha: if want.visible { u32::MAX } else { 0 },
            input,
        }
    }

    /// Tells the compositor what changed. `presenting`: the commit comes with the picture. Loop thread only.
    fn sync(&self, presenting: bool) {
        let want = self.want();
        let Some(m) = monitor_of(&want.rect) else { return };
        // Another screen: a layer surface belongs to one.
        if self.role.lock().as_ref().is_none_or(|r| r.output != m.id) {
            if let Err(e) = self.assign(&m) {
                eprintln!("lucent-winit: {e}");
                return;
            }
        }
        let mut role = self.role.lock();
        let Some(role) = role.as_mut() else { return };
        let mut now = Self::told(&want, &m);
        if let Some(old) = &role.told {
            // The old picture stretched to the new size would show for a frame.
            if !presenting && want.visible && self.resized.lock().is_some_and(|t| t.elapsed() < SIZE_WAIT) {
                (now.size, now.margin) = (old.size, old.margin);
            }
            if *old == now {
                return;
            }
        }
        let old = role.told.as_ref();
        let l = &role.layer;
        if old.is_none_or(|o| o.size != now.size) {
            l.set_size(now.size.0, now.size.1);
            self.viewport.set_destination(now.size.0 as i32, now.size.1 as i32);
        }
        if old.is_none_or(|o| o.margin != now.margin) {
            l.set_margin(now.margin.0, 0, 0, now.margin.1);
        }
        if old.is_none_or(|o| o.layer != now.layer) {
            l.set_layer(now.layer);
        }
        if old.is_none_or(|o| o.keyboard != now.keyboard) {
            l.set_keyboard_interactivity(now.keyboard);
            if now.keyboard == KeyboardInteractivity::None && desk::own_focus() == self.id {
                desk::hand_back(self.id);
            }
        }
        if let Some(a) = self.alpha.as_ref().filter(|_| old.is_none_or(|o| o.alpha != now.alpha)) {
            a.set_multiplier(now.alpha);
        }
        if old.is_none_or(|o| o.input != now.input) {
            WL.with_borrow(|wl| {
                if let Some(r) = wl.as_ref().and_then(|wl| Region::new(&wl.state.compositor).ok()) {
                    now.input.iter().for_each(|&(x, y, w, h)| r.add(x, y, w, h));
                    self.surface.set_input_region(Some(r.wl_region()));
                }
            });
        }
        role.told = Some(now);
        if !presenting {
            self.surface.commit();
        }
    }

    /// Makes the surface a layer surface of screen `m` and waits for the compositor's answer: a picture given before is
    /// an error that ends the connection.
    fn assign(&self, m: &desk::Monitor) -> Result<(), String> {
        let had = self.role.lock().take();
        if let Some(old) = had {
            old.layer.destroy();
            self.surface.attach(None, 0, 0);
            self.surface.commit();
        }
        self.configured.store(false, Relaxed);
        WL.with_borrow_mut(|wl| {
            let wl = wl.as_mut().ok_or("not the event loop's thread")?;
            let output = wl.state.outputs.outputs().find(|o| wl.state.outputs.info(o).is_some_and(|i| i.id as isize == m.id)).ok_or("the screen is gone")?;
            let layer = wl.state.shell.get_layer_surface(&self.surface, Some(&output), Layer::Background, "lucent-obsidian".into(), &wl.queue.handle(), self.id);
            layer.set_anchor(Anchor::Top | Anchor::Left);
            // The whole screen is ours to place on, the desktop's panels move nothing.
            layer.set_exclusive_zone(-1);
            let told = Self::told(&self.want(), m);
            layer.set_size(told.size.0, told.size.1);
            layer.set_margin(told.margin.0, 0, 0, told.margin.1);
            self.surface.commit();
            *self.role.lock() = Some(Role { layer, output: m.id, told: None });
            let end = Instant::now() + Duration::from_secs(2);
            while !self.configured.load(Relaxed) {
                wl.queue.roundtrip(&mut wl.state).map_err(|e| format!("Wayland: {e}"))?;
                if Instant::now() > end {
                    return Err("the compositor did not configure the window".to_string());
                }
            }
            Ok(())
        })?;
        self.redraw.store(true, Relaxed);
        *self.frame.lock() = None;
        Ok(())
    }
}

fn monitor_of(r: &RECT) -> Option<desk::Monitor> {
    let all = desk::monitors();
    let centre = lucent_win::Win32::Foundation::POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
    all.iter().filter(|m| desk::overlap(&m.rect, r) > 0).max_by_key(|m| desk::overlap(&m.rect, r)).or_else(|| all.iter().min_by_key(|m| desk::distance(&m.rect, centre))).cloned()
}

pub(crate) fn display_handle() -> Result<DisplayHandle<'static>, HandleError> {
    let p = CONN.get().and_then(|c| NonNull::new(c.backend().display_ptr() as *mut std::ffi::c_void)).ok_or(HandleError::Unavailable)?;
    // SAFETY: the connection is never closed.
    Ok(unsafe { DisplayHandle::borrow_raw(RawDisplayHandle::Wayland(WaylandDisplayHandle::new(p))) })
}

pub(crate) fn create_window(a: WindowAttributes) -> Result<Window, String> {
    let (p, s) = (a.position.unwrap_or_default(), a.size.unwrap_or(PhysicalSize::new(64, 64)));
    let rect = RECT { left: p.x, top: p.y, right: p.x + s.width.max(1) as i32, bottom: p.y + s.height.max(1) as i32 };
    let id = NEXT.fetch_add(4, Relaxed);
    let inner = WL.with_borrow(|wl| {
        let wl = wl.as_ref().ok_or("windows are made on the event loop's thread")?;
        let qh = wl.queue.handle();
        let surface = wl.state.compositor.create_surface(&qh);
        Ok::<_, String>(Inner {
            id,
            viewport: wl.state.viewporter.get_viewport(&surface, &qh, ()),
            alpha: wl.state.alpha.as_ref().map(|a| a.get_surface(&surface, &qh, ())),
            surface,
            want: Mutex::new(Want { rect, visible: false, level: a.level, focus: Focus::Never, click_through: false, input: None, clip: None, bar: a.class == "LucentObsidianDock" }),
            role: Mutex::new(None),
            configured: AtomicBool::new(false),
            resized: Mutex::new(None),
            redraw: AtomicBool::new(false),
            frame: Mutex::new(None),
        })
    })?;
    let inner = Arc::new(inner);
    desk::set_own(id, |o| (o.class, o.rect) = (a.class, rect));
    WINDOWS.write().push(inner.clone());
    let window = Window(inner.clone());
    let m = monitor_of(&rect).ok_or("no screen")?;
    inner.assign(&m)?;
    Ok(window)
}

pub(crate) fn set_cursor_icon(id: isize, icon: CursorIcon) {
    WL.with_borrow_mut(|wl| {
        let Some(wl) = wl.as_mut() else { return };
        if desk::under_cursor() == id && wl.state.icon != icon {
            wl.state.icon = icon;
            wl.state.show_cursor();
        }
    });
}

pub(crate) fn start_drag(id: isize) {
    WL.with_borrow_mut(|wl| {
        if let Some(wl) = wl.as_mut().filter(|_| desk::any_button()) {
            wl.state.dragged = Some(id);
        }
    });
}

pub(crate) struct State {
    pub(crate) kwin: Kwin,
    extra: Extra,
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    compositor: CompositorState,
    shm: Shm,
    shell: ZwlrLayerShellV1,
    viewporter: WpViewporter,
    alpha: Option<WpAlphaModifierV1>,
    relative: RelativePointerState,
    data: Option<DataDeviceManagerState>,
    device: Option<DataDevice>,
    /// The seat the drags start from.
    seat: Option<WlSeat>,
    order: Vec<String>,
    order_next: Vec<String>,
    pointer: Option<ThemedPointer>,
    relative_pointer: Option<ZwpRelativePointerV1>,
    /// It has told a move since the button went down: a touch screen or a virtual machine's pointer never does.
    relative_moves: bool,
    keyboard: Option<WlKeyboard>,
    icon: CursorIcon,
    /// Where the last press was (surface, serial), for a drag out.
    press: Option<(WlSurface, u32)>,
    /// A window that follows the pointer.
    dragged: Option<isize>,
    mods: ModifiersState,
    repeat: (Duration, Duration),
    repeating: Option<(isize, RawKey, Instant)>,
    incoming: Option<Incoming>,
    outgoing: Option<Outgoing>,
}

struct Incoming {
    window: isize,
    at: (i32, i32),
    offer: DragOffer,
    payload: Arc<Mutex<Option<dnd::Payload>>>,
    ready: Option<std::sync::mpsc::Receiver<()>>,
}

struct Outgoing {
    source: DragSource,
    formats: Vec<(String, Vec<u8>)>,
    done: Sender<bool>,
}

impl State {
    fn show_cursor(&self) {
        if let (Some(p), Some(c)) = (&self.pointer, CONN.get()) {
            let _ = p.set_cursor(c, self.icon);
        }
    }

    /// The screens, in physical px: a scaled one is moved away so that none overlap.
    fn sync_monitors(&mut self) {
        let infos: Vec<_> = self.outputs.outputs().filter_map(|o| self.outputs.info(&o)).collect();
        let scale_of = |i: &smithay_client_toolkit::output::OutputInfo| {
            let (w, h) = i.modes.iter().find(|m| m.current).map_or((0, 0), |m| m.dimensions);
            let turned = matches!(i.transform, Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270);
            let (w, h) = if turned { (h, w) } else { (w, h) };
            let logical = i.logical_size.unwrap_or((w, h));
            (w, h, if logical.0 > 0 { w as f64 / logical.0 as f64 } else { 1.0 })
        };
        let widest = infos.iter().map(|i| scale_of(i).2).fold(1.0, f64::max);
        let old = desk::monitors();
        let mut list: Vec<desk::Monitor> = infos
            .iter()
            .filter_map(|i| {
                let (w, h, scale) = scale_of(i);
                let name = i.name.clone()?;
                let logical = i.logical_position.unwrap_or(i.location);
                let at = |v: i32| (v as f64 * widest).round() as i32;
                let rect = RECT { left: at(logical.0), top: at(logical.1), right: at(logical.0) + w, bottom: at(logical.1) + h };
                // What the desktop's panels take is told later (`desk::set_work`); kept while the screen is the same.
                let work = old.iter().find(|m| m.name == name && m.rect == rect).map_or(rect, |m| m.work);
                let mhz = i.modes.iter().find(|m| m.current).map_or(60_000, |m| m.refresh_rate);
                (w > 0).then(|| desk::Monitor { id: i.id as isize, model: i.model.clone(), rect, work, scale: (scale * 120.0).round() / 120.0, logical, primary: self.order.first() == Some(&name), refresh_mhz: mhz, name })
            })
            .collect();
        if !list.is_empty() && !list.iter().any(|m| m.primary) {
            list[0].primary = true;
        }
        desk::set_monitors(list);
        self.kwin.moved();
    }

    fn key(&mut self, window: isize, k: &RawKey, state: ElementState, repeat: bool) {
        let text = k.utf8.as_deref().filter(|t| !t.is_empty() && state.is_pressed()).map(smol_str::SmolStr::from);
        let event = KeyEvent { physical_key: keyboard::physical(k.keysym, k.raw_code), logical_key: keyboard::logical(k.keysym, k.utf8.as_deref()), text, state, repeat };
        send(window, WindowEvent::KeyboardInput { device_id: DeviceId::dummy(), event, is_synthetic: false });
    }

    /// The pointer is at `p` (screen px) over window `w`.
    fn moved(&mut self, w: &Inner, p: (f64, f64)) {
        desk::set_cursor(p, w.id);
        let r = w.rect();
        send(w.id, WindowEvent::CursorMoved { device_id: DeviceId::dummy(), position: PhysicalPosition::new(p.0 - r.left as f64, p.1 - r.top as f64) });
    }

    fn button_up_by_drag(&mut self) {
        desk::set_button(0, false);
        if let Some(w) = self.press.take().and_then(|(s, _)| of_surface(&s)) {
            send(w.id, WindowEvent::MouseInput { device_id: DeviceId::dummy(), state: ElementState::Released, button: MouseButton::Left });
            send(w.id, WindowEvent::CursorLeft { device_id: DeviceId::dummy() });
        }
    }

    fn start_drag_out(&mut self, qh: &QueueHandle<State>, (formats, done): DragOut) {
        let (Some(data), Some(device), Some((surface, serial))) = (&self.data, &self.device, self.press.clone().filter(|_| desk::any_button())) else {
            let _ = done.send(false);
            return;
        };
        let source = data.create_drag_and_drop_source(qh, formats.iter().map(|f| f.0.clone()).collect::<Vec<_>>(), DndAction::Copy);
        source.start_drag(device, &surface, None, serial);
        self.outgoing = Some(Outgoing { source, formats, done });
    }

    fn end_drag_out(&mut self, dropped: bool) {
        if let Some(o) = self.outgoing.take() {
            let _ = o.done.send(dropped);
            self.button_up_by_drag();
        }
    }
}

pub(crate) fn connect() -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland session: {e}"))?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| format!("Wayland: {e}"))?;
    let qh = queue.handle();
    let need = |what: &str, e: String| format!("this desktop has no {what} ({e})");
    let state = State {
        kwin: Kwin::bind(&globals, &qh),
        extra: Extra::bind(&globals, &qh),
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh).map_err(|e| need("wl_compositor", e.to_string()))?,
        shm: Shm::bind(&globals, &qh).map_err(|e| need("wl_shm", e.to_string()))?,
        // GNOME has none: no program can place a bar there.
        shell: globals.bind(&qh, 4..=5, ()).map_err(|e| need("layer shell", e.to_string()))?,
        viewporter: globals.bind(&qh, 1..=1, ()).map_err(|e| need("viewporter", e.to_string()))?,
        alpha: globals.bind(&qh, 1..=1, ()).ok(),
        relative: RelativePointerState::bind(&globals, &qh),
        data: DataDeviceManagerState::bind(&globals, &qh).ok(),
        device: None,
        seat: None,
        order: Vec::new(),
        order_next: Vec::new(),
        pointer: None,
        relative_pointer: None,
        relative_moves: false,
        keyboard: None,
        icon: CursorIcon::Default,
        press: None,
        dragged: None,
        mods: ModifiersState::default(),
        repeat: (Duration::from_millis(500), Duration::from_millis(33)),
        repeating: None,
        incoming: None,
        outgoing: None,
    };
    let _order: Option<KdeOutputOrderV1> = globals.bind(&qh, 1..=1, ()).ok();
    let mut state = state;
    // Screens and seats, then their details.
    for _ in 0..3 {
        queue.roundtrip(&mut state).map_err(|e| format!("Wayland: {e}"))?;
    }
    state.sync_monitors();
    state.kwin.publish();
    desk::set_waker(wake);
    let fd = rustix::event::eventfd(0, rustix::event::EventfdFlags::CLOEXEC | rustix::event::EventfdFlags::NONBLOCK).map_err(|e| e.to_string())?;
    let _ = WAKE.set(fd);
    let _ = CONN.set(conn);
    let _ = QH.set(qh);
    let _ = dnd::START.set(Box::new(|formats, done| {
        *DRAG_OUT.lock() = Some((formats, done));
        wake();
    }));
    WL.set(Some(Wl { queue, state }));
    Ok(())
}

pub(crate) fn run<T: 'static, A: ApplicationHandler<T>>(el: EventLoop<T>, app: &mut A) -> Result<(), String> {
    let active = &el.active;
    app.resumed(active);
    let conn = CONN.get().ok_or("not connected")?.clone();
    let wake_fd = WAKE.get().ok_or("not connected")?;
    while !active.exit.get() {
        WL.with_borrow_mut(|wl| {
            let wl = wl.as_mut().expect("connected");
            wl.queue.dispatch_pending(&mut wl.state).map_err(|e| format!("Wayland: {e}"))?;
            wl.state.kwin.publish();
            let qh = wl.queue.handle();
            for op in wl.state.kwin.obey() {
                match op {
                    desk::Op::Focus(id) => crate::sys::take_foreground(id),
                    desk::Op::Keys(keys) => wl.state.extra.press(&keys),
                    desk::Op::Bands(bands) => {
                        let s = &mut wl.state;
                        let on = |r: &RECT| s.outputs.outputs().find(|o| s.outputs.info(o).is_some_and(|i| monitor_of(r).is_some_and(|m| m.id == i.id as isize)));
                        let bands = bands.into_iter().filter_map(|(r, edge, t)| Some((on(&r)?, edge, (t as f64 / monitor_of(&r)?.scale).round() as i32))).collect();
                        s.extra.set_bands(bands, &s.shell, &s.compositor, &qh);
                    }
                    desk::Op::Edges(edges) => {
                        let s = &mut wl.state;
                        let on = |id: isize| s.outputs.outputs().find(|o| s.outputs.info(o).is_some_and(|i| id == i.id as isize));
                        let edges = edges.into_iter().filter_map(|r| monitor_of(&r).and_then(|m| Some((on(m.id)?, (m.rect.left, m.rect.top), m.scale, r)))).collect();
                        s.extra.set_edges(edges, &s.shell, &s.compositor, &qh);
                    }
                    desk::Op::Screen(id, screen) => {
                        let s = &wl.state;
                        if let Some(o) = s.outputs.outputs().find(|o| s.outputs.info(o).is_some_and(|i| screen == i.id as isize)) {
                            s.kwin.send_to(id, &o);
                        }
                    }
                    desk::Op::Picture(dest, id, r, size, bgra) => {
                        if let Some(w) = find(dest).filter(|w| w.want().visible) {
                            let s = &mut wl.state;
                            s.extra.picture((dest, id), &w.surface, w.scale(), r, size, &bgra, (&s.compositor, &s.viewporter, &s.shm), &qh);
                        }
                    }
                    desk::Op::Pictures(dest, ids) => wl.state.extra.keep(dest, &ids),
                    _ => {}
                }
            }
            // Held keys.
            if let Some((id, k, at)) = wl.state.repeating.clone().filter(|r| r.2 <= Instant::now()) {
                wl.state.key(id, &k, ElementState::Pressed, true);
                wl.state.repeating = Some((id, k, at.max(Instant::now() - wl.state.repeat.1) + wl.state.repeat.1));
            }
            if let Some(d) = DRAG_OUT.lock().take() {
                let qh = wl.queue.handle();
                wl.state.start_drag_out(&qh, d);
            }
            Ok::<_, String>(())
        })?;
        // One at a time: a handler may add some, or drop the window the next one is for.
        loop {
            let next = EVENTS.lock().pop_front();
            let Some((id, e)) = next else { break };
            if find(id).is_some() {
                app.window_event(active, WindowId(id), e);
            }
        }
        while let Ok(e) = el.receiver.try_recv() {
            app.user_event(active, e);
            if active.exit.get() {
                break;
            }
        }
        let due = |w: &Inner| w.redraw.load(Relaxed) && w.frame.lock().is_none_or(|t| t.elapsed() >= UNSEEN_FRAME);
        let windows = WINDOWS.read().clone();
        for w in windows.iter().filter(|w| due(w)) {
            w.redraw.store(false, Relaxed);
            app.window_event(active, WindowId(w.id), WindowEvent::RedrawRequested);
        }
        drop(windows);
        app.about_to_wait(active);
        if active.exit.get() {
            break;
        }

        let windows = WINDOWS.read().clone();
        for w in &windows {
            w.sync(false);
        }
        // A picture is a surface of its own: it would stay when its window hides.
        WL.with_borrow_mut(|wl| wl.as_mut().expect("connected").state.extra.hide(|dest| find(dest).is_none_or(|w| !w.want().visible)));
        // How long nothing has to be done.
        let now = Instant::now();
        let mut until = match active.flow.get() {
            ControlFlow::Poll => Some(now),
            ControlFlow::Wait => None,
            ControlFlow::WaitUntil(t) => Some(t),
        };
        let mut by = |t: Instant| until = Some(until.map_or(t, |u| u.min(t)));
        for w in &windows {
            if w.redraw.load(Relaxed) {
                by(w.frame.lock().map_or(now, |t| t + UNSEEN_FRAME));
            }
            let resized = *w.resized.lock(); // not in the `if`: the lock would be held through it
            if let Some(t) = resized {
                if t.elapsed() < SIZE_WAIT { by(t + SIZE_WAIT) } else { *w.resized.lock() = None }
            }
        }
        drop(windows);
        if !EVENTS.lock().is_empty() {
            by(now);
        }
        WL.with_borrow(|wl| {
            let wl = wl.as_ref().expect("connected");
            if let Some(r) = &wl.state.repeating {
                by(r.2);
            }
            let _ = wl.queue.flush();
        });
        wait(&conn, wake_fd, until.map(|t| t.saturating_duration_since(now)))?;
    }
    Ok(())
}

/// Sleeps until the compositor, another thread or the clock has something.
fn wait(conn: &Connection, wake: &OwnedFd, timeout: Option<Duration>) -> Result<(), String> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    // None: events are already waiting to be handled.
    let Some(guard) = WL.with_borrow(|wl| wl.as_ref().and_then(|wl| wl.queue.prepare_read())) else { return Ok(()) };
    let fd = guard.connection_fd();
    let mut fds = [PollFd::new(&fd, PollFlags::IN), PollFd::new(wake, PollFlags::IN)];
    let t = timeout.map(|d| Timespec { tv_sec: d.as_secs() as i64, tv_nsec: d.subsec_nanos() as i64 });
    match poll(&mut fds, t.as_ref()) {
        Ok(_) | Err(rustix::io::Errno::INTR) => {}
        Err(e) => return Err(format!("poll: {e}")),
    }
    let (read, woken) = (!fds[0].revents().is_empty(), !fds[1].revents().is_empty());
    if woken {
        let _ = rustix::io::read(wake.as_fd(), &mut [0u8; 8][..]);
    }
    if read {
        match guard.read() {
            Ok(_) => {}
            Err(wayland_client::backend::WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(format!("Wayland: {e}{}", conn.protocol_error().map(|p| format!(" ({} {}: {})", p.object_interface, p.code, p.message)).unwrap_or_default())),
        }
    }
    Ok(())
}

// What the compositor says.

impl CompositorHandler for State {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, s: &WlSurface, _: u32) {
        if let Some(w) = of_surface(s) {
            *w.frame.lock() = None;
        }
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: &WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: &WlOutput) {}
}

impl Dispatch<ZwlrLayerSurfaceV1, isize> for State {
    fn event(s: &mut Self, layer: &ZwlrLayerSurfaceV1, e: zwlr_layer_surface_v1::Event, id: &isize, _: &Connection, qh: &QueueHandle<Self>) {
        match e {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } if *id < 0 => {
                layer.ack_configure(serial);
                s.extra.band_configured(*id, width, height, &s.shm, &s.viewporter, qh);
            }
            zwlr_layer_surface_v1::Event::Closed if *id < 0 => s.extra.band_closed(*id),
            zwlr_layer_surface_v1::Event::Configure { serial, .. } => {
                layer.ack_configure(serial);
                if let Some(w) = find(*id) {
                    w.configured.store(true, Relaxed);
                }
            }
            // Its screen is gone: the next `sync` gives it another one.
            zwlr_layer_surface_v1::Event::Closed => {
                if let Some(w) = find(*id) {
                    let mut role = w.role.lock();
                    if role.as_ref().is_some_and(|r| r.layer == *layer) {
                        if let Some(r) = role.as_mut() {
                            (r.output, r.told) = (-1, None);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<KdeOutputOrderV1, ()> for State {
    fn event(s: &mut Self, _: &KdeOutputOrderV1, e: kde_output_order_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            kde_output_order_v1::Event::Output { output_name } => s.order_next.push(output_name),
            kde_output_order_v1::Event::Done => {
                s.order = std::mem::take(&mut s.order_next);
                s.sync_monitors();
            }
            _ => {}
        }
    }
}

impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {
        self.sync_monitors();
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {
        let before: HashMap<isize, f64> = desk::monitors().iter().map(|m| (m.id, m.scale)).collect();
        self.sync_monitors();
        for m in desk::monitors().iter().filter(|m| before.get(&m.id).is_some_and(|s| *s != m.scale)) {
            for w in WINDOWS.read().iter().filter(|w| monitor_of(&w.rect()).is_some_and(|o| o.id == m.id)) {
                send(w.id, WindowEvent::ScaleFactorChanged { scale_factor: m.scale });
            }
        }
    }
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, o: WlOutput) {
        // Still listed while this runs.
        let gone = self.outputs.info(&o).map(|i| i.id as isize);
        let mut left = desk::monitors();
        left.retain(|m| Some(m.id) != gone);
        if !left.is_empty() && !left.iter().any(|m| m.primary) {
            left[0].primary = true;
        }
        desk::set_monitors(left);
    }
}

impl SeatHandler for State {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: WlSeat, c: Capability) {
        match c {
            Capability::Pointer if self.pointer.is_none() => {
                let surface = self.compositor.create_surface(qh);
                self.pointer = self.seats.get_pointer_with_theme(qh, &seat, self.shm.wl_shm(), surface, ThemeSpec::System).ok();
                self.relative_pointer = self.pointer.as_ref().and_then(|p| self.relative.get_relative_pointer(p.pointer(), qh).ok());
                self.device = self.data.as_ref().map(|d| d.get_data_device(qh, &seat));
                self.seat = Some(seat);
            }
            Capability::Keyboard if self.keyboard.is_none() => self.keyboard = self.seats.get_keyboard::<State, State>(qh, &seat, None).ok(),
            _ => {}
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat, c: Capability) {
        match c {
            Capability::Pointer => {
                self.relative_pointer.take().iter().for_each(|r| r.destroy());
                self.pointer = None;
            }
            Capability::Keyboard => self.keyboard.take().iter().for_each(|k| k.release()),
            _ => {}
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
}

impl PointerHandler for State {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlPointer, events: &[PointerEvent]) {
        for e in events {
            let Some(w) = of_surface(&e.surface) else {
                if let Some(at) = self.extra.on_edge(&e.surface, e.position) {
                    match e.kind {
                        PointerEventKind::Leave { .. } if desk::under_cursor() == 0 => desk::set_cursor(desk::NOWHERE, 0),
                        PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => desk::set_cursor(at, 0),
                        _ => {}
                    }
                }
                continue;
            };
            let (r, s) = (w.rect(), w.scale());
            let at = (r.left as f64 + e.position.0 * s, r.top as f64 + e.position.1 * s);
            match e.kind {
                PointerEventKind::Enter { .. } => {
                    self.icon = CursorIcon::Default;
                    self.show_cursor();
                    send(w.id, WindowEvent::CursorEntered { device_id: DeviceId::dummy() });
                    self.moved(&w, at);
                }
                PointerEventKind::Leave { .. } => {
                    if desk::under_cursor() == w.id {
                        desk::set_cursor(desk::NOWHERE, 0);
                    }
                    send(w.id, WindowEvent::CursorLeft { device_id: DeviceId::dummy() });
                }
                // While a button is down the window may be moving under the pointer: `relative_pointer_motion` follows it.
                PointerEventKind::Motion { .. } if desk::any_button() && self.relative_moves => {}
                PointerEventKind::Motion { .. } => self.moved(&w, at),
                PointerEventKind::Press { button, serial, .. } | PointerEventKind::Release { button, serial, .. } => {
                    let down = matches!(e.kind, PointerEventKind::Press { .. });
                    let which = match button {
                        0x110 => MouseButton::Left,
                        0x111 => MouseButton::Right,
                        0x112 => MouseButton::Middle,
                        0x113 | 0x116 => MouseButton::Back,
                        0x114 | 0x115 => MouseButton::Forward,
                        b => MouseButton::Other(b as u16),
                    };
                    if button < 0x113 {
                        desk::set_button(button - 0x110, down);
                    }
                    if down {
                        self.relative_moves = false;
                        self.press = Some((e.surface.clone(), serial));
                    } else {
                        self.dragged = None;
                    }
                    let state = if down { ElementState::Pressed } else { ElementState::Released };
                    send(w.id, WindowEvent::MouseInput { device_id: DeviceId::dummy(), state, button: which });
                }
                PointerEventKind::Axis { horizontal, vertical, .. } => {
                    let steps = |a: &smithay_client_toolkit::seat::pointer::AxisScroll| if a.value120 != 0 { a.value120 as f32 / 120.0 } else { a.discrete as f32 };
                    let (x, y) = (steps(&horizontal), steps(&vertical));
                    // Wayland counts down and right, winit up and left.
                    let delta = if x != 0.0 || y != 0.0 {
                        MouseScrollDelta::LineDelta(-x, -y)
                    } else if horizontal.absolute != 0.0 || vertical.absolute != 0.0 {
                        MouseScrollDelta::PixelDelta(PhysicalPosition::new(-horizontal.absolute * s, -vertical.absolute * s))
                    } else {
                        continue;
                    };
                    send(w.id, WindowEvent::MouseWheel { device_id: DeviceId::dummy(), delta, phase: TouchPhase::Moved });
                }
            }
        }
    }
}

impl RelativePointerHandler for State {
    fn relative_pointer_motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &ZwpRelativePointerV1, _: &WlPointer, e: RelativeMotionEvent) {
        if !desk::any_button() {
            return;
        }
        self.relative_moves = true;
        let Some(w) = find(desk::under_cursor()) else { return };
        let s = w.scale();
        let old = desk::cursor_exact();
        let mut p = (old.0 + e.delta.0 * s, old.1 + e.delta.1 * s);
        // The pointer stops at the edge of the screens.
        let all = desk::monitors();
        let point = lucent_win::Win32::Foundation::POINT { x: p.0 as i32, y: p.1 as i32 };
        if let Some(m) = all.iter().min_by_key(|m| desk::distance(&m.rect, point)) {
            p = (p.0.clamp(m.rect.left as f64, m.rect.right as f64 - 1.0), p.1.clamp(m.rect.top as f64, m.rect.bottom as f64 - 1.0));
        }
        if let Some(d) = self.dragged.and_then(find) {
            let r = d.rect();
            let (dx, dy) = ((p.0.round() - old.0.round()) as i32, (p.1.round() - old.1.round()) as i32);
            d.place(RECT { left: r.left + dx, top: r.top + dy, right: r.right + dx, bottom: r.bottom + dy });
        }
        self.moved(&w, p);
    }
}

impl KeyboardHandler for State {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, s: &WlSurface, _: u32, _: &[u32], _: &[Keysym]) {
        let Some(w) = of_surface(s) else { return };
        // It has the keyboard: from now on a click elsewhere takes it away, as for any window.
        w.change(|want| {
            if want.focus == Focus::Take {
                want.focus = Focus::Click;
            }
        });
        desk::set_own_focus(w.id);
        send(w.id, WindowEvent::Focused(true));
        send(w.id, WindowEvent::ModifiersChanged(Modifiers(self.mods)));
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, s: &WlSurface, _: u32) {
        self.repeating = None;
        desk::set_escape(false);
        let id = of_surface(s).map_or(0, |w| w.id);
        if desk::own_focus() == id {
            desk::set_own_focus(0);
        }
        send(id, WindowEvent::Focused(false));
    }
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, _: u32, k: RawKey) {
        let id = desk::own_focus();
        if k.keysym == Keysym::Escape {
            desk::set_escape(true);
        }
        self.key(id, &k, ElementState::Pressed, false);
        let modifier = k.keysym.is_modifier_key();
        if !self.repeat.1.is_zero() && !modifier {
            self.repeating = Some((id, k, Instant::now() + self.repeat.0));
        }
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, _: u32, k: RawKey) {
        self.key(desk::own_focus(), &k, ElementState::Pressed, true);
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, _: u32, k: RawKey) {
        if k.keysym == Keysym::Escape {
            desk::set_escape(false);
        }
        if self.repeating.as_ref().is_some_and(|r| r.1.raw_code == k.raw_code) {
            self.repeating = None;
        }
        self.key(desk::own_focus(), &k, ElementState::Released, false);
    }
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, _: u32, m: RawMods, _: RawModifiers, _: u32) {
        self.mods = ModifiersState::of(m.shift, m.ctrl, m.alt, m.logo);
        desk::set_modifiers(m.shift, m.ctrl, m.alt, m.logo);
        if desk::own_focus() != 0 {
            send(desk::own_focus(), WindowEvent::ModifiersChanged(Modifiers(self.mods)));
        }
    }
    fn update_repeat_info(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, info: RepeatInfo) {
        self.repeat = match info {
            RepeatInfo::Repeat { rate, delay } => (Duration::from_millis(delay as u64), Duration::from_secs(1) / rate.get()),
            RepeatInfo::Disable => (Duration::ZERO, Duration::ZERO),
        };
    }
}

// Files and texts dragged over a window.

fn hover(i: &Incoming, at: Option<(i32, i32)>) {
    if let Some(h) = dnd::HOOKS.get() {
        (h.hover)(i.window, at, i.payload.lock().as_ref());
    }
}

impl DataDeviceHandler for State {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, d: &WlDataDevice, x: f64, y: f64, s: &WlSurface) {
        let Some(w) = of_surface(s) else { return };
        let Some(offer) = self.device.as_ref().filter(|v| v.inner() == d).and_then(|v| v.data().drag_offer()) else { return };
        let mime = offer.with_mime_types(|m| ["text/uri-list", "text/plain;charset=utf-8", "text/plain"].into_iter().find(|w| m.iter().any(|m| m == w)));
        let Some(mime) = mime.filter(|_| dnd::accepts(w.id)) else {
            offer.accept_mime_type(offer.serial, None);
            return;
        };
        offer.accept_mime_type(offer.serial, Some(mime.into()));
        offer.set_actions(DndAction::Copy, DndAction::Copy);
        let payload = Arc::new(Mutex::new(None));
        let (tx, ready) = std::sync::mpsc::channel();
        if let Ok(mut pipe) = offer.receive(mime.into()) {
            let out = payload.clone();
            std::thread::spawn(move || {
                let mut v = Vec::new();
                let _ = std::io::Read::read_to_end(&mut pipe, &mut v);
                *out.lock() = Some(dnd::Payload::of(mime, &String::from_utf8_lossy(&v)));
                let _ = tx.send(());
            });
        }
        let (r, k) = (w.rect(), w.scale());
        let at = (r.left + (x * k) as i32, r.top + (y * k) as i32);
        let i = Incoming { window: w.id, at, offer, payload, ready: Some(ready) };
        hover(&i, Some(at));
        self.incoming = Some(i);
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        if let Some(i) = self.incoming.take() {
            hover(&i, None);
        }
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, x: f64, y: f64) {
        let Some(i) = self.incoming.as_mut() else { return };
        let Some(w) = find(i.window) else { return };
        let (r, k) = (w.rect(), w.scale());
        i.at = (r.left + (x * k) as i32, r.top + (y * k) as i32);
        hover(i, Some(i.at));
    }
    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}
    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        let Some(mut i) = self.incoming.take() else { return };
        // The bytes may still be on their way.
        std::thread::spawn(move || {
            if let Some(r) = i.ready.take() {
                let _ = r.recv_timeout(Duration::from_secs(5));
            }
            let what = i.payload.lock().take();
            i.offer.finish();
            i.offer.destroy();
            wake();
            if let Some(h) = dnd::HOOKS.get() {
                match what {
                    Some(p) => (h.drop)(i.window, i.at.0, i.at.1, p),
                    None => (h.hover)(i.window, None, None),
                }
            }
        });
    }
}

impl DataOfferHandler for State {
    fn source_actions(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
    fn selected_action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
}

impl DataSourceHandler for State {
    fn accept_mime(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: Option<String>) {}
    fn send_request(&mut self, _: &Connection, _: &QueueHandle<Self>, s: &WlDataSource, mime: String, mut fd: WritePipe) {
        let Some(o) = self.outgoing.as_ref().filter(|o| o.source.inner() == s) else { return };
        let Some(data) = o.formats.iter().find(|f| f.0 == mime).map(|f| f.1.clone()) else { return };
        std::thread::spawn(move || {
            let _ = std::io::Write::write_all(&mut fd, &data);
        });
    }
    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {
        self.end_drag_out(false);
    }
    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}
    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {
        self.end_drag_out(true);
    }
    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {}
}

impl ShmHandler for State {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(State);
delegate_output!(State);
delegate_seat!(State);
delegate_pointer!(State);
delegate_relative_pointer!(State);
delegate_keyboard!(State);
delegate_shm!(State);
delegate_data_device!(State);
delegate_registry!(State);
delegate_noop!(State: ignore ZwlrLayerShellV1);
delegate_noop!(State: ignore WpViewporter);
delegate_noop!(State: ignore WpViewport);
delegate_noop!(State: ignore WpAlphaModifierV1);
delegate_noop!(State: ignore WpAlphaModifierSurfaceV1);
