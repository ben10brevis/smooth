//! Notifications that other apps show.
use crate::sqlite::Db;
use crate::Post;
use smooth_core::looks::{Asks, Looks};
use smooth_core::toast::{asks, click_named, face, lines, session, source, tag_words, Click, Face};
use std::collections::HashSet;
use std::ffi::CStr;
use std::fs::File;
use std::path::PathBuf;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime};
use windows::core::*;
use windows::Foundation::TypedEventHandler;
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::{CoAllowSetForegroundWindow, CoCreateInstance, CLSCTX_LOCAL_SERVER};
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
use windows::Win32::UI::Notifications::INotificationActivationCallback;
use windows::UI::Notifications::Management::*;
use windows::UI::Notifications::*;

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub id: u32,
    pub app: String,
    pub aumid: String,
    pub title: String,
    pub body: String,
    /// Seconds since 1970, UTC.
    pub at: i64,
    pub face: Option<Face>,
    pub click: Option<Click>,
    /// The website, when a browser passes on what one of them says.
    pub source: Option<String>,
    /// The tray icon it came with, whose program wants to know about a click.
    pub tray: Option<crate::tray::Icon>,
    /// It waits for an answer, which only the banner of Windows can take.
    pub tools: smooth_core::toast::Tools,
    pub asks: bool,
}
impl Note {
    /// The program, and the website if there is one.
    pub fn whole_sender(&self) -> String {
        self.source.as_ref().map_or_else(|| self.app.clone(), |s| format!("{} · {s}", self.app))
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Windows does not let us read them.
    Denied,
    /// Everything there is, and which of it is new.
    All(Vec<Note>, Vec<u32>),
}
#[derive(Clone, Debug)]
pub enum Cmd {
    Look,
    Live(u32),
    Remove(u32),
    Clear(Vec<(u32, i64)>),
    /// Something may have been written.
    Changed,
    /// The end of it. Without this it goes on, even when nobody can ask for anything any more.
    Stop,
}

/// How long to wait before looking again when there is something to wait for, and when there is not.
pub(crate) const TURN: Duration = Duration::from_millis(500);
const IDLE: Duration = Duration::from_secs(2);

/// Windows counts tenths of a microsecond since 1601.
pub(crate) const SECOND: i64 = 10_000_000;
pub(crate) const EPOCH: i64 = 11_644_473_600;

/// The list that Windows itself keeps.
pub(crate) fn database() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Microsoft\Windows\Notifications\wpndatabase.db"))
}
pub(crate) type Stamp = (u64, SystemTime);
/// Changes whenever a notification comes or goes, and costs next to nothing to ask for. The time in the
/// folder lags behind, only an open file tells the real one.
pub(crate) fn stamp() -> Option<(Stamp, Option<Stamp>)> {
    let of = |p: PathBuf| {
        let m = File::open(p).ok()?.metadata().ok()?;
        Some((m.len(), m.modified().ok()?))
    };
    let db = database()?;
    // New entries go to a second file first, which is not always there.
    Some((of(db.clone())?, of(db.with_extension("db-wal"))))
}

/// Read them from the list that Windows itself keeps. Asking for it makes Windows write that list anew, many megabytes
/// when it is long, and the official way to the words of a notification brings some builds of Windows 11 down, along with
/// whoever asked, as soon as there are three of them. It also leaves out the pictures. `None` when the list cannot be
/// read or looks different than expected. `known` are those from the last time.
fn read(known: &[Note]) -> Option<Vec<Note>> {
    notes(&Db::open(&database()?)?, crate::util::now(), crate::privacy::boot() as i64, known)
}
fn notes(db: &Db, now: i64, booted: i64, known: &[Note]) -> Option<Vec<Note>> {
    // One that has run out stays there for a while. Some are only good until Windows starts anew.
    const ALL: &CStr = c"SELECT n.Id, n.Payload, h.PrimaryId, n.ArrivalTime, CASE WHEN n.ExpiresOnReboot IN (1, 'TRUE') THEN n.BootId END, n.\"Group\", n.Tag FROM Notification n JOIN NotificationHandler h ON h.RecordId = n.HandlerId WHERE n.Type = 'toast' AND (coalesce(n.ExpiryTime, 0) = 0 OR n.ExpiryTime > ?1)";
    // What the sender gave apart from the text, which then only says `{name}` in that place.
    const VALUES: &CStr = c"SELECT Key, Value FROM NotificationData WHERE NotificationId = ?1";
    let mut out = vec![];
    for row in db.rows(ALL, (now + EPOCH) * SECOND)? {
        let [id, xml, sender, at, boot, group, tag] = <[String; 7]>::try_from(row).ok()?;
        // The clock may have been set a little since then.
        if boot.parse::<i64>().is_ok_and(|b| b != 0 && b.saturating_add(300 * SECOND) < booted) {
            continue;
        }
        let id: u32 = id.parse().ok()?;
        // Without that table there is still the text.
        let values = if xml.contains('{') { db.rows(VALUES, id as i64).unwrap_or_default() } else { vec![] };
        let values: Vec<(String, String)> = values.into_iter().filter_map(|r| <[String; 2]>::try_from(r).ok()).map(|[k, v]| (k, v)).collect();
        let mut lines = lines(&xml, &values);
        let title = if lines.is_empty() { String::new() } else { lines.remove(0) };
        out.push(Note {
            id,
            app: known.iter().find(|n| n.aumid == sender).map_or_else(|| crate::apps::sender_name(&sender), |n| n.app.clone()),
            click: session(&sender, &group).map(Click::Open).or_else(|| click_named(&xml, &tag)),
            aumid: sender,
            title,
            body: lines.join("\n"),
            at: at.parse::<i64>().unwrap_or(0) / SECOND - EPOCH,
            face: face(&xml),
            source: source(&xml, &values),
            tools: smooth_core::toast::tools(&xml),
            asks: asks(&xml),
            tray: None,
        });
    }
    Some(out)
}
/// The official way, in case the other one stops working.
fn ask(n: &UserNotification) -> Result<Note> {
    // Windows does not say who sent it when the program was not installed as a package.
    let info = n.AppInfo().ok();
    let mut lines = vec![];
    for b in n.Notification()?.Visual()?.Bindings()? {
        for t in b.GetTextElements()? {
            let t = t.Text()?.to_string();
            if !t.trim().is_empty() {
                lines.push(t.trim().to_string());
            }
        }
    }
    let title = if lines.is_empty() { String::new() } else { lines.remove(0) };
    Ok(Note {
        id: n.Id()?,
        app: info.as_ref().and_then(|i| i.DisplayInfo().ok()?.DisplayName().ok()).map(|s| s.to_string()).unwrap_or_default(),
        aumid: info.and_then(|i| i.AppUserModelId().ok()).map(|s| s.to_string()).unwrap_or_default(),
        title,
        body: lines.join("\n"),
        at: n.CreationTime()?.UniversalTime / SECOND - EPOCH,
        face: None,
        click: None,
        source: None,
        // There is no telling, so Windows had better show it.
        tools: Default::default(),
        asks: true,
        tray: None,
    })
}

/// Tell a program which of its notifications was clicked, so that it can go to the right place, as the banners of Windows
/// do. It is started if it does not run. `false` when it named nobody to tell, or would not know what is meant.
pub fn clicked(aumid: &str, click: &Click) -> bool {
    let Some(class) = crate::apps::listener(aumid) else { return false };
    let words = match click {
        Click::Tell(words) => words.clone(),
        Click::Named(tag) if by_name(&class) => tag_words(tag).unwrap_or_default(),
        _ => return false,
    };
    !words.is_empty() && tell(&class, aumid, &words).is_ok()
}
/// Whether this class goes by the names of notifications. Electron writes this about each that it registers.
fn by_name(class: &GUID) -> bool {
    crate::util::reg_text(HKEY_CURRENT_USER, &format!(r"Software\Classes\CLSID\{{{class:?}}}"), "").is_some_and(|name| name == "Electron Notification Activator")
}
fn tell(class: &GUID, aumid: &str, words: &str) -> Result<()> {
    activate(class, aumid, words, None)
}
pub fn respond(aumid: &str, words: &str, input: Option<(&str, &str)>) -> bool {
    crate::apps::listener(aumid).is_some_and(|class| activate(&class, aumid, words, input).is_ok())
}
fn activate(class: &GUID, aumid: &str, words: &str, input: Option<(&str, &str)>) -> Result<()> {
    unsafe {
        let who: INotificationActivationCallback = CoCreateInstance(class, None, CLSCTX_LOCAL_SERVER)?;
        // It may come to the front.
        let _ = CoAllowSetForegroundWindow(&who, None);
        let pair = input.map(|(k, v)| (HSTRING::from(k), HSTRING::from(v)));
        let data = pair.as_ref().map(|(k, v)| windows::Win32::UI::Notifications::NOTIFICATION_USER_INPUT_DATA { Key: PCWSTR(k.as_ptr()), Value: PCWSTR(v.as_ptr()) });
        who.Activate(&HSTRING::from(aumid), &HSTRING::from(words), data.as_slice())
    }
}

/// Removing or clearing a notification through the listener does not always take: Windows keeps handing
/// the same ones back, so they would reappear. We remember the ids the user got rid of and leave them out
/// until Windows drops them for good. `present` are the ids it lists now.
fn still_gone(gone: &mut HashSet<u32>, present: &[u32]) {
    // Once Windows forgets one, so do we, so a later notification may reuse its id.
    gone.retain(|id| present.contains(id));
}

/// Windows tells when something is written to the folder of the list, so nobody has to go and see. If it does not, this
/// is a clock.
pub(crate) fn watch(tx: Sender<Cmd>) {
    crate::util::thread("notifications-watch", move || unsafe {
        let what = FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_FILE_NAME;
        let mut h = database().and_then(|p| FindFirstChangeNotificationW(&HSTRING::from(p.parent()?.as_os_str()), false, what).ok());
        loop {
            let told = h.is_some_and(|h| WaitForSingleObject(h, INFINITE) == WAIT_OBJECT_0 && FindNextChangeNotification(h).is_ok());
            if tx.send(Cmd::Look).is_err() {
                break;
            }
            if !told {
                if let Some(h) = h.take() {
                    let _ = FindCloseChangeNotification(h);
                }
            }
            // One notification is dozens of writes within a second.
            std::thread::sleep(if told { Duration::from_millis(80) } else { TURN });
        }
        if let Some(h) = h {
            let _ = FindCloseChangeNotification(h);
        }
    });
}

// Grouped WhatsApp messages can replace an existing toast. Keep progress updates
// from other apps quiet, and ignore older snapshots while Windows catches up.
fn messenger(id: &str) -> bool {
    let app = id.to_ascii_lowercase();
    app.contains("whatsapp") || app.contains("telegram")
}
fn arrivals(previous: &[Note], current: &[Note]) -> Vec<u32> {
    let old: std::collections::HashMap<_, _> = previous.iter().map(|n| (n.id, n)).collect();
    current
        .iter()
        .filter(|n| {
            let Some(before) = old.get(&n.id) else { return true };
            n.at >= before.at && messenger(&n.aumid) && (n.title != before.title || n.body != before.body)
        })
        .map(|n| n.id)
        .collect()
}

pub fn start(post: Post<Event>) -> Sender<Cmd> {
    let (tx, rx) = channel();
    let _ = tx.send(Cmd::Look);
    watch(tx.clone());
    let tx_live = tx.clone();
    crate::util::thread("notifications", move || {
        let Ok(l) = UserNotificationListener::Current() else { return post(Event::Denied) };
        let allowed = |s: Result<UserNotificationListenerAccessStatus>| s.is_ok_and(|s| s == UserNotificationListenerAccessStatus::Allowed);
        let mut denied = !allowed(l.GetAccessStatus()) && !allowed(l.RequestAccessAsync().and_then(|a| a.join()));
        if denied {
            post(Event::Denied);
        }
        // Subscribe to live WinRT toast events so WhatsApp/Telegram/UWP notifications arrive before SQLite WAL flushes.
        let _token = l
            .NotificationChanged(&TypedEventHandler::<UserNotificationListener, UserNotificationChangedEventArgs>::new(move |_, event| {
                let _ = tx_live.send(event.ok().and_then(|e| e.UserNotificationId()).map_or(Cmd::Look, Cmd::Live));
                Ok(())
            }))
            .ok();
        let mut last: Vec<Note> = vec![];
        // Since when it cannot be read, and when to ask Windows instead.
        let (mut late, mut asks): (Option<Instant>, _) = (None, Asks::default());
        let mut initialized = false;
        // The ones the user removed or cleared, kept out until Windows stops listing them.
        let mut gone: HashSet<u32> = HashSet::new();
        let mut dismissed = std::collections::HashMap::new();
        let (mut looks, mut before) = (Looks::default(), Instant::now());
        let mut check_live = false;
        loop {
            // The change event only works for packaged apps, so see whether something was written. Now and then look
            // anyway: some run out.
            let mut live_id = None;
            match rx.recv_timeout(if looks.quiet() { IDLE.saturating_sub(before.elapsed()) } else { TURN }) {
                Ok(Cmd::Remove(id)) => {
                    let _ = l.RemoveNotification(id);
                    gone.insert(id);
                    if let Some(n) = last.iter().find(|n| n.id == id) {
                        dismissed.insert(id, n.at);
                    }
                    looks.again();
                }
                Ok(Cmd::Clear(shown)) => {
                    // `ClearNotifications` finds nothing unless the program was installed as a package.
                    for n in &last {
                        if !shown.contains(&(n.id, n.at)) {
                            continue;
                        }
                        let _ = l.RemoveNotification(n.id);
                        gone.insert(n.id);
                        dismissed.insert(n.id, n.at);
                    }
                    looks.again();
                }
                Ok(Cmd::Live(id)) => {
                    live_id = Some(id);
                    check_live = true;
                    looks.again();
                }
                Ok(Cmd::Look) => {
                    check_live = true;
                    looks.again();
                }
                Ok(Cmd::Changed) | Err(RecvTimeoutError::Timeout) => {}
                Ok(Cmd::Stop) | Err(_) => break,
            }
            if before.elapsed() >= IDLE {
                looks.again();
            }
            // Before the look: what is written during it counts for the next one.
            let live_now = std::mem::take(&mut check_live);
            if !live_now && !looks.due(stamp()) {
                continue;
            }
            before = Instant::now();
            let access = l.GetAccessStatus();
            if !allowed(access.clone()) {
                // It can be taken back at any time. No answer is not a no.
                if access.is_ok() && !std::mem::replace(&mut denied, true) {
                    post(Event::Denied);
                }
                looks.again();
                continue;
            }
            let (ids, mut now): (Vec<u32>, Vec<Note>) = match read(&last) {
                Some(mut v) => {
                    late = None;
                    if let Some(id) = live_id {
                        if !gone.contains(&id) || dismissed.contains_key(&id) {
                            if let Ok(item) = l.GetNotification(id) {
                                let known = v.iter().find(|n| n.id == id);
                                if known.is_none_or(|n| messenger(&n.aumid)) {
                                    if let Ok(note) = ask(&item) {
                                        if known.is_none_or(|n| note.at >= n.at && note.body != n.body) && !note.body.is_empty() {
                                            v.retain(|n| n.id != id);
                                            v.push(note);
                                        }
                                    }
                                }
                            }
                        }
                    } else if live_now {
                        if let Ok(list) = l.GetNotificationsAsync(NotificationKinds::Toast).and_then(|a| a.join()) {
                            let have: HashSet<u32> = v.iter().map(|n| n.id).collect();
                            for item in (&list).into_iter() {
                                if let Ok(id) = item.Id() {
                                    if !have.contains(&id) && !gone.contains(&id) {
                                        if let Ok(note) = ask(&item) {
                                            v.push(note);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    (v.iter().map(|n| n.id).collect(), v)
                }
                // Windows may be busy with it.
                None if late.get_or_insert_with(Instant::now).elapsed() < 5 * TURN => {
                    looks.again();
                    continue;
                }
                None => {
                    let mark = stamp();
                    if asks.due(mark, Instant::now()) {
                        let list = l.GetNotificationsAsync(NotificationKinds::Toast).and_then(|a| a.join());
                        asks.asked(Instant::now(), list.is_ok());
                        // To see how it was left.
                        looks.again();
                        let Ok(list) = list else { continue };
                        ((&list).into_iter().filter_map(|n| n.Id().ok()).collect(), list.into_iter().filter_map(|n| ask(&n).ok()).collect())
                    } else if initialized {
                        if !asks.knows(&mark) {
                            looks.again();
                        }
                        // Still the same, except for what the user got rid of.
                        (last.iter().map(|n| n.id).chain(gone.iter().copied()).collect(), last.clone())
                    } else {
                        looks.again();
                        continue;
                    }
                }
            };
            still_gone(&mut gone, &ids);
            for n in &now {
                if dismissed.get(&n.id).is_some_and(|t| n.at > *t) {
                    gone.remove(&n.id);
                }
            }
            dismissed.retain(|id, _| gone.contains(id));
            now.retain(|n| !n.title.is_empty() || !n.body.is_empty());
            // Leave out the ones the user got rid of, so a closed panel stays cleared.
            now.retain(|n| !gone.contains(&n.id));
            now.sort_by_key(|n| std::cmp::Reverse((n.at, n.id)));
            // Never replay the existing notification history on startup.
            let new = if initialized && now != last { arrivals(&last, &now) } else { vec![] };
            initialized = true;
            // Even if there is nothing, now that it may be read.
            if std::mem::take(&mut denied) || now != last {
                last = now.clone();
                post(Event::All(now, new));
            }
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::*;

    #[test]
    fn grouped_whatsapp_toasts_alert_once_per_message() {
        let message = |app: &str, body: &str, at| Note {
            id: 42,
            app: app.into(),
            aumid: app.into(),
            title: "Chat".into(),
            body: body.into(),
            at,
            face: None,
            click: None,
            source: None,
            tray: None,
            tools: Default::default(),
            asks: false,
        };
        let first = [message("5319275A.WhatsAppDesktop!App", "Hello", 100)];
        let next = [message("5319275A.WhatsAppDesktop!App", "Are you there?", 100)];
        assert_eq!(arrivals(&[message("Telegram", "Hi", 1)], &[message("Telegram", "Hello", 2)]), [42]);
        assert_eq!(arrivals(&[], &first), [42]);
        assert_eq!(arrivals(&first, &next), [42]);
        assert!(arrivals(&next, &next).is_empty());
        assert!(arrivals(&next, &[message("WhatsApp", "Old", 99)]).is_empty());
        assert!(arrivals(&[message("Downloads", "25%", 1)], &[message("Downloads", "30%", 2)]).is_empty());
    }
    use windows::Win32::UI::Notifications::*;

    /// Stands for a program that listens to clicks.
    #[implement(INotificationActivationCallback)]
    struct Ear(std::sync::mpsc::Sender<(String, String)>);
    impl INotificationActivationCallback_Impl for Ear_Impl {
        fn Activate(&self, app: &PCWSTR, words: &PCWSTR, _: *const NOTIFICATION_USER_INPUT_DATA, _: u32) -> Result<()> {
            let _ = unsafe { self.0.send((app.to_string()?, words.to_string()?)) };
            Ok(())
        }
    }
    #[implement(IClassFactory)]
    struct Door(INotificationActivationCallback);
    impl IClassFactory_Impl for Door_Impl {
        fn CreateInstance(&self, _: Ref<IUnknown>, iid: *const GUID, out: *mut *mut std::ffi::c_void) -> Result<()> {
            unsafe { self.0.query(iid, out).ok() }
        }
        fn LockServer(&self, _: BOOL) -> Result<()> {
            Ok(())
        }
    }
    #[test]
    fn the_program_hears_of_a_click() {
        let class = GUID::from_u128(0x3f0c1a52_7d6e_4b1c_9a57_52c1d90e6b11 ^ std::process::id() as u128);
        let (tx, rx) = channel();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            assert!(tell(&class, "Some.App", "a").is_err(), "nobody listens yet");
            let door: IClassFactory = Door(Ear(tx).into()).into();
            let open = CoRegisterClassObject(&class, &door, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE).unwrap();
            tell(&class, "Some.App", "action=open&chat=7").unwrap();
            CoRevokeClassObject(open).unwrap();
        }
        assert_eq!(rx.try_recv().unwrap(), ("Some.App".to_string(), "action=open&chat=7".to_string()));
    }
    #[test]
    fn only_current_toasts_are_read() {
        let db = Db::open(std::path::Path::new(":memory:")).unwrap();
        assert!(notes(&db, 0, 0, &[]).is_none(), "a list that looks different is not an empty one");
        for sql in [
            c"CREATE TEMP TABLE NotificationHandler (RecordId, PrimaryId)",
            c"CREATE TEMP TABLE Notification (Id, HandlerId, Type, Payload, ExpiryTime, ArrivalTime, ExpiresOnReboot, BootId, \"Group\", Tag)",
            c"INSERT INTO NotificationHandler VALUES (1, 'Some.App')",
            c"INSERT INTO Notification SELECT column1, 1, column2, '<toast><visual><binding><text>Hi</text><text>there</text></binding></visual></toast>', (column3 + 11644473600) * 10000000, (900 + 11644473600) * 10000000, column4, column5 * 10000000, NULL, NULL
              FROM (VALUES (1, 'toast', 1001, 0, 100), (2, 'toast', 1000, 0, 500), (3, 'toast', -11644473600, 1, 500), (4, 'toast', NULL, 'TRUE', 0), (5, 'badge', 1001, 0, 500),
                            (6, 'toast', NULL, 1, 100), (7, 'toast', NULL, 'TRUE', 100), (8, 'toast', NULL, 1, 450))",
        ] {
            db.rows(sql, 0).unwrap();
        }
        let known = Note {
            id: 9,
            app: "Some app".into(),
            aumid: "Some.App".into(),
            title: String::new(),
            body: String::new(),
            at: 0,
            face: None,
            click: None,
            source: None,
            tray: None,
            tools: Default::default(),
            asks: false,
        };
        let all = notes(&db, 1000, 500 * SECOND, std::slice::from_ref(&known)).unwrap();
        assert_eq!(all.iter().map(|n| n.id).collect::<Vec<_>>(), [1, 3, 4, 8], "2 has run out, 5 is no toast, 6 and 7 are from before the restart");
        assert_eq!(all[0], Note { id: 1, title: "Hi".into(), body: "there".into(), at: 900, ..known });
        for sql in [
            c"CREATE TEMP TABLE NotificationData (NotificationId, Key, Value)",
            c"INSERT INTO NotificationData VALUES (1, 'who', 'Jan'), (3, 'who', 'Ola')",
            c"UPDATE Notification SET Payload = replace(Payload, 'Hi', '{who}')",
        ] {
            db.rows(sql, 0).unwrap();
        }
        let all = notes(&db, 1000, 500 * SECOND, &[]).unwrap();
        assert_eq!(all.iter().map(|n| n.title.as_str()).collect::<Vec<_>>(), ["Jan", "Ola", "{who}", "{who}"]);
    }

    #[test]
    fn cleared_notifications_stay_gone_until_windows_drops_them() {
        // The user cleared while 1, 2 and 3 were listed.
        let mut gone = HashSet::from([1, 2, 3]);
        // Windows keeps handing the same ones back: still left out, so the reopened panel is empty.
        still_gone(&mut gone, &[3, 2, 1]);
        assert_eq!(gone, HashSet::from([1, 2, 3]));
        // Windows finally drops 2: forgotten, the other two stay out.
        still_gone(&mut gone, &[1, 3]);
        assert_eq!(gone, HashSet::from([1, 3]));
        // A genuinely new notification is not held back.
        still_gone(&mut gone, &[1, 3, 4]);
        assert!(!gone.contains(&4));
        // Once they all leave, nothing is remembered and an id may be reused.
        still_gone(&mut gone, &[]);
        assert!(gone.is_empty());
    }

    #[test]
    fn one_removed_notification_does_not_come_back() {
        // The user dismissed 7 while 7 and 8 were listed.
        let mut gone = HashSet::from([7]);
        still_gone(&mut gone, &[7, 8]);
        assert!(gone.contains(&7), "held back while Windows still lists it");
        still_gone(&mut gone, &[8]);
        assert!(gone.is_empty(), "forgotten once Windows drops it");
    }
}
