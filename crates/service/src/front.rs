// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Everything that a user sees of the service without a window: the icon and the messages.

use std::path::{Path, PathBuf};
use std::process::Command;

use dm_engine::{DownloadId, Status};
use tokio::sync::mpsc::UnboundedSender;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, GetForegroundWindow, GetWindowThreadProcessId,
};

use crate::ending::Ending;
use crate::entry::{Entry, is_busy};
use crate::notices::{Notice, Notices, Unseen};
use crate::tray::{Look, Order, Tray};
use crate::words::Words;

pub struct Front {
    tray: Tray,
    folder: PathBuf,
    notices: Notices,
    /// The user has been told that the computer turns off.
    told_ending: bool,
}

/// The window that belongs to this service. Tests and the command line have none.
pub fn program() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?.with_file_name("Gigaraft.exe");
    program.is_file().then_some(program)
}

pub fn open_window(folder: &Path) {
    let Some(program) = program() else { return };
    // SAFETY: no pointers. The user has just clicked, so the window may come to the front.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    // If this fails, there is no better way to say so than that nothing happens.
    let _ = Command::new(program).arg("--data").arg(folder).spawn();
}

impl Front {
    /// None if there is no window that could be opened.
    pub fn start(folder: &Path, orders: UnboundedSender<Order>) -> Option<Self> {
        program()?;
        Some(Self {
            tray: Tray::start(folder.to_owned(), orders)?,
            folder: folder.to_owned(),
            notices: Notices::default(),
            told_ending: false,
        })
    }

    /// The icon has to stay, because the user has not seen the result yet.
    pub fn has_news(&self) -> bool {
        self.notices.unseen != Unseen::Nothing
    }

    pub fn update(
        &mut self,
        entries: &[Entry],
        speed: u64,
        ending: Ending,
        notify: bool,
        seen: bool,
        held: &mut Vec<DownloadId>,
    ) {
        let in_front = is_window_in_front();
        let seen = seen || in_front;
        if seen {
            // From here on the window is the place to continue them.
            held.clear();
        }
        let list: Vec<_> =
            entries.iter().map(|e| (e.id, e.name().to_owned(), e.status())).collect();
        let notice = self.notices.next(&list, seen);
        let words = Words::of(&self.folder);
        self.tray.show(self.look(entries, speed, ending, !held.is_empty(), &words));
        if let Some(notice) = notice.filter(|_| notify) {
            let (title, text) = tell(&notice, &words);
            self.tray.notify(title, text);
        }
        let ends = matches!(ending, Ending::Soon(_));
        if !ends {
            self.told_ending = false;
        } else if !in_front && !std::mem::replace(&mut self.told_ending, true) {
            // Even without other messages: this one is about the computer.
            self.tray.notify(words.get("ending-title").into(), words.get("ending-text").into());
        }
    }

    fn look(
        &self,
        entries: &[Entry],
        speed: u64,
        ending: Ending,
        can_resume: bool,
        words: &Words,
    ) -> Option<Look> {
        let busy: Vec<_> = entries.iter().filter(|entry| is_busy(entry.status())).collect();
        let active: Vec<_> =
            busy.iter().filter(|entry| entry.status() != Status::Waiting).collect();
        let count = |list: usize| list.to_string();
        let tip = if !active.is_empty() {
            let (n, speed) = (count(active.len()), words.size(speed));
            let tip = words.with("tip-active", &[("n", &n), ("speed", &speed)]);
            let total: Option<u64> = active.iter().map(|entry| entry.total()).sum();
            match total.filter(|total| *total > 0) {
                Some(total) => {
                    let done: u64 = active.iter().map(|entry| entry.downloaded()).sum();
                    let percent = (done * 100 / total).to_string();
                    words.with("tip-percent", &[("percent", &percent), ("tip", &tip)])
                }
                None => tip,
            }
        } else if matches!(ending, Ending::Soon(_)) {
            words.get("ending-title").into()
        } else if !busy.is_empty() {
            words.with("tip-waiting", &[("n", &count(busy.len()))])
        } else if can_resume {
            words.get("tip-paused").into()
        } else {
            match self.notices.unseen {
                Unseen::Nothing => return None,
                Unseen::Finished => words.get("tip-finished").into(),
                Unseen::Failed => words.get("tip-failed").into(),
            }
        };
        let turns_off = ending != Ending::StayOn;
        Some(Look { tip, can_pause: !busy.is_empty(), can_resume, turns_off })
    }
}

fn tell(notice: &Notice, words: &Words) -> (String, String) {
    match notice {
        Notice::Finished(names) if names.len() == 1 => {
            (words.get("done-title").into(), names[0].clone())
        }
        Notice::Finished(names) => {
            let title = words.with("done-many-title", &[("n", &names.len().to_string())]);
            (title, names.join("\n"))
        }
        Notice::Failed(names) => {
            let text = words.with("failed-text", &[("names", &names.join("\n"))]);
            (words.get("failed-title").into(), text)
        }
    }
}

/// Whether the user is looking at our window. Another copy of the program does not count.
fn is_window_in_front() -> bool {
    let mut path = [0; 1024];
    let mut length = path.len() as u32;
    // SAFETY: the buffer and its length belong together, and the handle is closed.
    let found = unsafe {
        let mut process = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), &mut process);
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process);
        if handle.is_null() {
            return false;
        }
        let found = QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut length);
        CloseHandle(handle);
        found != 0
    };
    let path = String::from_utf16_lossy(&path[..length as usize]).to_lowercase();
    found && program().is_some_and(|program| program.to_string_lossy().to_lowercase() == path)
}
