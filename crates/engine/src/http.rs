// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Requests and the interpretation of what servers answer.

use std::time::{Duration, SystemTime};

use reqwest::header::{
    ACCEPT_ENCODING, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, ETAG, HeaderMap,
    HeaderName, IF_RANGE, LAST_MODIFIED, RANGE, RETRY_AFTER, TRANSFER_ENCODING,
};
use reqwest::{Client, RequestBuilder, Response, StatusCode, Url};

use crate::error::{EngineError, ErrorKind, Result};

const MAX_RETRY_AFTER: Duration = Duration::from_secs(300);

pub(crate) fn client(connect_timeout: Duration) -> Result<Client> {
    Client::builder()
        .user_agent(concat!(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Gigaraft/",
            env!("CARGO_PKG_VERSION")
        ))
        // With HTTP/2 all segments would share one connection.
        .http1_only()
        // A redirect must not reveal the original link, which may contain a token.
        .referer(false)
        .connect_timeout(connect_timeout)
        .build()
        .map_err(EngineError::network)
}

/// Identifies one exact version of the remote file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Validators {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

impl Validators {
    pub fn from_headers(headers: &HeaderMap) -> Self {
        Self { etag: text(headers, ETAG), last_modified: text(headers, LAST_MODIFIED) }
    }

    /// Weak ETags are not allowed in `If-Range`.
    pub fn if_range(&self) -> Option<&str> {
        self.etag
            .as_deref()
            .filter(|etag| !etag.starts_with("W/"))
            .or(self.last_modified.as_deref())
    }

    /// Whether a later answer proves that the file is a different one.
    pub fn contradicts(&self, later: &Self) -> bool {
        match (&self.etag, &later.etag) {
            (Some(ours), Some(theirs)) => ours != theirs,
            _ => match (&self.last_modified, &later.last_modified) {
                (Some(ours), Some(theirs)) => ours != theirs,
                _ => false,
            },
        }
    }
}

pub(crate) fn get(client: &Client, url: &Url) -> RequestBuilder {
    // Compressed transfer would make byte positions meaningless.
    client.get(url.clone()).header(ACCEPT_ENCODING, "identity")
}

pub(crate) fn get_range(
    client: &Client,
    url: &Url,
    from: u64,
    end: Option<u64>,
    if_range: Option<&str>,
) -> RequestBuilder {
    let to = end.map(|end| (end - 1).to_string()).unwrap_or_default();
    let request = get(client, url).header(RANGE, format!("bytes={from}-{to}"));
    match if_range {
        Some(validator) => request.header(IF_RANGE, validator),
        None => request,
    }
}

pub(crate) fn text(headers: &HeaderMap, name: HeaderName) -> Option<String> {
    headers.get(name).map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
}

pub(crate) fn disposition(response: &Response) -> Option<String> {
    text(response.headers(), CONTENT_DISPOSITION)
}

pub(crate) fn content_length(response: &Response) -> Option<u64> {
    text(response.headers(), CONTENT_LENGTH)?.trim().parse().ok()
}

/// A body that just ends when the connection closes cannot be told from a broken one.
pub(crate) fn end_is_detectable(response: &Response) -> bool {
    let headers = response.headers();
    headers.contains_key(CONTENT_LENGTH) || headers.contains_key(TRANSFER_ENCODING)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ContentRange {
    pub start: u64,
    pub total: Option<u64>,
}

pub(crate) fn content_range(headers: &HeaderMap) -> Option<ContentRange> {
    parse_content_range(&text(headers, CONTENT_RANGE)?)
}

fn parse_content_range(value: &str) -> Option<ContentRange> {
    let (unit, rest) = value.trim().split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (range, total) = rest.trim().split_once('/')?;
    let (start, last) = range.split_once('-')?;
    let (start, last): (u64, u64) = (start.trim().parse().ok()?, last.trim().parse().ok()?);
    let total = match total.trim() {
        "*" => None,
        total => Some(total.parse().ok()?),
    };
    (start <= last && total.is_none_or(|total| last < total))
        .then_some(ContentRange { start, total })
}

pub(crate) fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = text(headers, RETRY_AFTER)?;
    let delay = match value.trim().parse() {
        Ok(seconds) => Duration::from_secs(seconds),
        Err(_) => httpdate::parse_http_date(value.trim())
            .ok()?
            .duration_since(SystemTime::now())
            .unwrap_or_default(),
    };
    Some(delay.min(MAX_RETRY_AFTER))
}

pub(crate) enum Refusal {
    /// Trying again may help.
    Temporary(EngineError),
    /// Login or permission problem, or a server that limits connections this way.
    Forbidden(EngineError),
    Permanent(EngineError),
}

pub(crate) fn is_gated(response: &Response) -> bool {
    let code = response.headers().get("x-error-code");
    code.is_some_and(|code| code.as_bytes() == b"GatedRepo")
}

pub(crate) fn refusal(status: StatusCode) -> Refusal {
    let error = |kind| EngineError::new(kind, format!("the server answered {status}"));
    match status.as_u16() {
        408 | 425 | 429 | 500..=599 => Refusal::Temporary(error(ErrorKind::Server)),
        401 | 403 => Refusal::Forbidden(error(ErrorKind::AccessDenied)),
        404 => Refusal::Permanent(error(ErrorKind::NotFound)),
        410 => Refusal::Permanent(error(ErrorKind::LinkExpired)),
        _ => Refusal::Permanent(error(ErrorKind::Protocol)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range_is_checked() {
        let range = |start, total| Some(ContentRange { start, total });
        assert_eq!(parse_content_range("bytes 5-9/10"), range(5, Some(10)));
        assert_eq!(parse_content_range("bytes 0-0/*"), range(0, None));
        assert_eq!(parse_content_range("bytes 5-10/10"), None);
        assert_eq!(parse_content_range("bytes 9-5/10"), None);
        assert_eq!(parse_content_range("bytes */10"), None);
        assert_eq!(parse_content_range("items 0-1/2"), None);
    }

    #[test]
    fn weak_etags_are_compared_but_not_sent() {
        let v = |etag: &str| Validators { etag: Some(etag.into()), last_modified: None };
        assert_eq!(v("W/\"a\"").if_range(), None);
        assert_eq!(v("\"a\"").if_range(), Some("\"a\""));
        assert!(v("W/\"a\"").contradicts(&v("W/\"b\"")));
        assert!(!v("\"a\"").contradicts(&Validators::default()));
    }
}
