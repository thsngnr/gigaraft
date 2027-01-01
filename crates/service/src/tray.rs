// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! The icon next to the clock. It lives on its own thread, because Windows delivers clicks
//! to the thread that made it.

use std::cell::RefCell;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::mpsc::UnboundedSender;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_LARGE_ICON,
    NIIF_RESPECT_QUIET_TIME, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_BALLOONUSERCLICK, NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::words::Words;

/// What the user wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Open,
    Pause,
    Resume,
    TurnOff(bool),
    Quit,
    /// Windows is shutting down or replaces the program.
    Leave,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Look {
    pub tip: String,
    /// There is something to pause.
    pub can_pause: bool,
    /// There is something that was paused here.
    pub can_resume: bool,
    pub turns_off: bool,
}

#[derive(Default)]
struct Shared {
    /// No icon if there is nothing to show.
    look: Option<Look>,
    messages: Vec<(String, String)>,
}

pub struct Tray {
    /// The window handle, as a number because it is used from other threads.
    window: isize,
    shared: Arc<Mutex<Shared>>,
}

struct State {
    shared: Arc<Mutex<Shared>>,
    orders: UnboundedSender<Order>,
    folder: PathBuf,
    icons: [HICON; 2],
    visible: bool,
    explorer_started: u32,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

const CLICKED: u32 = WM_APP;
const REFRESH: u32 = WM_APP + 1;
/// Enter or space on the icon.
const NIN_KEYSELECT: u32 = NIN_SELECT + 1;

impl Tray {
    /// `folder` is where the settings are, which name the language.
    pub fn start(folder: PathBuf, orders: UnboundedSender<Order>) -> Option<Self> {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (sender, receiver) = std::sync::mpsc::channel();
        let other = shared.clone();
        std::thread::spawn(move || {
            let window = create_window();
            if !window.is_null() {
                let icons = [icon(SM_CXSMICON), icon(SM_CXICON)];
                // SAFETY: the name is a valid text that ends with zero.
                let explorer_started =
                    unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
                let state = State {
                    shared: other,
                    orders,
                    folder,
                    icons,
                    visible: false,
                    explorer_started,
                };
                STATE.set(Some(state));
            }
            let _ = sender.send(window as isize);
            if !window.is_null() {
                run();
            }
        });
        let window = receiver.recv().ok().filter(|window| *window != 0)?;
        Some(Self { window, shared })
    }

    pub fn show(&self, look: Option<Look>) {
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        if shared.look != look {
            shared.look = look;
            self.refresh();
        }
    }

    /// Needs a visible icon.
    pub fn notify(&self, title: String, text: String) {
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        shared.messages.push((title, text));
        self.refresh();
    }
}

/// Windows would keep showing the icon of a process that is gone until the mouse touches it.
impl Drop for Tray {
    /// Waits until the icon is gone, but not if its thread is busy.
    fn drop(&mut self) {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner).look = None;
        let window = self.window as HWND;
        // SAFETY: a message without pointers.
        unsafe { SendMessageTimeoutW(window, REFRESH, 0, 0, SMTO_ABORTIFHUNG, 500, null_mut()) };
    }
}

impl Tray {
    fn refresh(&self) {
        // SAFETY: a message without pointers. If the window is gone, nothing happens.
        unsafe { PostMessageW(self.window as HWND, REFRESH, 0, 0) };
    }
}

impl State {
    fn refresh(&mut self, window: HWND) {
        let (look, messages) = {
            let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            (shared.look.clone(), std::mem::take(&mut shared.messages))
        };
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: window,
            uID: 1,
            ..Default::default()
        };
        let Some(look) = look else {
            if std::mem::take(&mut self.visible) {
                // SAFETY: the structure is complete for this request.
                unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
            }
            return;
        };
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = CLICKED;
        data.hIcon = self.icons[0];
        copy(&mut data.szTip, &format!("Gigaraft\n{}", look.tip));
        // SAFETY: as above; all handles and texts belong to this thread.
        unsafe {
            if self.visible {
                Shell_NotifyIconW(NIM_MODIFY, &data);
            } else if Shell_NotifyIconW(NIM_ADD, &data) != 0 {
                self.visible = true;
                data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                Shell_NotifyIconW(NIM_SETVERSION, &data);
            }
        }
        for (title, text) in messages {
            data.uFlags = NIF_INFO;
            data.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON | NIIF_RESPECT_QUIET_TIME;
            data.hBalloonIcon = self.icons[1];
            copy(&mut data.szInfoTitle, &title);
            copy(&mut data.szInfo, &text);
            // SAFETY: as above.
            unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
        }
    }
}

fn run() {
    // SAFETY: the usual message loop of a thread with one window.
    unsafe {
        let mut message = std::mem::zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&message);
        }
    }
}

/// Never visible. A message-only window would not hear that the taskbar has started again.
fn create_window() -> HWND {
    let class = wide("GigaraftTray");
    // SAFETY: the texts live longer than the calls, and the procedure has the right signature.
    unsafe {
        let instance = GetModuleHandleW(null());
        let description = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&description);
        let (style, name) = (WS_OVERLAPPED, class.as_ptr());
        CreateWindowExW(0, name, name, style, 0, 0, 0, 0, null_mut(), null_mut(), instance, null())
    }
}

/// The icon of the program, which lies next to the service.
fn icon(size: SYSTEM_METRICS_INDEX) -> HICON {
    let file = std::env::current_exe().map(|exe| exe.with_file_name("Assets\\Gigaraft.ico"));
    let path: Vec<u16> =
        file.unwrap_or_default().as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: the path ends with zero. Without the file there is the general program icon.
    unsafe {
        let size = GetSystemMetrics(size);
        let icon = LoadImageW(null_mut(), path.as_ptr(), IMAGE_ICON, size, size, LR_LOADFROMFILE);
        if icon.is_null() { LoadIconW(null_mut(), IDI_APPLICATION) } else { icon }
    }
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let order = |order| {
        STATE.with_borrow(|state| {
            if let Some(state) = state {
                let _ = state.orders.send(order);
            }
        });
    };
    match message {
        CLICKED => match lparam as u32 & 0xffff {
            NIN_SELECT | NIN_KEYSELECT | NIN_BALLOONUSERCLICK => order(Order::Open),
            WM_CONTEXTMENU => {
                // Signed, because a second screen can be to the left of the first one.
                let (x, y) = (wparam as i16, (wparam >> 16) as i16);
                if let Some(chosen) = menu(window, x.into(), y.into()) {
                    order(chosen);
                }
            }
            _ => {}
        },
        REFRESH => refresh(window),
        WM_ENDSESSION if wparam != 0 => {
            order(Order::Leave);
            // Windows ends the process after this returns. The engine needs a moment to save,
            // and ends the process itself as soon as it has.
            std::thread::sleep(std::time::Duration::from_secs(4));
        }
        _ => {
            let restarted = STATE.with_borrow_mut(|state| match state {
                Some(state) if message == state.explorer_started => {
                    state.visible = false;
                    true
                }
                _ => false,
            });
            if restarted {
                refresh(window);
            } else {
                // SAFETY: the arguments are passed on unchanged.
                return unsafe { DefWindowProcW(window, message, wparam, lparam) };
            }
        }
    }
    0
}

fn refresh(window: HWND) {
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state {
            state.refresh(window);
        }
    });
}

fn menu(window: HWND, x: i32, y: i32) -> Option<Order> {
    let (look, words) = STATE.with_borrow(|state| {
        let state = state.as_ref()?;
        let shared = state.shared.lock().unwrap_or_else(PoisonError::into_inner);
        Some((shared.look.clone()?, Words::of(&state.folder)))
    })?;
    let mut items = vec![(Order::Open, "open")];
    if look.can_pause {
        items.push((Order::Pause, "pause"));
    }
    if look.can_resume {
        items.push((Order::Resume, "resume"));
    }
    if look.can_pause || look.turns_off {
        items.push((Order::TurnOff(!look.turns_off), "turn-off"));
    }
    items.push((Order::Quit, "quit"));
    // SAFETY: the menu is destroyed on every path. No state is borrowed while it is open,
    // because other messages arrive during that time.
    unsafe {
        let menu = CreatePopupMenu();
        for (at, (order, key)) in items.iter().enumerate() {
            let text = wide(words.get(key));
            if *order == Order::Quit {
                AppendMenuW(menu, MF_SEPARATOR, 0, null());
            }
            let checked = matches!(order, Order::TurnOff(false));
            let flags = if checked { MF_STRING | MF_CHECKED } else { MF_STRING };
            AppendMenuW(menu, flags, at + 1, text.as_ptr());
        }
        SetMenuDefaultItem(menu, 1, 0);
        // Otherwise the menu would stay open when the user clicks somewhere else.
        SetForegroundWindow(window);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        let chosen = TrackPopupMenu(menu, flags, x, y, 0, window, null());
        DestroyMenu(menu);
        items.get((chosen as usize).wrapping_sub(1)).map(|(order, _)| *order)
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Cuts what does not fit, but never in the middle of a character.
fn copy(target: &mut [u16], text: &str) {
    target.fill(0);
    let mut at = 0;
    for character in text.chars() {
        if at + character.len_utf16() >= target.len() {
            break;
        }
        at += character.encode_utf16(&mut target[at..]).len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_texts_are_cut_between_characters() {
        let mut target = [7; 6];
        copy(&mut target, "abcd😀");
        assert_eq!(target, [97, 98, 99, 100, 0, 0]);
        copy(&mut target, "abc😀");
        assert_eq!(target[5], 0);
        assert_eq!(String::from_utf16(&target[..5]).unwrap(), "abc😀");
    }
}
