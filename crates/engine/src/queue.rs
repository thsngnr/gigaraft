// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Decides which downloads run now. The list itself lives in memory; the recorded status
//! `Waiting` is enough to rebuild it after a restart.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::error::{EngineError, ErrorKind, Result};
use crate::power::KeepAwake;
use crate::rules::{Rules, local_minute};
use crate::transfer::{self, Failure, Job};
use crate::{DownloadId, Engine, Status};

const TICK: Duration = Duration::from_millis(500);
/// A file that the server itself cannot deliver is given up after this many rounds.
const SERVER_ROUNDS: u32 = 3;

pub(crate) struct Running {
    pub job: Arc<Job>,
    pub finished: watch::Receiver<bool>,
    after_cancel: AfterCancel,
    /// Started by the queue rather than directly by the user.
    queued: bool,
    /// When the speed was last looked at, and how much had arrived by then.
    measured: (Instant, u64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AfterCancel {
    Pause,
    /// The program is closing: the download then counts as interrupted, not paused.
    Close,
    /// The hours are over; it stays first in line.
    WaitInFront,
    /// It was too slow; the others go first.
    WaitBehind,
}

pub(crate) struct Waiting {
    pub id: DownloadId,
    earliest: Instant,
}

#[derive(Default)]
pub(crate) struct Active {
    pub running: HashMap<DownloadId, Running>,
    pub waiting: VecDeque<Waiting>,
    pub rules: Rules,
    server_rounds: HashMap<DownloadId, u32>,
    /// Had their turn at being slow; they may finish next time.
    yielded: HashSet<DownloadId>,
    /// The user did not want to wait for these. They may run outside of the hours.
    urgent: HashSet<DownloadId>,
    awake: Option<KeepAwake>,
    ticking: bool,
    closed: bool,
}

impl Active {
    pub fn is_busy(&self, id: DownloadId) -> bool {
        self.running.contains_key(&id) || self.waiting.iter().any(|waiting| waiting.id == id)
    }

    pub fn is_hurried(&self, id: DownloadId) -> bool {
        self.urgent.contains(&id)
    }

    fn stop(&mut self, id: DownloadId, then: AfterCancel) {
        if let Some(running) = self.running.get_mut(&id) {
            running.after_cancel = then;
            running.job.cancel.cancel();
        }
    }
}

fn arrived(job: &Job) -> u64 {
    let segments = job.live.lock().unwrap_or_else(PoisonError::into_inner);
    segments.iter().map(|segment| segment.written()).sum()
}

impl Engine {
    /// Starts or continues a download right away, whatever the queue and the hours say.
    /// Does nothing if it is running or completed.
    pub fn start(&self, id: DownloadId) -> Result<()> {
        let mut active = self.active();
        if active.running.contains_key(&id)
            || self.inner.store.load(id)?.status == Status::Completed
        {
            return Ok(());
        }
        active.waiting.retain(|waiting| waiting.id != id);
        self.begin(&mut active, id, false)
    }

    /// Like `enqueue`, but ahead of all others and whatever the hours say. Many at once still
    /// keep to the number of downloads that may run at the same time.
    pub fn hurry(&self, id: DownloadId) -> Result<()> {
        let mut active = self.active();
        if self.inner.store.load(id)?.status == Status::Completed {
            return Ok(());
        }
        if !active.running.contains_key(&id) {
            self.inner.store.set_status(id, Status::Waiting, None)?;
            self.unsaved().remove(&id);
            active.server_rounds.remove(&id);
            active.waiting.retain(|waiting| waiting.id != id);
            let ahead = active.waiting.iter().filter(|w| active.urgent.contains(&w.id)).count();
            active.waiting.insert(ahead, Waiting { id, earliest: Instant::now() });
        }
        active.urgent.insert(id);
        self.pump(&mut active);
        self.changed();
        Ok(())
    }

    /// Puts a download at the end of the queue. While it is there, lost connections are not
    /// a failure: it keeps trying for as long as it takes.
    pub fn enqueue(&self, id: DownloadId) -> Result<()> {
        let mut active = self.active();
        if active.is_busy(id) || self.inner.store.load(id)?.status == Status::Completed {
            return Ok(());
        }
        self.inner.store.set_status(id, Status::Waiting, None)?;
        self.unsaved().remove(&id);
        active.server_rounds.remove(&id);
        active.yielded.remove(&id);
        active.waiting.push_back(Waiting { id, earliest: Instant::now() });
        self.pump(&mut active);
        self.changed();
        Ok(())
    }

    /// Queues everything that was running or waiting when the program or the computer stopped.
    pub fn resume_interrupted(&self) -> Result<Vec<DownloadId>> {
        let mut resumed = Vec::new();
        for record in self.inner.store.load_all()? {
            let interrupted =
                matches!(record.status, Status::Downloading | Status::Finalizing | Status::Waiting);
            if interrupted && !self.active().is_busy(record.id) {
                self.enqueue(record.id)?;
                resumed.push(record.id);
            }
        }
        Ok(resumed)
    }

    pub fn rules(&self) -> Rules {
        self.active().rules.clone()
    }

    /// Takes effect immediately, also for downloads that are already running.
    pub fn set_rules(&self, rules: Rules) {
        self.active().rules = rules;
        self.tick();
    }

    pub(crate) fn cancel_or_unqueue(&self, id: DownloadId) -> Result<()> {
        let mut active = self.active();
        if active.running.contains_key(&id) {
            active.stop(id, AfterCancel::Pause);
        } else if let Some(at) = active.waiting.iter().position(|waiting| waiting.id == id) {
            self.inner.store.set_status(id, Status::Paused, None)?;
            active.waiting.remove(at);
            active.urgent.remove(&id);
            self.changed();
        }
        Ok(())
    }

    /// Cancels everything and starts nothing new.
    pub(crate) fn close(&self) -> Vec<watch::Receiver<bool>> {
        let mut active = self.active();
        active.closed = true;
        active.waiting.clear();
        active.awake = None;
        let ids: Vec<_> = active.running.keys().copied().collect();
        for id in ids {
            active.stop(id, AfterCancel::Close);
        }
        self.changed();
        active.running.values().map(|running| running.finished.clone()).collect()
    }

    fn begin(&self, active: &mut Active, id: DownloadId, queued: bool) -> Result<()> {
        self.inner.store.set_status(id, Status::Downloading, None)?;
        self.unsaved().remove(&id);
        let job = Arc::new(Job {
            id,
            client: self.inner.client.clone(),
            login: self.inner.login.clone(),
            signed: AtomicBool::new(false),
            options: self.inner.options.clone(),
            store: self.inner.store.clone(),
            cancel: CancellationToken::new(),
            limiter: self.inner.limiter.clone(),
            naming: self.inner.naming.clone(),
            live: std::sync::Mutex::default(),
            checked: Default::default(),
        });
        let (done, finished) = watch::channel(false);
        active.running.insert(
            id,
            Running {
                job: job.clone(),
                finished,
                after_cancel: AfterCancel::Pause,
                queued,
                measured: (Instant::now(), 0),
            },
        );
        self.keep_ticking(active);

        let engine = self.clone();
        tokio::spawn(async move {
            // Its own task, so that even a panic ends in a recorded failure.
            let result = tokio::spawn(async move { transfer::run(&job).await }).await;
            let result = result.unwrap_or_else(|error| {
                Err(EngineError::new(ErrorKind::Internal, error.to_string()).into())
            });
            engine.end(id, result);
            let _ = done.send(true);
        });
        Ok(())
    }

    pub(crate) fn end(&self, id: DownloadId, result: std::result::Result<(), Failure>) {
        let store = &self.inner.store;
        let mut active = self.active();
        let Some(running) = active.running.remove(&id) else { return };
        // A lost connection must not outweigh a pause that was requested at the same moment.
        let result = match result {
            Err(Failure::Error(error))
                if running.job.cancel.is_cancelled()
                    && matches!(error.kind, ErrorKind::Network | ErrorKind::Server) =>
            {
                Err(Failure::Cancelled)
            }
            result => result,
        };
        let wait = |active: &mut Active, error: Option<&EngineError>, delay, in_front| {
            let waiting = Waiting { id, earliest: Instant::now() + delay };
            if in_front {
                active.waiting.push_front(waiting);
            } else {
                active.waiting.push_back(waiting);
            }
            store.set_status(id, Status::Waiting, error).err()
        };
        // What cannot be saved is shown from memory, and picked up as interrupted next time.
        let unsaved = match result {
            Ok(()) => None,
            Err(Failure::Cancelled) => match running.after_cancel {
                AfterCancel::Close => None,
                AfterCancel::Pause => store.set_status(id, Status::Paused, None).err(),
                _ if active.closed => None,
                AfterCancel::WaitInFront => wait(&mut active, None, Duration::ZERO, true),
                AfterCancel::WaitBehind => wait(&mut active, None, Duration::ZERO, false),
            },
            Err(Failure::Error(error)) => {
                let again = running.queued
                    && !active.closed
                    && self.worth_waiting(&mut active, id, error.kind);
                let failed = if again {
                    wait(&mut active, Some(&error), self.inner.options.requeue_delay, false)
                } else {
                    store.set_status(id, Status::Failed, Some(&error)).err()
                };
                failed.map(|_| error)
            }
        };
        if let Some(error) = unsaved {
            active.waiting.retain(|waiting| waiting.id != id);
            self.unsaved().insert(id, error);
        }
        if !active.waiting.iter().any(|waiting| waiting.id == id) {
            active.urgent.remove(&id);
        }
        self.pump(&mut active);
        drop(active);
        self.changed();
    }

    fn worth_waiting(&self, active: &mut Active, id: DownloadId, kind: ErrorKind) -> bool {
        match kind {
            ErrorKind::Network => true,
            ErrorKind::Server => {
                let rounds = active.server_rounds.entry(id).or_default();
                *rounds += 1;
                *rounds < SERVER_ROUNDS
            }
            _ => false,
        }
    }

    /// Fills free places with whatever is first in line.
    fn pump(&self, active: &mut Active) {
        let (open, rate) = active.rules.at(local_minute());
        self.inner.limiter.set(rate);
        let places = active.rules.max_active.max(1);
        self.make_room(active, places);
        while !active.closed {
            let now = Instant::now();
            let hurried = active.running.keys().filter(|id| active.urgent.contains(id)).count();
            let leaving = active.running.values().any(|r| r.job.cancel.is_cancelled());
            let free = active.running.len() < places;
            // If none of the others can give way, one that is urgent does not wait for them.
            let urgent_may = hurried < places && (free || !leaving);
            let due = |waiting: &Waiting, urgent| {
                waiting.earliest <= now && active.urgent.contains(&waiting.id) == urgent
            };
            let first = |urgent| active.waiting.iter().position(|w| due(w, urgent));
            let next = first(true)
                .filter(|_| urgent_may)
                .or_else(|| first(false).filter(|_| open && free));
            let Some(next) = next else { break };
            let Some(Waiting { id, .. }) = active.waiting.remove(next) else { break };
            if let Err(error) = self.begin(active, id, true) {
                self.unsaved().insert(id, error);
                self.changed();
            }
        }
        // Also while waiting: a sleeping computer would miss the hour at which it may start.
        let busy = !active.running.is_empty() || !active.waiting.is_empty();
        if !(busy && active.rules.keep_awake && !active.closed) {
            active.awake = None;
        } else if active.awake.is_none() {
            active.awake = KeepAwake::new();
        }
        self.keep_ticking(active);
    }

    /// Stops the newest ones if the limit was lowered or something urgent needs a place.
    fn make_room(&self, active: &mut Active, places: usize) {
        let now = Instant::now();
        let urgent = active
            .waiting
            .iter()
            .filter(|w| w.earliest <= now && active.urgent.contains(&w.id))
            .count()
            .min(places);
        let staying = active.running.values().filter(|r| !r.job.cancel.is_cancelled()).count();
        let excess = (staying + urgent).saturating_sub(places);
        if excess == 0 || active.closed {
            return;
        }
        let others = active.running.iter().filter(|(id, r)| {
            r.queued && !r.job.cancel.is_cancelled() && !active.urgent.contains(id)
        });
        let mut others: Vec<_> = others.map(|(id, _)| *id).collect();
        others.sort_unstable_by(|a, b| b.cmp(a));
        others.retain(|id| self.can_give_way(active, *id));
        for id in others.into_iter().take(excess) {
            active.stop(id, AfterCancel::WaitInFront);
        }
    }

    /// False if stopping would throw away what has already arrived, or if everything is there
    /// and only the check is left.
    fn can_give_way(&self, active: &Active, id: DownloadId) -> bool {
        let has_data = active.running.get(&id).is_some_and(|r| arrived(&r.job) > 0);
        self.inner
            .store
            .load(id)
            .is_ok_and(|record| record.status != Status::Finalizing && (record.ranges || !has_data))
    }

    /// Runs `act` only if nothing is running or waiting. Nothing can begin meanwhile.
    pub fn if_idle(&self, act: impl FnOnce()) -> bool {
        let active = self.active();
        let idle = active.running.is_empty() && active.waiting.is_empty();
        if idle {
            act();
        }
        idle
    }

    /// Everything that depends on the time: hours, delays and slow downloads.
    fn tick(&self) {
        let mut active = self.active();
        let (open, rate) = active.rules.at(local_minute());
        let queued = |active: &Active| -> Vec<DownloadId> {
            let own = active.running.iter().filter(|(id, r)| {
                r.queued && !r.job.cancel.is_cancelled() && !active.urgent.contains(id)
            });
            own.map(|(id, _)| *id).collect()
        };
        if !open {
            for id in queued(&active) {
                if self.can_give_way(&active, id) {
                    active.stop(id, AfterCancel::WaitInFront);
                }
            }
        } else if let Some(min) = active.rules.yield_below
            // With a low speed limit everything is slow, and changing places would not help.
            && rate.is_none_or(|rate| rate / active.running.len().max(1) as u64 > min)
        {
            let mut others = active
                .waiting
                .iter()
                .filter(|w| w.earliest <= Instant::now() && !active.yielded.contains(&w.id))
                .count();
            for id in queued(&active) {
                if others > 0 && self.is_too_slow(&mut active, id, min) {
                    active.yielded.insert(id);
                    active.stop(id, AfterCancel::WaitBehind);
                    others -= 1;
                }
            }
        }
        self.pump(&mut active);
    }

    fn is_too_slow(&self, active: &mut Active, id: DownloadId, min: u64) -> bool {
        let Some(running) = active.running.get_mut(&id) else { return false };
        let (since, before) = running.measured;
        let seconds = since.elapsed();
        if seconds < self.inner.options.slow_after {
            return false;
        }
        let now = arrived(&running.job);
        running.measured = (Instant::now(), now);
        // The first look only learns where a continued download began.
        let speed = now.saturating_sub(before) as f64 / seconds.as_secs_f64();
        if speed >= min as f64 || active.yielded.contains(&id) {
            return false;
        }
        // Without ranges a pause would throw away what has already arrived.
        now == 0 || self.inner.store.load(id).is_ok_and(|record| record.ranges)
    }

    fn keep_ticking(&self, active: &mut Active) {
        if active.ticking || active.closed {
            return;
        }
        active.ticking = true;
        // Weak, so that this task does not keep a forgotten engine alive.
        let inner = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(TICK).await;
                let Some(inner) = inner.upgrade() else { break };
                let engine = Engine { inner };
                engine.tick();
                let mut active = engine.active();
                if active.closed || (active.running.is_empty() && active.waiting.is_empty()) {
                    active.ticking = false;
                    break;
                }
            }
        });
    }
}
