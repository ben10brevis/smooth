//! Floating tool windows. All window access stays on the shell thread.
use crate::{
    jobs::{Link, Msg},
    state::State,
};
use std::cell::RefCell;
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
    link: Link,
}
const TITLES: [&str; 8] = ["Today", "Weather", "Performance", "Network", "Battery", "Sticky notes", "Music", "GitHub"];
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
                let brush = CreateSolidBrush(COLORREF(0x32241f));
                FillRect(dc, &area, brush);
                let _ = DeleteObject(brush.into());
                let _ = SetBkMode(dc, TRANSPARENT);
                CARDS.with(|v| {
                    if let Some(c) = v.borrow().iter().find(|c| c.window == h) {
                        for (text, y, size, color) in [(c.title, 13, 15, 0xffcf97), (c.value.as_str(), 39, 17, 0xfcf8f6)] {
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
            let Ok(h) = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE, class, w!("Smooth Canvas"), WS_POPUP, x, y, 280, 104, None, None, Some(module.into()), None) else {
                continue;
            };
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 235, LWA_ALPHA);
            SetWindowRgn(h, Some(CreateRoundRectRgn(0, 0, 281, 105, 36, 36)), true);
            CARDS.with(|v| v.borrow_mut().push(Card { window: h, title, value: String::new(), link: link.clone() }));
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
    }
    CARDS.with(|v| !v.borrow().is_empty())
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
