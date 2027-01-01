// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Keeps Windows from going to sleep, or turns the computer off. The screen may turn off anyway.

use std::os::windows::process::CommandExt;
use std::process::Command;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Power::{
    PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
};
use windows_sys::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};

/// Windows may sleep again when this is dropped, or when the program ends in any way.
pub(crate) struct KeepAwake(HANDLE);

// SAFETY: a power request handle is not tied to a thread.
unsafe impl Send for KeepAwake {}

impl KeepAwake {
    pub fn new() -> Option<Self> {
        let mut reason: Vec<u16> = "Downloading files\0".encode_utf16().collect();
        let context = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 { SimpleReasonString: reason.as_mut_ptr() },
        };
        // SAFETY: Windows copies the context, which outlives the call.
        let handle = unsafe { PowerCreateRequest(&context) };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return None;
        }
        let request = Self(handle);
        // SAFETY: the handle was just created and is owned by `request`.
        (unsafe { PowerSetRequest(handle, PowerRequestSystemRequired) } != 0).then_some(request)
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and not used afterwards.
        unsafe {
            PowerClearRequest(self.0, PowerRequestSystemRequired);
            CloseHandle(self.0);
        }
    }
}

/// Turns the computer off. Without a delay, because Windows closes programs with unsaved work
/// by force after any delay other than zero. This way it asks the user instead.
pub fn turn_off() -> std::io::Result<()> {
    shutdown_command().status().map(|_| ())
}

fn shutdown_command() -> Command {
    let mut command = Command::new("shutdown.exe");
    command.args(["/s", "/t", "0"]).creation_flags(CREATE_NO_WINDOW);
    command
}

#[cfg(test)]
mod tests {
    #[test]
    fn turning_off_never_forces_programs_to_close() {
        let command = super::shutdown_command();
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["/s", "/t", "0"]);
    }

    #[test]
    fn windows_accepts_the_request() {
        assert!(super::KeepAwake::new().is_some());
    }
}
