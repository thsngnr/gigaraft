// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Wording shown to people.

use dm_engine::{EngineError, ErrorKind};
use dm_huggingface::RepoError;

pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Minutes after midnight as `01:30`.
pub fn clock(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// What happened and what to do about it, followed by the technical detail.
pub fn explain(error: &EngineError) -> String {
    let message = match error.kind {
        ErrorKind::Network => "Could not connect. Check your internet connection and try again.",
        ErrorKind::AccessDenied => {
            "The site does not allow access to this file. You may need to log in."
        }
        ErrorKind::LoginNeeded | ErrorKind::LoginRefused | ErrorKind::NotAdmitted => {
            "This file needs a Hugging Face login. The command line does not support that. Use the Gigaraft window."
        }
        ErrorKind::LinkExpired => "The link has expired. Get a new one.",
        ErrorKind::NotFound => "The file was not found on the site.",
        ErrorKind::RemoteChanged => {
            "The file on the site has changed. It has to be downloaded from the start."
        }
        ErrorKind::Server => "The server cannot answer right now. Try again in a while.",
        ErrorKind::Protocol => "The site gave an unexpected answer.",
        ErrorKind::DiskFull => {
            "The disk is full. Free some space and try again. The downloaded part is kept."
        }
        ErrorKind::Disk => "The file could not be written. Check that you can write to the folder.",
        ErrorKind::HashMismatch => "The checksum of the downloaded file does not match.",
        ErrorKind::InvalidInput => "The input is not valid.",
        ErrorKind::Internal => "Something unexpected went wrong.",
    };
    format!("{message} ({error})")
}

pub fn explain_repo(error: &RepoError) -> String {
    match error {
        RepoError::InvalidLink => {
            "This is not a Hugging Face repository. Example: https://huggingface.co/owner/name"
                .into()
        }
        RepoError::NotFoundOrPrivate => {
            "The repository does not exist or is private. Private ones are not supported yet."
                .into()
        }
        RepoError::TooManyRequests => {
            "Hugging Face reports too many requests. Try again in a few minutes.".into()
        }
        RepoError::Network(detail) => {
            format!("Could not reach Hugging Face. Check your internet connection. ({detail})")
        }
        RepoError::Unexpected(detail) => {
            format!("Hugging Face gave an unexpected answer. ({detail})")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::size;

    #[test]
    fn sizes_are_readable() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(1_500), "1.5 KB");
        assert_eq!(size(999_999), "1.0 MB");
        assert_eq!(size(639_446_688), "639.4 MB");
        assert_eq!(size(480_000_000_000), "480.0 GB");
    }
}
