//! Floating tool windows. All window access stays on the shell thread.
use crate::{
    jobs::{Link, Msg},
    state::State,
};
use smooth_compose::liquid::{GlassParams, LiquidEngine};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, ProcessStatus::*, Threading::*},
        UI::WindowsAndMessaging::*,
    },
};
thread_local! {static CARDS:RefCell<Vec<Card>>=const{RefCell::new(Vec::new())};}
struct Card {
    window: HWND,
    title: &'static str,
    value: String,
    dark: bool,
    pixels: Vec<u8>,
    dimensions: (i32, i32),
    tint: u8,
    last: Option<(Instant, u64, i32, i32, GlassParams)>,
    link: Link,
}
pub const TITLES: [&str; 8] = ["Today", "Weather", "Performance", "Network", "Battery", "Sticky notes", "Music", "GitHub"];
unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_LBUTTONDOWN => {
                return SendMessageW(h, WM_SYSCOMMAND, Some(WPARAM((SC_MOVE + HTCAPTION) as usize)), Some(l));
            }
            WM_RBUTTONUP => {
                CARDS.with(|v| {
                    if let Some((index, c)) = v.borrow().iter().enumerate().find(|(_, c)| c.window == h) {
                        c.link.send(Msg::Card(index));
                    }
                });
                return LRESULT(0);
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let mut area = RECT::default();
                let _ = GetClientRect(h, &mut area);

                let _ = SetBkMode(dc, TRANSPARENT);
                CARDS.with(|v| {
                    let Ok(cards) = v.try_borrow() else { return };
                    if let Some(c) = cards.iter().find(|c| c.window == h) {
                        if c.pixels.is_empty() {
                            let brush = CreateSolidBrush(COLORREF(if c.dark { 0x32241f } else { 0xfff6ef }));
                            FillRect(dc, &area, brush);
                            let _ = DeleteObject(brush.into());
                        } else {
                            let info = BITMAPINFO {
                                bmiHeader: BITMAPINFOHEADER {
                                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                                    biWidth: c.dimensions.0,
                                    biHeight: -c.dimensions.1,
                                    biPlanes: 1,
                                    biBitCount: 32,
                                    ..Default::default()
                                },
                                ..Default::default()
                            };
                            StretchDIBits(dc, 0, 0, area.right, area.bottom, 0, 0, c.dimensions.0, c.dimensions.1, Some(c.pixels.as_ptr().cast()), &info, DIB_RGB_COLORS, SRCCOPY);
                        }
                        let (heading, body) = if c.dark { (0xffdfc2, 0xfcf8f6) } else { (0x6b3718, 0x1a1616) };
                        for (text, y, size, color) in [(c.title, 13, 15, heading), (c.value.as_str(), 39, 17, body)] {
                            if text.is_empty() {
                                continue;
                            }
                            let (y, size) = if area.bottom <= 84 {
                                (y - 6, size - 2)
                            } else if area.bottom > 130 {
                                (y, size + 4)
                            } else {
                                (y, size)
                            };
                            let font = CreateFontW(-size, 0, 0, 0, 500, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
                            let old = SelectObject(dc, font.into());
                            SetTextColor(dc, COLORREF(color));
                            let mut line: Vec<_> = text.encode_utf16().chain([0]).collect();
                            let mut r = RECT { left: 18, top: y, right: area.right - 12, bottom: area.bottom - 6 };
                            DrawTextW(dc, &mut line, &mut r, DT_NOPREFIX | DT_END_ELLIPSIS | DT_WORDBREAK);
                            SelectObject(dc, old);
                            let _ = DeleteObject(font.into());
                        }
                    }
                });
                let _ = EndPaint(h, &ps);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(h, m, w, l)
    }
}
pub fn active() -> bool {
    CARDS.with(|v| !v.borrow().is_empty())
}

pub fn visible(st: &State, title: &str) -> bool {
    let d = &st.cfg.general.desktop;
    d.detached.iter().any(|t| t == title) || (st.live.canvas && !d.hidden.iter().any(|t| t == title))
}

pub fn sync(st: &State, link: &Link) {
    let needed = TITLES.iter().any(|t| visible(st, t));
    if !needed {
        return close();
    }
    if !active() {
        open(st, link);
    }
    update(st);
    configure(st);
}
pub fn close() {
    if active() {
        let all = CARDS.with(|v| v.take());
        let mut pos = Vec::new();
        for c in all {
            unsafe {
                let mut r = RECT::default();
                let _ = GetWindowRect(c.window, &mut r);
                pos.push((r.left, r.top));
                let _ = DestroyWindow(c.window);
            }
        }
        if let Ok(data) = serde_json::to_vec(&pos) {
            let _ = std::fs::write(crate::app::file("canvas.json"), data);
        }
    }
}
fn dimensions(st: &State, title: &str) -> (i32, i32) {
    match st.cfg.general.desktop.sizes.get(title) {
        Some(4) => (216, 82),
        Some(2) => (360, 104),
        Some(3) => (420, 156),
        _ => (280, 104),
    }
}

fn initial_positions(st: &State, height: i32) -> [(i32, i32); 8] {
    let (mut x, mut y, mut widest, mut rows) = (32, 64, 0, 0);
    TITLES.map(|title| {
        let (w, h) = dimensions(st, title);
        if rows == 4 || rows > 0 && y + h > height - 56 {
            x += widest + 12;
            y = 64;
            widest = 0;
            rows = 0;
        }
        let point = (x, y);
        y += h + 12;
        widest = widest.max(w);
        rows += 1;
        point
    })
}
fn open(st: &State, link: &Link) {
    let pos: Vec<(i32, i32)> = std::fs::read(crate::app::file("canvas.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        let class = w!("Smooth.Canvas");
        let win = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), ..Default::default() };
        RegisterClassW(&win);
        let positions = initial_positions(st, GetSystemMetrics(SM_CYSCREEN));
        for (i, title) in TITLES.into_iter().enumerate() {
            let (x, y) = pos.get(i).copied().filter(|&(x, y)| !MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL).0.is_null()).unwrap_or(positions[i]);
            let Ok(h) = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class, w!("Smooth Canvas"), WS_POPUP, x, y, 280, 104, None, None, Some(module.into()), None) else {
                continue;
            };
            let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
            SetWindowRgn(h, Some(CreateRoundRectRgn(0, 0, 281, 105, 36, 36)), true);
            CARDS.with(|v| v.borrow_mut().push(Card { window: h, title, value: String::new(), dark: true, pixels: Vec::new(), dimensions: (280, 104), tint: 0, last: None, link: link.clone() }));
            // Show only the requested cards after their size and position are applied.
        }
    }
}
/// Share the monitor capture. Never capture per widget or change the opacity of GDI text.
pub fn backdrop(bounds: (i32, i32, i32, i32), engine: Option<&LiquidEngine>, dark: bool, params: GlassParams) {
    let (mx, my, w, h) = bounds;
    CARDS.with(|cards| {
        for card in cards.borrow_mut().iter_mut() {
            if !unsafe { IsWindowVisible(card.window) }.as_bool() {
                card.pixels = Vec::new();
                card.last = None;
                continue;
            }
            let mut r = RECT::default();
            if unsafe { GetWindowRect(card.window, &mut r) }.is_err() {
                continue;
            }
            let (x, y) = (r.left - mx, r.top - my);
            if !(0..w).contains(&(x + (r.right - r.left) / 2)) || !(0..h).contains(&(y + (r.bottom - r.top) / 2)) {
                continue;
            }
            let mut params = params;
            if card.tint > 0 {
                params.underlay = if card.tint == 1 { 0.66 } else { 0.9 };
            }
            let dims = (r.right - r.left, r.bottom - r.top);
            let changed = card.dark != dark || dims != card.dimensions;
            card.dark = dark;
            if let Some(eng) = engine {
                let seq = eng.frame_seq();
                let now = Instant::now();
                if !changed && card.last.is_some_and(|(then, frame, left, top, p)| (left, top, p) == (x, y, params) && (seq == frame || now.duration_since(then) < Duration::from_millis(250))) {
                    continue;
                }
                if eng
                    .render_rect_with((x as f32, y as f32), (dims.0 as u32, dims.1 as u32), 18., dark, params, |pixels| {
                        card.dimensions = dims;
                        card.pixels.clear();
                        card.pixels.reserve((dims.0 * dims.1 * 4) as usize);
                        for row in pixels.rows() {
                            card.pixels.extend_from_slice(row);
                        }
                    })
                    .is_some()
                {
                    card.last = Some((now, seq, x, y, params));
                } else {
                    card.last = None;
                    card.pixels.clear();
                }
            } else {
                if !changed && card.pixels.is_empty() {
                    continue;
                }
                card.last = None;
                card.pixels.clear();
            }
            unsafe {
                let _ = InvalidateRect(Some(card.window), None, false);
            }
        }
    });
}
fn process_cpu() -> f64 {
    use std::time::Instant;
    thread_local! {static SAMPLE:RefCell<Option<(Instant,u64,f64)>>=const{RefCell::new(None)};}
    SAMPLE.with(|cell| {
        let mut prev = cell.borrow_mut();
        if let Some((_, _, pct)) = prev.filter(|(when, _, _)| when.elapsed().as_secs_f64() < 1.) {
            return pct;
        }
        let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
        if unsafe { GetProcessTimes(GetCurrentProcess(), &mut start, &mut end, &mut kernel, &mut user) }.is_err() {
            return 0.;
        }
        let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) + u64::from(t.dwLowDateTime);
        let total = ticks(kernel) + ticks(user);
        let pct = prev.map_or(0., |(when, old, _)| total.saturating_sub(old) as f64 / 100000. / when.elapsed().as_secs_f64() / std::thread::available_parallelism().map_or(1, usize::from) as f64);
        *prev = Some((Instant::now(), total, pct));
        pct
    })
}
pub fn update(st: &State) {
    use smooth_core::feeds::Sky::*;

    let s = &st.stats;
    let gpu = s.gpus.first().map(|g| format!("GPU {:.0}% {}", 100. * g.load, g.celsius.map(|t| format!("{t:.0} °C")).unwrap_or_default())).unwrap_or_default();
    let graph: String = (0..if visible(st, "GitHub") { 21 } else { 0 })
        .rev()
        .map(|day| {
            let n = st.github.iter().find(|e| e.0 == st.today().add(-day)).map_or(0, |e| e.1);
            ['·', '▂', '▄', '▆', '█'][n.min(4) as usize]
        })
        .collect();
    let mut mem = PROCESS_MEMORY_COUNTERS::default();
    if visible(st, "Performance") {
        unsafe {
            let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut mem, size_of::<PROCESS_MEMORY_COUNTERS>() as u32);
        }
    }
    let values = [
        format!("{}\n{}", st.today().key(), st.next_event().map_or("No upcoming event", |e| e.1)),
        st.weather.as_ref().map_or_else(
            || "Choose a town in Settings".into(),
            |w| {
                format!(
                    "{:.0} °C   {}\n{}",
                    w.temp,
                    crate::views::widgets::sky_name(w.sky),
                    (match w.sky {
                        Clear => ["☀", " ☀", "  ☀"],
                        Partly => ["☀ ☁", "☀☁", "☁ ☀"],
                        Cloudy => ["☁ ☁", " ☁ ☁", "  ☁ ☁"],
                        Rain => ["╱ ╱ ╱", " ╱ ╱ ╱", "  ╱ ╱ ╱"],
                        Storm => ["☁ ⚡", "☁", "⚡ ☁"],
                        Snow => ["❄ · ❄", " · ❄ ·", "❄ · ❄"],
                        Fog => ["≋ ≋", " ≋ ≋", "  ≋ ≋"],
                    })[(smooth_platform::util::now() as usize) % 3]
                )
            },
        ),
        format!(
            "CPU {:.0}%   RAM {:.0}%   {gpu}\nSmooth  {} MB   {:.1}% CPU",
            100. * s.cpu,
            100. * s.mem_used as f64 / s.mem_total.max(1) as f64,
            mem.WorkingSetSize >> 20,
            if visible(st, "Performance") { process_cpu() } else { 0. }
        ),
        format!("↓ {:.2} MB/s    ↑ {:.2} MB/s\n{}", s.down / 1048576., s.up / 1048576., s.adapter),
        st.battery.map_or_else(
            || "AC power".into(),
            |b| {
                format!(
                    "{}%   {}",
                    b.percent,
                    if b.charging {
                        "Charging"
                    } else if b.plugged {
                        "Plugged in"
                    } else {
                        "On battery"
                    }
                )
            },
        ),
        st.todos.iter().filter(|t| !t.done).take(2).map(|t| t.text.as_str()).collect::<Vec<_>>().join("\n"),
        st.track.as_ref().map_or_else(|| "No music playing".into(), |t| format!("{}\n{}", t.title, t.artist)),
        graph,
    ];
    CARDS.with(|v| {
        for c in v.borrow_mut().iter_mut() {
            let i = TITLES.iter().position(|t| *t == c.title).unwrap_or(0);
            if !visible(st, c.title) {
                continue;
            }
            let next = if st.private() && matches!(i, 0 | 5 | 6) { "Hidden".to_string() } else { values[i].clone() };
            let next = if i == 5 && next.is_empty() { "No notes yet".to_string() } else { next };
            if c.value != next {
                c.value = next;
                unsafe {
                    let _ = InvalidateRect(Some(c.window), None, false);
                }
            }
        }
    });
}

fn configure(st: &State) {
    let cards = CARDS.with(|v| v.borrow().iter().map(|c| (c.window, c.title)).collect::<Vec<_>>());
    let d = &st.cfg.general.desktop;
    for (h, t) in cards {
        unsafe {
            let (w, b) = dimensions(st, t);
            let top = d.widget_top.iter().any(|name| name == t);
            CARDS.with(|v| {
                if let Some(card) = v.borrow_mut().iter_mut().find(|c| c.window == h) {
                    card.tint = d.widget_tint.get(t).copied().unwrap_or_default();
                    if !visible(st, t) || card.dimensions != (w, b) {
                        card.pixels = Vec::new();
                        card.last = None;
                    }
                }
            });
            let _ = SetWindowPos(h, Some(if top { HWND_TOPMOST } else { HWND_NOTOPMOST }), 0, 0, w, b, SWP_NOMOVE | SWP_NOACTIVATE);
            SetWindowRgn(h, Some(CreateRoundRectRgn(0, 0, w + 1, b + 1, 36, 36)), true);
            let _ = ShowWindow(h, if visible(st, t) { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
    }
}
pub fn performance(st: &State) -> String {
    let mut mem = PROCESS_MEMORY_COUNTERS::default();
    unsafe {
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut mem, size_of::<PROCESS_MEMORY_COUNTERS>() as u32);
    }
    let gpu = st.stats.gpus.first().map(|g| format!(" • System GPU {:.0}%", g.load * 100.)).unwrap_or_default();
    format!("{} MB • CPU {:.1}% • {} redraws/s{gpu}", mem.WorkingSetSize >> 20, process_cpu(), st.live.fps)
}

pub fn pressure() -> bool {
    let mut mem = PROCESS_MEMORY_COUNTERS::default();
    unsafe {
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut mem, size_of::<PROCESS_MEMORY_COUNTERS>() as u32);
    }
    mem.WorkingSetSize >= 41 * 1024 * 1024 || low_memory()
}

pub fn low_memory() -> bool {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut mem).is_ok() && mem.dwMemoryLoad >= 88 }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_widget_sizes_fit_without_initial_overlap() {
        let mut st = crate::ui::tests::state();
        st.cfg.general.desktop.sizes.insert("Performance".into(), 2);
        st.cfg.general.desktop.sizes.insert("Music".into(), 3);
        let places = initial_positions(&st, 900);
        for (i, &(x, y)) in places.iter().enumerate() {
            let (w, h) = dimensions(&st, TITLES[i]);
            for (j, &(a, b)) in places.iter().enumerate().take(i) {
                let (aw, bh) = dimensions(&st, TITLES[j]);
                assert!(a + aw <= x || x + w <= a || b + bh <= y || y + h <= b);
            }
        }
    }
    #[test]
    fn detached_widgets_live_outside_canvas() {
        let mut st = crate::ui::tests::state();
        st.cfg.general.desktop.detached.push("Today".into());
        assert!(visible(&st, "Today") && !visible(&st, "Music"));
        st.live.canvas = true;
        assert!(visible(&st, "Music"));
        st.cfg.general.desktop.hidden.push("Music".into());
        assert!(!visible(&st, "Music"));
    }
}
