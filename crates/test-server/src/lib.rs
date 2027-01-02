// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! A deliberately unreliable HTTP/1.1 file server for exercising the download engine.
//!
//! Content is generated from a seed and an offset, so files of any size cost no memory
//! and every byte can be checked.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

const CHUNK: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Content {
    pub seed: u64,
    pub len: u64,
}

impl Content {
    pub fn fill(&self, offset: u64, out: &mut [u8]) {
        let mut position = offset;
        let mut done = 0;
        while done < out.len() {
            let word = mix(self.seed ^ (position / 8)).to_le_bytes();
            let skip = (position % 8) as usize;
            let n = (8 - skip).min(out.len() - done);
            out[done..done + n].copy_from_slice(&word[skip..skip + n]);
            done += n;
            position += n as u64;
        }
    }

    pub fn sha256(&self) -> String {
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; 1 << 20];
        let mut offset = 0;
        while offset < self.len {
            let n = (self.len - offset).min(buffer.len() as u64) as usize;
            self.fill(offset, &mut buffer[..n]);
            hasher.update(&buffer[..n]);
            offset += n as u64;
        }
        hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }
}

fn mix(value: u64) -> u64 {
    let mut z = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    ContentLength,
    Chunked,
    /// No length at all: the body simply ends when the connection closes.
    UntilClose,
}

/// Applied to one request each, in order.
#[derive(Clone, Copy, Debug)]
pub enum Fault {
    Status(u16, Option<u32>),
    /// Answers 206 but for a different position than the one requested.
    WrongContentRange,
    /// Answers 206 with at most this many bytes, and says so, although more was requested.
    ShortRange(u64),
    /// Answers 206 and claims that the file has another length.
    WrongTotal,
    /// Answers 200 with the whole file although a range was requested.
    IgnoreRange,
    /// Answers 200 with an unrelated HTML page, like a captive portal.
    HtmlPage,
    StallAfter(u64),
    CutAfter(u64),
    ResetAfter(u64),
    /// Sends this many bytes per second, in small pieces.
    Slow(u64),
}

#[derive(Clone, Debug)]
pub struct Behavior {
    pub content: Content,
    pub ranges: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub content_disposition: Option<String>,
    pub framing: Framing,
    /// Per connection.
    pub bytes_per_second: Option<u64>,
    /// Every response is cut after this many body bytes.
    pub cut_every: Option<u64>,
    /// Use a TCP reset instead of a clean close for `cut_every`.
    pub reset: bool,
    /// Answer every request with this status.
    pub refuse_with: Option<u16>,
    /// Above this many simultaneous transfers, answer with the given status.
    pub connection_limit: Option<(usize, u16)>,
    /// Drop every connection, including running ones.
    pub offline: bool,
    pub faults: VecDeque<Fault>,
    /// Fixed answers for exact paths. Every other path leads to `content`.
    pub pages: Vec<(String, String)>,
    /// Addresses that contain this do not exist.
    pub gone: Option<String>,
    /// Path, key and answer. Without the key the answer is 401.
    pub private_pages: Vec<(String, String, String)>,
    /// Like Hugging Face: files are only for those with this key, if they have been admitted.
    pub gate: Option<(String, bool)>,
    /// Files are on another server. Only the path is added.
    pub moved_to: Option<String>,
}

impl Behavior {
    pub fn new(seed: u64, len: u64) -> Self {
        Self {
            content: Content { seed, len },
            ranges: true,
            etag: Some(format!("\"v{seed}\"")),
            last_modified: None,
            content_disposition: None,
            framing: Framing::ContentLength,
            bytes_per_second: None,
            cut_every: None,
            reset: false,
            refuse_with: None,
            connection_limit: None,
            offline: false,
            faults: VecDeque::new(),
            pages: Vec::new(),
            gone: None,
            private_pages: vec![],
            gate: None,
            moved_to: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RequestLog {
    pub range: Option<(u64, Option<u64>)>,
    pub status: u16,
    /// From the header `Authorization`.
    pub key: Option<String>,
}

struct Shared {
    behavior: Mutex<Behavior>,
    log: Mutex<Vec<RequestLog>>,
    forms: Mutex<Vec<(String, String)>>,
    active: AtomicUsize,
    peak: AtomicUsize,
    sent: AtomicU64,
    stop: AtomicBool,
}

pub struct Server {
    address: SocketAddr,
    shared: Arc<Shared>,
}

impl Server {
    pub fn start(behavior: Behavior) -> Self {
        Self::bind("127.0.0.1:0", behavior).expect("bind test server")
    }

    pub fn bind(address: &str, behavior: Behavior) -> io::Result<Self> {
        let listener = TcpListener::bind(address)?;
        let address = listener.local_addr()?;
        let shared = Arc::new(Shared {
            behavior: Mutex::new(behavior),
            log: Mutex::default(),
            forms: Mutex::default(),
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            sent: AtomicU64::new(0),
            stop: AtomicBool::new(false),
        });
        let accept = shared.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if accept.stop.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(stream) = stream {
                    let shared = accept.clone();
                    std::thread::spawn(move || {
                        // A client that goes away mid-transfer is normal here.
                        let _ = serve(stream, &shared);
                    });
                }
            }
        });
        Ok(Self { address, shared })
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}/{path}", self.address)
    }

    pub fn change(&self, edit: impl FnOnce(&mut Behavior)) {
        edit(&mut self.shared.behavior.lock().unwrap());
    }

    pub fn requests(&self) -> Vec<RequestLog> {
        self.shared.log.lock().unwrap().clone()
    }

    /// Path and content of everything that was sent here.
    pub fn forms(&self) -> Vec<(String, String)> {
        self.shared.forms.lock().unwrap().clone()
    }

    /// Body bytes handed to the network.
    pub fn sent(&self) -> u64 {
        self.shared.sent.load(Ordering::SeqCst)
    }

    pub fn peak_connections(&self) -> usize {
        self.shared.peak.load(Ordering::SeqCst)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.address);
    }
}

struct Active<'a>(&'a Shared);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Request {
    path: String,
    range: Option<(u64, Option<u64>)>,
    if_range: Option<String>,
    key: Option<String>,
    body: Vec<u8>,
}

fn read_request(stream: &TcpStream) -> io::Result<Option<Request>> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
    let mut request = Request { path, range: None, if_range: None, key: None, body: vec![] };
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let header = line.trim_end();
        if header.is_empty() {
            reader.read_exact(&mut request.body)?;
            return Ok(Some(request));
        }
        let Some((name, value)) = header.split_once(':') else { continue };
        let value = value.trim();
        if name.eq_ignore_ascii_case("range") {
            request.range = value.strip_prefix("bytes=").and_then(|r| {
                let (from, to) = r.split_once('-')?;
                Some((from.parse().ok()?, to.parse().ok()))
            });
        } else if name.eq_ignore_ascii_case("if-range") {
            request.if_range = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("content-length") {
            request.body = vec![0; value.parse().unwrap_or_default()];
        } else if name.eq_ignore_ascii_case("authorization") {
            request.key = Some(value.trim_start_matches("Bearer ").to_owned());
        }
    }
}

fn serve(mut stream: TcpStream, shared: &Shared) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let Some(request) = read_request(&stream)? else { return Ok(()) };

    if !request.body.is_empty() {
        let form = String::from_utf8_lossy(&request.body).into_owned();
        shared.forms.lock().unwrap().push((request.path.clone(), form));
    }

    let active = shared.active.fetch_add(1, Ordering::SeqCst) + 1;
    let _active = Active(shared);

    let (behavior, fault) = {
        let mut behavior = shared.behavior.lock().unwrap();
        if behavior.offline {
            return Ok(());
        }
        if let Some((_, body)) = behavior.pages.iter().find(|(path, _)| *path == request.path) {
            return write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
        let mut own =
            behavior.private_pages.iter().filter(|page| page.0 == request.path).peekable();
        if own.peek().is_some() {
            let page = own.find(|page| request.key.as_ref() == Some(&page.1));
            let (status, body) = page.map_or((401, ""), |page| (200, page.2.as_str()));
            return write!(
                stream,
                "HTTP/1.1 {status} Answer\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
        let fault = behavior.faults.pop_front();
        (behavior.clone(), fault)
    };
    let log = |status| {
        shared.log.lock().unwrap().push(RequestLog {
            range: request.range,
            status,
            key: request.key.clone(),
        });
    };

    let is_gone = behavior.gone.as_ref().is_some_and(|gone| request.path.contains(gone));
    let refusal = match (fault, behavior.refuse_with, behavior.connection_limit) {
        _ if is_gone => Some((404, None)),
        (Some(Fault::Status(status, retry)), _, _) => Some((status, retry)),
        (_, Some(status), _) => Some((status, None)),
        (_, _, Some((limit, status))) if active > limit => Some((status, None)),
        _ => None,
    };
    if let Some((status, retry)) = refusal {
        log(status);
        let retry = retry.map(|s| format!("Retry-After: {s}\r\n")).unwrap_or_default();
        return write!(
            stream,
            "HTTP/1.1 {status} Refused\r\n{retry}Content-Length: 0\r\nConnection: close\r\n\r\n"
        );
    }
    if let Some((key, admitted)) = &behavior.gate
        && !(*admitted && request.key.as_ref() == Some(key))
    {
        let status = if request.key.as_ref() == Some(key) { 403 } else { 401 };
        log(status);
        return write!(
            stream,
            "HTTP/1.1 {status} Refused\r\nX-Error-Code: GatedRepo\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
    }
    if let Some(place) = &behavior.moved_to {
        log(302);
        return write!(
            stream,
            "HTTP/1.1 302 Found\r\nLocation: {place}{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            request.path
        );
    }
    if let Some(Fault::HtmlPage) = fault {
        log(200);
        let body = "<html>Please sign in to this network</html>";
        return write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }
    shared.peak.fetch_max(active, Ordering::SeqCst);

    let len = behavior.content.len;
    let validator_matches = request.if_range.as_ref().is_none_or(|sent| {
        Some(sent) == behavior.etag.as_ref() || Some(sent) == behavior.last_modified.as_ref()
    });
    let honour = behavior.ranges && validator_matches && !matches!(fault, Some(Fault::IgnoreRange));
    let range = request.range.filter(|_| honour);

    if let Some((from, _)) = range
        && from >= len
    {
        log(416);
        return write!(
            stream,
            "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
    }

    let (mut from, mut to) = match range {
        Some((from, to)) => (from, to.map_or(len, |t| (t + 1).min(len))),
        None => (0, len),
    };
    let mut head = String::new();
    if range.is_some() {
        log(206);
        if let Some(Fault::ShortRange(most)) = fault {
            to = to.min(from + most.max(1));
        }
        let total = if matches!(fault, Some(Fault::WrongTotal)) { len + 1 } else { len };
        let mut claimed = (from, to);
        if matches!(fault, Some(Fault::WrongContentRange)) {
            claimed = (from + 1, to);
            from += 1;
        }
        head += "HTTP/1.1 206 Partial Content\r\n";
        head += &format!("Content-Range: bytes {}-{}/{total}\r\n", claimed.0, claimed.1 - 1);
    } else {
        log(200);
        head += "HTTP/1.1 200 OK\r\n";
    }
    if let Some(etag) = &behavior.etag {
        head += &format!("ETag: {etag}\r\n");
    }
    if let Some(date) = &behavior.last_modified {
        head += &format!("Last-Modified: {date}\r\n");
    }
    if let Some(value) = &behavior.content_disposition {
        head += &format!("Content-Disposition: {value}\r\n");
    }
    match behavior.framing {
        Framing::ContentLength => head += &format!("Content-Length: {}\r\n", to - from),
        Framing::Chunked => head += "Transfer-Encoding: chunked\r\n",
        Framing::UntilClose => {}
    }
    head += "Connection: close\r\n\r\n";
    stream.write_all(head.as_bytes())?;

    let (cut, stall, reset) = match fault {
        Some(Fault::CutAfter(n)) => (Some(n), None, false),
        Some(Fault::ResetAfter(n)) => (Some(n), None, true),
        Some(Fault::StallAfter(n)) => (None, Some(n), false),
        _ => (behavior.cut_every, None, behavior.reset),
    };
    let (rate, piece) = match fault {
        Some(Fault::Slow(rate)) => (Some(rate), (rate / 4).clamp(1, CHUNK as u64)),
        _ => (behavior.bytes_per_second, CHUNK as u64),
    };

    let started = Instant::now();
    let mut buffer = [0; CHUNK];
    let mut written = 0;
    while from < to {
        if shared.behavior.lock().unwrap().offline || shared.stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut n = (to - from).min(piece);
        if let Some(limit) = cut.or(stall) {
            n = n.min(limit - written);
            if n == 0 {
                if stall.is_some() {
                    std::thread::sleep(Duration::from_secs(20));
                }
                if reset {
                    socket2::SockRef::from(&stream).set_linger(Some(Duration::ZERO))?;
                }
                return Ok(());
            }
        }
        let chunk = &mut buffer[..n as usize];
        behavior.content.fill(from, chunk);
        if behavior.framing == Framing::Chunked {
            write!(stream, "{n:x}\r\n")?;
        }
        stream.write_all(chunk)?;
        if behavior.framing == Framing::Chunked {
            stream.write_all(b"\r\n")?;
        }
        from += n;
        written += n;
        shared.sent.fetch_add(n, Ordering::SeqCst);
        if let Some(rate) = rate {
            let due = Duration::from_secs_f64(written as f64 / rate as f64);
            std::thread::sleep(due.saturating_sub(started.elapsed()));
        }
    }
    if behavior.framing == Framing::Chunked {
        stream.write_all(b"0\r\n\r\n")?;
    }
    Ok(())
}
