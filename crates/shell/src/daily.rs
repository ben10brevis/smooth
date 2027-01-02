//! Opt-in everyday tools. Transient file collections and missed notification IDs stay in memory.
use crate::{app::App, state::*, views::topic};
use smooth_core::{
    stash::{StashItem, StashKind},
    store::{OwnEvent, Todo},
};
use smooth_platform::{util, wins};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

#[derive(Clone)]
pub enum Action {
    Note,
    PinNote(usize),
    Reminder(String, i64),
    Shelf(usize),
    Clear,
    Recent(usize, String),
    Pin(String),
    Minimize,
    Reopen,
    Tasks,
    Inbox,
    View,
    Dismiss,
}
#[derive(Default)]
pub struct Daily {
    pub shelf: Vec<String>,
    pub downloads: Vec<String>,
    pub modified: Vec<String>,
    pub missed: Vec<u32>,
    pub away: bool,
    pub editing: bool,
    pub clicks: Option<(Instant, isize, bool, f32, f32)>,
    pub positions: HashMap<isize, [i32; 5]>,
    pub closed: Option<(String, [i32; 5])>,
    pub pending: Option<(Instant, String, [i32; 5], Vec<isize>)>,
    pub bytes: f64,
    pub sampled: Option<(Instant, i64)>,
    pub latency: Option<u64>,
    pub measuring: bool,
    pub drives: Option<u32>,
    pub summary_until: Option<Instant>,
}
pub const ALL: usize = 128;
pub const RECENT: usize = 129;
impl Daily {
    pub fn add(&mut self, files: Vec<String>) {
        for f in files {
            if self.shelf.len() == ALL {
                break;
            }
            if !self.shelf.contains(&f) {
                self.shelf.push(f);
            }
        }
    }
    pub fn batch(&self, n: usize) -> Vec<String> {
        if n == ALL {
            self.shelf.clone()
        } else {
            self.shelf.get(n).cloned().into_iter().collect()
        }
    }
    pub fn sample(&mut self, now: Instant, day: i64, rate: f64) {
        if let Some((t, d)) = self.sampled.replace((now, day)) {
            let dt = now.duration_since(t).as_secs_f64();
            if d != day {
                self.bytes = 0.;
            } else if dt < 30. && rate.is_finite() {
                self.bytes += dt * rate.max(0.);
            }
        }
    }
}
pub fn drag_item(st: &State, id: u64) -> Option<StashItem> {
    if id < u64::MAX - RECENT as u64 - 24 {
        return st.stash.get(id).cloned();
    }
    if st.private() {
        return None;
    }
    let n = (u64::MAX - id) as usize;
    let paths = if n >= RECENT { recent(st).get(n - RECENT).cloned().into_iter().collect() } else { st.live.daily.batch(n) };
    (!paths.is_empty()).then_some(StashItem { id, kind: StashKind::Files(paths), at: st.now, pinned: false, picture: None })
}
pub fn reminder(text: &str, now: i64) -> Option<(String, i64)> {
    let today = smooth_core::date::Date::of(now);
    let parsed = smooth_core::quickadd::parse(text, today, today)?;
    let mut start = parsed.day.at(parsed.minutes?);
    if start <= now && parsed.day == today {
        start += 86400;
    }
    (start > now && !parsed.title.is_empty()).then_some((parsed.title, start))
}
pub fn contact(text: &str) -> Option<(&'static str, String)> {
    let t = text.trim();
    if t.len() > 256 || t.contains(char::is_control) {
        return None;
    }
    if t.contains('@') && t.split('@').count() == 2 && t.split_once('@')?.1.contains('.') && t.bytes().all(|c| c.is_ascii_alphanumeric() || b"@._+-".contains(&c)) {
        return Some(("Email", format!("mailto:{t}")));
    }
    let digits: String = t.chars().filter(char::is_ascii_digit).collect();
    if (7..=15).contains(&digits.len()) && t.bytes().all(|b| b.is_ascii_digit() || b" +()-".contains(&b)) {
        return Some(("Call", format!("tel:{}{digits}", if t.starts_with('+') { "+" } else { "" })));
    }
    if t.starts_with(|c: char| c.is_ascii_digit())
        && t.split_whitespace().any(|w| matches!(w.trim_end_matches(',').to_lowercase().as_str(), "street" | "st" | "road" | "rd" | "avenue" | "ave" | "lane" | "boulevard"))
    {
        return Some(("Map", format!("https://www.bing.com/maps?q={}", smooth_core::search::encode(t))));
    }
    None
}
pub fn away(st: &State) -> bool {
    st.live.gaming
        || st.cfg.alerts.do_not_disturb
        || matches!(st.live.profile, Some(2 | 3))
        || st.timer.as_ref().is_some_and(|t| t.focus && t.paused.is_none())
        || st.events.iter().any(|e| e.link.is_some() && e.start <= st.now && st.now < e.end)
}
pub fn recent(st: &State) -> Vec<String> {
    let mut files = vec![];
    for path in st.cfg.general.everyday.pinned.iter().chain(&st.live.daily.downloads).chain(st.recent.iter().map(|e| &e.1)).chain(&st.live.daily.modified) {
        if !files.contains(path) {
            files.push(path.clone());
        }
        if files.len() >= 24 {
            break;
        }
    }
    files
}
pub fn minutes(st: &State) -> Option<u64> {
    let (t, p) = st.live.charging?;
    let b = st.battery?;
    let secs = t.elapsed().as_secs();
    if !b.charging || secs < 120 || b.percent <= p || b.percent >= 100 {
        return None;
    }
    let m = (secs * u64::from(100 - b.percent) / u64::from(b.percent - p)).div_ceil(60);
    (m <= 1440).then_some(m)
}
impl App {
    pub fn daily(&mut self, a: Action, monitor: isize) {
        use Action::*;
        if self.st.private() {
            return;
        }
        match a {
            Note => {
                self.open(What::Home, Some(monitor), None);
                self.st.tab = Tab::Todo;
                self.st.month = false;
                self.st.live.daily.editing = true;
                self.set_field(Some(Field::Todo));
            }
            PinNote(i) => {
                if i < self.st.todos.len() {
                    let t = self.st.todos.remove(i);
                    self.st.todos.insert(0, t);
                    self.todos_changed();
                    self.st.live.canvas = true;
                    self.set(|c| c.general.desktop.hidden.retain(|s| s != "Sticky notes"));
                    crate::canvas::sync(&self.st, &self.link);
                }
            }
            Reminder(title, start) => {
                if start > util::local_now() {
                    self.st.own.push(OwnEvent { reminder: true, title, start });
                    self.events_changed();
                    self.close(true);
                    self.say("Reminder saved", "View it in Calendar");
                }
            }
            Shelf(n) => {
                let paths = self.st.live.daily.batch(n);
                if !paths.is_empty() && !smooth_platform::clipboard::write(self.link_host(), &smooth_platform::clipboard::Clip::Files(paths)) {
                    self.say("File shelf", "Could not copy files");
                }
            }
            Clear => self.st.live.daily.shelf.clear(),
            Recent(_, path) => {
                self.close(true);
                util::open(&path);
            }
            Pin(path) => self.set(|c| {
                let v = &mut c.general.everyday.pinned;
                if v.contains(&path) {
                    v.retain(|p| p != &path);
                } else if v.len() < 20 {
                    v.push(path);
                }
            }),
            Minimize => {
                for w in &self.st.wins {
                    if !wins::minimized(w.hwnd) {
                        wins::minimize(w.hwnd);
                    }
                }
            }
            Reopen => {
                if let Some((id, pos)) = self.st.live.daily.closed.take() {
                    if self.st.app(&id).is_some() {
                        self.close(true);
                        self.st.live.daily.pending = Some((Instant::now(), id.clone(), pos, self.st.wins.iter().map(|w| w.hwnd).collect()));
                        self.launch(id, false);
                    }
                }
            }
            Tasks => {
                self.st.tab = Tab::Todo;
                self.st.month = false;
                self.open(What::Home, Some(monitor), None);
            }
            Inbox => {
                if self.st.inbox && self.panel() == Some(&What::Home) {
                    self.close(true);
                    return;
                }
                self.st.tab = Tab::Notes;
                self.st.month = false;
                self.open_panel(What::Home, Some(monitor), None, true);
                self.st.live.daily.missed.clear();
                self.dirty |= topic::ALL;
            }
            View => {
                self.st.tab = Tab::Notes;
                self.st.month = false;
                self.open(What::Home, Some(monitor), None);
                self.st.live.daily.missed.clear();
            }
            Dismiss => {
                self.st.live.daily.missed.clear();
                self.st.live.daily.summary_until = None;
                self.st.hint = None;
            }
        }
        self.dirty |= topic::VIEW | topic::PILL | topic::APPS;
    }
    pub fn save_note(&mut self) {
        if !std::mem::take(&mut self.st.live.daily.editing) {
            return;
        }
        let text = self.st.draft(Field::Todo).trim().to_owned();
        if !text.is_empty() {
            self.st.todos.insert(0, Todo { text, day: self.st.today(), done: false });
            self.st.drafts.remove(&Field::Todo);
            self.todos_changed();
        }
    }
    pub fn tally(&mut self) {
        let st = &mut self.st;
        if !st.cfg.general.everyday.summary || st.private() {
            st.live.daily.missed.clear();
            return;
        }

        let now = away(st);
        if std::mem::replace(&mut st.live.daily.away, now) && !now && !st.live.daily.missed.is_empty() {
            let count = st.live.daily.missed.len();
            st.live.daily.summary_until = Some(Instant::now() + Duration::from_secs(6));
            st.hint = Some(Hint { glyph: crate::ui::g::BELL, what: format!("While away · {count} alerts"), how: "", until: st.live.daily.summary_until.unwrap() });
            self.dirty |= topic::PILL;
        }
    }
    pub fn measure_connection(&mut self) {
        if self.st.live.daily.measuring {
            return;
        }
        self.st.live.daily.measuring = true;
        self.st.live.daily.latency = None;
        let link = self.link.clone();
        util::thread("connection time", move || {
            use std::net::{TcpStream, ToSocketAddrs};
            let result = ("github.com", 443).to_socket_addrs().ok().and_then(|mut v| v.next()).and_then(|addr| {
                let t = Instant::now();
                TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok().map(|_| t.elapsed().as_millis() as u64)
            });
            link.send(crate::jobs::Msg::ConnectionTime(result));
        });
    }
}

impl State {
    pub fn app_audio(&self, id: &str) -> Option<&smooth_platform::audio::Session> {
        if !self.cfg.general.everyday.volume {
            return None;
        }
        self.sound
            .sessions
            .iter()
            .find(|s| !s.exe.is_empty() && (s.playing || s.muted) && self.wins.iter().any(|w| self.owner.get(&w.hwnd).is_some_and(|x| x == id) && w.exe.eq_ignore_ascii_case(&s.exe)))
    }
    pub fn track_closed(&mut self, new: &HashMap<isize, String>) {
        if !self.cfg.general.everyday.restore || self.private() {
            return;
        }
        for w in &self.wins {
            if !new.contains_key(&w.hwnd) && !wins::exists(w.hwnd) {
                if let Some((id, pos)) = self.owner.get(&w.hwnd).zip(self.live.daily.positions.get(&w.hwnd)) {
                    if self.app(id).is_some() {
                        self.live.daily.closed = Some((id.clone(), *pos));
                    }
                }
            }
        }
        let d = &mut self.live.daily;
        d.positions.retain(|h, _| new.contains_key(h));
        if let Some((t, id, pos, existing)) = &d.pending {
            if t.elapsed().as_secs() > 15 {
                d.pending = None;
            } else if let Some((&h, _)) = new.iter().find(|(h, k)| *k == id && !existing.contains(h)) {
                wins::restore_geometry(h, *pos);
                d.pending = None;
            }
        }
    }
}
pub fn removable() -> u32 {
    use windows::{
        core::PCWSTR,
        Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives},
    };
    let all = unsafe { GetLogicalDrives() };
    (0..26).fold(0, |mask, i| {
        if all & (1 << i) == 0 {
            return mask;
        }
        let drive = [65 + i as u16, 58, 92, 0];
        if unsafe { GetDriveTypeW(PCWSTR(drive.as_ptr())) } == 2 {
            mask | (1 << i)
        } else {
            mask
        }
    })
}

pub fn clock_choice(st: &State) -> u8 {
    match st.cfg.general.everyday.clock {
        n @ 2..=10 => n,
        _ => u8::from(st.cfg.status.calendar),
    }
}

pub fn clock_action(id: u8) -> (&'static str, Act) {
    match id {
        1 => ("Calendar", Act::Toggle(What::Calendar)),
        2 => ("Tasks", Act::Daily(Action::Tasks)),
        3 => ("Notifications", Act::Daily(Action::View)),
        4 => ("Quick settings", Act::Toggle(What::Quick(Quick::Main))),
        5 => ("Weather", Act::Toggle(What::Weather)),
        6 => ("Windows Clock", Act::Url("ms-clock:".into())),
        7 => ("Date and time", Act::Url("ms-settings:dateandtime".into())),
        8 => ("Start", Act::Toggle(What::Start)),
        9 => ("Choose each time", Act::Open(What::Menu(Menu::Clock))),
        10 => ("Home", Act::Toggle(What::Home)),
        _ => ("Alerts & reminders", Act::Daily(Action::Inbox)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::state;
    #[test]
    fn clock_migrates_and_playback_respects_sharing() {
        let mut st = state();
        assert_eq!(clock_choice(&st), 0);
        st.cfg.status.calendar = true;
        assert_eq!(clock_choice(&st), 1);
        for n in 2..=9 {
            st.cfg.general.everyday.clock = n;
            assert_eq!(clock_choice(&st), n);
            assert!(!matches!(clock_action(n).1, Act::None));
        }
        st.cfg.pill.music = true;
        st.track = Some(crate::state::tests::track("player", true));
        assert!(matches!(st.activity_rest(), Some(Pill::Media)));
        st.in_use.shared = true;
        assert!(!matches!(st.activity_rest(), Some(Pill::Media)));
        st.in_use.shared = false;
        st.cfg.general.everyday.yield_media = true;
        assert!(!matches!(st.activity_rest(), Some(Pill::Media)));
    }
    #[test]
    fn shelf_preserves_order_bounds_and_privacy() {
        let mut st = state();
        st.cfg.general.everyday.shelf = true;
        st.live.daily.add(vec!["a.txt".into(), "b.pdf".into(), "a.txt".into()]);
        assert_eq!(st.live.daily.batch(ALL), ["a.txt", "b.pdf"]);
        assert_eq!(st.live.daily.batch(1), ["b.pdf"]);
        assert!(drag_item(&st, u64::MAX).is_some());
        st.live.daily.add((0..200).map(|n| n.to_string()).collect());
        assert_eq!(st.live.daily.shelf.len(), ALL);
        st.cfg.alerts.privacy = true;
        assert!(drag_item(&st, u64::MAX).is_none());
        assert!(st.stash.items.is_empty());
    }
    #[test]
    fn recent_deduplicates_and_pins_first() {
        let mut st = state();
        st.cfg.general.everyday.pinned.push("report".into());
        st.live.daily.downloads = vec!["report".into(), "notes".into()];
        st.recent = vec![("n".into(), "notes".into()), ("b".into(), "book".into())];
        assert_eq!(recent(&st), ["report", "notes", "book"]);
    }
    #[test]
    fn natural_time_and_rollover() {
        let _st = state();
        let day = smooth_core::date::Date::of(1800000000);
        assert_eq!(reminder("submit assignment at 6 PM", day.at(8 * 60)), Some(("submit assignment".into(), day.at(18 * 60))));
        assert_eq!(reminder("call Sam at 6 pm", day.at(19 * 60)), Some(("call Sam".into(), day.add(1).at(18 * 60))));
        assert!(reminder("no time", day.at(8 * 60)).is_none());
    }
    #[test]
    fn actions_are_explicit() {
        assert_eq!(contact("abc@example.org").unwrap().1, "mailto:abc@example.org");
        assert_eq!(contact("+1 (555) 123-4567").unwrap().1, "tel:+15551234567");
        assert!(contact("12 Orchard Road").unwrap().1.starts_with("https://www.bing.com/maps?q="));
        for s in ["123456", "foo@bar", "a@example.com?bcc=test", "not a phone 23456789"] {
            assert!(contact(s).is_none());
        }
    }
    #[test]
    fn traffic_ignores_suspend_and_midnight() {
        let mut d = Daily::default();
        let t = Instant::now();
        d.sample(t, 1, 40.);
        d.sample(t + Duration::from_secs(2), 1, 40.);
        assert_eq!(d.bytes, 80.);
        d.sample(t + Duration::from_secs(80), 1, 40.);
        assert_eq!(d.bytes, 80.);
        d.sample(t + Duration::from_secs(82), 2, 40.);
        assert_eq!(d.bytes, 0.);
    }
    #[test]
    fn charge_requires_evidence() {
        let mut st = state();
        st.battery = Some(smooth_platform::power::Battery { percent: 80, charging: true, plugged: true, saver: false, minutes: None });
        st.live.charging = Some((Instant::now(), 78));
        assert!(minutes(&st).is_none());
        st.live.charging = Some((Instant::now() - Duration::from_secs(180), 78));
        assert_eq!(minutes(&st), Some(30));
        st.live.charging = Some((Instant::now() - Duration::from_secs(180), 80));
        assert!(minutes(&st).is_none());
    }
    #[test]
    fn combined_search_excludes_codes_and_private_items() {
        let mut st = state();
        st.stash.push(StashKind::Text("orchard".into()), 100, None);
        st.stash.push(StashKind::Code { code: "321098".into(), from: "Bank".into() }, 101, None);
        let copied = |st: &State, q: &str| crate::search::results(st, q).iter().any(|h| matches!(h.act, Act::StashCopy(_)));
        assert!(!copied(&st, "orchard"));
        st.cfg.general.everyday.search = true;
        assert!(copied(&st, "orchard"));
        assert!(!copied(&st, "321098"));
        st.cfg.alerts.privacy = true;
        assert!(!copied(&st, "orchard"));
    }
    #[test]
    fn settings_and_reminders_round_trip() {
        let mut st = state();
        st.cfg.general.everyday.threshold = 90;
        st.cfg.general.everyday.trim = true;
        st.cfg.general.everyday.pinned.push("notes".into());
        let json = serde_json::to_vec(&st.cfg).unwrap();
        let result: smooth_core::config::Config = serde_json::from_slice(&json).unwrap();
        assert_eq!(result.general.everyday, st.cfg.general.everyday);
        let old: OwnEvent = serde_json::from_str(r#"{"title":"Lunch","start":100}"#).unwrap();
        assert!(!old.reminder);
    }
}
