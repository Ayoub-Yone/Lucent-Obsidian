//! A pinned directory opens on the dock's glass. Only an open view reads the directory.
//! A slow drive must never delay painting, input, or closing a panel.

use std::time::{Duration, Instant};
use super::*;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::SystemTime;
use widgets::ui::{AMBER, glyph};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM};

const HEADER: f32 = 42.0;
const ROW: f32 = 31.0;
const PAD_BOTTOM: f32 = 9.0;
const REFRESH: Duration = Duration::from_secs(2);

#[derive(Debug)]
struct Entry {
    name: String,
    dir: bool,
    modified: Option<SystemTime>,
}

type Listing = std::io::Result<Vec<Entry>>;
type Request = (PathBuf, Sender<Listing>);

fn read(path: &Path) -> Listing {
    let mut entries = Vec::new();
    for item in std::fs::read_dir(path)? {
        let item = item?;
        // DirEntry has the Windows find data already, including the modification time.
        let Ok(meta) = item.metadata() else { continue };
        let attr = meta.file_attributes();
        if attr & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM).0 != 0 {
            continue;
        }
        let Ok(name) = item.file_name().into_string() else { continue };
        entries.push(Entry { name, dir: attr & FILE_ATTRIBUTE_DIRECTORY.0 != 0, modified: meta.modified().ok() });
    }
    entries.sort_unstable_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.name.cmp(&b.name)));
    Ok(entries)
}

/// One lazy reader per dock. Skip intermediate requests if the user browsed elsewhere
/// during a slow read. Each request owns its reply channel, so an old result cannot win.
fn reader() -> Sender<Request> {
    let (tx, rx) = mpsc::channel::<Request>();
    let _ = std::thread::Builder::new().name("lucent-folder".into()).spawn(move || {
        while let Ok(job) = rx.recv() {
            let (path, reply) = rx.try_iter().last().unwrap_or(job);
            let _ = reply.send(read(&path));
        }
    });
    tx
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Back,
    Explorer,
    Item(usize),
}

struct Press {
    button: Button,
    start: (f32, f32),
    hit: Option<Hit>,
}

#[derive(Default)]
pub(super) struct Folders {
    pub(super) panel: Option<[f32; 4]>,
    pub(super) capture: Option<[f32; 4]>,
    anchor: Option<String>,
    root: String,
    path: PathBuf,
    history: Vec<usize>,
    worker: Option<Sender<Request>>,
    pending: Option<Receiver<Listing>>,
    listing: Option<Listing>,
    due: Option<Instant>,
    progress: f32,
    hits: Vec<(Hit, [f32; 4])>,
    tooltip: Option<(String, [f32; 4])>,
    press: Option<Press>,
    row: usize,
    max_row: usize,
}

impl Folders {
    pub(super) fn busy(&self) -> bool {
        self.anchor.is_some()
    }

    pub(super) fn contains(&self, p: (f32, f32)) -> bool {
        self.panel.is_some_and(|r| inside(r, p))
    }

    pub(super) fn pressed(&self) -> bool {
        self.press.is_some()
    }

    pub(super) fn close(&mut self) -> bool {
        let had = self.busy();
        *self = Self { worker: self.worker.take(), ..Self::default() };
        had
    }

    pub(super) fn scroll(&mut self, lines: f32, p: (f32, f32)) -> bool {
        if !self.contains(p) {
            return false;
        }
        if !self.pressed() && self.listing.is_some() && lines != 0.0 {
            let steps = lines.abs().ceil() as usize;
            self.row = if lines > 0.0 { self.row.saturating_sub(steps) } else { self.row.saturating_add(steps).min(self.max_row) };
        }
        true
    }

    pub(super) fn wake(&self) -> Option<f32> {
        if self.pressed() {
            return None;
        }
        if self.pending.is_some() {
            return Some(if self.listing.is_some() { 0.15 } else { 0.05 });
        }
        self.due.map(|t| t.saturating_duration_since(Instant::now()).as_secs_f32().max(0.01))
    }

    fn scan(&mut self) {
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.get_or_insert_with(reader).send((self.path.clone(), tx));
        self.pending = Some(rx);
        self.due = None;
    }

    fn navigate(&mut self, row: usize) {
        self.listing = None;
        self.hits.clear();
        self.row = row;
        self.scan();
    }

    fn poll(&mut self) {
        // Keep the row under a held pointer stable, even if a download just finished.
        if self.pressed() {
            return;
        }
        if let Some(rx) = &self.pending {
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.worker = None;
                    Err(std::io::Error::other("folder reader unavailable"))
                }
            };
            self.listing = Some(result);
            self.pending = None;
            self.due = Some(Instant::now() + REFRESH);
        } else if self.due.is_some_and(|due| Instant::now() >= due) {
            self.scan();
        }
    }

    fn hit(&self, p: (f32, f32)) -> Option<Hit> {
        self.hits.iter().find(|(_, r)| inside(*r, p)).map(|(hit, _)| *hit)
    }

    fn entry(&self, i: usize) -> Option<&Entry> {
        self.listing.as_ref()?.as_ref().ok()?.get(i)
    }

    fn activate(&mut self, hit: Hit) -> Option<Command> {
        let path = match hit {
            Hit::Explorer => self.path.clone(),
            Hit::Back => {
                let row = self.history.pop()?;
                self.path.pop();
                self.navigate(row);
                return None;
            }
            Hit::Item(i) => {
                let entry = self.entry(i)?;
                let path = self.path.join(&entry.name);
                if entry.dir {
                    self.history.push(self.row);
                    self.path = path;
                    self.navigate(0);
                    return None;
                }
                path
            }
        };
        self.close();
        Some(Command::LaunchDirect(path.into_os_string().into_string().ok()?))
    }
}

impl Dock {
    pub(super) fn toggle_folder(&mut self, id: String, path: String) {
        let same = self.folders.anchor.as_ref() == Some(&id) && self.folders.root == path;
        self.folders.close();
        self.groups.reset_panel();
        self.close_preview();
        self.widgets.close();
        if !same {
            self.folders.anchor = Some(id);
            self.folders.path = PathBuf::from(&path);
            self.folders.root = path;
            self.folders.navigate(0);
        }
    }

    pub(super) fn folder_press(&mut self, button: Button, p: (f32, f32)) -> bool {
        if !self.folders.busy() {
            return false;
        }
        if self.folders.pressed() {
            return true;
        }
        if self.folders.contains(p) {
            self.folders.press = Some(Press { button, start: p, hit: self.folders.hit(p) });
            return true;
        }
        // A second click on the folder is handled by toggle_folder on release.
        if button != Button::Left || !matches!(self.key_at(self.unfold(p)), Some(Key::App(id)) if id == self.folders.root) {
            self.folders.close();
        }
        false
    }

    pub(super) fn move_folder_item(&mut self, p: (f32, f32)) {
        let Some(Press { button: Button::Left, start, hit: Some(Hit::Item(i)) }) = &self.folders.press else { return };
        if (p.0 - start.0).hypot(p.1 - start.1) <= drag::START_PX {
            return;
        }
        let Some(entry) = self.folders.entry(*i) else { return };
        let path = self.folders.path.join(&entry.name);
        // OLE owns the release, which must never turn into a second click.
        self.folders.close();
        if let Ok(path) = path.into_os_string().into_string() {
            let ui = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
            self.widgets.push_act(Act::FolderDrag(path, ui));
        }
    }

    pub(super) fn folder_release(&mut self, button: Button, p: (f32, f32)) -> Option<Command> {
        let press = self.folders.press.take()?;
        if press.button != button {
            self.folders.press = Some(press);
            return None;
        }
        let hit = press.hit?;
        if button != Button::Left || self.folders.hit(p) != Some(hit) {
            return None;
        }
        if matches!(hit, Hit::Item(_)) && (p.0 - press.start.0).hypot(p.1 - press.start.1) > drag::START_PX {
            // Some window managers deliver the release without a final move event.
            return None;
        }
        self.folders.activate(hit)
    }

    pub(super) fn folder_tooltip(&self, p: &mut Painter, m: &mut dyn Measure) -> Option<[f32; 4]> {
        let (name, r) = self.folders.tooltip.as_ref()?;
        if self.folders.pressed() || self.folders.progress < 1.0 {
            return None;
        }
        let above = r[1] > 44.0;
        let y = if above { r[1] - 4.0 } else { r[1] + r[3] + 4.0 };
        self.paint_tooltip(p, m, name, (r[0] + r[2] * 0.5, y), above, 1.0)
    }

    pub(super) fn paint_folder(&mut self, p: &mut Painter, m: &mut dyn Measure, dt: f32) -> bool {
        let Some(id) = self.folders.anchor.as_ref() else { return false };
        let pinned = self.apps.iter().find(|a| a.id == *id).is_some_and(|a| {
            a.members().iter().any(|entry| entry.folder_path() == Some(self.folders.root.as_str()))
        });
        let Some(pin) = self.icon_rect(id).filter(|_| pinned) else {
            self.folders.close();
            return false;
        };
        self.folders.poll();
        let (side, top) = (self.side(), self.top());
        let pill = self.screen_pill();
        let along = usize::from(side);
        let across = 1 - along;
        let screen = [self.screen.0, self.screen.1];
        let seam = if top { pill[across] + pill[across + 2] } else { pill[across] };
        let mut room = screen;
        room[across] = if top { screen[across] - seam } else { seam };
        let count = match &self.folders.listing {
            Some(Ok(list)) => list.len(),
            Some(Err(_)) => 0,
            None => 5,
        };
        let capacity = ((room[1] - HEADER - PAD_BOTTOM - 12.0) / ROW).floor().clamp(1.0, 9.0) as usize;
        let rows = count.clamp(1, capacity);
        let width = 368.0_f32.min((room[0] - 12.0).max(1.0));
        let height = HEADER + ROW * rows as f32 + PAD_BOTTOM;
        let mut bounds = [0.0, 0.0, width, height];
        let center = pin[along] + pin[along + 2] * 0.5;
        let length = bounds[along + 2];
        bounds[along] = (center - length * 0.5).clamp(6.0, (room[along] - length - 6.0).max(6.0));
        bounds[across] = if top { seam - 1.0 } else { seam - bounds[across + 2] + 1.0 };
        self.folders.capture = Some(bounds);
        // A placeholder has no scroll range. Keep the saved position until the
        // parent directory actually arrives, even if the read spans many frames.
        if self.folders.listing.is_some() {
            self.folders.max_row = count.saturating_sub(rows);
            self.folders.row = self.folders.row.min(self.folders.max_row);
        }
        self.folders.progress = if crate::motion::reduced() { 1.0 } else { (self.folders.progress + dt / 0.19).min(1.0) };
        let k = smoothstep01(self.folders.progress);
        let mut r = bounds;
        r[along] = bounds[along] * k + (center - self.size.icon * 0.5) * (1.0 - k);
        r[along + 2] = length * k + self.size.icon * (1.0 - k);
        r[across + 2] = (bounds[across + 2] * k).max(0.1);
        r[across] = if top { seam - 1.0 } else { seam - r[across + 2] + 1.0 };
        self.folders.panel = Some(r);
        self.folders.hits.clear();
        let clip = p.push_clip(r);
        let alpha = smoothstep01((k - 0.35) / 0.65);
        self.paint_folder_content(p, m, bounds, rows, alpha);
        p.pop_clip(clip);
        if k < 0.98 {
            self.folders.hits.clear();
        }
        self.folders.progress < 1.0
    }

    fn paint_folder_content(&mut self, p: &mut Painter, m: &mut dyn Measure, [x, y, w, _]: [f32; 4], rows: usize, alpha: f32) {
        let (rtl, lang, cursor) = (self.rtl(), self.lang, self.groups.cursor);
        let (theme, view) = (&self.theme, &mut self.folders);
        view.tooltip = None;
        let at = |offset: f32, width: f32| if rtl { x + w - offset - width } else { x + offset };
        let align = if rtl { Align::End } else { Align::Start };
        let ink = with_alpha(theme.text, alpha);
        let muted = with_alpha(theme.muted, alpha);
        let cy = y + HEADER * 0.5 + 2.0;
        let title = view.path.file_name().unwrap_or(view.path.as_os_str()).to_string_lossy();
        let back = !view.history.is_empty();
        let chevron = if rtl { glyph::CHEVRON_RIGHT } else { glyph::CHEVRON_LEFT };
        let open = i18n::ui(lang, "liveFolder.open");
        let button_w = (p.measure(m, open, 11.5, 600, false) + 35.0).min(w * 0.5);
        let button = [at(w - button_w - 12.0, button_w), cy - 14.0, button_w, 28.0];
        let hot = inside(button, cursor);
        p.quad(Quad::new(button[0], button[1], button_w, 28.0, if hot { theme.card_hover } else { theme.card }).radius(9.0).opacity(alpha));
        p.glyph(m, glyph::OPEN, 12.0, at(w - button_w + 2.0, 0.0), cy, ink);
        p.label(m, open, 11.5, 600, at(w - button_w + 12.0, button_w - 32.0), button_w - 32.0, cy, align, ink);
        view.hits.push((Hit::Explorer, button));
        let title_w = w - button_w - 62.0;
        let heading = [at(10.0, title_w + 30.0), cy - 14.0, title_w + 30.0, 28.0];
        if inside(heading, cursor) && p.measure(m, &title, 13.0, 600, false) > title_w {
            view.tooltip = Some((title.to_string(), heading));
        }
        let back_hot = back && inside(heading, cursor);
        if back {
            view.hits.push((Hit::Back, heading));
            if back_hot {
                p.quad(Quad::new(heading[0], heading[1], heading[2], heading[3], theme.card_hover).radius(9.0).opacity(alpha));
            }
        }
        p.glyph(m, if back { chevron } else { glyph::FOLDER }, 15.0, at(24.0, 0.0), cy, if back { ink } else { with_alpha(AMBER, alpha) });
        let heading = if back_hot { i18n::ui(lang, "liveFolder.back") } else { &title };
        p.label(m, heading, 13.0, 600, at(39.0, title_w), title_w, cy, align, ink);

        let list = match &view.listing {
            Some(Ok(items)) if !items.is_empty() => items,
            other => {
                let key = match other {
                    Some(Ok(_)) => "liveFolder.empty",
                    Some(Err(_)) => "liveFolder.unavailable",
                    None => "liveFolder.loading",
                };
                p.label(m, i18n::ui(lang, key), 12.5, 400, x + 12.0, w - 24.0, y + HEADER + ROW * 0.5, Align::Center, muted);
                return;
            }
        };
        let today = chrono::Local::now().date_naive();
        for (i, entry) in list.iter().enumerate().skip(view.row).take(rows) {
            let row = [x + 10.0, y + HEADER + (i - view.row) as f32 * ROW, w - 20.0, ROW - 1.0];
            let cy = row[1] + row[3] * 0.5;
            let hit = Hit::Item(i);
            view.hits.push((hit, row));
            if inside(row, cursor) {
                let down = view.press.as_ref().is_some_and(|press| press.hit == Some(hit));
                let fill = if down { with_alpha(theme.accent, 0.20) } else { theme.card_hover };
                p.quad(Quad::new(row[0], row[1], row[2], row[3], fill).radius(8.0).opacity(alpha));
            }
            let (icon, tint) = if entry.dir {
                (glyph::FOLDER, AMBER)
            } else {
                let ext = Path::new(&entry.name).extension().and_then(|e| e.to_str()).unwrap_or_default();
                match ext.to_ascii_lowercase().as_str() {
                    "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" => (glyph::PHOTO, widgets::ui::PURPLE),
                    "mp3" | "wav" | "flac" | "m4a" | "ogg" => (glyph::MUSIC, widgets::ui::GREEN),
                    _ => (glyph::DOC, theme.accent),
                }
            };
            p.glyph(m, icon, 15.0, at(26.0, 0.0), cy, with_alpha(tint, alpha));
            let tail = if entry.dir {
                p.glyph(m, if rtl { glyph::CHEVRON_LEFT } else { glyph::CHEVRON_RIGHT }, 11.0, at(w - 26.0, 0.0), cy, muted);
                40.0
            } else if let Some(modified) = entry.modified.filter(|_| w > 260.0) {
                let modified = chrono::DateTime::<chrono::Local>::from(modified);
                let date = if modified.date_naive() == today {
                    widgets::format::time(lang, &self.settings.time_format, &modified)
                } else {
                    widgets::format::numeric_date(lang, modified.date_naive())
                };
                let width = p.measure(m, &date, 11.0, 400, false);
                p.label(m, &date, 11.0, 400, at(w - width - 21.0, width), width, cy, align, muted);
                width + 32.0
            } else {
                20.0
            };
            let width = w - tail - 43.0;
            if inside(row, cursor) && p.measure(m, &entry.name, 12.5, 500, false) > width {
                view.tooltip = Some((entry.name.clone(), row));
            }
            let name = fitted_name(&entry.name, width, |s| p.measure(m, s, 12.5, 500, false));
            p.label(m, &name, 12.5, 500, at(43.0, width), width, cy, align, ink);
        }
        if view.max_row > 0 {
            let height = rows as f32 * ROW;
            let thumb = (height * rows as f32 / list.len() as f32).max(10.0);
            let dy = (height - thumb) * view.row as f32 / view.max_row as f32;
            p.quad(Quad::new(at(w - 7.0, 2.5), y + HEADER + dy, 2.5, thumb, muted).radius(1.25));
        }
    }
}

/// Never elide the extension on an ordinary long filename.
fn fitted_name(name: &str, width: f32, mut measure: impl FnMut(&str) -> f32) -> String {
    if measure(name) > width {
        if let Some((stem, ext)) = name.rsplit_once('.') {
            let suffix = format!(".{ext}");
            let room = width - measure(&suffix);
            if room > measure("…") {
                return crate::ui::paint::ellipsize(stem, room, measure) + &suffix;
            }
        }
    }
    name.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed;

    impl Measure for Fixed {
        fn measure(&mut self, text: &str, style: TextStyle) -> [f32; 2] {
            [text.chars().count() as f32 * style.size * 0.5, style.size * 1.3]
        }
        fn has_icons(&self) -> bool { true }
    }

    const ROOT: &str = r"C:\Photos.v2";

    fn dock(position: &str) -> (Dock, Receiver<Request>) {
        let settings = Settings { position: position.into(), ..Settings::default() };
        let mut d = Dock::new(settings, Lang::De);
        d.set_window(if d.side() { SIDE_ACROSS } else { 1280.0 }, if d.side() { 940.0 } else { d.window_height() });
        d.set_apps(vec![AppEntry {
            id: ROOT.into(), icon_key: ROOT.into(), name: "Photos.v2".into(), exe_path: None, pinned_path: Some(ROOT.into()),
            is_folder: true, launch_path: Some(ROOT.into()), windows: Vec::new(), is_active: false, children: Vec::new(),
        }]);
        let (worker, requests) = mpsc::channel();
        d.folders.worker = Some(worker);
        d.frame(1.0, &mut Fixed, 1.0);
        let pin = midpoint(d.icon_rect(ROOT).unwrap());
        assert_eq!(click(&mut d, pin), None);
        (d, requests)
    }

    fn midpoint([x, y, w, h]: [f32; 4]) -> (f32, f32) {
        (x + w * 0.5, y + h * 0.5)
    }

    fn at(d: &Dock, hit: Hit) -> (f32, f32) {
        midpoint(d.folders.hits.iter().find(|(h, _)| *h == hit).unwrap().1)
    }

    fn click(d: &mut Dock, p: (f32, f32)) -> Option<Command> {
        d.pointer_move(p);
        d.pointer_down(Button::Left, p);
        d.pointer_up(Button::Left, p, &mut Fixed, 1.0)
    }

    fn files(n: usize) -> Vec<Entry> {
        (0..n).map(|i| Entry { name: format!("Photo {i}.png"), dir: false, modified: None }).collect()
    }

    #[test]
    fn every_edge_opens_scrolls_and_launches_the_correct_file() {
        for edge in ["top", "bottom", "left", "right"] {
            let (mut d, rx) = dock(edge);
            let (path, reply) = rx.try_recv().unwrap();
            assert_eq!(path, Path::new(ROOT));
            reply.send(Ok(files(40))).unwrap();
            let frame = d.frame(1.0, &mut Fixed, 1.0);
            let panel = frame.group.unwrap();
            assert_eq!(Some(panel), d.group_capture());
            assert!(d.shape().2.contains(&panel) && d.interactive_at(midpoint(panel)));
            assert!(frame.texts.iter().any(|t| t.text == "Photo 0.png"));
            d.pointer_move(midpoint(panel));
            d.wheel(-50.0);
            let frame = d.frame(1.0, &mut Fixed, 1.0);
            assert!(frame.texts.iter().any(|t| t.text == "Photo 39.png"));
            let file = at(&d, Hit::Item(39));
            assert_eq!(click(&mut d, file), Some(Command::LaunchDirect(r"C:\Photos.v2\Photo 39.png".into())));
            assert!(!d.folders.busy() && d.group_capture().is_none() && d.folders.wake().is_none());
        }
    }

    #[test]
    fn browsing_preserves_the_parent_position_and_ignores_stale_replies() {
        let (mut d, rx) = dock("bottom");
        let mut entries = files(30);
        entries[6] = Entry { name: "Urlaub".into(), dir: true, modified: None };
        rx.try_recv().unwrap().1.send(Ok(entries)).unwrap();
        d.frame(1.0, &mut Fixed, 1.0);
        d.pointer_move(midpoint(d.folders.panel.unwrap()));
        d.wheel(-6.0);
        d.folders.due = Some(Instant::now());
        d.frame(1.0, &mut Fixed, 1.0);
        let stale = rx.try_recv().unwrap().1;
        let dir = at(&d, Hit::Item(6));
        assert_eq!(click(&mut d, dir), None);
        let (path, reply) = rx.try_recv().unwrap();
        assert_eq!(path, Path::new(ROOT).join("Urlaub"));
        assert!(stale.send(Ok(files(7))).is_err());
        reply.send(Ok(Vec::new())).unwrap();
        let frame = d.frame(1.0, &mut Fixed, 1.0);
        assert!(frame.texts.iter().any(|t| t.text == i18n::ui(d.lang, "liveFolder.empty")));
        let back = at(&d, Hit::Back);
        assert_eq!(click(&mut d, back), None);
        let loading = d.frame(1.0, &mut Fixed, 1.0);
        assert!(loading.texts.iter().any(|t| t.text == i18n::ui(d.lang, "liveFolder.loading")));
        rx.try_recv().unwrap().1.send(Ok(files(30))).unwrap();
        d.frame(1.0, &mut Fixed, 1.0);
        assert_eq!(d.folders.row, 6);
        let explorer = at(&d, Hit::Explorer);
        assert_eq!(click(&mut d, explorer), Some(Command::LaunchDirect(ROOT.into())));
    }

    #[test]
    fn drag_is_a_single_copy_and_never_opens_the_file() {
        let (mut d, rx) = dock("left");
        rx.try_recv().unwrap().1.send(Ok(files(2))).unwrap();
        d.frame(1.0, &mut Fixed, 1.0);
        let p = at(&d, Hit::Item(1));
        d.pointer_down(Button::Left, p);
        d.pointer_move((p.0 + 26.0, p.1));
        d.pointer_move(p);
        let frame = d.frame(1.0, &mut Fixed, 1.0);
        assert_eq!(frame.acts.iter().filter(|a| matches!(a, Act::FolderDrag(file, _) if file == r"C:\Photos.v2\Photo 1.png")).count(), 1);
        assert_eq!(d.pointer_up(Button::Left, p, &mut Fixed, 1.0), None);
        assert!(!d.folders.busy() && !d.holds_pointer());
    }

    #[test]
    fn rtl_keeps_long_unicode_names_and_click_targets_intact() {
        let (mut d, rx) = dock("top");
        d.lang = Lang::Ar;
        let name = "旅行 – Bildschirmfoto vom Wochenende und weitere Fotos 📷 – أغسطس.png";
        rx.try_recv().unwrap().1.send(Ok(vec![Entry { name: name.into(), dir: false, modified: None }])).unwrap();
        let frame = d.frame(1.0, &mut Fixed, 1.0);
        assert!(frame.texts.iter().any(|t| t.text.ends_with("….png")));
        assert!(at(&d, Hit::Explorer).0 < midpoint(frame.group.unwrap()).0);
        let first = at(&d, Hit::Item(0));
        d.pointer_move(first);
        let frame = d.frame(1.0, &mut Fixed, 1.0);
        assert!(frame.tooltip.is_some() && frame.texts.iter().any(|t| t.text == name));
        d.pointer_down(Button::Left, first);
        assert_eq!(d.pointer_up(Button::Left, (first.0 + 50.0, first.1), &mut Fixed, 1.0), None);
        assert_eq!(click(&mut d, first), Some(Command::LaunchDirect(format!(r"{ROOT}\{name}"))));
    }

    #[test]
    fn a_refresh_cannot_replace_the_file_under_a_held_pointer() {
        let (mut d, rx) = dock("bottom");
        rx.try_recv().unwrap().1.send(Ok(files(2))).unwrap();
        d.frame(1.0, &mut Fixed, 1.0);
        d.folders.due = Some(Instant::now());
        d.frame(1.0, &mut Fixed, 1.0);
        let first = at(&d, Hit::Item(0));
        d.pointer_down(Button::Left, first);
        rx.try_recv().unwrap().1.send(Ok(Vec::new())).unwrap();
        d.frame(1.0, &mut Fixed, 1.0);
        assert_eq!(d.pointer_up(Button::Left, first, &mut Fixed, 1.0), Some(Command::LaunchDirect(r"C:\Photos.v2\Photo 0.png".into())));
    }

    #[test]
    fn failed_reads_are_retried_only_while_open() {
        let (mut d, rx) = dock("right");
        rx.try_recv().unwrap().1.send(Err(std::io::ErrorKind::NotFound.into())).unwrap();
        let frame = d.frame(1.0, &mut Fixed, 1.0);
        assert!(frame.texts.iter().any(|t| t.text == i18n::ui(d.lang, "liveFolder.unavailable")));
        d.folders.due = Some(Instant::now());
        d.frame(1.0, &mut Fixed, 1.0);
        let reply = rx.try_recv().unwrap().1;
        assert!(d.dismiss());
        assert!(reply.send(Ok(files(8))).is_err());
        assert!(d.folders.wake().is_none());
    }

    #[test]
    fn directory_is_sorted_by_modification_time_and_names_keep_extensions() {
        let dir = std::env::temp_dir().join(format!("lucent-folder-{}-{}", std::process::id(), chrono::Utc::now().timestamp_nanos_opt().unwrap()));
        std::fs::create_dir(&dir).unwrap();
        let old = dir.join("A.txt");
        let new = dir.join("B");
        std::fs::File::create(&old).unwrap().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(946684800)).unwrap();
        std::fs::create_dir(&new).unwrap();
        let list = read(&dir).unwrap();
        std::fs::remove_file(old).unwrap();
        std::fs::remove_dir(new).unwrap();
        std::fs::remove_dir(dir).unwrap();
        assert_eq!(list.len(), 2);
        assert!(list[0].dir && list[0].name == "B" && list[1].name == "A.txt");
        assert_eq!(fitted_name("Bildschirmfoto.png", 9.0, |s| s.chars().count() as f32), "Bild….png");
    }
}
