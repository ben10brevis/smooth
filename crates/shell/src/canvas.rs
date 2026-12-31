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
                    if let Some(c) = v.borrow().iter().find(|c| c.window == h) {
                        if c.pixels.is_empty() {
                            let brush = CreateSolidBrush(COLORREF(if c.dark { 0x32241f } else { 0xfff6ef }));
                            FillRect(dc, &area, brush);
                            let _ = DeleteObject(brush.into());
                        } else {
                            let info = BITMAPINFO {
                                bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: 280, biHeight: -104, biPlanes: 1, biBitCount: 32, ..Default::default() },
                                ..Default::default()
                            };
                            StretchDIBits(dc, 0, 0, area.right, area.bottom, 0, 0, 280, 104, Some(c.pixels.as_ptr().cast()), &info, DIB_RGB_COLORS, SRCCOPY);
                        }
                        let (heading, body) = if c.dark { (0xffdfc2, 0xfcf8f6) } else { (0x6b3718, 0x1a1616) };
                        for (text, y, size, color) in [(c.title, 13, 15, heading), (c.value.as_str(), 39, 17, body)] {
                            let size = if area.bottom > 130 { size + 4 } else { size };
                            let font = CreateFontW(-size, 0, 0, 0, 500, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
                            let old = SelectObject(dc, font.into());
                            SetTextColor(dc, COLORREF(color));
                            let mut line: Vec<_> = text.encode_utf16().collect();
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
pub fn toggle(link: &Link) -> bool {
    if CARDS.with(|v| !v.borrow().is_empty()) {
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
        return false;
    }
    let pos: Vec<(i32, i32)> = std::fs::read(crate::app::file("canvas.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return false };
        let class = w!("Smooth.Canvas");
        let win = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), ..Default::default() };
        RegisterClassW(&win);
        let rows = ((GetSystemMetrics(SM_CYSCREEN) - 100) / 116).clamp(2, 4);
        for (i, title) in TITLES.into_iter().enumerate() {
            let (x, y) =
                pos.get(i).copied().filter(|&(x, y)| !MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL).0.is_null()).unwrap_or((32 + 292 * (i as i32 / rows), 64 + 116 * (i as i32 % rows)));
            let Ok(h) = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class, w!("Smooth Canvas"), WS_POPUP, x, y, 280, 104, None, None, Some(module.into()), None) else {
                continue;
            };
            let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
            SetWindowRgn(h, Some(CreateRoundRectRgn(0, 0, 281, 105, 36, 36)), true);
            CARDS.with(|v| v.borrow_mut().push(Card { window: h, title, value: String::new(), dark: true, pixels: Vec::new(), last: None, link: link.clone() }));
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
    }
    CARDS.with(|v| !v.borrow().is_empty())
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
            let changed = card.dark != dark;
            card.dark = dark;
            if let Some(eng) = engine {
                let seq = eng.frame_seq();
                let now = Instant::now();
                if !changed && card.last.is_some_and(|(then, frame, left, top, p)| (left, top, p) == (x, y, params) && (seq == frame || now.duration_since(then) < Duration::from_millis(250))) {
                    continue;
                }
                if eng
                    .render_rect_with((x as f32, y as f32), (280, 104), 18., dark, params, |pixels| {
                        card.pixels.clear();
                        card.pixels.reserve(280 * 104 * 4);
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
    let graph: String = (0..21)
        .rev()
        .map(|day| {
            let n = st.github.iter().find(|e| e.0 == st.today().add(-day)).map_or(0, |e| e.1);
            ['·', '▂', '▄', '▆', '█'][n.min(4) as usize]
        })
        .collect();
    let mut mem = PROCESS_MEMORY_COUNTERS::default();
    unsafe {
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut mem, size_of::<PROCESS_MEMORY_COUNTERS>() as u32);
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
        format!("CPU {:.0}%   RAM {:.0}%   {gpu}\nSmooth  {} MB   {:.1}% CPU", 100. * s.cpu, 100. * s.mem_used as f64 / s.mem_total.max(1) as f64, mem.WorkingSetSize >> 20, process_cpu()),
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
            let next = if st.private() && matches!(i, 0 | 5 | 6) { "Hidden".to_string() } else { values[i].clone() };
            if c.value != next {
                c.value = next;
                unsafe {
                    let _ = InvalidateRect(Some(c.window), None, false);
                }
            }
        }
    });
}

pub fn configure(st: &State) {
    let cards = CARDS.with(|v| v.borrow().iter().map(|c| (c.window, c.title)).collect::<Vec<_>>());
    let d = &st.cfg.general.desktop;
    for (h, t) in cards {
        unsafe {
            let (w, b) = match d.sizes.get(t) {
                Some(2) => (360, 104),
                Some(3) => (420, 156),
                _ => (280, 104),
            };
            let _ = SetWindowPos(h, None, 0, 0, w, b, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            SetWindowRgn(h, Some(CreateRoundRectRgn(0, 0, w + 1, b + 1, 36, 36)), true);
            let _ = ShowWindow(h, if d.hidden.iter().any(|x| x == t) { SW_HIDE } else { SW_SHOWNOACTIVATE });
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

pub fn low_memory() -> bool {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut mem).is_ok() && mem.dwMemoryLoad >= 88 }
}
