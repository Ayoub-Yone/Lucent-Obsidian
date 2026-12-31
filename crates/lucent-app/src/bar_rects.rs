//! Where a bar's window goes on its screen, and what of it may show there. The same on Windows and Linux.

use windows::Win32::Foundation::RECT;

/// Window-local clip rect `[left, top, right, bottom]` of the strip `0..width x top..top+height` intersected with
/// `monitor` (where `origin` is the native window's top-left in screen space). Keeps a dock's transparent `PAD`
/// overhang from sliding across the seam onto an adjacent monitor.
pub fn clip_rect_to_monitor(origin: (i32, i32), width: i32, top: i32, height: i32, monitor: RECT) -> [i32; 4] {
    let l = (monitor.left - origin.0).clamp(0, width);
    let t = (monitor.top - origin.1).clamp(top, top + height);
    let r = (monitor.right - origin.0).clamp(l, width);
    let b = (monitor.bottom - origin.1).clamp(t, top + height);
    [l, t, r, b]
}

/// The dock window (physical px): the whole width of `work`, `height` CSS px tall, its bottom `offset - pad` CSS px
/// above the work area's bottom so that a pill sitting `pad` above the window's bottom is `offset` above the work area.
/// Full width so the capsule can grow, and menus open anywhere, without ever resizing the swapchain.
/// The dock window on its edge (`position`: bottom / top / left / right). A left / right window is `height` wide
/// (the column and the popups beside it) and as tall as the work area, offset by `offset - pad` from its edge like
/// top / bottom. `sx`: `scale` across (narrower on a stretched screen).
pub fn bar_rect(work: RECT, scale: f64, sx: f64, height: f64, pad: f64, offset: f64, position: &str) -> RECT {
    let across = (height * sx).round() as i32;
    let side_offset = || {
        let room = ((work.right - work.left - across) as f64 / sx + pad).max(0.0);
        ((offset.min(room) - pad) * sx).round() as i32
    };
    match position {
        "left" => {
            let l = work.left + side_offset();
            RECT { left: l, top: work.top, right: l + across, bottom: work.bottom }
        }
        "right" => {
            let r = work.right - side_offset();
            RECT { left: r - across, top: work.top, right: r, bottom: work.bottom }
        }
        _ => window_rect(work, scale, height, pad, offset, position == "top"),
    }
}

fn window_rect(work: RECT, scale: f64, height: f64, pad: f64, offset: f64, top: bool) -> RECT {
    let h = (height * scale).round() as i32;
    // A dock dragged far from its edge stays on its screen (the pad may still hang past the far edge).
    let room = ((work.bottom - work.top - h) as f64 / scale + pad).max(0.0);
    let off = ((offset.min(room) - pad) * scale).round() as i32;
    if top {
        // Mirrored: the pill sits `offset` below the work area's top, the window grows downward.
        let t = work.top + off;
        return RECT { left: work.left, top: t, right: work.right, bottom: t + h };
    }
    // The transparent pad may hang below the work area (over the taskbar): the pill itself sits `offset` above it.
    let bottom = work.bottom - off;
    RECT { left: work.left, top: bottom - h, right: work.right, bottom }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dock_spans_the_work_area_and_hangs_its_pad_below_it() {
        // 2560x1440 at 150 %, taskbar 72 px tall: work area ends at 1368. 226 css px tall, pad 23, gap 10.
        let work = RECT { left: 0, top: 0, right: 2560, bottom: 1368 };
        let r = window_rect(work, 1.5, 226.0, 23.0, 10.0, false);
        assert_eq!((r.left, r.right, r.bottom - r.top), (0, 2560, 339));
        // The pad (23 px) is larger than the gap (10 px): the window hangs 13 css px below the work area.
        assert_eq!(r.bottom, 1388);
        // A second monitor left of the primary (negative x) keeps its own origin.
        let r = window_rect(RECT { left: -2560, top: 0, right: 0, bottom: 1440 }, 1.0, 226.0, 23.0, 10.0, false);
        assert_eq!((r.left, r.right, r.bottom), (-2560, 0, 1453));
        // A top dock mirrors it: the pill 10 px under the top edge, the window growing downward.
        let r = window_rect(work, 1.0, 226.0, 23.0, 10.0, true);
        assert_eq!((r.top, r.bottom), (-13, 213));
        // Dragged far up: the window stays on its screen.
        let r = window_rect(work, 1.0, 226.0, 23.0, 4000.0, false);
        assert_eq!(r.top, 0);
    }

    #[test]
    fn side_bar_rect_applies_edge_offset_and_clamps_to_work_area() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let l0 = bar_rect(work, 1.0, 1.0, 760.0, 23.0, 0.0, "left");
        assert_eq!((l0.left, l0.right, l0.top, l0.bottom), (-23, 737, 0, 1080));
        let l10 = bar_rect(work, 1.0, 1.0, 760.0, 23.0, 10.0, "left");
        assert_eq!((l10.left, l10.right), (-13, 747));
        let l48 = bar_rect(work, 1.0, 1.0, 760.0, 23.0, 48.0, "left");
        assert_eq!((l48.left, l48.right), (25, 785));
        let l_dpi = bar_rect(work, 1.5, 1.5, 760.0, 23.0, 48.0, "left");
        assert_eq!((l_dpi.left, l_dpi.right), (38, 1178));

        let r0 = bar_rect(work, 1.0, 1.0, 760.0, 23.0, 0.0, "right");
        assert_eq!((r0.left, r0.right), (1183, 1943));
        let r48 = bar_rect(work, 1.0, 1.0, 760.0, 23.0, 48.0, "right");
        assert_eq!((r48.left, r48.right), (1135, 1895));

        let l_max = bar_rect(work, 1.0, 1.0, 760.0, 23.0, 4000.0, "left");
        assert_eq!(l_max.right, 1920);
        let r_max = bar_rect(work, 1.0, 1.0, 760.0, 23.0, 4000.0, "right");
        assert_eq!(r_max.left, 0);
    }

    #[test]
    fn clip_rect_to_monitor_clips_only_overhang_past_monitor_edge() {
        // Bottom dock on upper stacked monitor inside v3.0.30's tall native window.
        let top_mon = RECT { left: 117, top: -768, right: 1477, bottom: 0 };
        assert_eq!(clip_rect_to_monitor((117, -768), 1360, 635, 156, top_mon), [0, 635, 1360, 768]);

        // Top dock on lower stacked monitor overhanging upward by 23 px.
        let bot_mon = RECT { left: 0, top: 0, right: 1600, bottom: 900 };
        assert_eq!(clip_rect_to_monitor((0, -23), 1600, 0, 156, bot_mon), [0, 23, 1600, 156]);

        // Strip fully inside its monitor keeps its exact bounds.
        assert_eq!(clip_rect_to_monitor((0, 0), 1600, 744, 156, bot_mon), [0, 744, 1600, 900]);

        // Side overhang clipped horizontally.
        assert_eq!(clip_rect_to_monitor((-23, 0), 203, 0, 900, bot_mon), [23, 0, 203, 900]);
    }
}
