//! Gmail unread + today's delta; X, YouTube, Instagram and TikTok follower / subscriber counters
//! (SocialMailWidgets.tsx). A click opens the inbox or the profile in the browser (core `open_target`).

use super::data::{num, text};
use super::provider::{self, Mark, parts};
use super::ui::{GREEN, RED, Ui};
use super::{Act, DockWidget, Need, Span, format};
use crate::ui::paint::Align;

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    Some(match id {
        "gmail" => Box::new(Gmail),
        "x" => Box::new(Social { id: "x", name: "X" }),
        "youtube" => Box::new(Social { id: "youtube", name: "YouTube" }),
        "instagram" => Box::new(Social { id: "instagram", name: "Instagram" }),
        "tiktok" => Box::new(Social { id: "tiktok", name: "TikTok" }),
        "links" => Box::new(Links),
        _ => return None,
    })
}

/// The big count of a 1x1 tile: a Small dock's tile is narrower than « 3,857 » at that size, so the count
/// shrinks to fit (down to the small text size) instead of being truncated to « 3,… ».
fn count_size(ui: &mut Ui, text: &str, w: f32) -> f32 {
    let (big, small) = (ui.cx.size.font + 5.0, ui.cx.size.small);
    let tw = ui.measure(text, big, 600);
    if tw > w && tw > 0.0 { (big * w / tw).max(small) } else { big }
}

struct Gmail;

impl DockWidget for Gmail {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        let v = provider::view(cx, "gmail");
        let Some(d) = v.data else {
            provider::state_tile(ui, r, span, "gmail", Mark::Brand("gmail"), "Gmail", &v);
            return;
        };
        if ui.card(r, true) {
            ui.act(Act::OpenTarget("https://mail.google.com/mail/u/0/#inbox".into()));
        }
        let unread = num(d, "unread").unwrap_or(0.0);
        if provider::stacked(ui, r, span, "gmail", &format::count(cx.lang, unread), cx.theme.text) {
            return;
        }
        let x = provider::mark(ui, r, "gmail", 22.0);
        let cy = r[1] + r[3] / 2.0;
        let w = r[2] - x - 10.0;
        let (text_c, muted) = (cx.theme.text, cx.theme.muted);
        let count = format::count(cx.lang, unread);
        if span == Span::One {
            if unread > 0.0 {
                let label = if unread > 99.0 { "99+".to_string() } else { (unread as i64).to_string() };
                provider::badge(ui, r, 22.0, &label, RED);
            }
            let fs = count_size(ui, &count, w);
            ui.label_ltr(&count, fs, 600, ui.at(r, x, w), w, cy, if cx.rtl { Align::End } else { Align::Start }, text_c);
            return;
        }
        parts(ui, r, x, w, cy - crate::widgets::ls(7.0), cx.size.font, 600, &[(&count, text_c), (cx.t("gmail.unread"), text_c)]);
        let today = cx.tf("social.today", &[("delta", &format::signed(cx.lang, num(d, "today").unwrap_or(0.0)))]);
        ui.label(&today, cx.size.small, 400, ui.at(r, x, w), w, cy + crate::widgets::ls(8.0), Align::Start, muted);
    }

    fn needs(&self, _open: bool) -> Vec<Need> {
        vec![Need::Providers]
    }
}

struct Social {
    id: &'static str,
    name: &'static str,
}

impl Social {
    /// The page a click opens (the account's profile, YouTube's studio).
    fn url(&self, handle: &str) -> String {
        let h = handle.trim_start_matches('@');
        match self.id {
            "x" => format!("https://x.com/{h}"),
            "youtube" => "https://studio.youtube.com".into(),
            "tiktok" => format!("https://www.tiktok.com/@{h}"),
            _ => format!("https://www.instagram.com/{h}"),
        }
    }
}

impl DockWidget for Social {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        let v = provider::view(cx, self.id);
        let Some(d) = v.data else {
            provider::state_tile(ui, r, span, self.id, Mark::Brand(self.id), self.name, &v);
            return;
        };
        if ui.card(r, true) {
            ui.act(Act::OpenTarget(self.url(text(d, "handle"))));
        }
        let followers = format::count(cx.lang, num(d, "followers").unwrap_or(0.0));
        if provider::stacked(ui, r, span, self.id, &followers, cx.theme.text) {
            return;
        }
        let x = provider::mark(ui, r, self.id, 22.0);
        let cy = r[1] + r[3] / 2.0;
        let w = r[2] - x - 10.0;
        let fs = count_size(ui, &followers, w);
        ui.label_ltr(&followers, fs, 600, ui.at(r, x, w), w, cy - crate::widgets::ls(6.0), if cx.rtl { Align::End } else { Align::Start }, cx.theme.text);
        let delta = num(d, "deltaToday").unwrap_or(0.0);
        let c = if delta >= 0.0 { GREEN } else { RED };
        let signed = format::signed(cx.lang, delta);
        let small = cx.size.small;
        if span == Span::One {
            ui.label_ltr(&signed, small, 400, ui.at(r, x, w), w, cy + crate::widgets::ls(9.0), if cx.rtl { Align::End } else { Align::Start }, c);
            return;
        }
        let metric = if text(d, "metric") == "subscribers" { cx.t("social.subscribers") } else { cx.t("social.followers") };
        let today = cx.tf("social.today", &[("delta", &signed)]);
        parts(ui, r, x, w, cy + crate::widgets::ls(9.0), small, 400, &[(metric, cx.theme.muted), ("·", cx.theme.muted), (&today, c)]);
    }

    fn needs(&self, _open: bool) -> Vec<Need> {
        vec![Need::Providers]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_links_drop_the_at_sign() {
        let s = |id| Social { id, name: "" };
        assert_eq!(s("x").url("@lucent"), "https://x.com/lucent");
        assert_eq!(s("tiktok").url("lucent"), "https://www.tiktok.com/@lucent");
        assert_eq!(s("instagram").url("@lucent"), "https://www.instagram.com/lucent");
        assert_eq!(s("youtube").url("@lucent"), "https://studio.youtube.com");
    }
}

/// « Lucent links »: the Discord server and the GitHub page (releases, issues) one click away on the bar.
struct Links;

impl DockWidget for Links {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        let rows: [(&str, &str); 2] = [("Discord", crate::settings::DISCORD_URL), ("GitHub", crate::settings::GITHUB_URL)];
        let half = r[2] / 2.0;
        let s = 18.0;
        for (i, (name, url)) in rows.into_iter().enumerate() {
            let b = [ui.at(r, i as f32 * half, half), r[1], half, r[3]];
            if ui.hovered(b) {
                ui.quad(lucent_render::Quad::new(b[0] + 2.0, b[1] + 2.0, b[2] - 4.0, b[3] - 4.0, cx.theme.card_hover).radius(cx.card_radius - 2.0));
            }
            if ui.clicked(b) {
                ui.act(Act::Open(url.into()));
            }
            let cy = b[1] + b[3] / 2.0;
            let ix = if span == Span::One { b[0] + (b[2] - s) / 2.0 } else { ui.at(b, 8.0, s) };
            if i == 0 {
                ui.app_icon(crate::settings::DISCORD_ICON, [ix, cy - s / 2.0, s, s]);
            } else {
                super::brand::brand(ui, "github", ix, cy - s / 2.0, s);
            }
            if span != Span::One {
                let w = b[2] - 8.0 - s - 6.0 - 4.0;
                ui.label(name, cx.size.small, 600, ui.at(b, 8.0 + s + 6.0, w), w, cy, Align::Start, cx.theme.text);
            }
        }
    }
}
