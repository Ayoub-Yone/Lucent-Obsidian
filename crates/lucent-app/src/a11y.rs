//! Screen readers (Narrator, NVDA) through AccessKit: each frame of a panel lists its text and its controls
//! (`ui::A11y`), sent as a flat tree under the window; the reader's « click » / « focus » come back as keyboard focus
//! and activation on the same control. On Linux the same tree goes to Orca, over the desktop's accessibility bus.

use crate::widgets::ui::A11y;
use accesskit::{Action, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, Node, NodeId, Rect, Role, Toggled, TreeId, TreeInfo, TreeUpdate};
use std::sync::{Arc, Mutex};
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

/// Requests from the screen reader, drained by the panel each frame: (control index, activate).
pub type Requests = Arc<Mutex<Vec<(usize, bool)>>>;

struct Init;
impl ActivationHandler for Init {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        None
    }
}

struct Acts(Requests, Arc<Window>, Arc<Mutex<Vec<Option<usize>>>>);
impl ActionHandler for Acts {
    fn do_action(&mut self, r: ActionRequest) {
        let click = matches!(r.action, Action::Click);
        if !click && !matches!(r.action, Action::Focus) {
            return;
        }
        // Node ids map to frame nodes; only controls (with a keyboard stop) act.
        let stop = self.2.lock().ok().and_then(|s| (r.target_node.0 as usize).checked_sub(1).and_then(|i| s.get(i).copied().flatten()));
        if let (Some(i), Ok(mut q)) = (stop, self.0.lock()) {
            q.push((i, click));
            self.1.request_redraw();
        }
    }
}

struct Off;
impl DeactivationHandler for Off {
    fn deactivate_accessibility(&mut self) {}
}

pub struct Access {
    #[cfg(windows)]
    adapter: accesskit_winit::Adapter,
    #[cfg(not(windows))]
    adapter: accesskit_unix::Adapter,
    pub requests: Requests,
    stops: Arc<Mutex<Vec<Option<usize>>>>,
}

impl Access {
    /// Before the window is first shown (AccessKit requires it).
    pub fn new(event_loop: &ActiveEventLoop, window: &Arc<Window>) -> Access {
        let requests = Requests::default();
        let stops = Arc::new(Mutex::new(Vec::new()));
        let acts = Acts(requests.clone(), window.clone(), stops.clone());
        #[cfg(windows)]
        let adapter = accesskit_winit::Adapter::with_direct_handlers(event_loop, window, Init, acts, Off);
        #[cfg(not(windows))]
        let (_, adapter) = (event_loop, accesskit_unix::Adapter::new(Init, acts, Off));
        Access { adapter, requests, stops }
    }

    pub fn event(&mut self, window: &Window, e: &WindowEvent) {
        #[cfg(windows)]
        self.adapter.process_event(window, e);
        #[cfg(not(windows))]
        match (e, crate::hwnd_of(window).ok().and_then(crate::overlay::actual_rect)) {
            (WindowEvent::Focused(on), _) => self.adapter.update_window_focus_state(*on),
            (WindowEvent::Moved(_) | WindowEvent::Resized(_), Some(r)) => {
                let r = Rect { x0: r.left as f64, y0: r.top as f64, x1: r.right as f64, y1: r.bottom as f64 };
                self.adapter.set_root_window_bounds(r, r);
            }
            _ => {}
        }
    }

    /// The frame's nodes, `scale` = CSS px to window px (across, down); `focus` = the focused control (keyboard stop index).
    pub fn update(&mut self, title: &str, nodes: &[A11y], scale: (f64, f64), focus: Option<usize>) {
        if let Ok(mut s) = self.stops.lock() {
            *s = nodes.iter().map(|n| n.stop).collect();
        }
        self.adapter.update_if_active(|| tree(title, nodes, scale, focus));
    }
}

pub fn tree(title: &str, nodes: &[A11y], scale: (f64, f64), focus: Option<usize>) -> TreeUpdate {
    let root = NodeId(0);
    let mut out = Vec::with_capacity(nodes.len() + 1);
    let mut kids = Vec::with_capacity(nodes.len());
    for (i, n) in nodes.iter().enumerate() {
        let id = NodeId(i as u64 + 1);
        let mut node = Node::new(n.role);
        if !n.name.is_empty() {
            node.set_label(n.name.clone());
        }
        let [x, y, w, h] = n.rect.map(f64::from);
        let r = [x * scale.0, y * scale.1, w * scale.0, h * scale.1];
        node.set_bounds(Rect { x0: r[0], y0: r[1], x1: r[0] + r[2], y1: r[1] + r[3] });
        if let Some(t) = n.toggled {
            node.set_toggled(if t { Toggled::True } else { Toggled::False });
        }
        if let Some(v) = n.value {
            node.set_numeric_value(v as f64 * 100.0);
            node.set_min_numeric_value(0.0);
            node.set_max_numeric_value(100.0);
        }
        if n.stop.is_some() {
            node.add_action(Action::Click);
            node.add_action(Action::Focus);
        }
        kids.push(id);
        out.push((id, node));
    }
    let mut w = Node::new(Role::Window);
    w.set_label(title.to_string());
    w.set_children(kids);
    out.insert(0, (root, w));
    let focus = focus.and_then(|f| nodes.iter().position(|n| n.stop == Some(f))).map_or(root, |i| NodeId(i as u64 + 1));
    TreeUpdate { nodes: out, tree: Some(TreeInfo::new(root)), tree_id: TreeId::ROOT, focus }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tree_names_controls_and_follows_the_focus() {
        let n = [
            A11y { role: Role::Label, name: "Mode Clear".into(), rect: [0.0, 0.0, 10.0, 10.0], toggled: None, value: None, stop: None },
            A11y { role: Role::Switch, name: "Mode Clear".into(), rect: [20.0, 0.0, 46.0, 26.0], toggled: Some(true), value: None, stop: Some(0) },
        ];
        let t = tree("Settings", &n, (2.0, 2.0), Some(0));
        assert_eq!(t.nodes.len(), 3);
        assert_eq!(t.focus, NodeId(2));
        assert_eq!(t.nodes[2].1.toggled(), Some(Toggled::True));
        assert_eq!(t.nodes[2].1.bounds().map(|b| b.x1), Some(132.0));
        assert_eq!(tree("x", &n, (1.0, 1.0), None).focus, NodeId(0));
    }
}
