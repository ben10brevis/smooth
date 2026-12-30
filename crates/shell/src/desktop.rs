//! Desktop commands and local workspaces. Restore only apps in the shell's known list.
use crate::app::{file, App, Tick};
use smooth_core::start::{Folder, Pin};
use smooth_platform::wins;
use std::time::Instant;
pub fn night(local: i64) -> bool {
    !(7..19).contains(&(local.rem_euclid(86400) / 3600))
}
pub fn quiet_hours(local: i64) -> bool {
    !(7..22).contains(&(local.rem_euclid(86400) / 3600))
}
pub fn space_file(index: u8) -> std::path::PathBuf {
    file(&format!("space-{index}.json"))
}
fn category(name: &str) -> Option<usize> {
    let name = name.to_lowercase();
    [
        ["steam", "epic games", "xbox", "minecraft", "riot games", "roblox"],
        ["teams", "whatsapp", "discord", "telegram", "signal", "slack"],
        ["office", "word", "excel", "powerpoint", "code", "notion"],
        ["spotify", "music", "vlc", "netflix", "youtube", "photos"],
    ]
    .iter()
    .position(|keys| keys.iter().any(|k| name.contains(k)))
}
pub type Layout = Vec<(String, [i32; 5])>;
impl App {
    pub fn organize(&mut self) {
        let mut pins = self.st.start_pins();
        let mut groups: [Vec<String>; 4] = Default::default();
        for pin in &pins.0 {
            if let Pin::App(id) = pin {
                if let Some(i) = category(&self.st.app_name(id)) {
                    groups[i].push(id.clone());
                }
            }
        }
        let mut next = pins.folders().map(|f| f.id).max().unwrap_or(0);
        for (name, apps) in ["Games", "Social", "Productivity", "Media"].into_iter().zip(groups) {
            if apps.len() < 2 {
                continue;
            }
            pins.0.retain(|p| !matches!(p,Pin::App(id) if apps.contains(id)));
            next = next.saturating_add(1);
            pins.0.push(Pin::Folder(Folder { id: next, name: pins.folder_name(name), apps }));
        }
        self.set(|c| c.bar.start_pins = Some(pins));
    }
    pub fn space(&mut self, index: u8, save: bool) {
        if self.run.hands_off {
            return;
        }
        let path = space_file(index);
        if save {
            let layout: Layout = self.st.wins.iter().filter(|w| !w.minimized).filter_map(|w| Some((self.st.owner.get(&w.hwnd)?.clone(), wins::geometry(w.hwnd)?))).take(60).collect();
            let c = &self.st.cfg;
            let bytes = serde_json::to_vec(&(layout, &c.look, &c.bar, &c.quick));
            if bytes.is_ok_and(|b| std::fs::write(path, b).is_ok()) {
                self.say("Smooth Spaces", "Workspace saved");
            } else {
                self.say("Smooth Spaces", "Could not save workspace");
            }
            return;
        }
        use smooth_core::config::{Bar, Look, QuickCfg};
        let Some((layout, look, bar, quick)) = std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<(Layout, Look, Bar, QuickCfg)>(&b).ok()) else {
            self.say("Smooth Spaces", "Cannot read workspace");
            return;
        };
        let mut launched = std::collections::HashSet::new();
        for (id, _) in layout.iter().take(60) {
            if self.st.app(id).is_some() && !self.st.owner.values().any(|v| v == id) && launched.insert(id) {
                self.launch(id.clone(), false);
            }
        }
        self.set(|c| {
            c.look = look;
            c.bar = bar;
            c.quick = quick;
        });
        self.st.live.layout = Some((Instant::now(), layout));
        self.after(Tick::Workspace, 400);
    }
    pub fn place_workspace(&mut self) {
        let Some((start, layout)) = &self.st.live.layout else { return };
        let mut used = std::collections::HashSet::new();
        for (id, place) in layout.iter().take(60) {
            if let Some(w) = self.st.wins.iter().find(|w| self.st.owner.get(&w.hwnd) == Some(id) && used.insert(w.hwnd)) {
                if self.st.live.placed.insert(w.hwnd) {
                    wins::restore_geometry(w.hwnd, *place);
                }
            }
        }
        if used.len() < layout.len() && start.elapsed().as_secs() < 12 {
            self.after(Tick::Workspace, 600);
        } else {
            self.st.live.layout = None;
            self.st.live.placed.clear();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schedules_wrap_midnight() {
        assert!(quiet_hours(22 * 3600));
        assert!(night(0));
        assert!(!quiet_hours(7 * 3600));
        assert!(night(19 * 3600));
        assert!(!night(12 * 3600));
    }
    #[test]
    fn groups_known_apps_only() {
        assert_eq!(category("WhatsApp"), Some(1));
        assert_eq!(category("Calculator"), None);
    }
}
