// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! What a repository offers, and downloading a selection of it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use dm_engine::{DownloadInfo, Engine, EngineError, ErrorKind, NewDownload, Status};
use dm_huggingface::{
    Depth, ENDPOINT, Kind, MODELSCOPE, Repo, RepoError, RepoFile, Sites, State, Way, Wish,
    is_description,
};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::account::Accounts;
use crate::apps::Apps;
use crate::entry::Entry;
use crate::library::{Broken, Condition, DAMAGED, Known, Library, ModelId, Newer, OLD};
use crate::machine::Machine;
use crate::placing::Page;
use crate::protocol::Failure;

impl From<RepoError> for Failure {
    fn from(error: RepoError) -> Self {
        let kind = match &error {
            RepoError::InvalidLink => "link",
            RepoError::NotFoundOrPrivate => "repository-not-found",
            RepoError::TooManyRequests => "too-many-requests",
            RepoError::Network(_) => "network",
            RepoError::Unexpected(_) => "server",
        };
        Self { kind, detail: error.to_string() }
    }
}

/// The variable that the site's own tools use for mirrors.
pub fn endpoint() -> String {
    std::env::var("HF_ENDPOINT").unwrap_or_else(|_| ENDPOINT.into())
}

pub fn sites() -> &'static Sites {
    static SITES: OnceLock<Sites> = OnceLock::new();
    SITES.get_or_init(|| {
        let modelscope = std::env::var("MODELSCOPE_ENDPOINT").unwrap_or_else(|_| MODELSCOPE.into());
        Sites { huggingface: endpoint(), modelscope }
    })
}

/// The unfinished files of a download, with a link to the same content on the other site.
async fn offers<'a>(
    entry: &'a Entry<'_>,
) -> Result<(&'static str, Vec<(&'a DownloadInfo, String)>), Failure> {
    let nothing = || Failure { kind: "no-other-source", detail: "no such content".into() };
    let mut files: Vec<_> = entry.switchable().collect();
    let source = files.first().map(|(_, source)| source.clone()).ok_or_else(nothing)?;
    files.retain(|(_, other)| *other == source);
    let wanted: Vec<_> = files.iter().filter_map(|(file, _)| file.sha256.as_deref()).collect();
    let links = match dm_huggingface::elsewhere(sites(), &source, &wanted).await {
        Err(RepoError::NotFoundOrPrivate) => return Err(nothing()),
        links => links?,
    };
    let found: Vec<_> =
        files.iter().zip(links).filter_map(|((file, _), link)| Some((*file, link?))).collect();
    if found.is_empty() { Err(nothing()) } else { Ok((source.other().name(), found)) }
}

/// Tells the user what another site has before anything changes.
pub async fn elsewhere(entry: &Entry<'_>) -> Result<Value, Failure> {
    let (site, found) = offers(entry).await?;
    let lost = found.iter().filter(|(file, _)| !file.resumable).map(|(file, _)| file.downloaded);
    Ok(json!({
        "site": site,
        "files": found.len(),
        "missing": entry.unfinished() - found.len(),
        "kept": entry.downloaded() - lost.sum::<u64>(),
    }))
}

/// `agreed` is the site that the user was asked about. Other files of the entry go on as before.
pub async fn switch(engine: &Engine, entry: &Entry<'_>, agreed: &str) -> Result<Value, Failure> {
    let (site, mut found) = offers(entry).await?;
    if site != agreed {
        return Err(Failure { kind: "repository-changed", detail: format!("now it is {site}") });
    }
    // From the end, or each pause would let the next one in the queue begin.
    for at in (0..found.len()).rev() {
        if engine.pause(found[at].0.id).await?.status == Status::Completed {
            found.remove(at);
        }
    }
    let switched = found.iter().try_for_each(|(file, link)| engine.switch_source(file.id, link));
    for (file, _) in &found {
        engine.enqueue(file.id)?;
    }
    switched?;
    Ok(json!({ "site": site, "files": found.len() }))
}

pub async fn search(wish: &Wish) -> Result<Value, Failure> {
    Ok(json!(dm_huggingface::find(sites(), wish).await?))
}

/// The file that a link leads to, exactly as it is now, and the link to its repository.
pub async fn file(link: &str) -> Option<(String, RepoFile)> {
    let (link, path) = dm_huggingface::parts(link)?;
    if path.is_empty() {
        return None;
    }
    let repo = dm_huggingface::open(sites(), &link).await.ok()?;
    let file = repo.files.into_iter().find(|file| file.path == path)?;
    Some((repo.link, file))
}

/// Nothing if the site has no such thing.
pub async fn versions(link: &str) -> Result<Value, Failure> {
    if link.starts_with("modelscope.cn/") {
        return Ok(json!({ "branches": [], "tags": [] }));
    }
    Ok(json!(dm_huggingface::versions(&endpoint(), link).await?))
}

/// Lists the choices, and what of them is already on this computer.
pub async fn look(
    engine: &Engine,
    library: &Library,
    (apps, accounts): (&Apps, &Arc<Accounts>),
    url: &str,
    folder: &Path,
) -> Result<Value, Failure> {
    let repo = dm_huggingface::open(sites(), url).await?;
    let root = root(folder, &repo);
    let list = engine.list()?;
    let known = library.known(&repo.name, &root);
    let places: Vec<Place> =
        repo.files.iter().map(|file| place(&list, &known, &root, file)).collect();
    let found = tokio::task::block_in_place(|| apps.candidates(&repo.files, &root));
    let missing = |at: &usize| match places[*at] {
        Place::Present => 0,
        Place::Started(info) => repo.files[*at].size.saturating_sub(info.downloaded),
        _ => repo.files[*at].size,
    };
    let choices = dm_huggingface::choices(&repo.files);
    let suggested_vision = dm_huggingface::suggested_vision(&choices);
    // It is selected in advance and needs room as well.
    let vision = suggested_vision.map_or(0, |at| choices[at].size);
    let described: Vec<_> = choices
        .iter()
        .map(|choice| {
            let has =
                |wanted: fn(&Place) -> bool| choice.files.iter().any(|at| wanted(&places[*at]));
            // Only worth saying if all of it is there.
            let elsewhere = |at: &usize| {
                copy(&list, &repo.files[*at]).or_else(|| found.get(at).map(PathBuf::as_path))
            };
            let copies: Option<Vec<_>> = choice.files.iter().map(elsewhere).collect();
            json!({
                "kind": match choice.kind {
                    Kind::Model => "model",
                    Kind::Vision => "vision",
                    Kind::Adapter => "adapter",
                    Kind::Draft => "draft",
                },
                "model": choice.model,
                "label": choice.label,
                "bits": choice.bits,
                "folder": choice.folder,
                "files": choice.files,
                "size": choice.size,
                "fit": (choice.kind == Kind::Model && repo.is_chat())
                    .then(|| Machine::this().fit(choice.size + vision)),
                "complete": choice.complete,
                "present": !has(|place| !matches!(place, Place::Present)),
                "unverified": has(|place| matches!(place, Place::Unverified)),
                "elsewhere": copies.and_then(|copies| copies.into_iter().next()),
            })
        })
        .collect();
    let files: Vec<_> = repo
        .files
        .iter()
        .enumerate()
        .map(|(at, file)| {
            json!({
                "path": file.path,
                "size": file.size,
                "present": matches!(places[at], Place::Present),
                "missing": missing(&at),
                "elsewhere": matches!(places[at], Place::Free)
                    && (copy(&list, file).is_some() || found.contains_key(&at)),
            })
        })
        .collect();
    let access = accounts.access(&repo).await;
    let has_choices = choices.iter().any(|choice| choice.kind == Kind::Model);
    let models: Vec<_> = choices
        .iter()
        .filter(|choice| choice.kind == Kind::Model)
        .flat_map(|choice| &choice.files)
        .map(|at| repo.files[*at].path.as_str())
        .collect();
    let all: Vec<_> = repo.files.iter().map(|file| file.path.as_str()).collect();
    let way = dm_huggingface::way(&repo, if has_choices { &models } else { &all });
    // Otherwise the choices are what matters, or the person could not use it here anyway.
    let needed = (!has_choices && !matches!(way, Way::Mac | Way::MacChat | Way::Data))
        .then(|| dm_huggingface::needed(&repo))
        .flatten();
    Ok(json!({
        "way": way,
        "needed": needed,
        "name": repo.name,
        "link": repo.link,
        "commit": repo.commit,
        // If it is not what everybody gets.
        "branch": dm_huggingface::branch(&repo.link),
        "license": repo.license,
        "obstacle": access.err(),
        // Only said if the site has confirmed it.
        "admitted": access == Ok(true),
        "byHand": repo.by_hand,
        "folder": root,
        "free": free_space(&root),
        "choices": described,
        "suggested": dm_huggingface::suggested(&choices),
        "suggestedVision": suggested_vision,
        "machine": Machine::this(),
        "files": files,
    }))
}

/// The same repository in this version.
fn at(link: &str, commit: &str) -> String {
    format!("{}/{commit}", link.rsplit_once('/').map_or("", |parts| parts.0))
}

/// Downloads the files with these paths, except those that are already in place.
///
/// One request at a time: `turn` keeps two of them from both adding the same file.
pub async fn get(
    engine: &Engine,
    turn: &Mutex<()>,
    (library, reuse): (&Library, Option<&Apps>),
    (link, commit): (&str, Option<&str>),
    folder: &Path,
    name: &str,
    paths: &[String],
) -> Result<Value, Failure> {
    // The publisher may have replaced files since the person chose them.
    let shown = commit.map(|commit| at(link, commit));
    let mut repo = dm_huggingface::open(sites(), shown.as_deref().unwrap_or(link)).await?;
    repo.link = link.to_owned();
    let root = root(folder, &repo);
    let _turn = turn.lock().await;
    let wanted = paths.iter().map(|path| {
        repo.files.iter().find(|file| file.path == *path).ok_or_else(|| Failure {
            kind: "repository-changed",
            detail: format!("{path} is no longer there"),
        })
    });
    let wanted = wanted.collect::<Result<Vec<_>, _>>()?;
    let compared = match reuse {
        Some(apps) => adopt(engine, library, apps, &repo, &root, &wanted).await?,
        None => vec![],
    };
    bring(engine, library, &repo, &root, name, &wanted, &compared).await
}

/// Uses what is already somewhere on this computer. Returns the paths of these files.
async fn adopt(
    engine: &Engine,
    library: &Library,
    apps: &Apps,
    repo: &Repo,
    root: &Path,
    wanted: &[&RepoFile],
) -> Result<Vec<String>, Failure> {
    let list = engine.list()?;
    let known = library.known(&repo.name, root);
    let files: Vec<RepoFile> = wanted.iter().map(|file| (*file).clone()).collect();
    let found = tokio::task::block_in_place(|| apps.candidates(&files, root));
    let usable = files.into_iter().enumerate().filter_map(|(at, file)| {
        let from = copy(&list, &file).map(Path::to_owned).or_else(|| found.get(&at).cloned())?;
        let is_free = matches!(place(&list, &known, root, &file), Place::Free);
        let to = file.location(root);
        is_free.then_some((file, from, to))
    });
    let done = apps.reuse(usable.collect()).await?;
    Ok(done.into_iter().map(|file| file.path).collect())
}

/// Whether the publisher has replaced what makes up the model. Nobody wants to download a model
/// again because of its description.
pub async fn newer(library: &Library, model: ModelId) -> Result<Value, Failure> {
    if library.require_ours(model).is_err() {
        // It could not be replaced anyway.
        return Ok(Value::Null);
    }
    let (_, _, files, _) = changed(library, model).await?;
    let size = files.iter().map(|file| file.size).sum();
    let newer = (!files.iter().all(|file| is_description(&file.path)))
        .then_some(Newer { files: files.len(), size });
    library.set_newer(model, newer.clone())?;
    Ok(json!(newer))
}

/// Where the files go in ComfyUI. Files that the page says nothing about are left out.
pub async fn kinds(library: &Library, model: ModelId) -> Result<Value, Failure> {
    let (link, _, items) = library.arrived(model)?;
    let ask = async {
        let repo = dm_huggingface::open(sites(), &link).await?;
        Ok::<_, RepoError>(Page::new(&dm_huggingface::page(&repo).await?, &repo.tags))
    };
    // Someone waits for the question, and can answer it without this.
    let Ok(page) = tokio::time::timeout(Duration::from_secs(6), ask).await else {
        return Ok(json!({}));
    };
    let page = page?;
    let told = items.iter().filter_map(|item| {
        let kind = page.suggest(&item.path, item.size)?;
        Some((item.path.clone(), json!(kind)))
    });
    Ok(Value::Object(told.collect()))
}

/// The newest version of the repository, which of our files are different there, and whether
/// some are not there any more.
async fn changed(
    library: &Library,
    model: ModelId,
) -> Result<(Repo, PathBuf, Vec<RepoFile>, bool), Failure> {
    let (link, root, items) = library.arrived(model)?;
    let repo = dm_huggingface::open(sites(), &link).await?;
    let is_other = |file: &&RepoFile| {
        items.iter().any(|item| item.path == file.path && item.checksum != file.checksum)
    };
    let files = repo.files.iter().filter(is_other).cloned().collect();
    let is_gone = items.iter().any(|item| {
        !is_description(&item.path) && !repo.files.iter().any(|file| file.path == item.path)
    });
    Ok((repo, root, files, is_gone))
}

/// Downloads the new files. The old ones stay next to them under another name.
pub async fn update(
    engine: &Engine,
    turn: &Mutex<()>,
    library: &Library,
    model: ModelId,
) -> Result<Value, Failure> {
    let _turn = turn.lock().await;
    library.require_ours(model)?;
    let (repo, root, files, is_rearranged) = changed(library, model).await?;
    if is_rearranged {
        // For example another number of parts. Only the person can choose what to take instead.
        return Err(Failure { kind: "rearranged", detail: repo.name });
    }
    if files.is_empty() {
        library.set_newer(model, None)?;
        return Ok(json!({ "downloads": 0, "aside": 0 }));
    }
    require_space(&root, files.iter().map(|file| file.size).sum())?;
    library.stop(model);
    let locations = files.iter().map(|file| file.location(&root));
    let aside = set_aside(locations, OLD)?;
    library.keep(model, &aside);
    let name = repo.name.rsplit('/').next().unwrap_or_default();
    let wanted: Vec<&RepoFile> = files.iter().collect();
    match bring(engine, library, &repo, &root, name, &wanted, &[]).await {
        Ok(mut answer) => {
            answer["aside"] = aside.len().into();
            Ok(answer)
        }
        Err(error) => {
            put_back(&aside);
            Err(error)
        }
    }
}

/// Renames all of them or none.
fn set_aside(
    locations: impl Iterator<Item = PathBuf>,
    suffix: &str,
) -> Result<Vec<(PathBuf, PathBuf)>, Failure> {
    let mut aside = Vec::new();
    for location in locations {
        match dm_huggingface::move_aside(&location, suffix) {
            Ok(Some(there)) => aside.push((location, there)),
            Ok(None) => {}
            Err(error) => {
                // Another program is using it. Then everything stays as it was.
                put_back(&aside);
                return Err(EngineError::from(error).into());
            }
        }
    }
    Ok(aside)
}

fn put_back(aside: &[(PathBuf, PathBuf)]) {
    for (from, there) in aside {
        let _ = dm_engine::move_new(there, from);
    }
}

/// Downloads only what is missing or damaged, in exactly the version that was there.
pub async fn repair(
    engine: &Engine,
    turn: &Mutex<()>,
    library: &Library,
    model: ModelId,
) -> Result<Value, Failure> {
    let _turn = turn.lock().await;
    let Broken { link, root, files: broken } = library.broken(model, &engine.list()?)?;
    let repo = dm_huggingface::open(sites(), &link).await?;
    let mut old = HashMap::new();
    let mut files = Vec::new();
    for (item, _) in &broken {
        let find = |repo: &Repo| {
            let same = |file: &&RepoFile| file.path == item.path && file.checksum == item.checksum;
            repo.files.iter().find(same).cloned()
        };
        let mut found = find(&repo);
        if let (None, Some(commit)) = (&found, &item.commit) {
            // The publisher has replaced it since, but the site still has the old version.
            if !old.contains_key(commit) {
                let old_repo = dm_huggingface::open(sites(), &at(&link, commit)).await;
                old.insert(commit.clone(), old_repo.ok());
            }
            found = old[commit].as_ref().and_then(find);
        }
        let gone = || Failure { kind: "version-gone", detail: item.path.clone() };
        files.push(found.ok_or_else(gone)?);
    }
    let files: Vec<&RepoFile> = files.iter().collect();
    // Before anything is renamed.
    require_space(&root, files.iter().map(|file| file.size).sum())?;
    // Again, because the site took its time: somebody may have replaced them by now.
    let damaged = broken.iter().filter(|(item, _)| item.is_damaged(&root));
    let aside = set_aside(damaged.map(|(item, _)| item.location(&root)), DAMAGED)?;
    library.keep(model, &aside);
    let name = repo.name.rsplit('/').next().unwrap_or_default();
    let mut answer = bring(engine, library, &repo, &root, name, &files, &[]).await?;
    answer["aside"] = aside.len().into();
    Ok(answer)
}

async fn bring(
    engine: &Engine,
    library: &Library,
    repo: &Repo,
    root: &Path,
    name: &str,
    files: &[&RepoFile],
    compared: &[String],
) -> Result<Value, Failure> {
    let list = engine.list()?;
    let (mut started, mut fresh, mut intact, mut needed) = (vec![], vec![], vec![], 0);
    let known = library.known(&repo.name, root);
    for file in files.iter().copied() {
        let refuse = |kind| Failure { kind, detail: file.path.clone() };
        match place(&list, &known, root, file) {
            Place::Present => {}
            Place::Unverified if compared.contains(&file.path) => intact.push(file),
            // Parts of two versions must never end up next to each other.
            Place::Unverified if is_intact(root, file).await? => intact.push(file),
            // The engine would pick another name, and the model would not find its parts.
            Place::Unverified | Place::Occupied => return Err(refuse("occupied")),
            Place::Reserved => return Err(refuse("in-list")),
            Place::Started(info) => {
                needed += file.size.saturating_sub(info.downloaded);
                let has_version = dm_huggingface::origin(&endpoint(), &info.url)
                    .is_none_or(|origin| origin.commit.is_some());
                if !has_version {
                    let _ = engine.refresh_url(info.id, &file.url);
                }
                started.push(info.id);
            }
            Place::Free => {
                needed += file.size;
                fresh.push(file);
            }
        }
    }
    std::fs::create_dir_all(root).map_err(EngineError::from)?;
    require_space(root, needed)?;

    let new: Vec<_> = fresh
        .iter()
        .map(|file| {
            let directory = root.join(&file.folder);
            std::fs::create_dir_all(&directory)?;
            Ok(NewDownload {
                url: file.url.clone(),
                directory,
                file_name: Some(file.name.clone()),
                sha256: file.sha256().map(Into::into),
                git_blob: file.git_blob().map(Into::into),
                expected: Some(file.size),
            })
        })
        .collect::<Result<_, EngineError>>()?;
    let added = match new.len() {
        0 => vec![],
        1 => vec![engine.add(new.into_iter().next().unwrap_or_default())?],
        _ => engine.add_set(name, &new)?,
    };
    let ids: Vec<_> = started.into_iter().chain(added.iter().copied()).collect();
    let begin = || {
        // Before the first one arrives.
        library.want(&list, repo, root, files, &intact)?;
        ids.iter().try_for_each(|id| engine.enqueue(*id)).map_err(Failure::from)
    };
    if let Err(error) = begin() {
        // All or nothing: the caller puts old files back to these places.
        for id in added {
            let _ = engine.remove(id).await;
        }
        return Err(error);
    }
    Ok(json!({ "downloads": ids.len(), "present": files.len() - ids.len() }))
}

fn require_space(folder: &Path, needed: u64) -> Result<(), Failure> {
    if free_space(folder).is_some_and(|free| free < needed) {
        return Err(Failure { kind: "no-space", detail: format!("{needed} bytes are needed") });
    }
    Ok(())
}

/// Downloads from before addresses named a version get one, so that they survive a new version too.
pub fn pin(engine: &Engine, library: &Library, list: &[DownloadInfo]) {
    for info in list.iter().filter(|info| info.status != Status::Completed) {
        let is_open = dm_huggingface::origin(&endpoint(), &info.url)
            .is_some_and(|origin| origin.commit.is_none());
        if is_open
            && let Some(commit) = library.commit(info)
            && let Some(url) = dm_huggingface::at_version(&endpoint(), &info.url, Some(&commit))
        {
            // If it is running already, the next start is early enough.
            let _ = engine.refresh_url(info.id, &url);
        }
    }
}

/// Publishers can delete old versions. The newest one often still has the same file, and the
/// checksum tells if not. Each download gets this chance once.
pub fn unpin(engine: &Engine, list: &[DownloadInfo]) {
    for info in list.iter().filter(|info| info.status == Status::Failed) {
        let is_gone = info.error.as_ref().is_some_and(|error| error.kind == ErrorKind::NotFound);
        let is_known = info.sha256.is_some() || info.git_blob.is_some();
        let is_pinned = dm_huggingface::origin(&endpoint(), &info.url)
            .is_some_and(|origin| origin.commit.is_some());
        if is_gone
            && is_known
            && is_pinned
            && let Some(url) = dm_huggingface::at_version(&endpoint(), &info.url, None)
            && engine.refresh_url(info.id, &url).is_ok()
        {
            let _ = engine.enqueue(info.id);
        }
    }
}

/// Every model has its own folder, so that equal file names of different makers do not meet.
fn root(folder: &Path, repo: &Repo) -> PathBuf {
    let mut name = repo.name.clone();
    // Files of two versions must not meet either.
    if let Some(branch) = dm_huggingface::branch(&repo.link) {
        name = format!("{name} [{}]", dm_huggingface::as_folder(&branch));
    }
    name.split('/').fold(folder.to_owned(), |path, part| path.join(dm_engine::safe_file_name(part)))
}

/// Of the nearest folder that exists.
fn free_space(folder: &Path) -> Option<u64> {
    let folder = folder.ancestors().find(|folder| folder.is_dir())?;
    dm_engine::free_space(folder).ok()
}

/// What is at the place where a file of the repository belongs.
enum Place<'a> {
    Free,
    /// We downloaded exactly this content.
    Present,
    /// A file of the right size, but nobody knows whether it is the right version.
    Unverified,
    /// Something else.
    Occupied,
    /// We are downloading exactly this content.
    Started(&'a DownloadInfo),
    /// Another unfinished download will need this place.
    Reserved,
}

fn place<'a>(list: &'a [DownloadInfo], known: &Known, root: &Path, file: &RepoFile) -> Place<'a> {
    let location = file.location(root);
    let unfinished = list.iter().find(|info| {
        info.status != Status::Completed
            && match &info.file_name {
                Some(name) => is_same_path(&info.directory.join(name), &location),
                None => {
                    info.url == file.url && is_same_path(&info.directory, &root.join(&file.folder))
                }
            }
    });
    let state = dm_huggingface::check(root, file, Depth::Size);
    match (state, unfinished) {
        (Ok(State::Missing), Some(info)) if is_same_content(info, file) => Place::Started(info),
        (Ok(State::Missing), Some(_)) => Place::Reserved,
        (Ok(State::Missing), None) => Place::Free,
        (Ok(State::Good), _) => {
            // The newest record about this place counts.
            let ours = list.iter().rev().find(|info| {
                info.final_path.as_deref().is_some_and(|path| is_same_path(path, &location))
                    && info.status == Status::Completed
            });
            // The library also notices when somebody has written to the file since.
            let intact = match known.condition(&location, file) {
                Some(condition) => condition == Condition::Good,
                None => ours.is_some_and(|info| is_same_content(info, file)),
            };
            if intact { Place::Present } else { Place::Unverified }
        }
        _ => Place::Occupied,
    }
}

/// Windows does not distinguish between upper and lower case.
fn is_same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

fn is_same_content(info: &DownloadInfo, file: &RepoFile) -> bool {
    let equal = |a: Option<&str>, b: Option<&str>| match (a, b) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    };
    equal(info.sha256.as_deref(), file.sha256()) || equal(info.git_blob.as_deref(), file.git_blob())
}

/// Reads the whole file, which takes a while for a large one.
async fn is_intact(root: &Path, file: &RepoFile) -> Result<bool, Failure> {
    let (root, file) = (root.to_owned(), file.clone());
    let check = move || dm_huggingface::check(&root, &file, Depth::Content);
    match tokio::task::spawn_blocking(check).await {
        Ok(state) => Ok(state.map_err(EngineError::from)? == State::Good),
        Err(error) => Err(Failure { kind: "internal", detail: error.to_string() }),
    }
}

/// The same content somewhere else on this computer.
fn copy<'a>(list: &'a [DownloadInfo], file: &RepoFile) -> Option<&'a Path> {
    list.iter()
        .filter(|info| info.status == Status::Completed && is_same_content(info, file))
        .filter_map(|info| info.final_path.as_deref())
        .find(|path| std::fs::metadata(path).is_ok_and(|found| found.len() == file.size))
}
