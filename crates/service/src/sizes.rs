// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! How large models are and whether they fit, for many repositories at once.
//!
//! The search of the site does not tell the sizes, so each repository needs a request of its own.
//! The site allows about 500 of them in five minutes, and looking at a model needs some too.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dm_huggingface::{Checksum, Choice, Kind, RepoError, RepoFile, is_chat};
use serde_json::{Map, Value, json};
use tokio::sync::Semaphore;
use tokio::time::Instant;

use crate::machine::{Fit, Machine};
use crate::repository::sites;

const AT_ONCE: usize = 8;
const WINDOW: Duration = Duration::from_secs(5 * 60);
const PER_WINDOW: usize = 250;
/// ModelScope needs two questions for one repository.
const COST: [usize; 2] = [1, 2];
/// Seconds.
const FRESH: u64 = 24 * 60 * 60;

/// When it was read, in seconds since 1970, and what it was.
type Known = HashMap<String, (u64, Value)>;

pub struct Sizes {
    /// Kept there, because the service ends with the window and the site counts every request.
    place: PathBuf,
    known: Mutex<Known>,
    /// How much each site has been asked.
    quotas: [Quota; 2],
    places: Semaphore,
    is_changed: AtomicBool,
    saving: Mutex<()>,
}

#[derive(Default)]
struct Quota {
    asked: Mutex<VecDeque<Instant>>,
    /// The site has told us to leave it alone until then.
    pause: Mutex<Option<Instant>>,
}

enum Answer {
    Known(Value),
    /// It may work later.
    Failed,
    /// Not asked, to stay below the limit of the site.
    Later(Duration),
}

impl Sizes {
    pub fn open(folder: &Path) -> Arc<Self> {
        let place = folder.join("sizes.json");
        let read = || serde_json::from_slice(&std::fs::read(&place).ok()?).ok();
        // The verdicts are only right for the computer they were made for.
        let (machine, mut known): (Value, Known) = read().unwrap_or_default();
        known.retain(|_, (time, _)| machine == json!(Machine::this()) && is_fresh(*time));
        Self {
            place,
            known: known.into(),
            quotas: Default::default(),
            places: Semaphore::new(AT_ONCE),
            is_changed: AtomicBool::new(false),
            saving: Mutex::default(),
        }
        .into()
    }

    fn save(&self) {
        let _turn = lock(&self.saving);
        if !self.is_changed.swap(false, Ordering::Relaxed) {
            return;
        }
        let content = {
            let mut known = lock(&self.known);
            known.retain(|_, (time, _)| is_fresh(*time));
            json!([Machine::this(), *known]).to_string()
        };
        // Without the file the site is only asked again the next time.
        let draft = self.place.with_extension("draft");
        let _ = std::fs::write(&draft, content).and_then(|()| std::fs::rename(draft, &self.place));
    }

    /// What is not in `found` could not be read. `wait` is the time in seconds after which it is
    /// worth trying again, if the site has been asked too much.
    pub async fn get(self: &Arc<Self>, repos: Vec<String>) -> Value {
        let asked: Vec<_> = repos
            .into_iter()
            .map(|repo| {
                let (sizes, name) = (self.clone(), repo.clone());
                (name, tokio::spawn(async move { sizes.one(&repo).await }))
            })
            .collect();
        let (mut found, mut wait) = (Map::new(), None);
        for (repo, answer) in asked {
            match answer.await {
                Ok(Answer::Known(value)) => _ = found.insert(repo, value),
                Ok(Answer::Later(time)) => wait = wait.max(Some(time.as_secs() + 1)),
                Ok(Answer::Failed) | Err(_) => {}
            }
        }
        self.save();
        json!({ "found": found, "wait": wait, "machine": Machine::this() })
    }

    /// Asks for one more question to Hugging Face, if fewer than `most` were asked lately.
    /// Otherwise returns how long to wait.
    pub fn ask(&self, most: usize) -> Option<Duration> {
        let quota = &self.quotas[0];
        (!quota.may_ask(1, most)).then(|| quota.wait(most).max(Duration::from_secs(1)))
    }

    /// Hugging Face has said so.
    pub fn too_many(&self) {
        *lock(&self.quotas[0].pause) = Some(Instant::now() + WINDOW);
    }

    fn known(&self, repo: &str) -> Option<Value> {
        let known = lock(&self.known).get(repo).cloned();
        known.filter(|(time, _)| is_fresh(*time)).map(|(_, value)| value)
    }

    async fn one(&self, repo: &str) -> Answer {
        if let Some(value) = self.known(repo) {
            return Answer::Known(value);
        }
        let _place = self.places.acquire().await;
        // Somebody else may have asked in the meantime.
        if let Some(value) = self.known(repo) {
            return Answer::Known(value);
        }
        let site = usize::from(repo.starts_with("modelscope.cn/"));
        let quota = &self.quotas[site];
        if !quota.may_ask(COST[site], PER_WINDOW) {
            return Answer::Later(quota.wait(PER_WINDOW));
        }
        let value = match dm_huggingface::open(sites(), repo).await {
            Ok(repo) => describe(&repo.files, repo.is_chat(), Machine::this()),
            Err(RepoError::TooManyRequests) => {
                *lock(&quota.pause) = Some(Instant::now() + WINDOW);
                return Answer::Later(WINDOW);
            }
            // It will not get any better today.
            Err(RepoError::NotFoundOrPrivate | RepoError::InvalidLink) => json!({}),
            Err(_) => return Answer::Failed,
        };
        lock(&self.known).insert(repo.to_owned(), (now(), value.clone()));
        self.is_changed.store(true, Ordering::Relaxed);
        Answer::Known(value)
    }
}

impl Quota {
    /// Until the site may be asked again.
    fn wait(&self, most: usize) -> Duration {
        let now = Instant::now();
        let pause = lock(&self.pause).map(|until| until.saturating_duration_since(now));
        let asked = lock(&self.asked);
        // So many of the oldest ones have to become old enough.
        let full = (asked.len() + 1).checked_sub(most).and_then(|over| asked.get(over.max(1) - 1));
        let full = full.filter(|_| asked.len() >= most);
        let full = full.map(|first| (*first + WINDOW).saturating_duration_since(now));
        pause.max(full).unwrap_or_default()
    }

    fn may_ask(&self, cost: usize, most: usize) -> bool {
        let now = Instant::now();
        if lock(&self.pause).is_some_and(|until| now < until) {
            return false;
        }
        let mut asked = lock(&self.asked);
        while asked.front().is_some_and(|time| now.duration_since(*time) >= WINDOW) {
            asked.pop_front();
        }
        let may = asked.len() + cost <= most;
        if may {
            asked.extend(std::iter::repeat_n(now, cost));
        }
        may
    }
}

/// The same for an entry of our list, which brings the sizes of its files along.
pub fn measure(entry: &mut Value) {
    let Some(entry) = entry.as_object_mut() else { return };
    let size = entry.remove("size").filter(Value::is_u64);
    let files: Option<Vec<(String, u64)>> =
        entry.remove("files").and_then(|files| serde_json::from_value(files).ok());
    let measured = match files {
        Some(files) => {
            let files: Vec<_> = files
                .into_iter()
                .map(|(path, size)| RepoFile {
                    path,
                    size,
                    checksum: Checksum::GitBlob(String::new()),
                    url: String::new(),
                    folder: PathBuf::new(),
                    name: String::new(),
                })
                .collect();
            let is_chat = entry.get("task").and_then(Value::as_str).is_some_and(is_chat);
            describe(&files, is_chat, Machine::this())
        }
        None => match size {
            Some(size) => json!({ "size": size }),
            None => return,
        },
    };
    entry.insert("measured".into(), measured);
}

/// One choice stands for the model, so that the size and the verdict belong together.
fn describe(files: &[RepoFile], is_chat: bool, machine: &Machine) -> Value {
    let choices = dm_huggingface::choices(files);
    let (models, broken): (Vec<&Choice>, Vec<&Choice>) =
        choices.iter().filter(|choice| choice.kind == Kind::Model).partition(|c| c.complete);
    if broken.len() > models.len() {
        // The publisher splits them in a way of their own, so the sizes would be wrong.
        return json!({});
    }
    let sizes = || models.iter().map(|choice| choice.size);
    let (Some(smallest), Some(largest)) = (sizes().min(), sizes().max()) else {
        // Without choices all of it is needed. Next to nothing means that the model is not there.
        let all: u64 = files.iter().map(|file| file.size).sum();
        let is_whole = choices.is_empty() && all > 1_000_000;
        return if is_whole { json!({ "size": all }) } else { json!({}) };
    };
    let Some(typical) = dm_huggingface::typical(&choices).map(|at| &choices[at]) else {
        return json!({ "size": smallest, "largest": largest });
    };
    if !is_chat {
        return json!({ "size": typical.size, "label": typical.label });
    }
    let (choice, fit) = best(&models, typical, machine);
    json!({ "size": choice.size, "label": choice.label, "fit": fit })
}

/// The usual precision, or the best of the smaller ones if that one has no room. Below three bits
/// a model is not worth recommending.
fn best<'a>(models: &[&'a Choice], typical: &'a Choice, machine: &Machine) -> (&'a Choice, Fit) {
    let smaller = models.iter().copied().filter(|choice| {
        choice.model.eq_ignore_ascii_case(&typical.model)
            && choice.size < typical.size
            && choice.bits.is_some_and(|bits| (3..=4).contains(&bits))
    });
    std::iter::once(typical)
        .chain(smaller)
        .map(|choice| (choice, machine.fit(choice.size)))
        .min_by_key(|(choice, fit)| (*fit, std::cmp::Reverse(choice.size)))
        .expect("there is at least the typical one")
}

fn is_fresh(time: u64) -> bool {
    now().abs_diff(time) < FRESH
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_what_the_list_brings_along() {
        let measured = |mut entry: Value| {
            measure(&mut entry);
            entry
        };
        let files =
            json!([["m-Q8_0.gguf", 8_000_000_000_u64], ["m-Q4_K_M.gguf", 4_000_000_000_u64]]);
        let entry = measured(json!({ "task": "text-to-image", "files": files }));
        let size = json!({ "size": 4_000_000_000_u64, "label": "Q4_K_M" });
        assert_eq!(entry, json!({ "task": "text-to-image", "measured": size }));
        assert_eq!(measured(json!({ "size": 7 })), json!({ "measured": { "size": 7 } }));
        for odd in [json!({}), json!({ "files": "x" })] {
            assert_eq!(measured(odd), json!({}), "then the site is asked");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stays_below_the_limit_of_the_site() {
        let sizes = Quota::default();
        assert!((0..PER_WINDOW).all(|_| sizes.may_ask(1, PER_WINDOW)));
        assert!(!sizes.may_ask(1, PER_WINDOW));
        assert_eq!(sizes.wait(PER_WINDOW), WINDOW);
        tokio::time::advance(WINDOW).await;
        assert!(sizes.may_ask(1, PER_WINDOW));
        *lock(&sizes.pause) = Some(Instant::now() + WINDOW);
        assert!(!sizes.may_ask(1, PER_WINDOW));
        tokio::time::advance(WINDOW).await;
        assert!(sizes.may_ask(1, PER_WINDOW));
        assert_eq!(sizes.wait(PER_WINDOW), Duration::ZERO);
    }
}
