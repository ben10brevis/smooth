//! Stable identities let short alerts interrupt without losing the selected activity.
use crate::state::{Act, Pill, Quick, State, Toast, What};
use crate::ui::g;
use smooth_platform as os;
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Timer,
    Music,
    Agent,
    Transfer(isize),
    Download,
    Charging,
    Share,
    Microphone,
    Device(u128),
    Call(u32),
    Recording(u32),
}
use Activity::*;
#[derive(Default)]
pub struct Live {
    pub panel: String,
    pub profile: Option<u8>,
    pub fps: u32,
    pub frames: u32,
    pub last_frame: Option<std::time::Instant>,
    pub last_monitor: Vec<String>,
    pub layout_cache: std::collections::HashMap<Vec<String>, crate::desktop::Layout>,
    pub cycle: usize,
    pub preview: Option<(String, String)>,
    pub cascade: Option<Instant>,
    pub editor: Option<crate::markup::Editor>,
    pub canvas: bool,
    pub layout: Option<(Instant, crate::desktop::Layout)>,
    pub placed: std::collections::HashSet<isize>,
    pub selected: Option<Activity>,
    pub hover: Option<Activity>,
    pub reveal: Option<isize>,
    pub gaming: bool,
    pub tint: Option<smooth_core::color::Color>,
    pub mic: Option<Instant>,
    pub charging: Option<(Instant, u8)>,
    pub transfers: HashMap<isize, (Instant, u8)>,
    pub download: Option<(Instant, String, u64, u64)>,
    pub shake: Option<(Instant, f32, i8, u8)>,
    pub undo: Option<smooth_core::stash::StashKind>,
    pub reminders: Vec<(Instant, Toast)>,
    pub reply: Option<os::notify::Note>,
    pub mix: Option<String>,
    pub thinking: bool,
}
impl Live {
    pub fn ticking(&self) -> bool {
        self.mic.is_some() || self.download.is_some()
    }
    pub fn shaken(&mut self, x: f32, now: Instant) -> bool {
        let (start, last, dir, count) = self.shake.get_or_insert((now, x, 0, 0));
        if now.duration_since(*start) > Duration::from_millis(850) {
            *start = now;
            *count = 0;
            *dir = 0;
            *last = x;
        }
        if (x - *last).abs() >= 18.0 {
            let d = if x > *last { 1 } else { -1 };
            if d != *dir {
                *count += 1;
                *dir = d;
            }
            *last = x;
        }
        *count >= 4
    }
}
fn duration(s: u64) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}
impl Activity {
    pub fn pill(self) -> Pill {
        match self {
            Timer => Pill::Timer,
            Music => Pill::Media,
            Agent => Pill::Agents,
            _ => Pill::Live(self),
        }
    }
    pub fn glyph(self) -> char {
        match self {
            Timer => g::TIMER,
            Music => g::PLAY,
            Agent => g::CODE,
            Transfer(_) | Download => g::DOWN,
            Charging => g::BATTERY[7],
            Share => g::SCREEN,
            Device(_) => g::BLUETOOTH,
            Microphone | Call(_) => g::MIC,
            Recording(_) => g::CAMERA,
        }
    }
    pub fn detail(self, st: &State) -> (String, Act, Option<f32>) {
        let quick = |q| Act::Toggle(What::Quick(q));
        let home = Act::Toggle(What::Home);
        match self {
            Timer => ("Timer".into(), home, None),
            Music => ("Music".into(), home, None),
            Agent => ("Agents".into(), home, None),
            Share => ("Screen sharing".into(), Act::Url("ms-settings:privacy-screenshots".into()), None),
            Microphone => (format!("Microphone  {}", duration(st.live.mic.map_or(0, |t| t.elapsed().as_secs()))), quick(Quick::Main), None),
            Call(id) | Recording(id) => {
                let n = st.note(id);
                let elapsed = n.map_or(0, |n| (os::util::now() - n.at).max(0) as u64);
                let what = if matches!(self, Call(_)) { "Call" } else { "Recording" };
                (format!("{what}  {}", duration(elapsed)), Act::NoteOpen(id), None)
            }
            Charging => {
                let p = st.battery.map_or(0, |b| b.percent);
                let mut label = format!("Charging  {p}%");
                if let Some((start, first)) = st.live.charging {
                    if p > first && start.elapsed().as_secs() >= 60 {
                        label += &format!("  ~{} min", (start.elapsed().as_secs() * (100u8.saturating_sub(p)) as u64 / (p - first) as u64).div_ceil(60));
                    }
                }
                (label, quick(Quick::Power), Some(p as f32 / 100.0))
            }
            Device(key) => {
                let name = st.net.devices.iter().find(|d| d.container == key).map(|d| format!("{}{}", d.name, d.battery.map_or(String::new(), |p| format!("  {p}%")))).unwrap_or_default();
                (name, quick(Quick::Bluetooth), None)
            }
            Download => {
                let label =
                    st.live.download.as_ref().map_or(String::new(), |(_, name, size, speed)| {
                        format!("{}  {:.1} MB  {:.1} MB/s", name.chars().take(14).collect::<String>(), *size as f64 / 1048576., *speed as f64 / 1048576.)
                    });
                (label, Act::Url("shell:Downloads".into()), None)
            }
            Transfer(w) => {
                let Some(p) = st.progress.get(&w) else { return (String::new(), home, None) };
                let mut label = format!("{}%", p.percent);
                match p.pace {
                    os::tray::Pace::Failed => label += "  Failed",
                    os::tray::Pace::Paused => label += "  Paused",
                    _ => {
                        if let Some((t, first)) = st.live.transfers.get(&w) {
                            let secs = t.elapsed().as_secs_f32();
                            if p.percent > *first && secs >= 1.0 {
                                let rate = (p.percent - *first) as f32 / secs;
                                label += &format!("  {:.1}%/s  ~{}", rate, duration((100u8.saturating_sub(p.percent) as f32 / rate) as u64));
                            }
                        }
                    }
                }
                let name = st.wins.iter().find(|a| a.hwnd == w).map_or("Transfer", |a| a.title.as_str()).chars().take(16).collect::<String>();
                (format!("{name}  {label}"), Act::Window(w), Some(p.percent as f32 / 100.0))
            }
        }
    }
}
impl State {
    pub fn private(&self) -> bool {
        self.cfg.alerts.privacy || self.cfg.alerts.quiet_shared && self.in_use.shared
    }
    pub fn activities(&self) -> Vec<Activity> {
        let mut v = vec![];
        if self.in_use.shared {
            v.push(Share);
        }
        if !self.cfg.alerts.activities || self.live.gaming {
            return v;
        }
        if !self.private() {
            for n in &self.notes {
                if n.tools.end.is_some() {
                    v.push(Call(n.id));
                }
                if n.tools.stop.is_some() {
                    v.push(Recording(n.id));
                }
            }
            if self.live.mic.is_some() && !v.iter().any(|a| matches!(a, Call(_) | Recording(_))) {
                v.push(Microphone);
            }
        }
        if self.timer.is_some() {
            v.push(Timer);
        }
        if !self.private() {
            if self.music().is_some_and(|t| t.playing || self.keys.is_some_and(|k| k.hold) || self.gives_way().is_none_or(|until| until > Instant::now())) {
                v.push(Music);
            }
            if !self.busy_agents().is_empty() {
                v.push(Agent);
            }
            if self.live.download.is_some() {
                v.push(Download);
            }
            let mut windows: Vec<_> = self.progress.keys().copied().collect();
            windows.sort_unstable();
            v.extend(windows.into_iter().map(Transfer));
            if self.battery.is_some_and(|b| b.charging) {
                v.push(Charging);
            }
            v.extend(self.net.devices.iter().filter(|d| d.connected).map(|d| Device(d.container)));
        }
        v
    }
    pub fn activity_rest(&self) -> Option<Pill> {
        let list = self.activities();
        if let Some(a) = self.live.selected.filter(|a| list.contains(a)) {
            return Some(a.pill());
        }
        if self.cfg.general.desktop.cycle && list.len() > 1 {
            return Some(list[self.live.cycle / 6 % list.len()].pill());
        }
        list.into_iter().find(|a| matches!(a, Share | Call(_) | Recording(_) | Microphone | Download | Transfer(_) | Charging)).map(Activity::pill)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shake_requires_fast_reversals() {
        let mut live = Live::default();
        let now = Instant::now();
        for x in [0., 25., 50., 80., 40., 75.] {
            assert!(!live.shaken(x, now));
        }
        assert!(live.shaken(25., now));
        assert!(!live.shaken(75., now + Duration::from_secs(2)));
    }
}
