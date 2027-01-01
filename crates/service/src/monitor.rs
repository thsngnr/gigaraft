// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Looks at the downloads a few times per second, for all connections together.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dm_engine::{DownloadId, Engine, Status, local_minute};
use serde_json::Value;
use tokio::sync::{Notify, watch};
use tokio::time::Instant;

use crate::ending::{Ending, Watch};
use crate::entry::{Entry, entries, is_busy};
use crate::front::Front;

const REFRESH: Duration = Duration::from_millis(300);
/// The speed is an average over this time.
const WINDOW: Duration = Duration::from_secs(4);
/// How long the service stays when there is nothing to do and nobody connected.
const LINGER: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct State {
    pub downloads: Vec<(DownloadId, Value)>,
    pub ending: Ending,
    /// The user has stopped everything from the icon, so the window goes as well.
    pub leaves: bool,
}

pub type Snapshot = Arc<State>;

pub struct Monitor {
    latest: watch::Sender<Option<Snapshot>>,
    clients: AtomicUsize,
    /// Files are being compared, copied or added, which no download shows.
    works: AtomicUsize,
    ending: Mutex<Ending>,
    notify: AtomicBool,
    leaves: AtomicBool,
    /// Somebody has just closed the window, so they know what it showed.
    seen: AtomicBool,
    /// Files that were paused from the icon and can be continued there.
    held: Mutex<Vec<DownloadId>>,
    hurry: Notify,
    quit: Notify,
}

pub struct Work<'a>(&'a Monitor);

impl Drop for Work<'_> {
    fn drop(&mut self) {
        self.0.works.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Monitor {
    pub fn new() -> Self {
        Self {
            latest: watch::Sender::new(None),
            clients: AtomicUsize::new(0),
            works: AtomicUsize::new(0),
            ending: Mutex::default(),
            notify: AtomicBool::new(true),
            leaves: AtomicBool::new(false),
            seen: AtomicBool::new(false),
            held: Mutex::default(),
            hurry: Notify::new(),
            quit: Notify::new(),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<Option<Snapshot>> {
        self.latest.subscribe()
    }

    /// Counts as a client until the result is dropped.
    pub fn attend(&self) -> Attendance<'_> {
        self.clients.fetch_add(1, Ordering::Relaxed);
        self.look_now();
        Attendance(self)
    }

    /// The computer stays on until the result is dropped.
    pub fn work(&self) -> Work<'_> {
        self.works.fetch_add(1, Ordering::Relaxed);
        Work(self)
    }

    /// Shows the effect of a command without waiting for the next round.
    pub fn look_now(&self) {
        self.hurry.notify_one();
    }

    pub fn turn_off(&self, wanted: bool) {
        let mut ending = self.ending();
        match (wanted, *ending) {
            (true, Ending::Soon(_)) => {}
            (true, _) => *ending = Ending::TurnOff,
            (false, _) => *ending = Ending::StayOn,
        }
    }

    /// Something new is about to be added, which can take a while.
    pub fn postpone(&self) {
        let mut ending = self.ending();
        if matches!(*ending, Ending::Soon(_)) {
            *ending = Ending::TurnOff;
        }
    }

    pub fn set_notify(&self, wanted: bool) {
        self.notify.store(wanted, Ordering::Relaxed);
    }

    pub fn leave(&self) {
        self.leaves.store(true, Ordering::Relaxed);
        self.look_now();
    }

    pub fn held(&self) -> MutexGuard<'_, Vec<DownloadId>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ending(&self) -> MutexGuard<'_, Ending> {
        self.ending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn quit(&self) {
        self.quit.notify_one();
    }

    /// Returns when the service should end. `kept` is what interrupted downloads began with.
    pub async fn run(
        &self,
        engine: Option<&Engine>,
        mut kept: HashMap<DownloadId, u64>,
        mut front: Option<Front>,
    ) {
        let mut speeds = Speeds::default();
        let mut needed = Instant::now();
        let mut watch = Watch::new();
        loop {
            // A list that cannot be read now may be readable in the next round.
            let list = engine.and_then(|engine| engine.list().ok());
            let busy = list.iter().flatten().any(|info| is_busy(info.status));
            let ends = matches!(*self.ending(), Ending::Soon(_));
            let unread = front.as_ref().is_some_and(Front::has_news) || !self.held().is_empty();
            // A list that cannot be read now does not mean that there is nothing to do.
            let unknown = engine.is_some() && list.is_none();
            if busy || ends || unread || unknown || self.clients.load(Ordering::Relaxed) > 0 {
                needed = Instant::now();
            } else if needed.elapsed() >= LINGER {
                return;
            }
            if let Some(list) = list {
                let entries = entries(&list);
                let starts_at = engine.and_then(|engine| engine.rules().opens_at(local_minute()));
                // A download that began again has kept nothing.
                kept.retain(|id, kept| {
                    entries.iter().any(|entry| entry.id == *id && entry.downloaded() >= *kept)
                });
                let describe = |entry: &Entry| {
                    (
                        entry.id,
                        entry.describe(speeds.of(entry), kept.get(&entry.id).copied(), starts_at),
                    )
                };
                let downloads = entries.iter().map(describe).collect();
                let ending = {
                    let mut ending = self.ending();
                    let files = list.iter().map(|info| (info.id, info.status));
                    *ending = watch.next(*ending, files, |turn_off| {
                        self.works.load(Ordering::Relaxed) == 0
                            && engine.is_some_and(|engine| engine.if_idle(turn_off))
                    });
                    *ending
                };
                self.held().retain(|id| {
                    list.iter().any(|info| info.id == *id && info.status == Status::Paused)
                });
                if let Some(front) = &mut front {
                    let speed = entries.iter().map(|entry| speeds.last(entry)).sum();
                    let notify = self.notify.load(Ordering::Relaxed);
                    let seen = self.seen.swap(false, Ordering::Relaxed);
                    front.update(&entries, speed, ending, notify, seen, &mut self.held());
                }
                let leaves = self.leaves.load(Ordering::Relaxed);
                let snapshot = Arc::new(State { downloads, ending, leaves });
                self.latest.send_replace(Some(snapshot));
            }
            tokio::select! {
                () = tokio::time::sleep(REFRESH) => {}
                () = self.hurry.notified() => {}
                () = self.quit.notified() => return,
            }
        }
    }
}

pub struct Attendance<'a>(&'a Monitor);

impl Drop for Attendance<'_> {
    fn drop(&mut self) {
        if self.0.clients.fetch_sub(1, Ordering::Relaxed) == 1 {
            self.0.seen.store(true, Ordering::Relaxed);
        }
    }
}

#[derive(Default)]
struct Speeds(HashMap<DownloadId, VecDeque<(Instant, u64)>>, HashMap<DownloadId, u64>);

impl Speeds {
    /// Bytes per second.
    fn of(&mut self, entry: &Entry) -> u64 {
        if entry.status() != Status::Downloading {
            self.0.remove(&entry.id);
            self.1.remove(&entry.id);
            return 0;
        }
        let downloaded = entry.downloaded();
        let now = Instant::now();
        let samples = self.0.entry(entry.id).or_default();
        // A restarted download begins at zero again.
        if samples.back().is_some_and(|(_, before)| *before > downloaded) {
            samples.clear();
        }
        samples.push_back((now, downloaded));
        while samples.len() > 2 && now - samples[1].0 >= WINDOW {
            samples.pop_front();
        }
        let (since, before) = samples[0];
        let seconds = (now - since).as_secs_f64();
        let speed = if seconds < 0.2 { 0 } else { ((downloaded - before) as f64 / seconds) as u64 };
        self.1.insert(entry.id, speed);
        speed
    }

    /// What `of` has found out in this round.
    fn last(&self, entry: &Entry) -> u64 {
        self.1.get(&entry.id).copied().unwrap_or_default()
    }
}
