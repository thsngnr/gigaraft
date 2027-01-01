// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
use std::fmt;
use std::io;

/// What went wrong, in terms the user interface can explain and act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// The connection failed or kept failing.
    Network,
    /// The server refused access and nothing had been downloaded yet.
    AccessDenied,
    /// The server refuses a link that used to work. A fresh link continues the download.
    LinkExpired,
    /// The site wants to know who downloads this file, and nobody is logged in.
    LoginNeeded,
    /// The site does not know the key of the user (any more).
    LoginRefused,
    /// The user is known, but has not been given access to this file (yet).
    NotAdmitted,
    NotFound,
    /// The file on the server is no longer the one that was started.
    /// The partial file is kept; `Engine::restart` begins again with the new one.
    RemoteChanged,
    /// The server is failing or overloaded.
    Server,
    /// The server's answers do not make sense for this download.
    Protocol,
    DiskFull,
    Disk,
    HashMismatch,
    InvalidInput,
    Internal,
}

const NAMES: [(ErrorKind, &str); 15] = [
    (ErrorKind::Network, "network"),
    (ErrorKind::AccessDenied, "access-denied"),
    (ErrorKind::LinkExpired, "link-expired"),
    (ErrorKind::LoginNeeded, "login-needed"),
    (ErrorKind::LoginRefused, "login-refused"),
    (ErrorKind::NotAdmitted, "not-admitted"),
    (ErrorKind::NotFound, "not-found"),
    (ErrorKind::RemoteChanged, "remote-changed"),
    (ErrorKind::Server, "server"),
    (ErrorKind::Protocol, "protocol"),
    (ErrorKind::DiskFull, "disk-full"),
    (ErrorKind::Disk, "disk"),
    (ErrorKind::HashMismatch, "hash-mismatch"),
    (ErrorKind::InvalidInput, "invalid-input"),
    (ErrorKind::Internal, "internal"),
];

impl ErrorKind {
    pub fn as_str(self) -> &'static str {
        NAMES.iter().find(|(kind, _)| *kind == self).map_or("internal", |(_, name)| name)
    }

    pub(crate) fn parse(text: &str) -> Self {
        NAMES.iter().find(|(_, name)| *name == text).map_or(Self::Internal, |(kind, _)| *kind)
    }
}

/// `detail` is technical text for diagnostics. It never contains the URL,
/// because download links often carry access tokens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineError {
    pub kind: ErrorKind,
    pub detail: String,
}

pub type Result<T> = std::result::Result<T, EngineError>;

impl EngineError {
    pub(crate) fn new(kind: ErrorKind, detail: impl Into<String>) -> Self {
        Self { kind, detail: detail.into() }
    }

    pub(crate) fn network(error: reqwest::Error) -> Self {
        let error = error.without_url();
        let mut detail = error.to_string();
        let mut source = std::error::Error::source(&error);
        while let Some(cause) = source {
            detail = format!("{detail}: {cause}");
            source = cause.source();
        }
        Self::new(ErrorKind::Network, detail)
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.as_str(), self.detail)
    }
}

impl std::error::Error for EngineError {}

impl From<io::Error> for EngineError {
    fn from(error: io::Error) -> Self {
        // ERROR_HANDLE_DISK_FULL and ERROR_DISK_FULL.
        let kind = match error.raw_os_error() {
            Some(39 | 112) => ErrorKind::DiskFull,
            _ => ErrorKind::Disk,
        };
        Self::new(kind, error.to_string())
    }
}

impl From<rusqlite::Error> for EngineError {
    fn from(error: rusqlite::Error) -> Self {
        let kind = match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DiskFull) => ErrorKind::DiskFull,
            _ => ErrorKind::Internal,
        };
        Self::new(kind, format!("database: {error}"))
    }
}
