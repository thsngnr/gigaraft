// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! File operations that need Windows-specific care.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, Prefix};
use std::ptr;

use reqwest::Url;
use windows_sys::Win32::Foundation::{GetLastError, SetLastError};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_SHARE_READ, GetCompressedFileSizeW, GetDiskFreeSpaceExW, INVALID_FILE_SIZE,
    MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;

/// Others may read the partial file but not write, rename or delete it while it is in use.
pub(crate) fn open_part(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).write(true).share_mode(FILE_SHARE_READ).open(path)
}

/// `ours` means the path is already recorded as belonging to this download.
pub(crate) fn create_part(path: &Path, ours: bool, len: Option<u64>) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).share_mode(FILE_SHARE_READ);
    if ours {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    let file = options.open(path)?;
    if let Some(len) = len {
        // Without this, writing near the end of a new file makes NTFS fill everything
        // before it with zeros. File systems without sparse files still work, only slower.
        let _ = set_sparse(&file);
        file.set_len(len)?;
    }
    Ok(file)
}

fn set_sparse(file: &File) -> io::Result<()> {
    let mut returned = 0;
    // SAFETY: the handle is open for the duration of the call and no buffers are passed.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            ptr::null(),
            0,
            ptr::null_mut(),
            0,
            &mut returned,
            ptr::null_mut(),
        )
    };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

pub(crate) fn write_all_at(file: &File, mut data: &[u8], mut offset: u64) -> io::Result<()> {
    while !data.is_empty() {
        let n = file.seek_write(data, offset)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        data = &data[n..];
        offset += n as u64;
    }
    Ok(())
}

pub(crate) fn read_exact_at(file: &File, len: usize, mut offset: u64) -> io::Result<Vec<u8>> {
    let mut data = vec![0; len];
    let mut done = 0;
    while done < len {
        let n = file.seek_read(&mut data[done..], offset)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        done += n;
        offset += n as u64;
    }
    Ok(data)
}

/// Bytes the current user can still store in this folder.
pub fn free_space(directory: &Path) -> io::Result<u64> {
    #[cfg(test)]
    if let Some(free) = tests::PRETENDED_SPACE.lock().unwrap().get(directory) {
        return Ok(*free);
    }
    let path = wide(directory)?;
    let mut free = 0;
    // SAFETY: `path` is null-terminated and `free` outlives the call.
    let ok =
        unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, ptr::null_mut(), ptr::null_mut()) };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(free) }
}

/// How much space the file really occupies, which is less than its length while it has gaps.
pub(crate) fn allocated(path: &Path) -> u64 {
    let Ok(path) = wide(path) else { return 0 };
    let mut high = 0;
    // SAFETY: `path` is null-terminated and `high` outlives the calls.
    unsafe {
        SetLastError(0);
        let low = GetCompressedFileSizeW(path.as_ptr(), &mut high);
        if low == INVALID_FILE_SIZE && GetLastError() != 0 {
            return 0;
        }
        u64::from(high) << 32 | u64::from(low)
    }
}

/// Renames without ever replacing an existing file. `std::fs::rename` would replace it.
pub fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (wide(from)?, wide(to)?);
    // SAFETY: both paths are null-terminated and outlive the call.
    let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Null-terminated UTF-16, with the prefix that lifts the 260 character limit.
fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let path = std::path::absolute(path)?;
    let text: Vec<u16> = path.as_os_str().encode_wide().collect();
    let mut result: Vec<u16> = match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(_) => r"\\?\".encode_utf16().chain(text).collect(),
            Prefix::UNC(..) => r"\\?\UNC".encode_utf16().chain(text.into_iter().skip(1)).collect(),
            _ => text,
        },
        _ => text,
    };
    result.push(0);
    Ok(result)
}

/// Adds the "came from the internet" mark that Windows checks before opening a file.
/// The query is left out because it may contain access tokens.
pub(crate) fn mark_from_internet(path: &Path, url: &Url) -> io::Result<()> {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let host = format!("{}{}", url.origin().ascii_serialization(), url.path());
    std::fs::write(stream, format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={host}\r\n"))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{LazyLock, Mutex};

    use super::*;

    /// Lets a test fill up the disk of one folder without doing so.
    pub static PRETENDED_SPACE: LazyLock<Mutex<HashMap<PathBuf, u64>>> =
        LazyLock::new(Mutex::default);

    #[test]
    fn gaps_do_not_count_as_occupied() {
        let path = std::env::temp_dir().join(format!("dm-engine-gaps-{}", std::process::id()));
        let file = create_part(&path, true, Some(64 << 20)).unwrap();
        write_all_at(&file, &[1; 1 << 20], 0).unwrap();
        file.sync_all().unwrap();
        let occupied = allocated(&path);
        drop(file);
        std::fs::remove_file(&path).unwrap();
        assert!((1 << 20..8 << 20).contains(&occupied), "{occupied}");
        assert_eq!(allocated(&path), 0);
    }
}
