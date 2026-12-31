//! Programs of this PC in a tile: Tailscale, Docker, the local AI apps and GitHub pull requests (`providers::tools`). One
//! look for the four: a mark and two lines on the bar, and a panel with a row per device, container, model or request.

use chrono::{DateTime, Local};
use lucent_render::{Quad, Rgba};
use serde_json::Value;

use super::data::{flag, list, num, text};
use super::ui::{AMBER, GREEN, RED, Ui, glyph};
use super::{Act, Cx, DockWidget, Need, Span, brand, format, provider};
use crate::ui::paint::Align;

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    Some(Box::new(Tool { kind: Kind::of(id)? }))
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Tailscale,
    Docker,
    LocalAi,
    PullRequests,
}

impl Kind {
    fn of(id: &str) -> Option<Kind> {
        Some(match id {
            "tailscale" => Kind::Tailscale,
            "docker" => Kind::Docker,
            "local-ai" => Kind::LocalAi,
            "pull-requests" => Kind::PullRequests,
            _ => return None,
        })
    }

    fn id(self) -> &'static str {
        match self {
            Kind::Tailscale => "tailscale",
            Kind::Docker => "docker",
            Kind::LocalAi => "local-ai",
            Kind::PullRequests => "pull-requests",
        }
    }

    fn need(self) -> Need {
        match self {
            Kind::Tailscale => Need::Tailscale,
            Kind::Docker => Need::Docker,
            Kind::LocalAi => Need::LocalAi,
            Kind::PullRequests => Need::PullRequests,
        }
    }

    /// Its tile in `brand`.
    fn mark(self) -> &'static str {
        if self == Kind::PullRequests { "github" } else { self.id() }
    }

    /// Where to get it.
    fn site(self) -> &'static str {
        match self {
            Kind::Tailscale => "https://tailscale.com/download",
            Kind::Docker => "https://www.docker.com/products/docker-desktop/",
            Kind::LocalAi => "https://ollama.com/download",
            Kind::PullRequests => "https://github.com/pulls",
        }
    }
}

/// A button: its words, what it does, and the target it is busy with meanwhile.
struct Button {
    label: String,
    act: Act,
    target: String,
}

struct Row {
    dot: Rgba,
    name: String,
    sub: String,
    /// A word at the row's end, in the accent colour.
    tag: Option<String>,
    button: Option<Button>,
    /// A click on the row itself.
    open: Option<Act>,
}

/// Everything a tile and its panel say.
#[derive(Default)]
struct View {
    title: String,
    sub: String,
    /// The small tile's figure.
    big: String,
    /// What is wrong there, in amber before `sub`; the small tile's figure turns amber with it.
    warn: String,
    header: String,
    button: Option<Button>,
    /// Buttons under a panel with nothing else to show (start the app, get it).
    offers: Vec<Button>,
    /// A gauge over the rows: its words, its figures, 0..1.
    gauge: Option<(String, String, f32)>,
    /// Groups of rows, each under its title ("" = none).
    groups: Vec<(String, Vec<Row>)>,
    footer: Option<(String, Act)>,
}

struct Tool {
    kind: Kind,
}

fn since(cx: &Cx, v: &Value, key: &str) -> Option<i64> {
    let at = DateTime::parse_from_rfc3339(v.get(key)?.as_str()?).ok()?;
    Some((cx.now - at.with_timezone(&Local)).num_seconds())
}

/// "5 min ago", "3 h ago", "2 d ago".
fn ago(cx: &Cx, secs: i64) -> String {
    let m = secs.max(0) / 60;
    let (key, n) = if m < 60 { ("tools.agoMin", m.max(1)) } else if m < 48 * 60 { ("tools.agoHours", m / 60) } else { ("tools.agoDays", m / 1440) };
    cx.tf(key, &[("n", &n.to_string())])
}

/// How long: "12 min", "3 h", "5 d" without its « ago ».
fn lasting(cx: &Cx, secs: i64) -> String {
    if secs >= 48 * 3600 { cx.tf("tools.days", &[("n", &(secs / 86_400).to_string())]) } else { format::duration(cx.lang, (secs.max(60) / 60 * 60) as f64) }
}

fn joined(parts: impl IntoIterator<Item = String>) -> String {
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// The words of a count that is not zero.
fn some(cx: &Cx, key: &'static str, n: f64) -> String {
    if n > 0.0 { cx.tf(key, &[("n", &format::int(cx.lang, n))]) } else { String::new() }
}

impl Tool {
    fn name(&self, cx: &Cx) -> &'static str {
        cx.t(match self.kind {
            Kind::Tailscale => "widget.tailscale.name",
            Kind::Docker => "widget.docker.name",
            Kind::LocalAi => "widget.local-ai.name",
            Kind::PullRequests => "widget.pull-requests.name",
        })
    }

    fn state<'a>(&self, cx: &Cx<'a>) -> &'a Value {
        cx.data.get(&format!("tools:{}", self.kind.id()))
    }

    fn act(&self, verb: &'static str, target: &str) -> Act {
        Act::Tool(self.kind.id(), verb, target.to_string())
    }

    fn button(&self, label: String, verb: &'static str, target: &str) -> Button {
        Button { label, act: self.act(verb, target), target: target.to_string() }
    }

    fn view(&self, cx: &Cx) -> View {
        let state = self.state(cx);
        let name = self.name(cx).to_string();
        let plain = |sub: String| View { title: name.clone(), header: sub.clone(), sub, big: "–".into(), ..View::default() };
        let start = |app: &str, target: &str, verb| self.button(cx.tf("tools.startApp", &[("name", app)]), verb, target);
        let d = &state["data"];
        match text(state, "status") {
            "ok" => match self.kind {
                Kind::Tailscale => self.tailscale(cx, d),
                Kind::Docker => self.docker(cx, d),
                Kind::LocalAi => self.local_ai(cx, d),
                Kind::PullRequests => self.pull_requests(cx, d),
            },
            "off" => {
                let mut v = plain(cx.t("tools.off").into());
                match self.kind {
                    Kind::Docker if !text(d, "app").is_empty() => v.offers.push(start("Docker Desktop", "app", "app")),
                    Kind::LocalAi => v.offers = list(d, "apps").iter().map(|a| start(text(a, "name"), text(a, "id"), "start")).collect(),
                    _ => {}
                }
                v
            }
            "missing" => {
                let mut v = plain(cx.t("tools.missing").into());
                let app = if self.kind == Kind::LocalAi { "Ollama" } else { &name };
                v.offers.push(Button { label: cx.tf("tools.get", &[("name", app)]), act: Act::OpenTarget(self.kind.site().into()), target: "-".into() });
                v
            }
            "setup" => {
                let mut v = plain(cx.t("common.setup").into());
                v.offers.push(Button { label: cx.t("common.setup").into(), act: Act::Setup("github".into()), target: "-".into() });
                v
            }
            "error" => View { warn: text(state, "error").into(), ..plain(String::new()) },
            _ => plain(cx.t("common.loading").into()),
        }
    }

    fn tailscale(&self, cx: &Cx, d: &Value) -> View {
        let name = self.name(cx).to_string();
        if flag(d, "signedOut") {
            return View { title: name, sub: cx.t("tools.signedOut").into(), header: cx.t("tools.signedOut").into(), big: "–".into(), ..View::default() };
        }
        let on = flag(d, "on");
        let devices = list(d, "devices");
        let up = devices.iter().filter(|x| flag(x, "online")).count();
        let connected = cx.t(if on { "net.connectedShort" } else { "net.notConnected" }).to_string();
        let count = cx.tf("tools.online", &[("on", &up.to_string()), ("n", &devices.len().to_string())]);
        let rows = devices
            .iter()
            .map(|x| {
                let (this, online, ip) = (flag(x, "this"), flag(x, "online"), text(x, "ip"));
                let state = if online {
                    cx.t("tools.isOnline").to_string()
                } else {
                    joined([cx.t("network.offline").to_string(), since(cx, x, "seen").map(|s| ago(cx, s)).unwrap_or_default()])
                };
                Row {
                    dot: if online { GREEN } else { cx.theme.faint },
                    name: text(x, "name").into(),
                    sub: joined([if this { cx.t("tools.thisPc").to_string() } else { state }, if flag(x, "exit") { cx.t("tools.exitNode").to_string() } else { String::new() }]),
                    tag: None,
                    button: (!ip.is_empty()).then(|| Button { label: cx.t("tools.copyIp").into(), act: Act::CopyText(ip.into()), target: format!("ip:{ip}") }),
                    open: None,
                }
            })
            .collect();
        View {
            title: if on { connected.clone() } else { name },
            sub: if on { count.clone() } else { connected.clone() },
            big: if on { format!("{up}/{}", devices.len()) } else { "–".into() },
            header: if on { count } else { connected },
            button: Some(if on { self.button(cx.t("net.disconnect").into(), "down", "") } else { self.button(cx.t("net.connect").into(), "up", "") }),
            groups: vec![(String::new(), rows)],
            ..View::default()
        }
    }

    fn docker(&self, cx: &Cx, d: &Value) -> View {
        let all = list(d, "containers");
        let up = all.iter().filter(|c| flag(c, "running")).count();
        let ill = all.iter().any(|c| flag(c, "unhealthy"));
        let warn = if ill { cx.t("tools.unhealthy").to_string() } else { String::new() };
        let stopped = some(cx, "tools.nStopped", (all.len() - up) as f64);
        let running = cx.tf("tools.nRunning", &[("n", &up.to_string())]);
        let rows = all
            .iter()
            .map(|c| {
                let (on, id, state) = (flag(c, "running"), text(c, "id"), text(c, "state"));
                let bad = flag(c, "unhealthy") || state == "restarting";
                let word = match state {
                    "restarting" => "tools.restarting",
                    "paused" => "media.paused",
                    _ if bad => "tools.unhealthy",
                    _ if on => "tools.running",
                    "created" => "tools.neverRun",
                    _ if flag(c, "failed") => "tools.crashed",
                    _ => "tools.stopped",
                };
                let time = since(cx, c, "since").map(|s| if on { lasting(cx, s) } else { ago(cx, s) }).unwrap_or_default();
                let ports = list(c, "ports").iter().take(2).filter_map(Value::as_u64).map(|p| format!("\u{200e}:{p}")).collect::<Vec<_>>().join(" ");
                Row {
                    dot: if bad { AMBER } else if on { GREEN } else if flag(c, "failed") { RED } else { cx.theme.faint },
                    name: text(c, "name").into(),
                    sub: joined([cx.t(word).to_string(), time, if on { ports } else { String::new() }]),
                    tag: None,
                    button: Some(if on { self.button(cx.t("tools.stop").into(), "stop", id) } else { self.button(cx.t("common.start").into(), "start", id) }),
                    open: None,
                }
            })
            .collect();
        let none = all.is_empty();
        let first = if none { self.name(cx).to_string() } else { running.clone() };
        let second = if none { cx.t("tools.noContainers").to_string() } else if stopped.is_empty() && !ill { self.name(cx).into() } else { stopped.clone() };
        View { title: first, sub: second, big: up.to_string(), warn, header: if none { cx.t("tools.noContainers").into() } else { joined([running, stopped]) }, groups: vec![(String::new(), rows)], ..View::default() }
    }

    fn local_ai(&self, cx: &Cx, d: &Value) -> View {
        let models = list(d, "models");
        let gb = |v: f64| format::gb(cx.lang, v / 1e9);
        // What it takes on the graphics card when the app says it, else its whole size.
        let size = |m: &Value| num(m, "vram").filter(|v| *v > 0.0).or_else(|| num(m, "bytes")).unwrap_or(0.0);
        let loaded: Vec<&Value> = models.iter().filter(|m| flag(m, "loaded")).collect();
        let total: f64 = loaded.iter().map(|m| size(m)).sum();
        let app = |m: &Value| if text(m, "app") == "ollama" { "Ollama" } else { "LM Studio" };
        let rows = models
            .iter()
            .map(|m| {
                let on = flag(m, "loaded");
                // Negative while it is still ahead. Kept for years = for good.
                let left = since(cx, m, "until").map(|s| -s).filter(|s| on && (0..=7 * 86_400).contains(s));
                let state = left.map(|s| cx.tf("tools.unloadsIn", &[("time", &lasting(cx, s))])).unwrap_or_default();
                let target = format!("{}/{}", text(m, "app"), text(m, "id"));
                Row {
                    dot: if on { GREEN } else { cx.theme.faint },
                    name: text(m, "name").into(),
                    sub: joined([app(m).to_string(), gb(size(m)), state]),
                    tag: None,
                    button: Some(if on { self.button(cx.t("tools.unload").into(), "unload", &target) } else { self.button(cx.t("tools.load").into(), "load", &target) }),
                    open: None,
                }
            })
            .collect();
        let gauge = cx.data.sample().and_then(|s| num(s, "vramUsedGb").zip(num(s, "vramTotalGb"))).filter(|(_, t)| *t > 0.0).map(|(u, t)| (cx.t("tools.vram").to_string(), format!("{} / {}", format::max_decimal(cx.lang, u, 1), format::gb(cx.lang, t)), (u / t) as f32));
        let idle = cx.t("tools.noModel").to_string();
        let (title, sub) = match loaded.as_slice() {
            [] => (self.name(cx).to_string(), idle),
            [m] => (text(m, "name").to_string(), joined([app(m).to_string(), gb(total)])),
            many => (cx.tf("tools.nLoaded", &[("n", &many.len().to_string())]), gb(total)),
        };
        let header = list(d, "apps").iter().filter(|a| flag(a, "running")).map(|a| text(a, "name")).collect::<Vec<_>>().join(" · ");
        View { title, sub, big: loaded.len().to_string(), header, gauge, groups: vec![(String::new(), rows)], ..View::default() }
    }

    fn pull_requests(&self, cx: &Cx, d: &Value) -> View {
        let n = |k: &str| num(d, k).unwrap_or(0.0);
        let row = |p: &Value, own: bool| {
            let (dot, checks) = match text(p, "checks") {
                "passed" => (GREEN, cx.t("tools.checksPassed")),
                "failed" => (RED, cx.t("tools.checksFailed")),
                "running" => (AMBER, cx.t("tools.checksRunning")),
                _ => (cx.theme.faint, ""),
            };
            let decision = match text(p, "decision") {
                "APPROVED" => cx.t("tools.approved"),
                "CHANGES_REQUESTED" => cx.t("tools.changes"),
                _ => "",
            };
            let extra = if !own { text(p, "author") } else if flag(p, "conflicts") { cx.t("tools.conflicts") } else { decision };
            Row {
                dot,
                name: text(p, "title").into(),
                sub: joined([text(p, "repo"), extra, checks].map(String::from)),
                tag: (own && flag(p, "reply")).then(|| cx.t("tools.reply").into()),
                button: None,
                open: Some(Act::OpenTarget(text(p, "url").into())),
            }
        };
        let rows = |k: &str, own: bool| list(d, k).iter().map(|p| row(p, own)).collect::<Vec<_>>();
        let warn = some(cx, "tools.nFailed", n("failed"));
        let waiting = joined([if n("replies") == 1.0 { cx.t("tools.oneReply").into() } else { some(cx, "tools.nReplies", n("replies")) }, some(cx, "tools.nReview", n("toReview"))]);
        let open = cx.tf("tools.nOpen", &[("n", &format::int(cx.lang, n("open")))]);
        View {
            title: open.clone(),
            sub: if waiting.is_empty() && warn.is_empty() { cx.t("tools.nothing").into() } else { waiting.clone() },
            big: format::int(cx.lang, n("open")),
            header: if waiting.is_empty() { open } else { waiting.clone() },
            warn,
            groups: vec![(cx.t("tools.reviewAsked").into(), rows("review", false)), (cx.t("tools.yours").into(), rows("mine", true))].into_iter().filter(|g| !g.1.is_empty()).collect(),
            footer: Some((cx.t("tools.allOnGithub").into(), Act::OpenTarget(self.kind.site().into()))),
            ..View::default()
        }
    }
}

const ROW: f32 = 42.0;
const HEAD: f32 = 24.0;

/// A small pill button ending at the reading end of `r`; its width. While its target is busy it says so and waits.
fn pill(ui: &mut Ui, r: [f32; 4], cy: f32, b: &Button, busy: Option<&str>) -> f32 {
    let mine = busy == Some(b.target.as_str());
    let label = if mine { "…" } else { &b.label };
    let end = if ui.rtl() { r[0] } else { r[0] + r[2] };
    let (rect, go) = ui.pill_button(end, cy, label, 11.0, !ui.rtl());
    if go && busy.is_none() {
        ui.act(b.act.clone());
    }
    rect[2]
}

fn row(ui: &mut Ui, r: [f32; 4], line: &Row, busy: Option<&str>) {
    let cx = ui.cx;
    let (text_c, faint, accent) = (cx.theme.text, cx.theme.muted, cx.theme.accent);
    if let Some(open) = &line.open {
        if ui.row(r) {
            ui.act(open.clone());
            ui.close_flyout = true;
        }
    }
    let inner = [r[0] + 8.0, r[1], r[2] - 16.0, r[3]];
    let cy = r[1] + r[3] / 2.0;
    ui.quad(Quad::new(ui.at(inner, 0.0, 8.0), cy - 4.0, 8.0, 8.0, line.dot).radius(4.0));
    let mut end = 0.0;
    if let Some(b) = &line.button {
        end = pill(ui, inner, cy, b, busy) + 10.0;
    } else if let Some(tag) = &line.tag {
        let w = ui.measure(tag, 11.0, 600) + 1.0;
        ui.label(tag, 11.0, 600, ui.at(inner, inner[2] - w, w), w, cy, Align::Start, accent);
        end = w + 10.0;
    }
    let w = inner[2] - 20.0 - end;
    let x = ui.at(inner, 20.0, w);
    ui.label(&line.name, 12.5, 600, x, w, cy - 7.5, Align::Start, text_c);
    ui.label(&line.sub, 11.0, 400, x, w, cy + 8.0, Align::Start, faint);
}

/// What is wrong in amber, then the rest.
#[allow(clippy::too_many_arguments)]
fn second_line(ui: &mut Ui, r: [f32; 4], x: f32, w: f32, cy: f32, size: f32, warn: &str, rest: &str) {
    let muted = ui.cx.theme.muted;
    let line: &[(&str, Rgba)] = match (warn, rest) {
        ("", _) => &[(rest, muted)],
        (_, "") => &[(warn, AMBER)],
        _ => &[(warn, AMBER), ("·", muted), (rest, muted)],
    };
    provider::parts(ui, r, x, w, cy, size, 400, line);
}

impl DockWidget for Tool {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        if ui.card(r, true) {
            ui.toggle_flyout = true;
        }
        let v = self.view(cx);
        let (mark, warn) = (self.kind.mark(), if v.warn.is_empty() { cx.theme.text } else { AMBER });
        if provider::stacked(ui, r, span, mark, &v.big, warn) {
            return;
        }
        let x = provider::mark(ui, r, mark, 22.0);
        let w = r[2] - x - 8.0;
        let cy = r[1] + r[3] / 2.0;
        if span == Span::One {
            let size = cx.size.font + 3.0;
            // Three figures and more shrink a little before they are cut.
            let size = size * (w / ui.measure(&v.big, size, 600).max(1.0)).clamp(0.7, 1.0);
            ui.label_ltr(&v.big, size, 600, ui.at(r, x, w), w, cy, if cx.rtl { Align::End } else { Align::Start }, warn);
            return;
        }
        ui.label(&v.title, cx.size.font, 600, ui.at(r, x, w), w, cy - super::ls(7.0), Align::Start, cx.theme.text);
        second_line(ui, r, x, w, cy + super::ls(8.0), cx.size.small, &v.warn, &v.sub);
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(330.0)
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let v = self.view(cx);
        // « tools:<id>:run »: { busy: target } while a button works, then { error } when it failed.
        let run = cx.data.get(&format!("tools:{}:run", self.kind.id()));
        let busy = run.get("busy").and_then(Value::as_str);
        let (text_c, muted) = (cx.theme.text, cx.theme.muted);
        let mut y = r[1];

        brand::brand(ui, self.kind.mark(), ui.at(r, 0.0, 28.0), y, 28.0);
        if ui.icon_button([ui.at(r, r[2] - 28.0, 28.0), y, 28.0, 28.0], glyph::CLOSE, 13.0, text_c, None) {
            ui.close_flyout = true;
        }
        let mut end = 28.0;
        if let Some(b) = &v.button {
            let part = if ui.rtl() { [r[0] + 34.0, y, r[2] - 34.0, 28.0] } else { [r[0], y, r[2] - 34.0, 28.0] };
            end = 34.0 + pill(ui, part, y + 14.0, b, busy) + 8.0;
        }
        let w = r[2] - 36.0 - end;
        ui.label(self.name(cx), 13.5, 700, ui.at(r, 36.0, w), w, y + 7.0, Align::Start, text_c);
        second_line(ui, r, 36.0, w, y + 22.0, 11.0, &v.warn, &v.header);
        y += 28.0 + 10.0;

        if let Some((label, figures, share)) = &v.gauge {
            let fw = ui.measure(figures, 11.0, 600) + 1.0;
            ui.label(label, 11.0, 400, ui.at(r, 0.0, r[2] - fw - 8.0), r[2] - fw - 8.0, y + 6.0, Align::Start, muted);
            ui.label_ltr(figures, 11.0, 600, ui.at(r, r[2] - fw, fw), fw, y + 6.0, Align::Start, text_c);
            ui.progress([r[0], y + 16.0, r[2], 5.0], *share, if *share > 0.9 { AMBER } else { cx.theme.accent });
            y += 32.0;
        }

        for b in &v.offers {
            let rect = [r[0], y, r[2], 32.0];
            let waits = busy == Some(b.target.as_str());
            let fill = if ui.hovered(rect) && busy.is_none() { cx.theme.card_hover } else { cx.theme.track };
            ui.quad(Quad::new(rect[0], rect[1], rect[2], rect[3], fill).radius(9.0));
            ui.label(if waits { cx.t("common.loading") } else { &b.label }, 12.5, 600, rect[0] + 8.0, rect[2] - 16.0, y + 16.0, Align::Center, text_c);
            if ui.clicked(rect) && busy.is_none() {
                ui.act(b.act.clone());
            }
            y += 38.0;
        }

        let content: f32 = v.groups.iter().map(|(t, rows)| if t.is_empty() { 0.0 } else { HEAD } + rows.len() as f32 * ROW).sum();
        if content > 0.0 {
            let view = [r[0], y, r[2], content.min(ROW * 7.0)];
            ui.scroll(1, view, content, |ui, off| {
                let mut ry = y - off;
                for (title, rows) in &v.groups {
                    if !title.is_empty() {
                        ui.label(title, 11.0, 600, r[0] + 8.0, r[2] - 16.0, ry + 12.0, Align::Start, muted);
                        ry += HEAD;
                    }
                    for line in rows {
                        if ry + ROW > view[1] && ry < view[1] + view[3] {
                            row(ui, [r[0], ry, r[2], ROW - 2.0], line, busy);
                        }
                        ry += ROW;
                    }
                }
            });
            y += view[3];
        }

        if let Some(e) = run.get("error").and_then(Value::as_str) {
            y += ui.wrapped(e, 11.0, 400, r[0] + 8.0, r[2] - 16.0, y + 4.0, 15.0, AMBER) + 8.0;
        }
        if let Some((label, act)) = &v.footer {
            ui.hairline(r[0], y + 4.0, r[2]);
            let rect = [r[0], y + 8.0, r[2], 28.0];
            if ui.row(rect) {
                ui.act(act.clone());
                ui.close_flyout = true;
            }
            ui.label(label, 12.0, 600, rect[0] + 8.0, rect[2] - 16.0, rect[1] + 14.0, Align::Start, cx.theme.accent);
            y += 36.0;
        }
        y - r[1]
    }

    fn opened(&mut self, acts: &mut Vec<Act>) {
        acts.push(Act::Poke(self.kind.need()));
    }

    fn needs(&self, open: bool) -> Vec<Need> {
        let mut needs = vec![self.kind.need()];
        if open && self.kind == Kind::LocalAi {
            // The graphics memory gauge.
            needs.push(Need::Telemetry);
        }
        needs
    }

    fn tick(&self, cx: &Cx, open: bool) -> Option<f32> {
        // « 3 min ago » moves by the minute.
        open.then(|| super::clock::to_next_minute(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::super::ui::{Input, pointer::with_data};
    use super::super::data::Data;
    use super::*;
    use lucent_core::i18n::Lang;
    use serde_json::json;

    fn view(id: &str, state: Value) -> View {
        let mut data = Data::default();
        data.apply(&format!("tools:{id}"), state);
        with_data(&mut Input::default(), Lang::En, &data, &mut Vec::new(), |ui| Tool { kind: Kind::of(id).unwrap() }.view(ui.cx))
    }

    fn back(secs: i64) -> String {
        (Local::now() - chrono::Duration::seconds(secs)).to_rfc3339()
    }

    #[test]
    fn a_tool_that_does_not_answer_offers_what_helps() {
        let v = view("docker", json!({ "status": "off", "data": { "app": "C:/Docker Desktop.exe" } }));
        assert_eq!((v.title.as_str(), v.sub.as_str(), v.big.as_str()), ("Docker", "Not running", "–"));
        assert!(matches!(&v.offers[0].act, Act::Tool("docker", "app", _)));
        assert!(view("docker", json!({ "status": "off", "data": { "app": null } })).offers.is_empty(), "nothing to start");
        let v = view("local-ai", json!({ "status": "off", "data": { "apps": [{ "id": "ollama", "name": "Ollama" }, { "id": "lmstudio", "name": "LM Studio" }], "models": [] } }));
        assert_eq!(v.offers.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(), ["Start Ollama", "Start LM Studio"]);
        assert!(matches!(&view("tailscale", json!({ "status": "missing" })).offers[0].act, Act::OpenTarget(u) if u.starts_with("https://tailscale.com/")));
        assert!(matches!(&view("pull-requests", json!({ "status": "setup" })).offers[0].act, Act::Setup(id) if id == "github"));
        assert!(crate::settings::setup_row("github").is_some());
        assert_eq!(view("docker", json!({ "status": "error", "error": "no" })).warn, "no");
    }

    #[test]
    fn tailscale_counts_every_device_and_copies_addresses() {
        let devices = json!([{ "name": "desk", "this": true, "online": true, "ip": "100.64.0.1" }, { "name": "gate", "online": true, "exit": true, "ip": "100.64.0.2" }, { "name": "old", "online": false, "ip": "100.64.0.3", "seen": back(3 * 86_400 + 60) }]);
        let v = view("tailscale", json!({ "status": "ok", "data": { "on": true, "exit": "gate", "devices": devices } }));
        assert_eq!((v.title.as_str(), v.sub.as_str(), v.big.as_str()), ("Connected", "2 of 3 online", "2/3"));
        let rows = &v.groups[0].1;
        assert_eq!(rows.iter().map(|r| r.sub.as_str()).collect::<Vec<_>>(), ["This PC", "Online · Exit node", "Offline · 3 d ago"]);
        assert!(matches!(&rows[1].button.as_ref().unwrap().act, Act::CopyText(ip) if ip == "100.64.0.2"));
        assert!(matches!(&v.button.unwrap().act, Act::Tool("tailscale", "down", _)));
        let off = view("tailscale", json!({ "status": "ok", "data": { "on": false, "devices": [] } }));
        assert_eq!((off.title.as_str(), off.sub.as_str()), ("Tailscale", "Not connected"));
        assert!(matches!(&off.button.unwrap().act, Act::Tool("tailscale", "up", _)));
    }

    #[test]
    fn docker_starts_what_is_stopped_and_warns_about_the_ill_ones() {
        let c = |name: &str, state: &str, on: bool, ill: bool, failed: bool| json!({ "id": "abc", "name": name, "state": state, "running": on, "unhealthy": ill, "failed": failed, "since": back(3 * 3600 + 5), "ports": [5432] });
        let v = view("docker", json!({ "status": "ok", "data": { "containers": [c("db", "running", true, false, false), c("job", "exited", false, false, true)] } }));
        assert_eq!((v.title.as_str(), v.sub.as_str(), v.big.as_str(), v.warn.as_str()), ("1 running", "1 stopped", "1", ""));
        let rows = &v.groups[0].1;
        assert_eq!((rows[0].sub.as_str(), rows[1].sub.as_str()), ("Running · 3h 0m · \u{200e}:5432", "Stopped with an error · 3 h ago"));
        assert!(matches!(&rows[0].button.as_ref().unwrap().act, Act::Tool("docker", "stop", _)) && matches!(&rows[1].button.as_ref().unwrap().act, Act::Tool("docker", "start", _)));
        let v = view("docker", json!({ "status": "ok", "data": { "containers": [c("db", "running", true, true, false)] } }));
        assert_eq!((v.warn.as_str(), v.sub.as_str()), ("Unhealthy", ""));
        assert_eq!(view("docker", json!({ "status": "ok", "data": { "containers": [] } })).sub, "No containers");
    }

    #[test]
    fn a_loaded_model_names_the_tile() {
        let m = |app: &str, id: &str, on: bool| json!({ "app": app, "id": id, "name": id, "loaded": on, "bytes": 7e9, "vram": if on { json!(6.1e9) } else { Value::Null }, "until": if on { json!(back(-250)) } else { Value::Null } });
        let apps = json!([{ "id": "ollama", "name": "Ollama", "running": true }]);
        let state = |models: Value| json!({ "status": "ok", "data": { "apps": apps, "models": models } });
        let v = view("local-ai", state(json!([m("ollama", "qwen3:8b", true), m("lmstudio", "a/b", false)])));
        assert_eq!((v.title.as_str(), v.sub.as_str(), v.big.as_str()), ("qwen3:8b", "Ollama · 6.1 GB", "1"));
        let rows = &v.groups[0].1;
        assert_eq!((rows[0].sub.as_str(), rows[1].sub.as_str()), ("Ollama · 6.1 GB · unloads in 4m", "LM Studio · 7 GB"));
        assert!(matches!(&rows[1].button.as_ref().unwrap().act, Act::Tool("local-ai", "load", t) if t == "lmstudio/a/b"));
        assert_eq!(view("local-ai", state(json!([]))).sub, "No model loaded");
    }

    #[test]
    fn pull_requests_say_what_waits() {
        let pr = json!({ "title": "Fix", "url": "https://github.com/o/r/pull/1", "repo": "r", "author": "ann", "checks": "failed", "conflicts": true, "decision": null, "reply": true });
        let v = view("pull-requests", json!({ "status": "ok", "data": { "open": 43, "failed": 3, "replies": 1, "toReview": 0, "mine": [pr], "review": [] } }));
        assert_eq!((v.title.as_str(), v.sub.as_str(), v.big.as_str(), v.warn.as_str()), ("43 open", "1 reply", "43", "3 failed"));
        assert_eq!(v.groups.len(), 1, "no empty group");
        let r = &v.groups[0].1[0];
        assert_eq!((r.sub.as_str(), r.tag.as_deref()), ("r · conflicts · checks failed", Some("New reply")));
        assert_eq!(view("pull-requests", json!({ "status": "ok", "data": { "open": 0 } })).sub, "Nothing waiting for you");
    }
}
