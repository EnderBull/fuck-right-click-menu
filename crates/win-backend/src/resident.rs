//! Optional, session-local tray and event driven registry watcher. All HWND,
//! HKEY and event lifetimes belong to one persistent thread.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::{
    io,
    ptr::{null, null_mut},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use windows_sys::w;
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, Registry::*, Threading::*},
    UI::{Shell::*, WindowsAndMessaging::*},
};
use winreg::RegKey;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Open,
    Settings,
    CheckNow,
    Check,
    Exit,
    Lost,
}
const ICON: u32 = WM_APP + 51;
const STOP: u32 = WM_APP + 52;
const ALERT: u32 = WM_APP + 53;
const OPEN: u32 = WM_APP + 54;
const POPUP: u32 = WM_APP + 55;
const RECREATE: u32 = WM_APP + 56;
// Never whitelist these via ChangeWindowMessageFilterEx. They can only
// request a normal UI shutdown, not launch code or select an update.
const UPDATE_REQUEST: u32 = WM_APP + 57;
const UPDATE_EXIT: u32 = WM_APP + 58;
const ICON_ID: u32 = 1;
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

// Shell v4 packs the icon id and event in LPARAM. It can emit both mouse
// button and semantic notifications for one click. Handle only the latter.
// Keep the legacy layout if NIM_SETVERSION failed, and for dev.2 reopens.
fn tray_action(wp: WPARAM, lp: LPARAM) -> Option<u32> {
    let event = lp as u32;
    match (event >> 16, event & 0xffff) {
        (ICON_ID, NIN_SELECT | NIN_KEYSELECT) => Some(OPEN),
        (ICON_ID, WM_CONTEXTMENU) => Some(POPUP),
        (0, WM_LBUTTONUP) if wp == ICON_ID as usize => Some(OPEN),
        (0, WM_RBUTTONUP) if wp == ICON_ID as usize => Some(POPUP),
        _ => None,
    }
}

// A sent notification may go straight to the window procedure inside
// PeekMessage. Defer work to the owner loop so the Shell is never blocked by
// TrackPopupMenu and no Rust references cross a reentrant Win32 callback.
unsafe extern "system" fn tray_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    created: usize,
) -> LRESULT {
    let action = match msg {
        ICON => tray_action(wp, lp),
        WM_CLOSE => Some(OPEN),
        UPDATE_REQUEST if wp == 0 && lp == 0 => {
            return PostMessageW(hwnd, UPDATE_EXIT, 0, 0) as LRESULT
        }
        m if m == created as u32 => Some(RECREATE),
        _ => return DefSubclassProc(hwnd, msg, wp, lp),
    };
    if let Some(action) = action {
        PostMessageW(hwnd, action, 0, 0);
    }
    0
}

fn menu_action(id: i32) -> Option<Signal> {
    match id {
        1 => Some(Signal::Open),
        2 => Some(Signal::Settings),
        3 => Some(Signal::CheckNow),
        4 => Some(Signal::Exit),
        _ => None,
    }
}

unsafe fn popup(data: &NOTIFYICONDATAW, zh: bool) -> Option<Signal> {
    let hwnd = data.hWnd;
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return Some(Signal::Open);
    }
    let labels = if zh {
        [w!("打开主窗口"), w!("设置"), w!("立即检查"), w!("退出")]
    } else {
        [
            w!("Open main window"),
            w!("Settings"),
            w!("Check now"),
            w!("Exit"),
        ]
    };
    for (index, label) in labels.into_iter().enumerate() {
        if (index == 3 && AppendMenuW(menu, MF_SEPARATOR, 0, null()) == 0)
            || AppendMenuW(menu, MF_STRING, index + 1, label) == 0
        {
            DestroyMenu(menu);
            return Some(Signal::Open);
        }
    }
    let mut pt: POINT = std::mem::zeroed();
    if GetCursorPos(&mut pt) == 0 {
        DestroyMenu(menu);
        return Some(Signal::Open);
    }
    // The Win11 overflow flyout can leave the hover tip above the menu.
    // Suppress only our tip while the native popup owns the pointer.
    let mut tip = *data;
    tip.uFlags = NIF_TIP;
    tip.szTip = wide("");
    Shell_NotifyIconW(NIM_MODIFY, &tip);
    SetForegroundWindow(hwnd);
    let id = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    );
    DestroyMenu(menu);
    tip.uFlags = NIF_TIP | NIF_SHOWTIP;
    tip.szTip = data.szTip;
    Shell_NotifyIconW(NIM_MODIFY, &tip);
    PostMessageW(hwnd, WM_NULL, 0, 0);
    menu_action(id)
}

unsafe fn register_icon(data: &mut NOTIFYICONDATAW, recreate: bool) -> io::Result<()> {
    // A repeated TaskbarCreated broadcast must not tear down a healthy guard.
    if Shell_NotifyIconW(NIM_ADD, data) == 0
        && (!recreate || Shell_NotifyIconW(NIM_MODIFY, data) == 0)
    {
        return Err(io::Error::other("Tray unavailable"));
    }
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    Shell_NotifyIconW(NIM_SETVERSION, data);
    Ok(())
}

/// A manual second launch may be the user's only way back into dev.2.
/// Reuse the old, pointer-free "open" message, only for our own image or the
/// current account's installed guard. No profile, task or preference changes.
pub fn reopen_existing() {
    let _ = signal_existing(None);
}

pub(crate) fn request_update_exit(main: &std::path::Path) -> Option<bool> {
    signal_existing(Some(main))
}
fn signal_existing(update: Option<&std::path::Path>) -> Option<bool> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
    // SAFETY: fixed identifiers, bounded UTF-16 output and no foreign pointers.
    unsafe {
        let tray = FindWindowW(w!("STATIC"), w!("FRCM.MenuGuard"));
        let mut pid = 0;
        if tray.is_null() || GetWindowThreadProcessId(tray, &mut pid) == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buffer = vec![0u16; 32768];
        let mut len = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut len);
        CloseHandle(process);
        if ok == 0 {
            return None;
        }
        let path = PathBuf::from(OsString::from_wide(&buffer[..len as usize]));
        if let Some(main) = update {
            if path != main
                && !crate::login::is_guard_image(&path)
                && !crate::login::update::is_runtime(main, &path)
            {
                return None;
            }
            let mut reply = 0;
            return Some(
                SendMessageTimeoutW(
                    tray,
                    UPDATE_REQUEST,
                    0,
                    0,
                    SMTO_ABORTIFHUNG | SMTO_BLOCK,
                    1500,
                    &mut reply,
                ) != 0
                    && reply == 1,
            );
        }
        if std::env::current_exe().is_ok_and(|exe| exe == path)
            || crate::login::is_guard_image(&path)
        {
            PostMessageW(tray, ICON, ICON_ID as usize, WM_LBUTTONUP as isize);
        }
        None
    }
}

/// Run from the Slint UI thread only. Respect Windows foreground rules and
/// keep the maximized state when the window is already visible.
pub fn activate_main_window() {
    unsafe extern "system" fn activate(hwnd: HWND, _: LPARAM) -> BOOL {
        let mut title = [0u16; 64];
        let n = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
        if IsWindowVisible(hwnd) != 0
            && title[..n as usize]
                .iter()
                .copied()
                .eq("Fuck Right-Click Menu".encode_utf16())
        {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            SetForegroundWindow(hwnd);
            return 0;
        }
        1
    }
    // SAFETY: synchronous enumeration of windows belonging to this thread.
    unsafe {
        EnumThreadWindows(GetCurrentThreadId(), Some(activate), 0);
    }
}

pub struct Resident {
    window: isize,
    thread: Option<thread::JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    zh: Arc<AtomicBool>,
}
impl Resident {
    pub fn start(zh: bool, send: impl Fn(Signal) + Send + 'static) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let zh = Arc::new(AtomicBool::new(zh));
        let language = zh.clone();
        let thread = thread::spawn(move || {
            if let Err(err) = run(&language, &send, &tx, &stopping) {
                if tx.try_send(Err(err)).is_err() {
                    send(Signal::Lost)
                }
            }
        });
        let window = rx.recv().map_err(io::Error::other)??;
        drop(rx);
        Ok(Self {
            window,
            thread: Some(thread),
            stop,
            zh,
        })
    }
    pub fn set_language(&self, zh: bool) {
        self.zh.store(zh, Ordering::Relaxed);
    }
    pub fn alert(&self) {
        // SAFETY: private notification carries no borrowed pointers.
        unsafe {
            PostMessageW(self.window as HWND, ALERT, 0, 0);
        }
    }
}
impl Drop for Resident {
    fn drop(&mut self) {
        // A native popup can swallow STOP, so check the shared flag as well.
        self.stop.store(true, Ordering::Release);
        unsafe {
            PostMessageW(self.window as HWND, WM_CANCELMODE, 0, 0);
            PostMessageW(self.window as HWND, STOP, 0, 0);
        }
        if let Some(h) = self.thread.take() {
            let start = Instant::now();
            while !h.is_finished() && start.elapsed() < Duration::from_millis(250) {
                thread::sleep(Duration::from_millis(5));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
    }
}

struct Event(HANDLE);
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
struct Watch {
    _key: RegKey,
    event: Event,
}
impl Watch {
    fn arm(machine: bool, classes: bool) -> io::Result<Self> {
        let root = RegKey::predef(if machine {
            winreg::enums::HKEY_LOCAL_MACHINE
        } else {
            winreg::enums::HKEY_CURRENT_USER
        });
        let name = if classes {
            r"Software\Classes"
        } else {
            r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions"
        };
        let key = root.open_subkey_with_flags(name, KEY_NOTIFY).or_else(|e| {
            if classes || e.kind() != io::ErrorKind::NotFound {
                return Err(e);
            }
            root.open_subkey_with_flags(r"Software\Microsoft\Windows\CurrentVersion", KEY_NOTIFY)
        })?;
        // SAFETY: auto-reset event, key closed before event. One registration per
        // handle. Re-open after each signal, including deletion of a watched key.
        unsafe {
            let raw = CreateEventW(null(), 0, 0, null());
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let event = Event(raw);
            let code = RegNotifyChangeKeyValue(
                key.raw_handle() as HKEY,
                1,
                REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET,
                event.0,
                1,
            );
            if code != 0 {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            Ok(Self { _key: key, event })
        }
    }
}
fn wide<const N: usize>(s: &str) -> [u16; N] {
    let mut out = [0; N];
    for (slot, u) in out.iter_mut().take(N - 1).zip(s.encode_utf16()) {
        *slot = u
    }
    out
}
struct Icon(NOTIFYICONDATAW);
impl Drop for Icon {
    fn drop(&mut self) {
        // SAFETY: shared icon, remove the notification before destroying its owner.
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &self.0);
            RemoveWindowSubclass(self.0.hWnd, Some(tray_proc), 1);
            DestroyWindow(self.0.hWnd);
        }
    }
}
fn run(
    zh: &AtomicBool,
    send: &impl Fn(Signal),
    tx: &mpsc::SyncSender<io::Result<isize>>,
    stop: &AtomicBool,
) -> io::Result<()> {
    let specs = [(false, true), (true, true), (false, false), (true, false)];
    let mut watches = specs
        .iter()
        .map(|&(h, k)| Watch::arm(h, k))
        .collect::<io::Result<Vec<_>>>()?;
    // SAFETY: hidden top-level STATIC belongs to this thread. All pointers
    // passed to shell/user32 are valid for the synchronous calls. No hooks.
    unsafe {
        let hwnd = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("FRCM.MenuGuard"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        if hwnd.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut icon = Icon(std::mem::zeroed());
        let data = &mut icon.0;
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = ICON_ID;
        data.uCallbackMessage = ICON;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        data.hIcon = LoadIconW(GetModuleHandleW(null()), 1usize as _);
        if data.hIcon.is_null() {
            data.hIcon = LoadIconW(null_mut(), IDI_APPLICATION)
        }
        data.szTip = wide("Fuck Right-Click Menu");
        let created = RegisterWindowMessageW(w!("TaskbarCreated"));
        // Explorer usually runs at medium integrity. Only allow these two
        // pointer-free shell notifications on this one hidden window. Neither
        // can directly request a check, an exit, or an arbitrary command.
        if created == 0
            || SetWindowSubclass(hwnd, Some(tray_proc), 1, created as usize) == 0
            || ChangeWindowMessageFilterEx(hwnd, ICON, MSGFLT_ALLOW, null_mut()) == 0
            || ChangeWindowMessageFilterEx(hwnd, created, MSGFLT_ALLOW, null_mut()) == 0
        {
            return Err(io::Error::last_os_error());
        }
        register_icon(data, false)?;
        tx.send(Ok(hwnd as isize))
            .map_err(|_| io::Error::other("Tray receiver closed"))?;
        let mut due: Option<Instant> = None;
        loop {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            let now = Instant::now();
            if due.is_some_and(|d| d <= now) {
                due = None;
                send(Signal::Check)
            }
            let timeout = due.map_or(INFINITE, |d| {
                d.saturating_duration_since(now).as_millis() as u32 + 1
            });
            let handles = watches.iter().map(|w| w.event.0).collect::<Vec<_>>();
            let i = MsgWaitForMultipleObjectsEx(
                handles.len() as u32,
                handles.as_ptr(),
                timeout,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            );
            if i == WAIT_FAILED {
                return Err(io::Error::last_os_error());
            }
            if let Some(&(h, k)) = specs.get(i as usize) {
                watches[i as usize] = Watch::arm(h, k)?;
                due.get_or_insert(now.max(Instant::now()) + Duration::from_millis(1500));
            }
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                match msg.message {
                    STOP | WM_QUIT => return Ok(()),
                    UPDATE_EXIT => send(Signal::Exit),
                    OPEN => {
                        SetForegroundWindow(hwnd);
                        send(Signal::Open);
                    }
                    POPUP => {
                        if let Some(action) = popup(data, zh.load(Ordering::Relaxed)) {
                            send(action);
                        }
                    }
                    RECREATE => register_icon(data, true)?,
                    ALERT => {
                        let mut info = *data;
                        info.uFlags = NIF_INFO;
                        info.szInfoTitle = wide("Fuck Right-Click Menu");
                        info.szInfo = wide(if zh.load(Ordering::Relaxed) {
                            "防复活有新记录，请打开守护面板查看。"
                        } else {
                            "New menu guard activity. Open Guard to review."
                        });
                        Shell_NotifyIconW(NIM_MODIFY, &info);
                    }
                    _ => {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v4(event: u32) -> LPARAM {
        ((ICON_ID << 16) | event) as LPARAM
    }

    #[test]
    fn one_semantic_action_per_v4_click() {
        assert_eq!(tray_action(0, v4(NIN_SELECT)), Some(OPEN));
        assert_eq!(tray_action(0, v4(NIN_KEYSELECT)), Some(OPEN));
        assert_eq!(tray_action(0, v4(WM_CONTEXTMENU)), Some(POPUP));
        for raw in [WM_MOUSEMOVE, WM_LBUTTONUP, WM_RBUTTONUP, WM_COMMAND, STOP] {
            assert_eq!(tray_action(1, v4(raw)), None);
        }
        assert_eq!(tray_action(1, ((2 << 16) | NIN_SELECT) as LPARAM), None);
        assert_eq!(tray_action(1, WM_LBUTTONUP as LPARAM), Some(OPEN));
        assert_eq!(tray_action(1, WM_RBUTTONUP as LPARAM), Some(POPUP));
        assert_eq!(tray_action(2, WM_LBUTTONUP as LPARAM), None);
    }

    #[test]
    fn menu_cancel_and_unknown_commands_do_nothing() {
        assert_eq!(menu_action(0), None);
        assert_eq!(menu_action(-1), None);
        assert_eq!(menu_action(1), Some(Signal::Open));
        assert_eq!(menu_action(2), Some(Signal::Settings));
        assert_eq!(menu_action(3), Some(Signal::CheckNow));
        assert_eq!(menu_action(4), Some(Signal::Exit));
        assert_eq!(menu_action(5), None);
    }

    #[test]
    fn sent_and_posted_notifications_reach_the_owner_loop() {
        // No Shell registration, registry access, foreground window or actual menu.
        // SAFETY: hidden test window, created and destroyed on this thread.
        unsafe {
            let h = CreateWindowExW(
                0,
                w!("STATIC"),
                w!("FRCM.TrayTest"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!h.is_null());
            let created = WM_APP + 77;
            assert_ne!(
                SetWindowSubclass(h, Some(tray_proc), 1, created as usize),
                0
            );
            let mut msg: MSG = std::mem::zeroed();
            SendMessageW(h, ICON, 0, v4(NIN_SELECT));
            assert_ne!(PeekMessageW(&mut msg, h, OPEN, OPEN, PM_REMOVE), 0);
            assert_ne!(PostMessageW(h, ICON, 0, v4(WM_CONTEXTMENU)), 0);
            assert_ne!(PeekMessageW(&mut msg, h, ICON, ICON, PM_REMOVE), 0);
            DispatchMessageW(&msg);
            assert_ne!(PeekMessageW(&mut msg, h, POPUP, POPUP, PM_REMOVE), 0);
            SendMessageW(h, created, 0, 0);
            assert_ne!(PeekMessageW(&mut msg, h, RECREATE, RECREATE, PM_REMOVE), 0);
            assert_ne!(RemoveWindowSubclass(h, Some(tray_proc), 1), 0);
            assert_ne!(DestroyWindow(h), 0);
        }
    }
}
