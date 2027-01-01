// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! A named pipe that only the current user can open.

use std::ffi::c_void;
use std::io;
use std::ptr;
use std::time::Duration;

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

pub struct Listener {
    path: String,
    next: Option<NamedPipeServer>,
}

impl Listener {
    /// Fails if the name is in use.
    pub fn bind(name: &str) -> io::Result<Self> {
        let path = format!(r"\\.\pipe\{name}");
        let next = Some(create(&path, true)?);
        Ok(Self { path, next })
    }

    /// Never gives up: the downloads must go on even if Windows is short of something.
    pub async fn accept(&mut self) -> NamedPipeServer {
        loop {
            let server = match self.next.take() {
                Some(server) => server,
                None => match create(&self.path, false) {
                    Ok(server) => server,
                    Err(_) => {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                },
            };
            if server.connect().await.is_ok() {
                // Created before the connected one is handed out, so that the name stays taken.
                self.next = create(&self.path, false).ok();
                return server;
            }
        }
    }
}

fn create(path: &str, first: bool) -> io::Result<NamedPipeServer> {
    // Full access for the owner and nobody else. By default everybody could read.
    let rules: Vec<u16> = "D:P(A;;GA;;;OW)\0".encode_utf16().collect();
    let mut descriptor: *mut c_void = ptr::null_mut();
    // SAFETY: `rules` ends with a zero and `descriptor` receives memory that is freed below.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rules.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        )
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    // SAFETY: `attributes` and the descriptor stay valid during the call.
    let created = unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(path, (&raw mut attributes).cast())
    };
    // SAFETY: allocated by the conversion above and no longer used.
    unsafe { LocalFree(descriptor) };
    created
}
