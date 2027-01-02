// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Waits on this computer for the browser, which brings the answer of the site after the user
//! has agreed there. Only the answer to our own question counts.

use std::path::PathBuf;
use std::time::Duration;

use dm_huggingface::oauth;
use reqwest::Url;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
};

use crate::protocol::Failure;
use crate::words::Words;

const PATIENCE: Duration = Duration::from_secs(5 * 60);
const LONGEST: usize = 16 * 1024;

/// A question to the site that has not been answered yet.
pub struct Visit {
    listener: TcpListener,
    /// Where the browser has to come back to.
    pub back: String,
    state: String,
    /// Proves later that it was us who asked.
    pub secret: String,
    /// For the language of the last page.
    folder: PathBuf,
}

/// The browser, waiting for a page.
pub struct Visitor {
    stream: TcpStream,
    folder: PathBuf,
}

fn failure(kind: &'static str, detail: impl ToString) -> Failure {
    Failure { kind, detail: detail.to_string() }
}

fn random() -> Result<String, Failure> {
    let mut bytes = [0_u8; 32];
    // SAFETY: the buffer is as long as it says.
    let status = unsafe {
        let (at, size) = (bytes.as_mut_ptr(), bytes.len() as u32);
        BCryptGenRandom(std::ptr::null_mut(), at, size, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
    };
    if status != 0 {
        return Err(failure("internal", "no random numbers"));
    }
    Ok(oauth::encode(&bytes))
}

impl Visit {
    /// Listens before anybody can answer.
    pub async fn prepare(folder: PathBuf) -> Result<Self, Failure> {
        let listen = async {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let port = listener.local_addr()?.port();
            Ok::<_, std::io::Error>((listener, port))
        };
        let (listener, port) = listen.await.map_err(|error| failure("internal", error))?;
        let back = format!("http://127.0.0.1:{port}/callback");
        Ok(Self { listener, back, state: random()?, secret: random()?, folder })
    }

    /// The page to open.
    pub fn page(&self, endpoint: &str) -> Result<String, Failure> {
        Ok(oauth::page(endpoint, &self.back, &self.state, &self.secret)?.into())
    }

    /// Returns the code that can be exchanged for the keys.
    pub async fn wait(&self) -> Result<(String, Visitor), Failure> {
        let (found, mut answers) = mpsc::channel(1);
        let accept = async {
            loop {
                let Ok((stream, _)) = self.listener.accept().await else { continue };
                // Browsers open connections in advance that never say anything.
                let (found, back, state) = (found.clone(), self.back.clone(), self.state.clone());
                tokio::spawn(async move {
                    let hear = hear(stream, &back, &state);
                    if let Ok(Some(answer)) =
                        tokio::time::timeout(Duration::from_secs(20), hear).await
                    {
                        let _ = found.send(answer).await;
                    }
                });
            }
        };
        let (answer, stream) = tokio::select! {
            () = accept => unreachable!("it goes on for ever"),
            Some(answer) = answers.recv() => answer,
            () = tokio::time::sleep(PATIENCE) => return Err(failure("login-late", "")),
        };
        let visitor = Visitor { stream, folder: self.folder.clone() };
        match answer {
            Ok(code) => Ok((code, visitor)),
            Err(why) => {
                visitor.show(false).await;
                let kind = if why == "access_denied" { "login-declined" } else { "login-refused" };
                Err(failure(kind, why))
            }
        }
    }
}

type Answer = (Result<String, String>, TcpStream);

/// The code or the reason, if this is the answer to our question.
async fn hear(mut stream: TcpStream, back: &str, state: &str) -> Option<Answer> {
    let mut request = Vec::new();
    while !request.windows(4).any(|end| end == b"\r\n\r\n") {
        if request.len() > LONGEST || stream.read_buf(&mut request).await.ok()? == 0 {
            return None;
        }
    }
    match understand(&String::from_utf8_lossy(&request), back, state) {
        Some(answer) => Some((answer, stream)),
        None => {
            let nothing =
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(nothing.as_bytes()).await;
            None
        }
    }
}

fn understand(request: &str, back: &str, state: &str) -> Option<Result<String, String>> {
    let back = Url::parse(back).ok()?;
    let mut lines = request.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, place) = (first.next()?, first.next()?);
    let host = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("host"))?
        .1;
    // Another name for this address would be a page that pretends to be us.
    if method != "GET"
        || !place.starts_with('/')
        || host.trim() != format!("127.0.0.1:{}", back.port()?)
    {
        return None;
    }
    let url = back.join(place).ok()?;
    let value = |name: &str| {
        let mut all = url.query_pairs().filter(|(key, _)| key == name);
        let value = all.next()?.1.into_owned();
        // Twice would be a trick.
        all.next().is_none().then_some(value)
    };
    if url.path() != back.path() || value("state")? != state {
        return None;
    }
    match (value("code"), value("error")) {
        (Some(code), None) => Some(Ok(code)),
        (None, Some(why)) => Some(Err(why)),
        _ => None,
    }
}

impl Visitor {
    /// The last page, which says how it went.
    pub async fn show(mut self, is_known: bool) {
        let words = Words::of(&self.folder);
        let kind = if is_known { "login-done" } else { "login-failed" };
        let (title, text) = (words.get(kind), words.get(&format!("{kind}-text")));
        let page = format!(
            "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\">\
             <meta name=color-scheme content=\"light dark\"><title>{title}</title>\
             <style>body{{font:16px system-ui;max-width:32rem;margin:20vh auto;padding:0 1.5rem}}\
             h1{{font-size:1.5rem}}</style><h1>{title}</h1><p>{text}"
        );
        let answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
             Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n\
             Referrer-Policy: no-referrer\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n\
             {page}",
            page.len()
        );
        let write = async {
            self.stream.write_all(answer.as_bytes()).await?;
            self.stream.shutdown().await
        };
        // The user is logged in or not, whatever the browser does.
        let _ = tokio::time::timeout(Duration::from_secs(5), write).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_its_own_answer_counts() {
        let hear = |line: &str, host: &str| {
            let request = format!("{line} HTTP/1.1\r\nHost: {host}\r\n\r\n");
            understand(&request, "http://127.0.0.1:5000/callback", "right")
        };
        let good = "GET /callback?code=c%2F1&state=right";
        assert_eq!(hear(good, "127.0.0.1:5000"), Some(Ok("c/1".into())));
        let declined = "GET /callback?error=access_denied&state=right";
        assert_eq!(hear(declined, "127.0.0.1:5000"), Some(Err("access_denied".into())));
        assert_eq!(hear(good, "evil.test:5000"), None);
        for other in [
            "GET /callback?code=c&state=wrong",
            "GET /callback?code=c",
            "GET /callback?code=c&code=d&state=right",
            "GET /callback?code=c&state=right&state=right",
            "GET /other?code=c&state=right",
            "GET //evil.test/callback?code=c&state=right2",
            "POST /callback?code=c&state=right",
            "GET /favicon.ico",
        ] {
            assert_eq!(hear(other, "127.0.0.1:5000"), None, "{other}");
        }
        assert_ne!(random().ok(), random().ok());
    }
}
