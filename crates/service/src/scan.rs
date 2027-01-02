// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Finds models that were on this computer before, and where they are from.
//!
//! Only reads. The site is asked for names of files, never for folders, and without saying who
//! the user is. An equal name and size is a good hint, but only the checksum proves anything.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::Metadata;
use std::hash::{DefaultHasher, Hasher};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dm_huggingface::{Hit, Repo, RepoError, RepoFile};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{OnceCell, Semaphore};
use tokio::task::JoinSet;

use crate::apps;
use crate::library::{Library, ModelId, key};
use crate::protocol::Failure;
use crate::repository::sites;
use crate::sizes::Sizes;

const SMALLEST: u64 = 10_000_000;
const DEEPEST: usize = 10;
/// Files and folders that are looked at.
const MOST: usize = 200_000;
/// Files for which the site is asked, the largest first.
const MOST_ASKED: usize = 300;
const AT_ONCE: usize = 4;
/// The rest of what the site allows is for the person, who can go on using the window.
const PER_WINDOW: usize = 200;
const ENDS: [&str; 6] = ["gguf", "safetensors", "sft", "ckpt", "pt", "pth"];
/// Thousands of repositories have files of these names.
const COMMON: [&str; 8] = [
    "model",
    "pytorch_model",
    "diffusion_pytorch_model",
    "adapter_model",
    "consolidated",
    "model.fp16",
    "diffusion_pytorch_model.fp16",
    "pytorch_lora_weights",
];
/// How the folders of repositories begin in the cache of Hugging Face.
const CACHED: &str = "models--";
/// Publishes the files for ComfyUI, which many others copy.
const COMFY: &str = "Comfy-Org";

#[derive(Default)]
pub struct Scans(Mutex<State>);

#[derive(Default)]
struct State {
    /// Counts the searches, so that an old one cannot disturb a new one.
    turn: u64,
    running: Option<Progress>,
    report: Option<Report>,
}

#[derive(Clone, Copy, Serialize)]
struct Progress {
    phase: &'static str,
    done: usize,
    total: usize,
    /// Seconds until the site may be asked again.
    wait: u64,
    #[serde(skip)]
    stop: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Local {
    path: PathBuf,
    size: u64,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    folder: PathBuf,
    /// All that were found, including those that the library has already.
    files: usize,
    known: usize,
    matches: Vec<Match>,
    /// The name is right, the size is not.
    different: Vec<Different>,
    unknown: Vec<Simple>,
    /// Files that seem to be equal. Nobody has compared all of it.
    twins: Vec<Twins>,
    /// Too many, or only in the cloud.
    skipped: usize,
    /// The site did not answer for these.
    unasked: usize,
    /// Why the site was not asked for all of them.
    problem: Option<&'static str>,
}

#[derive(Serialize)]
struct Match {
    repo: String,
    link: String,
    root: PathBuf,
    size: u64,
    files: Vec<Matched>,
    /// Parts of a model that are not here.
    missing: usize,
    /// The library has it now.
    taken: Option<ModelId>,
    #[serde(skip)]
    source: Arc<Repo>,
}

#[derive(Serialize)]
struct Matched {
    path: String,
    place: PathBuf,
    size: u64,
}

#[derive(Serialize)]
struct Different {
    path: PathBuf,
    size: u64,
    expected: u64,
    repo: String,
    link: String,
}

#[derive(Serialize)]
struct Simple {
    path: PathBuf,
    size: u64,
}

#[derive(Serialize)]
struct Twins {
    size: u64,
    paths: Vec<PathBuf>,
}

enum Found {
    Match {
        repo: Arc<Repo>,
        at: usize,
    },
    Different {
        repo: Arc<Repo>,
        expected: u64,
    },
    Nothing,
    /// The site could not be asked.
    Unasked(&'static str),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Scans {
    /// Begins in the background. An earlier search ends, and its result is gone.
    pub fn start(
        self: &Arc<Self>,
        folder: PathBuf,
        library: Arc<Library>,
        sizes: Arc<Sizes>,
    ) -> Result<(), Failure> {
        if !folder.is_dir() {
            return Err(Failure { kind: "folder-gone", detail: folder.display().to_string() });
        }
        let turn = {
            let mut state = lock(&self.0);
            state.turn += 1;
            state.report = None;
            let progress = Progress { phase: "looking", done: 0, total: 0, wait: 0, stop: false };
            state.running = Some(progress);
            state.turn
        };
        let scans = self.clone();
        tokio::spawn(async move {
            let report = scans.run(turn, folder, library, sizes).await;
            let mut state = lock(&scans.0);
            if state.turn == turn {
                state.running = None;
                state.report = report;
            }
        });
        Ok(())
    }

    /// What was found until now stays.
    pub fn stop(&self) {
        if let Some(running) = &mut lock(&self.0).running {
            running.stop = true;
        }
    }

    pub fn describe(&self) -> Value {
        let state = lock(&self.0);
        json!({ "scan": state.turn, "running": state.running, "report": state.report })
    }

    /// Puts these matches into the library, by their position in the report.
    pub fn take(&self, library: &Library, scan: u64, wanted: &[usize]) -> Result<Value, Failure> {
        let mut state = lock(&self.0);
        let report = Some(&mut state).filter(|state| state.turn == scan);
        let Some(report) = report.and_then(|state| state.report.as_mut()) else {
            return Err(Failure { kind: "invalid-input", detail: "there is no result".into() });
        };
        let mut models = Vec::new();
        for at in wanted {
            let Some(found) = report.matches.get_mut(*at) else { continue };
            if found.taken.is_none() {
                let file = |file: &Matched| {
                    let of_site =
                        found.source.files.iter().find(|other| other.path == file.path)?;
                    Some((of_site.clone(), file.place.clone()))
                };
                let files: Vec<(RepoFile, PathBuf)> = found.files.iter().filter_map(file).collect();
                found.taken = library.adopt(&found.source, &found.link, &found.root, &files)?;
            }
            models.extend(found.taken);
        }
        models.dedup();
        Ok(json!({ "models": models }))
    }

    /// False if the search is to end.
    fn progress(&self, turn: u64, change: impl FnOnce(&mut Progress)) -> bool {
        let mut state = lock(&self.0);
        if state.turn != turn {
            return false;
        }
        state.running.as_mut().is_some_and(|running| {
            change(running);
            !running.stop
        })
    }

    async fn run(
        self: &Arc<Self>,
        turn: u64,
        folder: PathBuf,
        library: Arc<Library>,
        sizes: Arc<Sizes>,
    ) -> Option<Report> {
        let mut report = Report { folder: folder.clone(), ..Report::default() };
        let scans = self.clone();
        let look = move || {
            let mut walk = Walk { left: MOST, ..Walk::default() };
            walk.folder(&folder, DEEPEST, &mut |count| scans.progress(turn, |p| p.done = count));
            walk.files.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
            let twins = twins(&walk.files, &mut |done, total| {
                scans.progress(turn, |p| (p.phase, p.done, p.total) = ("comparing", done, total))
            });
            (walk, twins, folder)
        };
        let (walk, twins, folder) = tokio::task::spawn_blocking(look).await.ok()?;
        report.files = walk.files.len();
        report.skipped = walk.skipped;
        report.twins = twins;
        let known = library.places();
        let mut unknown: Vec<Local> =
            walk.files.into_iter().filter(|file| !known.contains(&key(&file.path))).collect();
        report.known = report.files - unknown.len();
        report.skipped += unknown.len().saturating_sub(MOST_ASKED);
        unknown.truncate(MOST_ASKED);

        let total = unknown.len();
        self.progress(turn, |p| (p.phase, p.done, p.total) = ("asking", 0, total));
        let finder = Arc::new(Finder {
            scans: self.clone(),
            turn,
            sizes,
            hits: Mutex::default(),
            repos: Mutex::default(),
        });
        let places = Arc::new(Semaphore::new(AT_ONCE));
        let mut questions = JoinSet::new();
        for (at, file) in unknown.iter().cloned().enumerate() {
            let (finder, places) = (finder.clone(), places.clone());
            questions.spawn(async move {
                let _place = places.acquire_owned().await;
                let found = finder.find(&file.path, file.size).await;
                finder.scans.progress(turn, |p| p.done += 1);
                (at, found)
            });
        }
        let mut answers = BTreeMap::new();
        while let Some(answer) = questions.join_next().await {
            if let Ok((at, found)) = answer {
                answers.insert(at, found);
            }
        }
        let mut matches = Vec::new();
        for (at, found) in answers {
            let Local { path, size } = unknown[at].clone();
            match found {
                Found::Match { repo, at } => matches.push((repo, at, path)),
                Found::Different { repo, expected } => report.different.push(Different {
                    path,
                    size,
                    expected,
                    repo: repo.name.clone(),
                    link: repo.link.clone(),
                }),
                Found::Nothing => report.unknown.push(Simple { path, size }),
                Found::Unasked(why) => {
                    report.unasked += 1;
                    report.problem = Some(why);
                }
            }
        }
        report.matches = group(matches, &folder);
        Some(report)
    }
}

#[derive(Default)]
struct Walk {
    files: Vec<Local>,
    skipped: usize,
    left: usize,
}

impl Walk {
    /// Does not follow links. `go_on` gets the number of files until now.
    fn folder(
        &mut self,
        folder: &Path,
        depth: usize,
        go_on: &mut dyn FnMut(usize) -> bool,
    ) -> bool {
        let Ok(entries) = std::fs::read_dir(folder) else { return true };
        if !go_on(self.files.len()) {
            return false;
        }
        for entry in entries.flatten() {
            if self.left == 0 {
                self.skipped += 1;
                return false;
            }
            self.left -= 1;
            let Ok(mut about) = entry.metadata() else { continue };
            let path = entry.path();
            if about.is_symlink() {
                let Some(behind) = behind_link(&path) else { continue };
                about = behind;
            }
            if about.is_dir() {
                // The content of the cache has names there that say nothing.
                let is_store = entry.file_name() == "blobs"
                    && (folder.join(".huggingface-shared-blobs").exists()
                        || folder.file_name().is_some_and(is_cached));
                if depth > 0 && !is_store && !self.folder(&path, depth - 1, go_on) {
                    return false;
                }
            } else if about.is_file() && about.len() >= SMALLEST && is_model(&path) {
                // Reading it would download all of it from the cloud.
                if is_away(&about) {
                    self.skipped += 1;
                } else {
                    self.files.push(Local { path, size: about.len() });
                }
            }
        }
        true
    }
}

fn is_model(path: &Path) -> bool {
    let end = path.extension().and_then(|end| end.to_str()).unwrap_or_default();
    ENDS.iter().any(|known| known.eq_ignore_ascii_case(end))
}

fn is_cached(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| name.starts_with(CACHED))
}

fn is_away(about: &Metadata) -> bool {
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    about.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

/// What the cache of Hugging Face tells about its files without asking anybody.
#[derive(Debug, PartialEq, Eq)]
struct Cached {
    repo: String,
    commit: String,
    /// The folder of this version.
    root: PathBuf,
    /// The path of the file on the site.
    path: String,
}

fn cached(path: &Path) -> Option<Cached> {
    let parts: Vec<&str> = path.iter().map(|part| part.to_str()).collect::<Option<_>>()?;
    let at = parts.iter().rposition(|part| part.starts_with(CACHED))?;
    let (owner, name) = parts[at].strip_prefix(CACHED)?.split_once("--")?;
    let ["snapshots", commit, rest @ ..] = &parts[at + 1..] else { return None };
    if rest.is_empty() {
        return None;
    }
    Some(Cached {
        repo: format!("{owner}/{name}"),
        commit: (*commit).into(),
        root: path.ancestors().nth(rest.len())?.to_owned(),
        path: rest.join("/"),
    })
}

/// The branch whose newest version this was when it was downloaded, so that a newer one can be
/// found. The cache has a file for each branch with the commit in it.
fn current(cached: &Cached) -> Option<String> {
    let refs = cached.root.ancestors().nth(2)?.join("refs");
    let is_it = |path: &Path| {
        std::fs::read_to_string(path).is_ok_and(|commit| commit.trim() == cached.commit)
    };
    let usual = "main";
    if is_it(&refs.join(usual)) {
        return dm_huggingface::parts(&cached.repo).map(|(link, _)| link);
    }
    // A branch with a slash in its name is a file in a folder.
    let mut folders = vec![refs.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(path);
            } else if is_it(&path) {
                let names = path.strip_prefix(&refs).ok()?.iter().map(|name| name.to_str());
                let branch = names.collect::<Option<Vec<_>>>()?.join("%2F");
                let link = format!("{}/tree/{branch}", cached.repo);
                return dm_huggingface::parts(&link).map(|(link, _)| link);
            }
        }
    }
    None
}

/// In the cache the files of a version are often links to where the content is. Only there links
/// are followed, and only if they do not lead out of the cache.
fn behind_link(path: &Path) -> Option<Metadata> {
    let Cached { root, .. } = cached(path)?;
    // Above the version, `snapshots` and the repository.
    let hub = std::fs::canonicalize(root.ancestors().nth(3)?).ok()?;
    std::fs::canonicalize(path).ok()?.starts_with(hub).then_some(())?;
    std::fs::metadata(path).ok()
}

/// The name without what Windows adds to copies, in lower case.
fn plain(name: &str) -> String {
    let (stem, end) = name.rsplit_once('.').unwrap_or((name, ""));
    let mut stem = stem.trim_end();
    if let Some((before, number)) = stem.rsplit_once(" (")
        && let Some(number) = number.strip_suffix(')')
        && !number.is_empty()
        && number.bytes().all(|byte| byte.is_ascii_digit())
    {
        stem = before.trim_end();
    }
    for copy in [" - copy", " - kopya"] {
        if let Some(cut) = stem.len().checked_sub(copy.len())
            && stem.is_char_boundary(cut)
            && stem[cut..].eq_ignore_ascii_case(copy)
        {
            stem = &stem[..cut];
        }
    }
    format!("{stem}.{end}").to_lowercase()
}

/// For `-00002-of-00005`: the name without it, and the number of parts.
fn without_part(stem: &str) -> (&str, usize) {
    let found = stem.rsplit_once("-of-").and_then(|(before, all)| {
        let (name, number) = before.rsplit_once('-')?;
        let is_number = |text: &str| text.len() == 5 && text.bytes().all(|b| b.is_ascii_digit());
        (is_number(number) && is_number(all)).then(|| (name, all.parse().unwrap_or(1)))
    });
    found.unwrap_or((stem, 1))
}

/// What the site is asked for: the whole name first, then less and less of it.
fn questions(name: &str) -> Vec<String> {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let (stem, _) = without_part(stem);
    if COMMON.contains(&stem) {
        return vec![];
    }
    let mut questions = Vec::new();
    let mut rest = stem;
    while rest.len() >= 4 && questions.len() < 6 {
        questions.push(rest.to_owned());
        let Some(at) = rest.rfind(['-', '_', '.', ' ']) else { break };
        rest = rest[..at].trim_end_matches(['-', '_', '.', ' ']);
    }
    questions
}

type Shared<T> = Mutex<HashMap<String, Arc<OnceCell<T>>>>;

struct Finder {
    scans: Arc<Scans>,
    turn: u64,
    sizes: Arc<Sizes>,
    /// Many files lead to the same questions.
    hits: Shared<Vec<Hit>>,
    repos: Shared<Option<Arc<Repo>>>,
}

fn cell<T>(shared: &Shared<T>, name: &str) -> Arc<OnceCell<T>> {
    lock(shared).entry(name.to_owned()).or_default().clone()
}

impl Finder {
    async fn find(&self, path: &Path, size: u64) -> Found {
        let result = match cached(path) {
            Some(cached) => self.find_cached(cached, size).await,
            None => self.find_named(path, size).await,
        };
        result.unwrap_or_else(Found::Unasked)
    }

    async fn find_cached(&self, cached: Cached, size: u64) -> Result<Found, &'static str> {
        let Cached { repo, commit, path, .. } = cached;
        let Some(repo) = self.repo(&format!("{repo}/tree/{commit}")).await? else {
            return Ok(Found::Nothing);
        };
        let Some(at) = repo.files.iter().position(|file| file.path == path) else {
            return Ok(Found::Nothing);
        };
        let expected = repo.files[at].size;
        Ok(if expected == size {
            Found::Match { repo, at }
        } else {
            Found::Different { repo, expected }
        })
    }

    async fn find_named(&self, path: &Path, size: u64) -> Result<Found, &'static str> {
        let name = plain(&path.file_name().unwrap_or_default().to_string_lossy());
        let questions = questions(&name);
        if questions.is_empty() {
            return Ok(Found::Nothing);
        }
        let mut different = None;
        let mut looked = HashSet::new();
        let is_gguf = name.ends_with(".gguf");
        let first = (!is_gguf).then_some(None);
        for question in first.into_iter().chain(questions.iter().map(Some)) {
            let hits = match self.hits(question).await {
                // What is known already is better than nothing.
                Err(_) if different.is_some() => break,
                hits => hits?,
            };
            let is_it =
                |path: &String| path.rsplit('/').next().is_some_and(|it| it.to_lowercase() == name);
            let mut fitting: Vec<&Hit> =
                hits.iter().filter(|hit| hit.paths.iter().any(is_it)).collect();
            // A folder with the name of the repository says more than how popular another one is.
            fitting.sort_by_key(|hit| !is_in_folder_of(path, &hit.repo));
            for hit in fitting.into_iter().filter(|hit| looked.insert(hit.repo.clone())).take(4) {
                let Some(repo) = self.repo(&hit.repo).await? else { continue };
                let mut same = repo.files.iter().enumerate().filter(|(_, file)| is_it(&file.path));
                if let Some((at, _)) = same.clone().find(|(_, file)| file.size == size) {
                    return Ok(Found::Match { repo, at });
                }
                if let (None, Some((_, file))) = (&different, same.next()) {
                    different = Some((repo.clone(), file.size));
                }
            }
        }
        let different = different.map(|(repo, expected)| Found::Different { repo, expected });
        Ok(different.unwrap_or(Found::Nothing))
    }

    /// Without a question: what the publisher for ComfyUI has.
    async fn hits(&self, question: Option<&String>) -> Result<Vec<Hit>, &'static str> {
        let cell = cell(&self.hits, question.map_or("", String::as_str));
        let ask = async || {
            self.may_ask().await?;
            let site = &sites().huggingface;
            let answer = match question {
                Some(text) => dm_huggingface::named(site, text).await,
                None => dm_huggingface::of_owner(site, COMFY).await,
            };
            answer.or_else(|error| self.explain(error).map(|()| vec![]))
        };
        cell.get_or_try_init(ask).await.cloned()
    }

    async fn repo(&self, link: &str) -> Result<Option<Arc<Repo>>, &'static str> {
        let cell = cell(&self.repos, link);
        let ask = async || {
            self.may_ask().await?;
            match dm_huggingface::open(sites(), link).await {
                Ok(repo) => Ok(Some(Arc::new(repo))),
                Err(error) => self.explain(error).map(|()| None),
            }
        };
        cell.get_or_try_init(ask).await.cloned()
    }

    /// Whether the search can go on without this answer.
    fn explain(&self, error: RepoError) -> Result<(), &'static str> {
        match error {
            RepoError::NotFoundOrPrivate | RepoError::InvalidLink => Ok(()),
            RepoError::TooManyRequests => {
                self.sizes.too_many();
                Err("too-many-requests")
            }
            RepoError::Network(_) => Err("network"),
            RepoError::Unexpected(_) => Err("server"),
        }
    }

    /// Waits until the site can be asked without annoying it.
    async fn may_ask(&self) -> Result<(), &'static str> {
        loop {
            let wait = self.sizes.ask(PER_WINDOW).map_or(0, |wait| wait.as_secs() + 1);
            if !self.scans.progress(self.turn, |p| p.wait = wait) {
                return Err("stopped");
            }
            if wait == 0 {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

fn is_in_folder_of(path: &Path, repo: &str) -> bool {
    let name = repo.rsplit('/').next().unwrap_or_default();
    path.parent().into_iter().flatten().any(|part| part.eq_ignore_ascii_case(name))
}

/// The folder of the model and the place of the file in it, so that as many folders as possible
/// are those of the site. Never above `top`.
fn split(path: &Path, of_site: &str, top: &Path) -> (PathBuf, PathBuf) {
    let mut root = path.parent().unwrap_or(path);
    let names = of_site.rsplit('/').skip(1).map(dm_engine::safe_file_name);
    for name in names {
        let is_same = root.file_name().is_some_and(|it| it.eq_ignore_ascii_case(&name));
        match root.parent().filter(|_| is_same && root != top) {
            Some(above) => root = above,
            None => break,
        }
    }
    (root.to_owned(), path.strip_prefix(root).unwrap_or(path).to_owned())
}

/// Puts the files of one repository together, as far as they are in one place.
fn group(found: Vec<(Arc<Repo>, usize, PathBuf)>, top: &Path) -> Vec<Match> {
    let mut matches: Vec<Match> = Vec::new();
    for (repo, at, path) in found {
        let file = &repo.files[at];
        let (root, place) = match cached(&path) {
            Some(Cached { root, .. }) => {
                let place = path.strip_prefix(&root).unwrap_or(&path).to_owned();
                (root, place)
            }
            None => split(&path, &file.path, top),
        };
        let link = cached(&path).and_then(|cached| current(&cached));
        let known = matches.iter().position(|other| {
            other.source.name == repo.name
                && other.source.commit == repo.commit
                && key(&other.root) == key(&root)
        });
        let known = known.unwrap_or_else(|| {
            matches.push(Match {
                repo: repo.name.clone(),
                link: link.unwrap_or_else(|| repo.link.clone()),
                root,
                size: 0,
                files: vec![],
                missing: 0,
                taken: None,
                source: repo.clone(),
            });
            matches.len() - 1
        });
        let model = &mut matches[known];
        // A second copy in the same folder is among the twins.
        if !model.files.iter().any(|other| other.path == file.path) {
            model.size += file.size;
            model.files.push(Matched { path: file.path.clone(), place, size: file.size });
        }
    }
    for model in &mut matches {
        model.files.sort_by(|a, b| a.path.cmp(&b.path));
        model.missing = missing(&model.files);
    }
    matches.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.repo.cmp(&b.repo)));
    matches
}

/// How many parts are not here of the models that consist of several.
fn missing(files: &[Matched]) -> usize {
    let mut sets: HashMap<(&str, usize), usize> = HashMap::new();
    for file in files {
        let stem = file.path.rsplit_once('.').map_or(file.path.as_str(), |(stem, _)| stem);
        *sets.entry(without_part(stem)).or_default() += 1;
    }
    sets.into_iter().map(|((_, all), here)| all.saturating_sub(here)).sum()
}

/// Files of equal size that are equal in many places. `files` are sorted by their size.
fn twins(files: &[Local], go_on: &mut dyn FnMut(usize, usize) -> bool) -> Vec<Twins> {
    let same_size: Vec<&[Local]> =
        files.chunk_by(|a, b| a.size == b.size).filter(|same| same.len() > 1).collect();
    let mut twins = Vec::new();
    for (at, same) in same_size.iter().enumerate() {
        if !go_on(at, same_size.len()) {
            break;
        }
        let mut equal: Vec<(u64, Vec<PathBuf>)> = Vec::new();
        for file in *same {
            let Some(sample) = sample(&file.path, file.size) else { continue };
            match equal.iter_mut().find(|(other, _)| *other == sample) {
                // Two names for one file take up its space only once.
                Some((_, paths)) if paths.iter().any(|p| apps::is_same_file(p, &file.path)) => {}
                Some((_, paths)) => paths.push(file.path.clone()),
                None => equal.push((sample, vec![file.path.clone()])),
            }
        }
        let groups = equal.into_iter().filter(|(_, paths)| paths.len() > 1);
        twins.extend(groups.map(|(_, paths)| Twins { size: same[0].size, paths }));
    }
    twins
}

/// From the beginning, the end and places in between.
fn sample(path: &Path, size: u64) -> Option<u64> {
    const PLACES: u64 = 16;
    let mut buffer = vec![0; 64 * 1024];
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = DefaultHasher::new();
    for at in 0..PLACES {
        let last = size.checked_sub(buffer.len() as u64)?;
        file.seek(SeekFrom::Start(last / (PLACES - 1) * at)).ok()?;
        file.read_exact(&mut buffer).ok()?;
        hasher.write(&buffer);
    }
    Some(hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_for_less_and_less_of_the_name() {
        let asked = questions("qwen3-4b-q4_k_m.gguf");
        assert_eq!(asked, ["qwen3-4b-q4_k_m", "qwen3-4b-q4_k", "qwen3-4b-q4", "qwen3-4b", "qwen3"]);
        assert_eq!(questions("m-big-00001-of-00003.gguf")[0], "m-big");
        assert!(questions("model-00001-of-00003.safetensors").is_empty());
        assert!(questions("vae.pt").is_empty());
    }

    #[test]
    fn knows_copies_and_the_cache() {
        let names = ["A (2).gguf", "A - Copy.gguf", "a - Kopya (3).GGUF", "A (x).gguf"].map(plain);
        assert_eq!(names, ["a.gguf", "a.gguf", "a.gguf", "a (x).gguf"]);
        let hash = "a".repeat(64);
        let path = PathBuf::from(format!(r"C:\hub\models--o--n-x\blobs\{hash}"));
        assert!(cached(&path).is_none());
        let file = cached(Path::new(r"C:\hub\models--o--n-x\snapshots\c1\vae\m.gguf")).unwrap();
        assert_eq!((file.repo.as_str(), file.commit.as_str()), ("o/n-x", "c1"));
        assert_eq!(file.path, "vae/m.gguf");
        assert_eq!(file.root, Path::new(r"C:\hub\models--o--n-x\snapshots\c1"));
        assert!(cached(Path::new(r"C:\hub\models--o--n\refs\main")).is_none());
    }

    #[test]
    fn knows_the_branch_of_a_version_in_the_cache() {
        let hub = std::env::temp_dir().join(format!("gigaraft-refs-{}", std::process::id()));
        let repo = hub.join("models--o--n");
        std::fs::create_dir_all(repo.join("refs").join("release")).unwrap();
        std::fs::write(repo.join("refs").join("release").join("v2"), "c3").unwrap();
        std::fs::write(repo.join("refs").join("main"), "c2").unwrap();
        std::fs::write(repo.join("refs").join("4bpw"), "c1").unwrap();
        let link = |commit: &str| {
            let path = repo.join("snapshots").join(commit).join("m.gguf");
            current(&cached(&path).unwrap())
        };
        let (newest, branch, old) = (link("c2"), link("c1"), link("c0"));
        let inner = link("c3").and_then(|link| dm_huggingface::branch(&link));
        std::fs::remove_dir_all(&hub).unwrap();
        assert!(newest.as_deref().is_some_and(|link| dm_huggingface::branch(link).is_none()));
        assert_eq!(branch.and_then(|link| dm_huggingface::branch(&link)).unwrap(), "4bpw");
        assert_eq!(inner.as_deref(), Some("release/v2"));
        // Nobody knows what has replaced it.
        assert_eq!(old, None);
    }

    #[test]
    fn finds_the_folder_of_the_model() {
        let top = Path::new(r"D:\ai\models");
        let split = |path: &str, site: &str| {
            let (root, place) = split(Path::new(path), site, top);
            (root.display().to_string(), place.display().to_string())
        };
        let wanted = |root: &str, place: &str| (root.to_owned(), place.to_owned());
        assert_eq!(
            split(r"D:\ai\models\vae\x.sft", "split_files/vae/x.sft"),
            wanted(r"D:\ai\models", r"vae\x.sft")
        );
        assert_eq!(
            split(r"D:\ai\models\o\n\x.gguf", "x.gguf"),
            wanted(r"D:\ai\models\o\n", "x.gguf")
        );
        // Not above the folder that was chosen.
        assert_eq!(
            split(r"D:\ai\models\x.gguf", "models/x.gguf"),
            wanted(r"D:\ai\models", "x.gguf")
        );
    }

    #[test]
    fn counts_missing_parts() {
        let file = |path: &str| Matched { path: path.into(), place: PathBuf::new(), size: 1 };
        let files = ["a-00001-of-00003.gguf", "a-00003-of-00003.gguf", "b.gguf"].map(file);
        assert_eq!(missing(&files), 1);
    }
}
