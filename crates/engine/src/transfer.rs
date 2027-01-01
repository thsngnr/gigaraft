// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Downloads one file: plan, parallel segments, checkpoints and the final rename.
//!
//! The rule that makes resuming safe: a segment's progress is recorded in the database
//! only after the bytes it covers have been flushed to disk. After a crash the file may
//! contain more than the database says, never less.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use reqwest::{Client, Response, StatusCode, Url};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, timeout};
use tokio_util::sync::CancellationToken;

use crate::error::{EngineError, ErrorKind};
use crate::http::{self, Refusal, Validators};
use crate::limit::Limiter;
use crate::login::Login;
use crate::store::{Record, Store};
use crate::{DownloadId, Options, SegmentInfo, disk, name};

const WRITE_BUFFER: usize = 256 * 1024;
const MAX_BUFFER_AGE: Duration = Duration::from_millis(500);
/// Bytes downloaded again and compared when the server offers no ETag or date.
const OVERLAP: u64 = 64 * 1024;
/// Short, because this is also how long a restored connection may go unnoticed.
const MAX_BACKOFF: Duration = Duration::from_secs(10);
/// Every retry of a download that cannot continue transfers the whole file again.
const NON_RESUMABLE_RETRIES: u32 = 5;
/// A connection slower than this many bytes per second is replaced.
const MIN_SPEED: u64 = 1024;
/// A connection this many times slower than the best one of the same download is replaced too,
/// if the server agrees.
const MUCH_SLOWER: u64 = 20;
/// How many stall timeouts have to pass before that is tried again.
const REPLACEMENT_REST: u32 = 4;
/// How long a working connection may be left alone while a better one is being sought.
const REPLACEMENT_PATIENCE: Duration = Duration::from_secs(10);
/// An idle connection takes over half of a segment that would need longer than this.
const SPLIT_WORTHWHILE: f64 = 3.0;
const MIN_SPLIT: u64 = 256 * 1024;
/// 403 may mean "too many connections", but usually it is final.
const FORBIDDEN_RETRIES: u32 = 2;

pub(crate) enum Failure {
    Cancelled,
    Error(EngineError),
}

impl<E: Into<EngineError>> From<E> for Failure {
    fn from(error: E) -> Self {
        Self::Error(error.into())
    }
}

type Outcome<T> = std::result::Result<T, Failure>;

/// Why a single request ended without finishing its segment.
enum Interruption {
    Cancelled,
    Retry { error: EngineError, after: Option<Duration>, limit: u32 },
    Fatal(EngineError),
}

pub(crate) struct Segment {
    start: u64,
    reach: Mutex<Reach>,
    written: AtomicU64,
    /// Only used when the length is unknown.
    ended: AtomicBool,
}

/// Behind one lock, so that a segment can never be cut in front of bytes it already accepted.
struct Reach {
    end: Option<u64>,
    /// Bytes accepted from the network, whether or not they have been written yet.
    claimed: u64,
    /// When the current request began, and `claimed` at that moment.
    since: Instant,
    before: u64,
}

impl Reach {
    /// Seconds until the segment is done, if cutting it in two is worth a new connection.
    fn split_gain(&self, start: u64, min_segment_size: u64) -> Option<f64> {
        let left = self.end? - start - self.claimed;
        let received = self.claimed - self.before;
        if received == 0 {
            return (left >= 2 * min_segment_size.max(1)).then_some(f64::INFINITY);
        }
        let seconds = left as f64 * self.since.elapsed().as_secs_f64() / received as f64;
        (left >= 2 * MIN_SPLIT && seconds >= SPLIT_WORTHWHILE).then_some(seconds)
    }
}

impl Segment {
    fn new(info: &SegmentInfo) -> Arc<Self> {
        Arc::new(Self {
            start: info.start,
            reach: Mutex::new(Reach {
                end: info.end,
                claimed: info.written,
                since: Instant::now(),
                before: info.written,
            }),
            written: AtomicU64::new(info.written),
            ended: AtomicBool::new(false),
        })
    }

    pub fn written(&self) -> u64 {
        self.written.load(Ordering::Acquire)
    }

    fn reach(&self) -> MutexGuard<'_, Reach> {
        self.reach.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end(&self) -> Option<u64> {
        self.reach().end
    }

    fn is_complete(&self) -> bool {
        self.end()
            .map_or(self.ended.load(Ordering::Acquire), |end| self.start + self.written() == end)
    }

    fn begin_request(&self) {
        let mut reach = self.reach();
        reach.claimed = self.written();
        reach.before = reach.claimed;
        reach.since = Instant::now();
    }

    /// Accepts up to `len` more bytes. Also tells whether the segment needs nothing more.
    fn claim(&self, len: usize) -> (usize, bool) {
        let mut reach = self.reach();
        let room = reach.end.map(|end| end - self.start - reach.claimed);
        let accepted = room.map_or(len, |room| room.min(len as u64) as usize);
        reach.claimed += accepted as u64;
        (accepted, room == Some(accepted as u64))
    }

    /// Gives away the second half of what has not arrived yet.
    fn split_off(&self, min_segment_size: u64) -> Option<SegmentInfo> {
        let mut reach = self.reach();
        reach.split_gain(self.start, min_segment_size)?;
        let end = reach.end?;
        let position = self.start + reach.claimed;
        let middle = position + (end - position).div_ceil(2);
        reach.end = Some(middle);
        Some(SegmentInfo { start: middle, end: Some(end), written: 0 })
    }
}

pub(crate) struct Job {
    pub id: DownloadId,
    pub client: Client,
    pub login: Arc<Login>,
    /// The site has asked who the user is.
    pub signed: AtomicBool,
    pub options: Options,
    pub store: Arc<Store>,
    pub cancel: CancellationToken,
    pub limiter: Arc<Limiter>,
    /// Shared by all downloads so that two never pick the same file name.
    pub naming: Arc<Mutex<()>>,
    pub live: Mutex<Vec<Arc<Segment>>>,
    /// Bytes compared with the checksum so far.
    pub checked: AtomicU64,
}

impl Job {
    /// Says who the user is only after the site has asked for it.
    async fn ask(&self, request: reqwest::RequestBuilder) -> reqwest::Result<Response> {
        if self.signed.load(Ordering::Acquire) {
            return self.login.sign(request).send().await;
        }
        let again = request.try_clone();
        let response = request.send().await?;
        match again {
            Some(request) if self.login.can_open(&response) => {
                self.signed.store(true, Ordering::Release);
                self.login.sign(request).send().await
            }
            _ => Ok(response),
        }
    }
}

struct Plan {
    url: Url,
    file: File,
    part: PathBuf,
    total: Option<u64>,
    ranges: bool,
    validators: Validators,
    /// Only ever grows. The position in this list identifies a segment in the database.
    segments: Mutex<Vec<Arc<Segment>>>,
    /// Counted on arrival, before the bytes are written: it shows that the server is alive.
    received: AtomicU64,
    length_verified: AtomicBool,
    /// The speed of the best connection so far, in bytes per second.
    best: AtomicU64,
}

impl Plan {
    fn segments(&self) -> Vec<Arc<Segment>> {
        self.segments.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

pub(crate) async fn run(job: &Arc<Job>) -> Outcome<()> {
    let record = job.store.load(job.id)?;
    let (task_job, task_record) = (job.clone(), record.clone());
    if blocking(move || finished_before_crash(&task_job, &task_record)).await? {
        job.store.set_status(job.id, crate::Status::Completed, None)?;
        return Ok(());
    }
    let (plan, first) = match resume(&record)? {
        Some(plan) => (plan, None),
        None => start_fresh(job, &record).await?,
    };
    *job.live.lock().unwrap_or_else(PoisonError::into_inner) = plan.segments();
    let plan = Arc::new(plan);
    transfer(job, &plan, first).await?;
    let plan = Arc::into_inner(plan)
        .ok_or_else(|| EngineError::new(ErrorKind::Internal, "the file is still in use"))?;
    let job = job.clone();
    blocking(move || finalize(&job, plan, &record)).await
}

/// The rename happened but the power went out before it was recorded.
fn finished_before_crash(job: &Job, record: &Record) -> Outcome<bool> {
    let (Some(part), Some(target)) = (&record.part_path, &record.final_path) else {
        return Ok(false);
    };
    if part.exists() || !std::fs::metadata(target).is_ok_and(|f| Some(f.len()) == record.total) {
        return Ok(false);
    }
    // The file may have been replaced since.
    Ok(mismatch(&File::open(target)?, record, job)?.is_none())
}

/// Describes the difference if the content is not what the record expects.
fn mismatch(file: &File, record: &Record, job: &Job) -> Outcome<Option<String>> {
    if let Some(expected) = &record.sha256 {
        let actual = hash(Sha256::new(), file, job)?;
        if !actual.eq_ignore_ascii_case(expected) {
            return Ok(Some(format!("expected {expected}, got {actual}")));
        }
    }
    if let Some(expected) = &record.git_blob {
        let start = Sha1::new().chain_update(format!("blob {}\0", file.metadata()?.len()));
        let actual = hash(start, file, job)?;
        if !actual.eq_ignore_ascii_case(expected) {
            return Ok(Some(format!("expected Git blob {expected}, got {actual}")));
        }
    }
    Ok(None)
}

fn resume(record: &Record) -> Outcome<Option<Plan>> {
    let Some(part) = record.part_path.clone().filter(|_| !record.segments.is_empty()) else {
        return Ok(None);
    };
    let file = match disk::open_part(&part) {
        Ok(file) => file,
        // The user removed the partial file; there is nothing left to continue.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // The file got its full length at the start, so any other length means that it was changed.
    if record.total.is_some_and(|total| file.metadata().is_ok_and(|file| file.len() != total)) {
        return Ok(None);
    }
    Ok(Some(Plan {
        url: parse_url(&record.url)?,
        file,
        part,
        total: record.segments.iter().filter_map(|segment| segment.end).max(),
        ranges: record.ranges,
        validators: Validators {
            etag: record.etag.clone(),
            last_modified: record.last_modified.clone(),
        },
        segments: Mutex::new(record.segments.iter().map(Segment::new).collect()),
        received: AtomicU64::new(0),
        length_verified: AtomicBool::new(record.length_verified),
        best: AtomicU64::new(0),
    }))
}

async fn start_fresh(job: &Arc<Job>, record: &Record) -> Outcome<(Plan, Option<Response>)> {
    let url = parse_url(&record.url)?;
    let probe = probe(job, &url).await?;
    let file_name = record.file_name.clone().unwrap_or_else(|| {
        name::from_response(http::disposition(&probe.response).as_deref(), probe.response.url())
    });
    let layout = split(probe.total, probe.ranges, &probe.validators, &job.options);

    let (job, record) = (job.clone(), record.clone());
    let Probe { response, total, ranges, validators } = probe;
    let plan = blocking(move || {
        std::fs::create_dir_all(&record.directory)?;
        if let Some(total) = total {
            // The space of a partial file that is about to be replaced becomes free as well.
            let reclaimed = record.part_path.as_deref().map_or(0, disk::allocated);
            if disk::free_space(&record.directory)?.saturating_add(reclaimed) < total {
                return Err(EngineError::new(ErrorKind::DiskFull, "not enough free space").into());
            }
        }
        // Before the file exists: after a crash in between, old progress would describe
        // bytes that the new file does not have.
        job.store.save_plan(
            job.id,
            total,
            validators.etag.as_deref(),
            validators.last_modified.as_deref(),
            ranges,
            &layout,
        )?;
        let (file, part) = create_part(&job, &record, &file_name, total)?;
        Ok(Plan {
            url,
            file,
            part,
            total,
            ranges,
            validators,
            segments: Mutex::new(layout.iter().map(Segment::new).collect()),
            received: AtomicU64::new(0),
            length_verified: AtomicBool::new(true),
            best: AtomicU64::new(0),
        })
    })
    .await?;
    Ok((plan, Some(response)))
}

fn create_part(
    job: &Job,
    record: &Record,
    file_name: &str,
    len: Option<u64>,
) -> Outcome<(File, PathBuf)> {
    if let Some(part) = &record.part_path {
        return Ok((disk::create_part(part, true, len)?, part.clone()));
    }
    let _naming = job.naming.lock().unwrap_or_else(PoisonError::into_inner);
    // A name that is never used twice. Otherwise another download could take the name after
    // this file was deleted by hand, and both would believe that the new file is theirs.
    let part = std::iter::repeat_with(|| {
        record.directory.join(format!("{file_name}.{:08x}.part", fastrand::u32(..)))
    })
    .find(|path| !path.exists())
    .expect("an unused name exists");
    // Recorded first, so that a crash cannot leave a file nobody knows about.
    job.store.set_part(job.id, path_text(&part)?, file_name)?;
    Ok((disk::create_part(&part, false, len)?, part))
}

fn split(
    total: Option<u64>,
    ranges: bool,
    validators: &Validators,
    options: &Options,
) -> Vec<SegmentInfo> {
    let Some(total) = total else {
        return vec![SegmentInfo { start: 0, end: None, written: 0 }];
    };
    // Without a strong validator there is no way to notice that parallel requests
    // are being answered from two different versions of the file.
    let count = if ranges && validators.if_range().is_some() {
        (total / options.min_segment_size.max(1)).clamp(1, options.max_segments.max(1).into())
    } else {
        1
    };
    let size = total / count;
    (0..count)
        .map(|i| SegmentInfo {
            start: i * size,
            end: Some(if i + 1 == count { total } else { (i + 1) * size }),
            written: 0,
        })
        .collect()
}

struct Probe {
    response: Response,
    total: Option<u64>,
    ranges: bool,
    validators: Validators,
}

/// Asks for the whole file as a range. The answer shows what the server supports, and its
/// body becomes the first segment, so links that work only once are not wasted.
async fn probe(job: &Job, url: &Url) -> Outcome<Probe> {
    let mut failures = 0;
    let mut plain = false;
    loop {
        let request = if plain {
            http::get(&job.client, url)
        } else {
            http::get_range(&job.client, url, 0, None, None)
        };
        let interruption = match send(job, request, &job.cancel).await {
            Ok(response) => {
                let validators = Validators::from_headers(response.headers());
                match response.status() {
                    StatusCode::PARTIAL_CONTENT if !plain => {
                        if let Some(range) = http::content_range(response.headers())
                            && range.start == 0
                            && range.total.is_some()
                        {
                            let total = range.total;
                            return Ok(Probe { response, total, ranges: true, validators });
                        }
                        plain = true;
                        continue;
                    }
                    StatusCode::OK => {
                        let total = http::content_length(&response);
                        return Ok(Probe { response, total, ranges: false, validators });
                    }
                    // Also how servers answer a range request for an empty file.
                    StatusCode::RANGE_NOT_SATISFIABLE if !plain => {
                        plain = true;
                        continue;
                    }
                    status => match job.login.explain(&response, http::refusal(status)) {
                        Refusal::Temporary(error) => Interruption::Retry {
                            error,
                            after: http::retry_after(response.headers()),
                            limit: job.options.max_retries,
                        },
                        Refusal::Forbidden(error) | Refusal::Permanent(error) => {
                            Interruption::Fatal(error)
                        }
                    },
                }
            }
            Err(interruption) => interruption,
        };
        failures += 1;
        wait_before_retry(job, interruption, failures, failures, &job.cancel).await?;
    }
}

async fn send(
    job: &Job,
    request: reqwest::RequestBuilder,
    stop: &CancellationToken,
) -> std::result::Result<Response, Interruption> {
    let retry = |error| Interruption::Retry { error, after: None, limit: job.options.max_retries };
    tokio::select! {
        biased;
        () = stop.cancelled() => Err(Interruption::Cancelled),
        result = timeout(job.options.stall_timeout, job.ask(request)) => match result {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(error)) => Err(retry(EngineError::network(error))),
            Err(_) => Err(retry(EngineError::new(ErrorKind::Network, "the server did not answer"))),
        },
    }
}

async fn wait_before_retry(
    job: &Job,
    interruption: Interruption,
    failures: u32,
    attempts: u32,
    stop: &CancellationToken,
) -> Outcome<()> {
    let (error, after, limit) = match interruption {
        Interruption::Cancelled => return Err(Failure::Cancelled),
        Interruption::Fatal(error) => return Err(Failure::Error(error)),
        Interruption::Retry { error, after, limit } => (error, after, limit),
    };
    if failures > limit {
        return Err(Failure::Error(error));
    }
    let base = job.options.retry_delay.saturating_mul(1 << (attempts - 1).min(16)).min(MAX_BACKOFF);
    // Spread out, so that segments do not all come back at the same instant.
    let delay = after.unwrap_or_default().max(base.mul_f64(0.75 + fastrand::f64() * 0.5));
    tokio::select! {
        () = stop.cancelled() => Err(Failure::Cancelled),
        () = sleep(delay) => Ok(()),
    }
}

async fn transfer(job: &Arc<Job>, plan: &Arc<Plan>, mut first: Option<Response>) -> Outcome<()> {
    // Stops the other segments when one fails, without cancelling the job itself.
    let stop = job.cancel.child_token();
    let mut workers = JoinSet::new();
    for segment in plan.segments() {
        if !segment.is_complete() {
            let first = first.take();
            workers.spawn(run_segment(job.clone(), plan.clone(), segment, first, stop.clone()));
        }
    }

    let mut saved = Vec::new();
    let mut ticks = interval(job.options.checkpoint_interval);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ticks.tick().await;
    let mut result = reinforce(job, plan, &mut workers, &stop).await;
    if result.is_err() {
        stop.cancel();
    }
    loop {
        let mut outcome = tokio::select! {
            finished = workers.join_next() => match finished {
                None => break,
                Some(Ok(outcome)) => outcome,
                Some(Err(error)) => {
                    Err(EngineError::new(ErrorKind::Internal, error.to_string()).into())
                }
            },
            _ = ticks.tick() => checkpoint(job, plan, &mut saved).await,
        };
        if outcome.is_ok() && result.is_ok() && !stop.is_cancelled() {
            outcome = reinforce(job, plan, &mut workers, &stop).await;
        }
        if let Err(failure) = outcome {
            // An expired link lets nobody in any more, but it does not end what is running.
            if !is_expired(&failure) {
                stop.cancel();
            }
            // The first real error explains the stop; the cancellations that follow do not.
            if !matches!(result, Err(Failure::Error(_))) {
                result = Err(failure);
            }
        }
    }
    let last = checkpoint(job, plan, &mut saved).await;
    if job.cancel.is_cancelled() && result.as_ref().is_err_and(is_expired) {
        // The user did not wait for the other connections.
        result = Err(Failure::Cancelled);
    }
    result.and(last)
}

fn is_expired(failure: &Failure) -> bool {
    matches!(failure, Failure::Error(error) if error.kind == ErrorKind::LinkExpired)
}

/// Puts idle connections to work on the segments that would otherwise finish last.
async fn reinforce(
    job: &Arc<Job>,
    plan: &Arc<Plan>,
    workers: &mut JoinSet<Outcome<()>>,
    stop: &CancellationToken,
) -> Outcome<()> {
    // More connections do not help against the user's own speed limit.
    if !plan.ranges || plan.validators.if_range().is_none() || job.limiter.is_holding_back() {
        return Ok(());
    }
    let min = job.options.min_segment_size;
    while workers.len() < job.options.max_segments.into() {
        let segments = plan.segments();
        let slowest = segments
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((i, s, s.reach().split_gain(s.start, min)?)))
            .max_by(|a, b| a.2.total_cmp(&b.2));
        let Some((shortened, segment, _)) = slowest else { break };
        let Some(half) = segment.split_off(min) else { break };

        let (task_job, added) = (job.clone(), segments.len());
        blocking(move || Ok(task_job.store.split_segment(task_job.id, shortened, added, &half)?))
            .await?;
        let half = Segment::new(&half);
        plan.segments.lock().unwrap_or_else(PoisonError::into_inner).push(half.clone());
        job.live.lock().unwrap_or_else(PoisonError::into_inner).push(half.clone());
        workers.spawn(run_segment(job.clone(), plan.clone(), half, None, stop.clone()));
    }
    Ok(())
}

/// Flushes the file, then records how far it is known to be safe. The order matters.
async fn checkpoint(job: &Arc<Job>, plan: &Arc<Plan>, saved: &mut Vec<u64>) -> Outcome<()> {
    let written: Vec<u64> = plan.segments().iter().map(|segment| segment.written()).collect();
    if *saved == written {
        return Ok(());
    }
    let (task_job, task_plan, progress) = (job.clone(), plan.clone(), written.clone());
    blocking(move || {
        task_plan.file.sync_data()?;
        task_job.store.save_progress(task_job.id, &progress)?;
        check_space(&task_plan, progress.iter().sum())
    })
    .await?;
    *saved = written;
    Ok(())
}

/// Stops while there is still some room, instead of filling the disk to the last byte
/// with a file that cannot be completed anyway.
fn check_space(plan: &Plan, written: u64) -> Outcome<()> {
    let (Some(total), Some(folder)) = (plan.total, plan.part.parent()) else { return Ok(()) };
    // Some file systems reserve the whole file at the start, others only what was written.
    let needed = (total - written).min(total.saturating_sub(disk::allocated(&plan.part)));
    if disk::free_space(folder).is_ok_and(|free| needed > free) {
        return Err(EngineError::new(ErrorKind::DiskFull, "the rest will not fit").into());
    }
    Ok(())
}

async fn run_segment(
    job: Arc<Job>,
    plan: Arc<Plan>,
    segment: Arc<Segment>,
    mut first: Option<Response>,
    stop: CancellationToken,
) -> Outcome<()> {
    let mut failures = 0;
    // Since this segment itself last moved. It decides how long to wait.
    let mut attempts = 0;
    let mut written = segment.written();
    let mut seen = plan.received.load(Ordering::Acquire);
    while !segment.is_complete() {
        let Err(mut interruption) = request(&job, &plan, &segment, first.take(), &stop).await
        else {
            continue;
        };
        // While any segment moves forward this one keeps trying: some servers simply allow
        // fewer connections. Without ranges every attempt starts over, so nothing is gained.
        let received = plan.received.load(Ordering::Acquire);
        if plan.ranges && received > seen {
            failures = 0;
        }
        seen = received;
        failures += 1;
        let now = segment.written();
        attempts = if now > written { 1 } else { attempts + 1 };
        written = now;
        if !plan.ranges
            && let Interruption::Retry { limit, .. } = &mut interruption
        {
            *limit = (*limit).min(NON_RESUMABLE_RETRIES);
        }
        wait_before_retry(&job, interruption, failures, attempts, &stop).await?;
    }
    Ok(())
}

async fn request(
    job: &Job,
    plan: &Arc<Plan>,
    segment: &Arc<Segment>,
    first: Option<Response>,
    stop: &CancellationToken,
) -> std::result::Result<(), Interruption> {
    if !plan.ranges {
        segment.written.store(0, Ordering::Release);
    }
    segment.begin_request();
    let written = segment.written();
    let mut overlap = Vec::new();
    let response = match first {
        Some(response) => response,
        None => {
            let request = if plan.ranges {
                if plan.validators.if_range().is_none() {
                    let len = written.min(OVERLAP);
                    let (plan, offset) = (plan.clone(), segment.start + written - len);
                    overlap = blocking(move || {
                        Ok(disk::read_exact_at(&plan.file, len as usize, offset)?)
                    })
                    .await
                    .map_err(fatal)?;
                }
                let from = segment.start + written - overlap.len() as u64;
                let if_range = plan.validators.if_range();
                http::get_range(&job.client, &plan.url, from, segment.end(), if_range)
            } else {
                http::get(&job.client, &plan.url)
            };
            let response = send(job, request, stop).await?;
            check(job, plan, segment.start + written - overlap.len() as u64, &response)?;
            response
        }
    };
    if !http::end_is_detectable(&response) {
        plan.length_verified.store(false, Ordering::Release);
    }
    receive(job, plan, segment, response, &overlap, stop).await?;

    if segment.end().is_none() {
        segment.ended.store(true, Ordering::Release);
    } else if !segment.is_complete() {
        return Err(Interruption::Retry {
            error: EngineError::new(ErrorKind::Network, "the connection closed early"),
            after: None,
            limit: job.options.max_retries,
        });
    }
    Ok(())
}

fn fatal(failure: Failure) -> Interruption {
    match failure {
        Failure::Cancelled => Interruption::Cancelled,
        Failure::Error(error) => Interruption::Fatal(error),
    }
}

/// Accepts a response only if its bytes certainly belong at `from` in this very file.
fn check(
    job: &Job,
    plan: &Plan,
    from: u64,
    response: &Response,
) -> std::result::Result<(), Interruption> {
    let changed = || {
        Interruption::Fatal(EngineError::new(
            ErrorKind::RemoteChanged,
            "the file on the server is a different one now",
        ))
    };
    let confused = |detail: &str| Interruption::Retry {
        error: EngineError::new(ErrorKind::Protocol, detail),
        after: None,
        limit: job.options.max_retries,
    };
    let headers = response.headers();
    let status = response.status();
    let different = plan.validators.contradicts(&Validators::from_headers(headers));

    match status {
        StatusCode::PARTIAL_CONTENT if plan.ranges => {
            let range = http::content_range(headers)
                .ok_or_else(|| confused("a partial answer without a valid position"))?;
            if different || range.total.is_some_and(|total| Some(total) != plan.total) {
                return Err(changed());
            }
            if range.start != from {
                return Err(confused("the server sent a different part of the file"));
            }
            Ok(())
        }
        StatusCode::OK if plan.ranges => Err(if different {
            changed()
        } else {
            // A login page or a server that ignored the range this once.
            confused("the server did not continue where it was asked to")
        }),
        StatusCode::OK => {
            if different || http::content_length(response) != plan.total {
                return Err(changed());
            }
            Ok(())
        }
        StatusCode::RANGE_NOT_SATISFIABLE => Err(changed()),
        _ => Err(match job.login.explain(response, http::refusal(status)) {
            Refusal::Temporary(error) => Interruption::Retry {
                error,
                after: http::retry_after(headers),
                limit: job.options.max_retries,
            },
            // The link worked when the download began.
            Refusal::Forbidden(error) => Interruption::Retry {
                error: EngineError::new(ErrorKind::LinkExpired, error.detail),
                after: None,
                limit: FORBIDDEN_RETRIES.min(job.options.max_retries),
            },
            Refusal::Permanent(error) => Interruption::Fatal(error),
        }),
    }
}

async fn receive(
    job: &Job,
    plan: &Arc<Plan>,
    segment: &Arc<Segment>,
    mut response: Response,
    overlap: &[u8],
    stop: &CancellationToken,
) -> std::result::Result<(), Interruption> {
    let retry = |error| Interruption::Retry { error, after: None, limit: job.options.max_retries };
    let mut compared = 0;
    let mut buffer = Vec::with_capacity(WRITE_BUFFER);
    let mut buffered_since = Instant::now();
    let slow = job.options.stall_timeout.as_secs_f64() * MIN_SPEED as f64;
    // Only the time spent waiting for the server counts, not the pauses of the speed limit.
    let (mut waited, mut arrived) = (Duration::ZERO, 0);
    let mut rest: Option<Instant> = None;
    let result = loop {
        // Where nothing can be continued, even a crawling connection is better than a new one.
        if plan.ranges && waited >= job.options.stall_timeout {
            if (arrived as f64) < slow {
                break Err(retry(EngineError::new(ErrorKind::Network, "almost no data arrived")));
            }
            let speed = speed(arrived, waited);
            let best = plan.best.fetch_max(speed, Ordering::Relaxed);
            if speed.saturating_mul(MUCH_SLOWER) < best
                && rest.is_none_or(|until| Instant::now() >= until)
                && !job.limiter.is_holding_back()
            {
                buffer = write(plan, segment, buffer).await?;
                if let Some(better) = replacement(job, plan, segment, stop).await {
                    response = better;
                    segment.begin_request();
                }
                rest = Some(Instant::now() + job.options.stall_timeout * REPLACEMENT_REST);
            }
            (waited, arrived) = (Duration::ZERO, 0);
        }
        let asked = Instant::now();
        let next = tokio::select! {
            biased;
            () = stop.cancelled() => break Err(Interruption::Cancelled),
            next = timeout(job.options.stall_timeout, response.chunk()) => next,
        };
        let mut chunk = match next {
            Ok(Ok(Some(chunk))) => chunk,
            Ok(Ok(None)) => break Ok(()),
            Ok(Err(error)) => break Err(retry(EngineError::network(error))),
            Err(_) => {
                break Err(retry(EngineError::new(ErrorKind::Network, "no data was arriving")));
            }
        };
        waited += asked.elapsed();
        arrived += chunk.len();
        let pause = job.limiter.arrived(chunk.len());
        if compared < overlap.len() {
            let n = chunk.len().min(overlap.len() - compared);
            if chunk[..n] != overlap[compared..compared + n] {
                break Err(Interruption::Fatal(EngineError::new(
                    ErrorKind::RemoteChanged,
                    "the server's data no longer matches the part already downloaded",
                )));
            }
            compared += n;
            chunk = chunk.slice(n..);
        }
        let (accepted, filled) = segment.claim(chunk.len());
        chunk.truncate(accepted);
        plan.received.fetch_add(chunk.len() as u64, Ordering::AcqRel);
        if buffer.is_empty() {
            buffered_since = Instant::now();
        }
        buffer.extend_from_slice(&chunk);
        if filled || buffer.len() >= WRITE_BUFFER || buffered_since.elapsed() >= MAX_BUFFER_AGE {
            buffer = write(plan, segment, buffer).await?;
        }
        // Also after the last piece, or many small files would ignore the limit.
        if !pause.is_zero() {
            tokio::select! {
                () = stop.cancelled() => break Err(Interruption::Cancelled),
                () = sleep(pause) => {}
            }
        }
        if filled {
            break Ok(());
        }
    };
    // A fast connection may be done long before the others are judged.
    if waited >= job.options.stall_timeout / 20 {
        plan.best.fetch_max(speed(arrived, waited), Ordering::Relaxed);
    }
    if !buffer.is_empty() {
        write(plan, segment, buffer).await?;
    }
    result
}

/// In bytes per second.
fn speed(bytes: usize, time: Duration) -> u64 {
    (bytes as f64 / time.as_secs_f64()) as u64
}

/// A new connection for what is left of the segment. The old one is only given up once the new
/// one has been accepted: the link may have expired since the download began.
async fn replacement(
    job: &Job,
    plan: &Plan,
    segment: &Segment,
    stop: &CancellationToken,
) -> Option<Response> {
    let same_file = plan.validators.if_range()?;
    let from = segment.start + segment.written();
    let request = http::get_range(&job.client, &plan.url, from, segment.end(), Some(same_file));
    let response = timeout(REPLACEMENT_PATIENCE, send(job, request, stop)).await.ok()?.ok()?;
    check(job, plan, from, &response).ok()?;
    Some(response)
}

async fn write(
    plan: &Arc<Plan>,
    segment: &Arc<Segment>,
    buffer: Vec<u8>,
) -> std::result::Result<Vec<u8>, Interruption> {
    let (plan, segment) = (plan.clone(), segment.clone());
    blocking(move || {
        let mut buffer = buffer;
        disk::write_all_at(&plan.file, &buffer, segment.start + segment.written())?;
        segment.written.fetch_add(buffer.len() as u64, Ordering::AcqRel);
        buffer.clear();
        Ok(buffer)
    })
    .await
    .map_err(fatal)
}

fn finalize(job: &Job, plan: Plan, record: &Record) -> Outcome<()> {
    let total = match plan.total {
        Some(total) => total,
        None => {
            let total = plan.segments().iter().map(|segment| segment.written()).sum();
            plan.file.set_len(total)?;
            total
        }
    };
    plan.file.sync_all()?;
    job.store.begin_finalizing(job.id, total, plan.length_verified.load(Ordering::Acquire))?;

    if let Some(difference) = mismatch(&plan.file, record, job)? {
        return Err(EngineError::new(ErrorKind::HashMismatch, difference).into());
    }
    let Plan { file, part, url, .. } = plan;
    drop(file);
    // Only NTFS and ReFS can store the mark. A USB stick without it is still a valid target.
    let _ = disk::mark_from_internet(&part, &url);

    let file_name = job
        .store
        .load(job.id)?
        .file_name
        .ok_or_else(|| EngineError::new(ErrorKind::Internal, "the download has no name"))?;
    let _naming = job.naming.lock().unwrap_or_else(PoisonError::into_inner);
    for attempt in 0.. {
        let target = record.directory.join(name::numbered(&file_name, attempt));
        if target.exists() {
            continue;
        }
        job.store.set_final(job.id, path_text(&target)?)?;
        match disk::move_new(&part, &target) {
            Ok(()) => break,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    job.store.set_status(job.id, crate::Status::Completed, None)?;
    Ok(())
}

fn hash(mut hasher: impl Digest, file: &File, job: &Job) -> Outcome<String> {
    let len = file.metadata()?.len();
    let mut offset = 0;
    while offset < len {
        if job.cancel.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        job.checked.store(offset, Ordering::Relaxed);
        let block = disk::read_exact_at(file, (len - offset).min(1 << 20) as usize, offset)?;
        hasher.update(&block);
        offset += block.len() as u64;
    }
    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

fn parse_url(url: &str) -> Outcome<Url> {
    Url::parse(url)
        .map_err(|error| EngineError::new(ErrorKind::InvalidInput, error.to_string()).into())
}

pub(crate) fn path_text(path: &Path) -> std::result::Result<&str, EngineError> {
    path.to_str().ok_or_else(|| {
        EngineError::new(ErrorKind::InvalidInput, "the path contains invalid characters")
    })
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Outcome<T> + Send + 'static,
) -> Outcome<T> {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result,
        Err(error) => Err(EngineError::new(ErrorKind::Internal, error.to_string()).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(total: u64, max_segments: u16, etag: Option<&str>) -> Vec<SegmentInfo> {
        let options = Options { max_segments, min_segment_size: 10, ..Options::default() };
        let validators = Validators { etag: etag.map(Into::into), last_modified: None };
        split(Some(total), true, &validators, &options)
    }

    #[test]
    fn segments_cover_the_file_exactly() {
        for total in [0, 1, 9, 10, 11, 79, 80, 81, 1_000_003, 6 << 30] {
            let segments = layout(total, 8, Some("\"a\""));
            assert!(segments.len() <= 8);
            let mut position = 0;
            for segment in &segments {
                assert_eq!(segment.start, position);
                position = segment.end.unwrap();
            }
            assert_eq!(position, total);
        }
    }

    #[test]
    fn unverifiable_files_are_not_split() {
        assert_eq!(layout(1000, 8, Some("\"a\"")).len(), 8);
        assert_eq!(layout(1000, 8, Some("W/\"a\"")).len(), 1);
        assert_eq!(layout(1000, 8, None).len(), 1);
    }
}
