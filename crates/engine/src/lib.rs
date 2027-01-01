// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Download engine: segmented downloads that survive broken connections, crashes and restarts.

mod disk;
mod error;
mod http;
mod limit;
mod links;
mod login;
mod name;
mod power;
mod queue;
mod rules;
mod store;
mod transfer;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use reqwest::{Client, Url};
use tokio::sync::watch;

pub use disk::{free_space, move_new};
pub use error::{EngineError, ErrorKind, Result};
use limit::Limiter;
pub use links::links_in_text;
pub use name::sanitize as safe_file_name;
pub use power::turn_off;
use queue::Active;
pub use rules::{Hours, Rules, local_minute};
use store::{NewRecord, Record, Store};

pub type DownloadId = i64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Added but never started.
    Queued,
    /// In the queue. An error says why the last attempt ended, for example no connection.
    Waiting,
    /// Also the recorded status after a crash, until `resume_interrupted` is called.
    Downloading,
    Paused,
    /// Everything has arrived; the file is being verified and renamed.
    Finalizing,
    Completed,
    Failed,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Waiting => "waiting",
            Self::Downloading => "downloading",
            Self::Paused => "paused",
            Self::Finalizing => "finalizing",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    fn parse(text: &str) -> Self {
        [
            Self::Queued,
            Self::Waiting,
            Self::Downloading,
            Self::Paused,
            Self::Finalizing,
            Self::Completed,
        ]
        .into_iter()
        .find(|status| status.as_str() == text)
        .unwrap_or(Self::Failed)
    }
}

/// `end` is exclusive, and missing when the server does not say how long the file is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentInfo {
    pub start: u64,
    pub end: Option<u64>,
    pub written: u64,
}

/// Files that were added together, such as the parts of one model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetInfo {
    /// The id of the first download in the set.
    pub id: DownloadId,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct DownloadInfo {
    pub id: DownloadId,
    pub url: String,
    pub directory: PathBuf,
    pub status: Status,
    pub error: Option<EngineError>,
    pub file_name: Option<String>,
    pub part_path: Option<PathBuf>,
    /// Where the finished file is. Only meaningful once completed.
    pub final_path: Option<PathBuf>,
    pub total: Option<u64>,
    pub downloaded: u64,
    /// How much of the finished file has been compared with its checksum so far.
    pub checked: u64,
    /// The size that was announced when the download was added.
    pub expected: Option<u64>,
    pub set: Option<SetInfo>,
    /// The expected checksum.
    pub sha256: Option<String>,
    /// The expected checksum as Git computes it.
    pub git_blob: Option<String>,
    /// False when the server cannot continue a partial download, so pausing loses progress.
    pub resumable: bool,
    /// The user did not want to wait for its turn or for the hours.
    pub hurried: bool,
    /// False when the server gave no way to tell a complete file from a cut one.
    pub length_verified: bool,
    pub segments: Vec<SegmentInfo>,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub max_segments: u16,
    pub min_segment_size: u64,
    /// Consecutive failures without any progress before giving up; about six minutes by default.
    pub max_retries: u32,
    /// Doubles after every failure, up to 10 seconds.
    pub retry_delay: Duration,
    pub connect_timeout: Duration,
    /// A connection that delivers nothing for this long is replaced.
    pub stall_timeout: Duration,
    /// At most about this much work is repeated after a power cut.
    pub checkpoint_interval: Duration,
    /// How long a queued download rests after a lost connection before it is tried again.
    pub requeue_delay: Duration,
    /// How long a download may stay below `Rules::yield_below`.
    pub slow_after: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_segments: 8,
            min_segment_size: 1024 * 1024,
            max_retries: 40,
            retry_delay: Duration::from_millis(500),
            connect_timeout: Duration::from_secs(15),
            stall_timeout: Duration::from_secs(30),
            checkpoint_interval: Duration::from_secs(1),
            requeue_delay: Duration::from_secs(30),
            slow_after: Duration::from_secs(60),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct NewDownload {
    pub url: String,
    pub directory: PathBuf,
    /// Chosen from the server's answer when missing.
    pub file_name: Option<String>,
    pub sha256: Option<String>,
    /// SHA-1 as Git computes it for a file. Sites with Git repositories publish it.
    pub git_blob: Option<String>,
    /// Only for showing it before the server has answered.
    pub expected: Option<u64>,
}

struct Inner {
    store: Arc<Store>,
    client: Client,
    login: Arc<login::Login>,
    options: Options,
    naming: Arc<Mutex<()>>,
    limiter: Arc<Limiter>,
    active: Mutex<Active>,
    /// Changes whenever a download may have started, stopped or finished.
    version: watch::Sender<u64>,
    /// Failures that could not be recorded, for example because the disk is full.
    unsaved: Mutex<HashMap<DownloadId, EngineError>>,
}

/// Cheap to clone. Must be used inside a Tokio runtime.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

impl Engine {
    /// Who the user is on a site like `https://huggingface.co`. The key is sent only to this
    /// site, and only for files that it does not give to everybody. It is never saved or logged.
    /// Returns false if the address is not safe enough for a key.
    pub fn log_in(&self, site: &str, key: Option<String>) -> bool {
        self.inner.login.set(site, key)
    }

    /// Opens or creates the download list. Fails if another process is using it.
    pub fn open(database: &Path, options: Options) -> Result<Self> {
        Ok(Self {
            inner: Arc::new(Inner {
                store: Arc::new(Store::open(database)?),
                client: http::client(options.connect_timeout)?,
                login: Arc::default(),
                options,
                naming: Arc::default(),
                limiter: Arc::new(Limiter::new()),
                active: Mutex::default(),
                version: watch::Sender::new(0),
                unsaved: Mutex::default(),
            }),
        })
    }

    pub fn add(&self, new: NewDownload) -> Result<DownloadId> {
        Ok(self.add_all(&[new], None)?[0])
    }

    /// Adds files that belong together under one name. If one is refused, none is added.
    pub fn add_set(&self, name: &str, files: &[NewDownload]) -> Result<Vec<DownloadId>> {
        self.add_all(files, Some(name))
    }

    fn add_all(&self, new: &[NewDownload], set: Option<&str>) -> Result<Vec<DownloadId>> {
        let mut checked = Vec::new();
        for new in new {
            checked.push((
                checked_url(&new.url)?,
                std::path::absolute(&new.directory)?,
                new.file_name.as_deref().map(name::sanitize),
                new.sha256.as_deref().map(|text| checked_hash(text, 64)).transpose()?,
                new.git_blob.as_deref().map(|text| checked_hash(text, 40)).transpose()?,
                new.expected,
            ));
        }
        let mut records = Vec::new();
        for (url, directory, file_name, sha256, git_blob, expected) in &checked {
            records.push(NewRecord {
                url: url.as_str(),
                directory: transfer::path_text(directory)?,
                file_name: file_name.as_deref(),
                sha256: *sha256,
                git_blob: *git_blob,
                expected: *expected,
            });
        }
        self.inner.store.add(&records, set)
    }

    /// Returns once everything received so far is safely on disk.
    pub async fn pause(&self, id: DownloadId) -> Result<DownloadInfo> {
        self.cancel_or_unqueue(id)?;
        self.wait(id).await
    }

    /// Waits until the download is completed, paused or failed.
    pub async fn wait(&self, id: DownloadId) -> Result<DownloadInfo> {
        let mut version = self.inner.version.subscribe();
        while self.active().is_busy(id) {
            let _ = version.changed().await;
        }
        self.get(id)
    }

    pub fn get(&self, id: DownloadId) -> Result<DownloadInfo> {
        Ok(self.describe(self.inner.store.load(id)?))
    }

    pub fn list(&self) -> Result<Vec<DownloadInfo>> {
        let records = self.inner.store.load_all()?;
        Ok(records.into_iter().map(|record| self.describe(record)).collect())
    }

    /// Gives a stopped download a fresh link. Its progress is kept, and the engine still
    /// checks that the new link leads to the same file.
    pub fn refresh_url(&self, id: DownloadId, url: &str) -> Result<()> {
        let url = checked_url(url)?;
        let active = self.active();
        self.require_stopped(&active, id)?;
        self.inner.store.set_url(id, url.as_str())
    }

    /// Continues a stopped download from another site that offers the same content. Only with
    /// a checksum: it is what proves in the end that the parts of both sites fit together.
    pub fn switch_source(&self, id: DownloadId, url: &str) -> Result<()> {
        let url = checked_url(url)?;
        let active = self.active();
        let record = self.require_stopped(&active, id)?;
        if record.sha256.is_none() {
            return Err(EngineError::new(ErrorKind::InvalidInput, "the content is not known"));
        }
        if !record.ranges {
            // The old site could not continue, but the new one may be able to.
            self.inner.store.forget_progress(id)?;
        }
        self.inner.store.set_source(id, url.as_str())
    }

    /// Sets or replaces the checksum that a stopped download must have in the end.
    pub fn expect_sha256(&self, id: DownloadId, sha256: &str) -> Result<()> {
        let sha256 = checked_hash(sha256, 64)?;
        let active = self.active();
        self.require_stopped(&active, id)?;
        self.inner.store.set_sha256(id, sha256)
    }

    /// Discards the partial data and begins again.
    pub fn restart(&self, id: DownloadId) -> Result<()> {
        {
            let active = self.active();
            self.require_stopped(&active, id)?;
            self.inner.store.forget_progress(id)?;
        }
        self.enqueue(id)
    }

    /// Removes the download from the list and deletes its partial file.
    /// A finished file is never touched.
    pub async fn remove(&self, id: DownloadId) -> Result<()> {
        self.pause(id).await?;
        let active = self.active();
        let record = self.require_stopped(&active, id);
        let record = match record {
            Ok(record) => record,
            Err(_) => self.inner.store.load(id)?,
        };
        if record.status != Status::Completed
            && let Some(part) = &record.part_path
            && let Err(error) = std::fs::remove_file(part)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error.into());
        }
        self.inner.store.remove(id)
    }

    /// Stops everything cleanly. `resume_interrupted` continues it next time.
    pub async fn shutdown(&self) {
        for mut finished in self.close() {
            let _ = finished.wait_for(|done| *done).await;
        }
    }

    /// Other downloads in the list with the same link or the same checksum, unless their
    /// file has been deleted or changed since.
    pub fn duplicates(&self, url: &str, sha256: Option<&str>) -> Result<Vec<DownloadInfo>> {
        let mut found = self.list()?;
        found.retain(|other| {
            let same_content = sha256.is_some_and(|wanted| {
                other.sha256.as_deref().is_some_and(|hash| hash.eq_ignore_ascii_case(wanted))
            });
            let still_there = || {
                let path = other.final_path.as_ref();
                path.and_then(|path| std::fs::metadata(path).ok())
                    .is_some_and(|file| Some(file.len()) == other.total)
            };
            (other.url == url.trim() || same_content)
                && (other.status != Status::Completed || still_there())
        });
        Ok(found)
    }

    fn active(&self) -> MutexGuard<'_, Active> {
        self.inner.active.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn changed(&self) {
        self.inner.version.send_modify(|version| *version += 1);
    }

    fn unsaved(&self) -> MutexGuard<'_, HashMap<DownloadId, EngineError>> {
        self.inner.unsaved.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn require_stopped(&self, active: &Active, id: DownloadId) -> Result<Record> {
        let record = self.inner.store.load(id)?;
        if active.running.contains_key(&id) || record.status == Status::Completed {
            return Err(EngineError::new(ErrorKind::InvalidInput, "the download is not stopped"));
        }
        Ok(record)
    }

    fn describe(&self, mut record: Record) -> DownloadInfo {
        if let Some(error) = self.unsaved().get(&record.id) {
            record.status = Status::Failed;
            record.error = Some(error.clone());
        }
        let (job, hurried) = {
            let active = self.active();
            let job = active.running.get(&record.id).map(|running| running.job.clone());
            (job, active.is_hurried(record.id))
        };
        let live: Option<u64> = job.as_ref().and_then(|job| {
            let segments = job.live.lock().unwrap_or_else(PoisonError::into_inner);
            (!segments.is_empty()).then(|| segments.iter().map(|segment| segment.written()).sum())
        });
        let recorded = record.segments.iter().map(|segment| segment.written).sum();
        DownloadInfo {
            id: record.id,
            url: record.url,
            directory: record.directory,
            status: record.status,
            error: record.error,
            file_name: record.file_name,
            part_path: record.part_path,
            final_path: record.final_path,
            total: record.total,
            downloaded: live.unwrap_or(recorded),
            checked: job.map_or(0, |job| job.checked.load(Ordering::Relaxed)),
            expected: record.expected,
            set: record.set,
            sha256: record.sha256,
            git_blob: record.git_blob,
            resumable: record.ranges,
            hurried,
            length_verified: record.length_verified,
            segments: record.segments,
        }
    }
}

fn checked_hash(text: &str, length: usize) -> Result<&str> {
    let text = text.trim();
    if text.len() == length && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(text)
    } else {
        Err(EngineError::new(ErrorKind::InvalidInput, "not a valid checksum"))
    }
}

fn checked_url(url: &str) -> Result<Url> {
    let url = Url::parse(url.trim())
        .map_err(|error| EngineError::new(ErrorKind::InvalidInput, error.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(EngineError::new(ErrorKind::InvalidInput, "only http and https links work"));
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use dm_test_server::{Behavior, Server};

    use super::*;

    async fn paused_halfway(name: &str) -> (Server, Engine, PathBuf, DownloadId) {
        let folder = std::env::temp_dir().join(format!("dm-engine-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut behavior = Behavior::new(1, 4 * 1024 * 1024);
        behavior.bytes_per_second = Some(1024 * 1024);
        let server = Server::start(behavior);
        let engine = Engine::open(&folder.join("list.db"), Options::default()).unwrap();
        let new = NewDownload {
            url: server.url("file.bin"),
            directory: folder.clone(),
            ..NewDownload::default()
        };
        let id = engine.add(new).unwrap();
        engine.start(id).unwrap();
        while engine.get(id).unwrap().downloaded < 1024 * 1024 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        engine.pause(id).await.unwrap();
        (server, engine, folder, id)
    }

    /// If the program dies while a lost partial file is being replaced, the old progress
    /// must not be believed: it would describe bytes that the new file does not have.
    #[tokio::test(flavor = "multi_thread")]
    async fn old_progress_is_forgotten_before_a_new_file_exists() {
        let (_server, engine, folder, id) = paused_halfway("order").await;
        let unreachable = folder.join("missing").join("file.part");
        engine.inner.store.set_part(id, unreachable.to_str().unwrap(), "file.bin").unwrap();
        engine.start(id).unwrap();
        let info = engine.wait(id).await.unwrap();
        assert_eq!(info.status, Status::Failed);
        assert_eq!(info.segments.iter().map(|segment| segment.written).sum::<u64>(), 0);
        drop(engine);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_replaced_file_does_not_count_as_finished() {
        let (server, engine, folder, id) = paused_halfway("replaced").await;
        let content = Behavior::new(1, 4 * 1024 * 1024).content;
        engine.expect_sha256(id, &content.sha256()).unwrap();
        server.change(|b| b.bytes_per_second = None);
        engine.start(id).unwrap();
        let first = engine.wait(id).await.unwrap().final_path.unwrap();

        // As if the program had died between the rename and recording it.
        engine.inner.store.set_status(id, Status::Finalizing, None).unwrap();
        let sent = server.sent();
        engine.start(id).unwrap();
        assert_eq!(engine.wait(id).await.unwrap().final_path.unwrap(), first);
        assert_eq!(server.sent(), sent);

        engine.inner.store.set_status(id, Status::Finalizing, None).unwrap();
        std::fs::write(&first, vec![0; content.len as usize]).unwrap();
        engine.start(id).unwrap();
        let second = engine.wait(id).await.unwrap();
        assert_eq!(second.status, Status::Completed);
        assert_ne!(second.final_path.unwrap(), first);
        drop(engine);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stops_before_the_disk_is_completely_full() {
        let (server, engine, folder, id) = paused_halfway("full").await;
        let pretend = |free: Option<u64>| {
            let mut space = disk::tests::PRETENDED_SPACE.lock().unwrap();
            match free {
                Some(free) => space.insert(folder.clone(), free),
                None => space.remove(&folder),
            };
        };
        server.change(|b| b.bytes_per_second = Some(100_000));
        let before = engine.get(id).unwrap().downloaded;
        pretend(Some(1000));
        engine.start(id).unwrap();
        let full = engine.wait(id).await.unwrap();
        assert_eq!(full.error.unwrap().kind, ErrorKind::DiskFull);
        assert!(full.downloaded > before && full.downloaded < full.total.unwrap());

        pretend(None);
        server.change(|b| b.bytes_per_second = None);
        let sent = server.sent();
        engine.start(id).unwrap();
        let done = engine.wait(id).await.unwrap();
        assert_eq!(done.status, Status::Completed);
        assert_eq!(server.sent() - sent, done.total.unwrap() - full.downloaded);
        drop(engine);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unplugged_drive_keeps_its_progress() {
        let (server, engine, folder, id) = paused_halfway("unplugged").await;
        let before = engine.get(id).unwrap();
        let missing = ('D'..='Z').rev().map(|letter| PathBuf::from(format!(r"{letter}:\")));
        let missing = missing.into_iter().find(|drive| !drive.exists()).unwrap();
        engine.inner.store.move_to(id, &missing, &missing.join("file.part"));
        engine.start(id).unwrap();
        let failed = engine.wait(id).await.unwrap();
        assert_eq!(failed.error.unwrap().kind, ErrorKind::Disk);
        assert_eq!(failed.downloaded, before.downloaded);

        engine.inner.store.move_to(id, &folder, &before.part_path.unwrap());
        server.change(|b| b.bytes_per_second = None);
        engine.start(id).unwrap();
        assert_eq!(engine.wait(id).await.unwrap().status, Status::Completed);
        drop(engine);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_pause_wins_against_a_connection_lost_at_the_same_moment() {
        let (_server, engine, folder, id) = paused_halfway("race").await;
        engine.enqueue(id).unwrap();
        engine.cancel_or_unqueue(id).unwrap();
        engine.end(id, Err(EngineError::new(ErrorKind::Network, "lost").into()));
        let info = tokio::time::timeout(Duration::from_secs(5), engine.wait(id)).await;
        assert_eq!(info.expect("still queued").unwrap().status, Status::Paused);
        drop(engine);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn waiting_ends_when_a_queued_download_cannot_start() {
        let (_server, engine, folder, id) = paused_halfway("stuck").await;
        let from = (local_minute() + 60) % 1440;
        let closed = Hours { from, to: (from + 60) % 1440, otherwise: None };
        engine.set_rules(Rules { hours: Some(closed), ..Rules::default() });
        engine.enqueue(id).unwrap();
        let waiting = tokio::spawn({
            let engine = engine.clone();
            async move { engine.wait(id).await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        engine.inner.store.refuse_writes();
        engine.set_rules(Rules::default());
        let info = tokio::time::timeout(Duration::from_secs(5), waiting).await;
        assert_eq!(info.expect("waits forever").unwrap().unwrap().status, Status::Failed);
        drop(engine);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[tokio::test]
    async fn a_list_from_the_first_version_still_opens() {
        let folder = std::env::temp_dir().join(format!("dm-engine-old-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let database = folder.join("list.db");
        let old = rusqlite::Connection::open(&database).unwrap();
        old.execute_batch(include_str!("../tests/version1.sql")).unwrap();
        drop(old);
        for _ in 0..2 {
            let engine = Engine::open(&database, Options::default()).unwrap();
            let [info] = &engine.list().unwrap()[..] else { panic!("the download is lost") };
            assert_eq!((info.downloaded, info.total), (300, Some(1000)));
            assert_eq!((&info.set, info.expected), (&None, None));
        }
        let _ = std::fs::remove_dir_all(folder);
    }

    /// For example because the disk with the download list is full.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failure_that_cannot_be_saved_is_still_reported() {
        let (_server, engine, folder, id) = paused_halfway("unsaved").await;
        engine.start(id).unwrap();
        engine.inner.store.refuse_writes();
        let info = engine.wait(id).await.unwrap();
        assert_eq!(info.status, Status::Failed);
        assert!(info.error.is_some());
        drop(engine);
        let _ = std::fs::remove_dir_all(folder);
    }
}
