//! Local personalization and desktop actions. Visual themes never carry executable paths.
use crate::{
    app::{file, App, Tick},
    state::{State, What},
    views::topic,
};
use smooth_core::config::Look;
use smooth_platform::wins;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub enum Command {
    Panel(String),
    Folder(u32),
    Minimize(isize),
    Maximize(isize),
    Theme(bool),
    Library,
    Icons,
    Snooze,
    Preview(String),
    Widget(String, u8),
    Assign(String, u8),
    Priority(String),
    Trim,
}

pub fn target(w: &What) -> &'static str {
    match w {
        What::Start | What::StartFolder(_) => "Start",
        What::Home | What::Calendar | What::Player => "Home",
        What::Quick(_) => "Control Center",
        What::Island(_) => "Taskbar",
        What::Note => "Notifications",
        What::Settings(_) => "Settings",
        What::Clips | What::Shot => "Clipboard",
        _ => "Menus",
    }
}
pub fn material(st: &State, monitor: isize) -> u8 {
    let s = &st.cfg.look.studio;
    st.displays.iter().find(|d| d.monitor == monitor).and_then(|d| s.displays.get(&d.key)).copied().unwrap_or_else(|| s.surface(st.now)).min(6)
}
pub fn folder_rows(st: &State) -> Vec<(u32, String)> {
    let Some(p) = &st.cfg.bar.start_pins else { return vec![] };
    p.tiles(None)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|tile| match tile {
            smooth_core::start::Tile::Folder(id) => p.folder(id).map(|f| (id, f.name.clone())),
            _ => None,
        })
        .collect()
}
pub fn library() -> std::path::PathBuf {
    file("Themes")
}
fn theme_file() -> std::path::PathBuf {
    library().join("Current.smooththeme")
}
fn export(look: &Look) -> std::io::Result<()> {
    std::fs::create_dir_all(library())?;
    let mut style = look.clone();
    style.studio.displays.clear();
    let contents = serde_json::to_vec_pretty(&style)?;
    let mut output = std::fs::OpenOptions::new().write(true).create_new(true).open(theme_file())?;
    std::io::Write::write_all(&mut output, &contents)
}
fn import() -> Option<Look> {
    let path = theme_file();
    if path.metadata().ok()?.len() > 131072 {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    v.get("studio")?;
    v.get("glass")?;
    serde_json::from_value(v).ok()
}

impl App {
    pub fn flow(&mut self, cmd: Command, monitor: isize) {
        use Command::*;
        match cmd {
            Panel(key) => {
                self.st.live.panel = key;
                self.dirty |= topic::VIEW;
            }
            Folder(id) => {
                self.open(What::Start, Some(monitor), None);
                self.show_folder(Some(id));
            }
            Minimize(h) => wins::minimize(h),
            Maximize(h) => wins::resize(h, !wins::maximized(h)),
            Theme(true) => match export(&self.st.cfg.look) {
                Ok(()) => self.say("Theme saved", "Current.smooththeme"),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => self.say("Rename Current.smooththeme first", "Existing themes are kept"),
                Err(_) => self.say("Theme export failed", "Check the Themes folder"),
            },
            Theme(false) => {
                if let Some(mut look) = import() {
                    look.studio.displays = self.st.cfg.look.studio.displays.clone();
                    self.set(|c| c.look = look);
                } else {
                    self.say("Cannot load theme", "Check Current.smooththeme")
                }
            }
            Library => {
                let dir = library();
                if std::fs::create_dir_all(dir.join("Icons")).is_ok() {
                    smooth_platform::util::open(&dir.to_string_lossy());
                }
            }
            Icons => {
                let dir = library().join("Icons");
                let mut pack = vec![];
                if let Ok(files) = std::fs::read_dir(&dir) {
                    for entry in files.flatten().take(1500) {
                        let p = entry.path();
                        if !p.extension().and_then(|s| s.to_str()).is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "png" | "ico")) {
                            continue;
                        }
                        let Some(name) = p.file_stem().and_then(|s| s.to_str()) else {
                            continue;
                        };
                        if let Some(app) = self.st.apps.iter().find(|a| a.name.eq_ignore_ascii_case(name)) {
                            pack.push((app.id.clone(), p.to_string_lossy().into_owned()));
                        }
                    }
                }
                let n = pack.len();
                self.set(|c| c.bar.icons.extend(pack));
                self.say("Local icon pack", &format!("{n} matching icons"));
            }
            Snooze => {
                if self.st.private() {
                    return;
                }
                if let Some(t) = self.st.toast.take() {
                    let due = Instant::now() + Duration::from_secs(minutes(&self.st) as u64 * 60);
                    let queue = &mut self.st.live.reminders;
                    queue.push((due, t));
                    queue.sort_by_key(|e| std::cmp::Reverse(e.0));
                    if queue.len() > 64 {
                        queue.remove(0);
                    }
                    let next = queue.last().unwrap().0;
                    self.at(Tick::Reminder, next);
                    self.dirty |= topic::NOTES;
                }
            }
            Preview(path) => self.preview_file(path),
            Assign(id, n) => self.set(|c| {
                if n == 0 {
                    c.general.desktop.focus.remove(&id);
                } else {
                    c.general.desktop.focus.insert(id, n);
                }
            }),
            Priority(id) => self.set(|c| {
                let map = &mut c.general.desktop.rules;
                if map.remove(&id).is_none() {
                    map.insert(id, String::new());
                }
            }),
            Widget(name, size) => {
                self.set(|c| {
                    let d = &mut c.general.desktop;
                    d.hidden.retain(|x| x != &name);
                    if size == 0 {
                        d.detached.retain(|x| x != &name);
                        d.hidden.push(name);
                    } else {
                        d.sizes.insert(name, size);
                    }
                });
            }
            Trim => self.trim_cold(),
        }
    }
    pub fn reclaim(&mut self) {
        self.thin_out();
        let budget = !self.st.cfg.general.desktop.unrestricted_ram;
        let pressure = budget && crate::canvas::pressure();
        if budget || self.st.cfg.general.everyday.trim {
            let mut cache = self.st.icons.borrow_mut();
            cache.retain(|k, v| !k.starts_with("preview:") && (!pressure || k.starts_with("tray:") || v.as_ref().is_none_or(|img| img.bgra.len() <= 64 * 1024 || std::rc::Rc::strong_count(img) > 1)));
            if cache.capacity() > cache.len() * 3 + 128 {
                cache.shrink_to_fit();
            }
        }
        self.gfx.trim();
        smooth_platform::util::give_back();
    }
    pub fn trim_cold(&mut self) {
        self.thin_out();
        self.gfx.trim();
        self.st.icons.borrow_mut().retain(|k, v| v.is_none() || !k.starts_with("preview:"));
        smooth_platform::util::give_back();
        self.dirty = topic::ALL;
    }
}

pub fn minutes(st: &State) -> u8 {
    match st.cfg.general.desktop.snooze {
        n @ (5 | 15 | 30) => n,
        _ => 60,
    }
}
pub fn personal(w: &What) -> bool {
    matches!(w, What::Clips | What::Shot | What::Reply | What::Code | What::Player | What::Calendar | What::Switcher | What::Home | What::Start | What::Windows(_) | What::StartFolder(_))
}
pub fn local_query(q: &str) -> bool {
    let q = q.trim().to_lowercase();
    q.starts_with("remind me to ") || ["clip", "notes"].iter().any(|k| q == *k || q.starts_with(&format!("{k} ")))
}
impl App {
    fn restore_open(&mut self, layout: crate::desktop::Layout) {
        if layout.is_empty() {
            return;
        }
        self.st.live.placed.clear();
        self.st.live.layout = Some((Instant::now(), layout));
        self.after(Tick::Workspace, 400);
    }
    pub fn focus_profile(&mut self) {
        let p = self.st.owner.get(&self.st.active).and_then(|id| self.st.cfg.general.desktop.focus.get(id)).copied().filter(|n| (1..=4).contains(n));
        if std::mem::replace(&mut self.st.live.profile, p) == p {
            return;
        }
        if let Some(n) = p {
            use smooth_core::config::{Bar, QuickCfg};
            if let Some((layout, _, _, _)) = std::fs::read(crate::desktop::space_file(n - 1)).ok().and_then(|b| serde_json::from_slice::<(crate::desktop::Layout, Look, Bar, QuickCfg)>(&b).ok()) {
                self.restore_open(layout);
            }
        }
    }
    pub fn remember_layout(&mut self) {
        let l = &mut self.st.live;
        if !self.st.cfg.general.desktop.reconnect || l.last_monitor.is_empty() || l.layout.is_some() {
            return;
        }
        let layout: crate::desktop::Layout = self.st.wins.iter().filter(|w| !w.minimized).filter_map(|w| Some((self.st.owner.get(&w.hwnd)?.clone(), wins::geometry(w.hwnd)?))).take(60).collect();
        if l.layout_cache.len() >= 12 && !l.layout_cache.contains_key(&l.last_monitor) {
            l.layout_cache.clear();
        }
        if !layout.is_empty() {
            l.layout_cache.insert(l.last_monitor.clone(), layout);
        }
    }
    pub fn display_layout(&mut self) {
        let mut key: Vec<_> = self.st.displays.iter().map(|d| d.key.clone()).collect();
        key.sort();
        let l = &mut self.st.live;
        if key == l.last_monitor {
            return;
        }
        l.last_monitor = key;
        if self.st.cfg.general.desktop.reconnect {
            if let Some(layout) = l.layout_cache.get(&l.last_monitor).cloned() {
                self.restore_open(layout);
            }
        }
    }
    fn preview_file(&mut self, path: String) {
        if self.st.private() {
            return;
        }
        if self.st.live.preview.as_ref().is_some_and(|p| p.0 == path) {
            self.st.live.preview = None;
        } else {
            self.st.live.preview = Some((path.clone(), "Loading…".into()));
            let link = self.link.clone();
            smooth_platform::util::thread("preview", move || {
                use std::io::Read;
                let mut bytes = Vec::new();
                let text = match std::fs::File::open(&path).and_then(|f| f.take(4096).read_to_end(&mut bytes)) {
                    Ok(_) if !bytes.contains(&0) => String::from_utf8_lossy(&bytes).into_owned(),
                    _ => "Preview unavailable".into(),
                };
                link.send(crate::jobs::Msg::Preview(path, text));
            });
        }
        self.dirty |= topic::SEARCH;
    }
}
