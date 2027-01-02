// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! The models on this computer: what belongs to them, and whether it is still intact.
//!
//! This is more than the download list, which the user may clear at any time. The checksums are
//! kept here, so that a model can be checked without the internet.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dm_engine::{DownloadId, DownloadInfo, Status};
use dm_huggingface::{Checksum, Origin, Repo, RepoFile, Sites, Way};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::apps::{self, Chosen};
use crate::protocol::Failure;

/// Files that something better has taken the place of get these endings.
pub const OLD: &str = ".old";
pub const DAMAGED: &str = ".damaged";
/// Those of the first versions, which did not write down what they renamed.
const ASIDE: [&str; 2] = [".eski", ".bozuk"];

/// Results of a long check are written down this often.
const SAVE: Duration = Duration::from_secs(5);

pub type ModelId = u64;

#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    next: ModelId,
    models: Vec<Model>,
    /// Downloads that were looked at once. What the user has taken off the list stays off.
    #[serde(default)]
    handled: HashSet<DownloadId>,
    /// The repository of a file that was added with a link of its own. Its address does not
    /// tell the branch.
    #[serde(default)]
    links: HashMap<DownloadId, String>,
}

/// Everything from one repository in one folder.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Model {
    id: ModelId,
    /// `owner/name`
    repo: String,
    /// Lists the repository again.
    link: String,
    root: PathBuf,
    files: Vec<Item>,
    /// What the publisher has put in place of these files, as of the last time it was looked up.
    #[serde(default)]
    newer: Option<Newer>,
    /// How it is used. Older versions of the program did not write it down.
    #[serde(default)]
    way: Option<Way>,
    /// It was here already, brought by something else. Gigaraft only looks at it: nothing is
    /// repaired, replaced or deleted.
    #[serde(default)]
    found: bool,
    /// Files of ours that were renamed because something better took their place.
    #[serde(default)]
    kept: Vec<PathBuf>,
    /// How many files another program did not let us read during the last check.
    #[serde(skip)]
    unreadable: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Newer {
    /// Only these would have to be downloaded.
    pub files: usize,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    /// As the site calls it.
    pub path: String,
    /// Below the folder of the model.
    place: PathBuf,
    pub size: u64,
    pub checksum: Checksum,
    /// The version of the repository it is from. The site keeps old versions, so that this
    /// content can still be downloaded after the publisher has replaced it.
    #[serde(default)]
    pub commit: Option<String>,
    /// The download that brought it.
    from: Option<DownloadId>,
    seen: Option<Seen>,
    /// Was found here and looks like the file of the site.
    #[serde(default)]
    found: bool,
    /// At least once it was exactly the file of the site.
    #[serde(default)]
    proven: bool,
}

/// What the last comparison with the checksum said, and about which state of the file.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Seen {
    good: bool,
    /// Seconds since 1970.
    at: u64,
    /// When the file was last written, in nanoseconds since 1970.
    modified: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Condition {
    Good,
    /// It is there, but was written since the last check, or there was none.
    Unchecked,
    Missing,
    Damaged,
    /// It only has the name of the file on the site, and never had its content.
    Other,
    /// A download is bringing it.
    Arriving,
    /// The whole disk is not there.
    Away,
}

/// By the path on the site.
pub struct Known(HashMap<String, Item>);

pub struct Broken {
    /// Lists the repository.
    pub link: String,
    pub root: PathBuf,
    pub files: Vec<(Item, Condition)>,
}

#[derive(Default)]
struct Checks {
    waiting: VecDeque<ModelId>,
    running: Option<Running>,
}

struct Running {
    model: ModelId,
    done: u64,
    total: u64,
    stop: bool,
}

pub struct Library {
    folder: PathBuf,
    saved: Mutex<Saved>,
    /// Something could not be written, for example because the disk is full.
    is_unsaved: AtomicBool,
    checks: Mutex<Checks>,
}

impl Library {
    /// `list` is for the first time: what was downloaded before there was a library.
    pub fn open(folder: &Path, sites: &Sites, list: &[DownloadInfo]) -> Arc<Self> {
        let read = |place: PathBuf| serde_json::from_slice(&std::fs::read(place).ok()?).ok();
        let known: Option<Saved> = read(place(folder)).or_else(|| read(copy(folder)));
        let is_new = known.is_none();
        if is_new {
            // Whatever made it unreadable, the next save must not be the end of it.
            let _ = dm_huggingface::move_aside(&place(folder), ".damaged");
        }
        let library = Self {
            folder: folder.to_owned(),
            saved: known.unwrap_or_default().into(),
            is_unsaved: AtomicBool::new(false),
            checks: Mutex::default(),
        };
        if is_new {
            library.import(sites, list);
        }
        library.tidy(list);
        library.singles(sites, list, false);
        // Nobody knows what happened to the files while nobody was looking.
        library.note(list, false);
        // The user may clear the list of downloads before anything else is saved.
        let _ = library.save(&library.saved());
        library.into()
    }

    fn import(&self, sites: &Sites, list: &[DownloadInfo]) {
        let mut saved = self.saved();
        for info in list.iter().filter(|info| info.status == Status::Completed) {
            let Some(origin) = dm_huggingface::origin_at(sites, &info.url) else { continue };
            let Origin { repo, link, path, commit } = origin;
            let (Some(checksum), Some(at), Some(size)) =
                (checksum(info), &info.final_path, info.total)
            else {
                continue;
            };
            let place: PathBuf = path.split('/').map(dm_engine::safe_file_name).collect();
            let Some(root) = at.ancestors().nth(place.components().count()) else { continue };
            if key(&root.join(&place)) != key(at) {
                continue;
            }
            // Nobody knows what has happened to it since.
            let from = Some(info.id);
            let item = Item { commit, from, ..Item::new(path, place, size, checksum) };
            let model = saved.model(&repo, &link, root);
            let at = model.files.iter().position(|known| known.path == item.path);
            model.put(at, item);
        }
    }

    /// Files that came with a link of their own. They can have any name and be in any folder.
    fn singles(&self, sites: &Sites, list: &[DownloadInfo], just_now: bool) -> bool {
        let mut saved = self.saved();
        let count = |saved: &Saved| saved.handled.len() + saved.links.len();
        let before = count(&saved);
        let ids: HashSet<DownloadId> = list.iter().map(|info| info.id).collect();
        // The list can be a little older than the newest download. Numbers only grow.
        let last = ids.iter().max().copied().unwrap_or_default();
        let is_there = |id: &DownloadId| *id > last || ids.contains(id);
        saved.handled.retain(is_there);
        saved.links.retain(|id, _| is_there(id));
        let mut changed = before != count(&saved);
        for info in list.iter().filter(|info| info.status == Status::Completed) {
            if !saved.handled.insert(info.id) {
                continue;
            }
            changed = true;
            let link = saved.links.remove(&info.id);
            let (Some(origin), Some(checksum), Some(at), Some(size)) = (
                dm_huggingface::origin_at(sites, &info.url),
                checksum(info),
                info.final_path.as_deref(),
                info.total,
            ) else {
                continue;
            };
            let (Some(root), Some(name)) = (at.parent(), at.file_name()) else { continue };
            let Origin { repo, link: plain, path, commit } = origin;
            let is_single = link.is_some();
            let link = link.unwrap_or(plain);
            // These have the folder of a model, and their place in the library was settled when
            // they were ordered.
            let place: PathBuf = path.split('/').map(dm_engine::safe_file_name).collect();
            let of_model = repo.split('/').map(dm_engine::safe_file_name).collect::<PathBuf>();
            let is_ordered = info.set.is_some() || at.ends_with(of_model.join(place));
            if (is_ordered && !is_single) || saved.has(at) {
                continue;
            }
            let model = saved.model(&repo, &link, root);
            let known = model.files.iter().position(|item| item.path == path);
            if known.is_some_and(|known| model.files[known].location(root).exists()) {
                // The same file a second time, under another name.
                continue;
            }
            let seen = modified(at).filter(|_| just_now).map(Seen::good);
            let item = Item::new(path, name.into(), size, checksum);
            let item = Item { commit, from: Some(info.id), seen, ..item };
            match known {
                Some(known) => model.files[known] = item,
                None => model.files.push(item),
            }
        }
        changed
    }

    /// Forgets what was ordered once, but neither arrived nor is on its way.
    fn tidy(&self, list: &[DownloadInfo]) {
        let arriving = unfinished(list);
        let mut saved = self.saved();
        for model in &mut saved.models {
            let root = &model.root;
            model.files.retain(|item| item.is_ours(root, &arriving));
        }
        // Also those that are left without files.
        saved.models.retain(|model| !model.files.is_empty());
    }

    /// The user wants these files. `intact` are those that were just compared.
    pub fn want(
        &self,
        list: &[DownloadInfo],
        repo: &Repo,
        root: &Path,
        files: &[&RepoFile],
        intact: &[&RepoFile],
    ) -> Result<(), Failure> {
        let arrived = arrivals(list);
        let mut saved = self.saved();
        // What was here before stays what it is, or a repair could touch it.
        let here = saved.places(|model| model.found);
        let model = saved.model(&repo.name, &whole(&repo.link), root);
        // Some of it may be on its way now. The next look at the site says what is left.
        model.newer = None;
        let known: HashMap<String, usize> =
            model.files.iter().enumerate().map(|(at, item)| (item.path.clone(), at)).collect();
        for file in files {
            let location = file.location(root);
            if here.contains(&key(&location)) && location.exists() {
                continue;
            }
            let from = arrived.get(&key(&location)).filter(|info| is_same(info, &file.checksum));
            let seen = intact.iter().any(|other| other.path == file.path);
            model.put(
                known.get(&file.path).copied(),
                Item {
                    commit: Some(repo.commit.clone()),
                    from: from.map(|info| info.id),
                    seen: modified(&location).filter(|_| seen).map(Seen::good),
                    ..Item::of(file)
                },
            );
        }
        let paths: Vec<_> = model.files.iter().map(|item| item.path.as_str()).collect();
        model.way = Some(dm_huggingface::way(repo, &paths));
        // What is gone from there and comes again is ours.
        let new = saved.places(|model| !model.found);
        for model in saved.models.iter_mut().filter(|model| model.found) {
            let root = &model.root;
            model.files.retain(|item| !new.contains(&key(&item.location(root))));
        }
        saved.models.retain(|model| !model.files.is_empty());
        self.save(&saved)
    }

    /// Remembers which repository a single file comes from until it has arrived.
    pub fn expect(&self, id: DownloadId, link: String) {
        let mut saved = self.saved();
        saved.links.insert(id, link);
        // Without it the address still tells the repository.
        let _ = self.save(&saved);
    }

    /// Where the files are that are known already.
    pub fn places(&self) -> HashSet<String> {
        self.saved().places(|_| true)
    }

    /// Notes files that were here before, with their places below `root`. Nobody has compared
    /// them with the site yet.
    pub fn adopt(
        &self,
        repo: &Repo,
        link: &str,
        root: &Path,
        files: &[(RepoFile, PathBuf)],
    ) -> Result<Option<ModelId>, Failure> {
        let mut saved = self.saved();
        // Something may have been downloaded to there since the search.
        let ours = saved.places(|model| !model.found);
        let files: Vec<_> =
            files.iter().filter(|(_, place)| !ours.contains(&key(&root.join(place)))).collect();
        if files.is_empty() {
            return Ok(None);
        }
        let model = saved.found(&repo.name, &whole(link), root);
        model.newer = None;
        for (file, place) in files {
            let item = Item {
                place: place.clone(),
                commit: Some(repo.commit.clone()),
                found: true,
                ..Item::of(file)
            };
            match model.files.iter().position(|known| known.path == item.path) {
                Some(at) => model.files[at] = item,
                None => model.files.push(item),
            }
        }
        let paths: Vec<_> = model.files.iter().map(|item| item.path.as_str()).collect();
        model.way = Some(dm_huggingface::way(repo, &paths));
        let id = model.id;
        self.save(&saved)?;
        Ok(Some(id))
    }

    /// The model that this download has brought.
    pub fn brought_by(&self, info: &DownloadInfo) -> Option<ModelId> {
        let at = info.final_path.as_deref().map(key)?;
        let saved = self.saved();
        let model = saved
            .models
            .iter()
            .find(|model| model.files.iter().any(|item| key(&item.location(&model.root)) == at));
        model.map(|model| model.id)
    }

    /// How a model is used. If that is not written down, `look` asks the site.
    pub async fn usage(
        &self,
        id: ModelId,
        look: impl AsyncFnOnce(&str) -> Result<Repo, Failure>,
    ) -> Result<Value, Failure> {
        let model = self.find(id)?;
        let way = match model.way {
            Some(way) => way,
            None => {
                let repo = look(&model.link).await?;
                let paths: Vec<_> = model.files.iter().map(|item| item.path.as_str()).collect();
                let way = dm_huggingface::way(&repo, &paths);
                let mut saved = self.saved();
                if let Some(model) = saved.models.iter_mut().find(|model| model.id == id) {
                    // Something may have been downloaded while the site was asked.
                    model.way.get_or_insert(way);
                }
                // If this fails, the site is asked again the next time.
                let _ = self.save(&saved);
                way
            }
        };
        Ok(json!({ "model": id, "repo": model.repo, "link": model.link, "way": way }))
    }

    /// The version in which the file of this unfinished download was chosen.
    pub fn commit(&self, info: &DownloadInfo) -> Option<String> {
        let location = key(&info.directory.join(info.file_name.as_ref()?));
        let saved = self.saved();
        let items =
            saved.models.iter().flat_map(|model| model.files.iter().map(move |i| (model, i)));
        items
            .filter(|(model, item)| {
                is_same(info, &item.checksum) && key(&model.root.join(&item.place)) == location
            })
            .find_map(|(_, item)| item.commit.clone())
    }

    /// Notes what has arrived. The engine has compared it with the checksum.
    pub fn sync(&self, sites: &Sites, list: &[DownloadInfo]) {
        self.note(list, true);
        if self.singles(sites, list, true) || self.is_unsaved.load(Ordering::Relaxed) {
            // It is tried again with the next change.
            let failed = self.save(&self.saved()).is_err();
            self.is_unsaved.store(failed, Ordering::Relaxed);
        }
    }

    fn note(&self, list: &[DownloadInfo], just_now: bool) {
        let arrived = arrivals(list);
        let mut saved = self.saved();
        let mut changed = false;
        for model in &mut saved.models {
            for item in &mut model.files {
                let location = model.root.join(&item.place);
                let Some(info) = arrived.get(&key(&location)) else { continue };
                if item.from == Some(info.id) || !is_same(info, &item.checksum) {
                    continue;
                }
                item.from = Some(info.id);
                item.seen = modified(&location).filter(|_| just_now).map(Seen::good);
                changed = true;
            }
        }
        if changed {
            // It is tried again with the next change, and only the date of a check is at stake.
            let _ = self.save(&saved);
        }
    }

    /// What is known about the files of a repository in this folder.
    pub fn known(&self, repo: &str, root: &Path) -> Known {
        let saved = self.saved();
        let mut items = HashMap::new();
        // What was found can be in another place than where a download would go.
        for model in saved.models.iter().filter(|model| model.found) {
            for item in model.files.iter().filter(|item| {
                let usual: PathBuf = item.path.split('/').map(dm_engine::safe_file_name).collect();
                key(&item.location(&model.root)) == key(&root.join(usual))
            }) {
                items.insert(item.path.clone(), item.clone());
            }
        }
        for model in saved.models.iter().filter(|model| !model.found && model.is_at(repo, root)) {
            items.extend(model.files.iter().map(|item| (item.path.clone(), item.clone())));
        }
        Known(items)
    }

    pub fn describe(&self, list: &[DownloadInfo]) -> Value {
        // Without holding up anybody: a disk may have to wake up first.
        let models: Vec<Model> = self.saved().models.clone();
        let arriving = unfinished(list);
        let mut described = Vec::new();
        for mut model in models {
            if !model.files.iter().any(Item::has_arrived) {
                continue;
            }
            model.leave_out_cancelled(&arriving);
            let conditions = model.conditions(&arriving);
            let count = |wanted| conditions.iter().filter(|found| **found == wanted).count();
            let broken = |condition: &Condition| {
                matches!(condition, Condition::Missing | Condition::Damaged)
            };
            let pairs = || model.files.iter().zip(&conditions);
            let size = |wanted: &dyn Fn(&Condition) -> bool| -> u64 {
                pairs().filter(|(_, found)| wanted(found)).map(|(item, _)| item.size).sum()
            };
            described.push(json!({
                "id": model.id,
                "repo": model.repo,
                "link": model.link,
                "folder": model.root,
                "files": model.files.len(),
                "size": size(&|found| *found != Condition::Missing),
                "missing": count(Condition::Missing),
                "damaged": count(Condition::Damaged),
                "unchecked": count(Condition::Unchecked),
                "arriving": count(Condition::Arriving),
                "away": count(Condition::Away) > 0,
                "found": model.found,
                "branch": dm_huggingface::branch(&model.link),
                "other": count(Condition::Other),
                "unreadable": model.unreadable,
                "toRepair": if model.found { 0 } else { size(&broken) },
                // The oldest one: everything was fine at least until then.
                "checkedAt": model.files.iter().filter_map(|item| Some(item.seen?.at)).min(),
                "newer": model.newer,
                // Old and damaged files that were kept.
                "aside": model.aside().iter().map(|(_, size)| size).sum::<u64>(),
                "check": Value::Null,
                "queued": false,
            }));
        }
        let checks = self.checks();
        for model in &mut described {
            let id = model["id"].as_u64();
            if let Some(running) = checks.running.as_ref().filter(|now| Some(now.model) == id) {
                model["check"] = json!(running.done * 100 / running.total.max(1));
            } else if checks.waiting.iter().any(|waiting| Some(*waiting) == id) {
                model["queued"] = json!(true);
            }
        }
        json!(described)
    }

    /// Thousands in some repositories, so only on request.
    pub fn files(&self, id: ModelId, list: &[DownloadInfo]) -> Result<Value, Failure> {
        let arriving = unfinished(list);
        let mut model = self.find(id)?;
        model.leave_out_cancelled(&arriving);
        let conditions = model.conditions(&arriving);
        let describe = |(item, condition): (&Item, &Condition)| json!({ "path": item.path, "size": item.size, "condition": condition });
        Ok(model.files.iter().zip(&conditions).map(describe).collect())
    }

    /// What has to be downloaded again.
    pub fn broken(&self, id: ModelId, list: &[DownloadInfo]) -> Result<Broken, Failure> {
        let arriving = unfinished(list);
        let mut model = self.ours(id)?;
        model.leave_out_cancelled(&arriving);
        let conditions = model.conditions(&arriving);
        if conditions.contains(&Condition::Away) {
            return Err(Failure { kind: "disk-away", detail: model.root.display().to_string() });
        }
        let broken = model.files.into_iter().zip(conditions);
        let broken = broken
            .filter(|(_, found)| matches!(found, Condition::Missing | Condition::Damaged))
            .collect();
        Ok(Broken { link: model.link, root: model.root, files: broken })
    }

    /// For another program. All of it has to be there.
    pub fn chosen(&self, id: ModelId, list: &[DownloadInfo]) -> Result<Chosen, Failure> {
        let arriving = unfinished(list);
        let mut model = self.find(id)?;
        model.leave_out_cancelled(&arriving);
        let refuse = |kind| Err(Failure { kind, detail: model.repo.clone() });
        let mut unchecked = Vec::new();
        for (at, condition) in model.conditions(&arriving).into_iter().enumerate() {
            match condition {
                Condition::Good => {}
                Condition::Unchecked => unchecked.push(at),
                Condition::Missing | Condition::Damaged => return refuse("repair-first"),
                Condition::Arriving => return refuse("still-arriving"),
                Condition::Other => return refuse("other-content"),
                Condition::Away => return refuse("disk-away"),
            }
        }
        let files = model.files.iter().map(|item| (item.as_file(), item.location(&model.root)));
        Ok(Chosen {
            repo: model.repo.clone(),
            branch: dm_huggingface::branch(&model.link),
            is_modelscope: model.link.starts_with("modelscope.cn/"),
            files: files.collect(),
            unchecked,
        })
    }

    /// Where the files are that can be deleted: all of them, or only old and damaged ones.
    pub fn paths(
        &self,
        id: ModelId,
        list: &[DownloadInfo],
        only_aside: bool,
    ) -> Result<Value, Failure> {
        let arriving = unfinished(list);
        let model = self.ours(id)?;
        let mut files = model.aside();
        if !only_aside {
            self.stop(id);
            for item in &model.files {
                let location = item.location(&model.root);
                if arriving.contains(&key(&location)) {
                    return Err(Failure { kind: "still-arriving", detail: item.path.clone() });
                }
                // What we have not brought is not ours to delete.
                if !item.has_arrived() {
                    continue;
                }
                match std::fs::symlink_metadata(&location) {
                    Ok(there) if there.is_file() => files.push((location, there.len())),
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        if model.conditions(&arriving).contains(&Condition::Away) {
                            return Err(Failure { kind: "disk-away", detail: item.path.clone() });
                        }
                    }
                    Err(error) => return Err(dm_engine::EngineError::from(error).into()),
                }
            }
        }
        Ok(json!({
            "root": model.root,
            "paths": files.iter().map(|(path, _)| path).collect::<Vec<_>>(),
            "size": files.iter().map(|(_, size)| size).sum::<u64>(),
            "shared": files.iter().any(|(path, _)| apps::is_shared(path)),
        }))
    }

    /// What has arrived, with the folder and the link to the repository.
    pub fn arrived(&self, id: ModelId) -> Result<(String, PathBuf, Vec<Item>), Failure> {
        let mut model = self.find(id)?;
        model.files.retain(Item::has_arrived);
        Ok((model.link, model.root, model.files))
    }

    pub fn set_newer(&self, id: ModelId, newer: Option<Newer>) -> Result<(), Failure> {
        let mut saved = self.saved();
        if let Some(model) = saved.models.iter_mut().find(|model| model.id == id) {
            model.newer = newer;
        }
        self.save(&saved)
    }

    /// The files stay.
    pub fn forget(&self, id: ModelId) -> Result<(), Failure> {
        self.stop(id);
        let mut saved = self.saved();
        saved.models.retain(|model| model.id != id);
        self.save(&saved)
    }

    /// Reads everything and compares it with the checksums, one model after the other.
    pub fn check(self: &Arc<Self>, id: ModelId) -> Result<(), Failure> {
        self.find(id)?;
        let mut checks = self.checks();
        let is_running = checks.running.as_ref().is_some_and(|now| now.model == id && !now.stop);
        if is_running || checks.waiting.contains(&id) {
            return Ok(());
        }
        checks.waiting.push_back(id);
        if checks.running.is_none() {
            checks.next();
            let library = self.clone();
            // Not a task: the service may end at any time without waiting for it.
            std::thread::spawn(move || library.work());
        }
        Ok(())
    }

    pub fn stop(&self, id: ModelId) {
        let mut checks = self.checks();
        checks.waiting.retain(|waiting| *waiting != id);
        if let Some(running) = checks.running.as_mut().filter(|now| now.model == id) {
            running.stop = true;
        }
    }

    fn work(&self) {
        loop {
            // Not in the head of a loop, which would hold the lock until the end of it.
            let current = self.checks().running.as_ref().map(|now| now.model);
            let Some(id) = current else { return };
            if let Ok(model) = self.find(id) {
                self.compare(&model);
            }
            // In one step: otherwise `check` could start a second thread in between.
            let mut checks = self.checks();
            checks.next();
            if checks.running.is_none() {
                return;
            }
        }
    }

    fn compare(&self, model: &Model) {
        let there = |item: &&Item| {
            std::fs::metadata(model.root.join(&item.place)).is_ok_and(|m| m.len() == item.size)
        };
        let items: Vec<(usize, &Item)> =
            model.files.iter().enumerate().filter(|(_, item)| there(item)).collect();
        if let Some(running) = &mut self.checks().running {
            running.total = items.iter().map(|(_, item)| item.size).sum();
        }
        let mut unreadable = 0;
        let mut last_save = Instant::now();
        for (at, item) in items {
            let location = model.root.join(&item.place);
            let before = modified(&location);
            let result = dm_huggingface::verify(&location, &item.checksum, |read| {
                let mut checks = self.checks();
                checks.running.as_mut().is_some_and(|now| {
                    now.done += read;
                    !now.stop
                })
            });
            let seen = match result {
                // Somebody may have written to it in the meantime.
                Ok(Some(good)) => before
                    .filter(|_| modified(&location) == before)
                    .map(|modified| Seen { good, ..Seen::good(modified) }),
                Ok(None) => break,
                // Nobody can say any more that it is intact.
                Err(_) => {
                    unreadable += 1;
                    None
                }
            };
            let mut saved = self.saved();
            let model = saved.models.iter_mut().find(|other| other.id == model.id);
            let known = model
                .and_then(|model| model.files.get_mut(at))
                .filter(|other| other.path == item.path && other.checksum == item.checksum);
            if let Some(known) = known {
                known.seen = seen;
                known.proven |= seen.is_some_and(|seen| seen.good);
            }
            if last_save.elapsed() > SAVE {
                let _ = self.save(&saved);
                last_save = Instant::now();
            }
        }
        let mut saved = self.saved();
        if let Some(model) = saved.models.iter_mut().find(|other| other.id == model.id) {
            model.unreadable = unreadable;
        }
        let _ = self.save(&saved);
    }

    fn find(&self, id: ModelId) -> Result<Model, Failure> {
        let found = self.saved().models.iter().find(|model| model.id == id).cloned();
        found.ok_or_else(|| Failure {
            kind: "invalid-input",
            detail: "there is no such model".into(),
        })
    }

    /// Remembers what was renamed. Only these files may be deleted later: somebody can have a
    /// backup of their own with the same ending.
    pub fn keep(&self, id: ModelId, aside: &[(PathBuf, PathBuf)]) {
        let mut saved = self.saved();
        let Some(model) = saved.models.iter_mut().find(|model| model.id == id) else { return };
        model.kept.retain(|path| path.exists());
        model.kept.extend(aside.iter().map(|(_, there)| there.clone()));
        // Otherwise they only have to be deleted by hand.
        let _ = self.save(&saved);
    }

    pub fn require_ours(&self, id: ModelId) -> Result<(), Failure> {
        self.ours(id).map(drop)
    }

    /// Only what Gigaraft has brought may be changed or deleted.
    fn ours(&self, id: ModelId) -> Result<Model, Failure> {
        let model = self.find(id)?;
        if model.found {
            return Err(Failure { kind: "not-ours", detail: model.repo });
        }
        Ok(model)
    }

    fn save(&self, saved: &Saved) -> Result<(), Failure> {
        let draft = place(&self.folder).with_extension("new");
        let write = || {
            let mut file = std::fs::File::create(&draft)?;
            file.write_all(&serde_json::to_vec(saved)?)?;
            file.sync_all()?;
            drop(file);
            std::fs::copy(&draft, copy(&self.folder))?;
            std::fs::rename(&draft, place(&self.folder))
        };
        write().map_err(|error: std::io::Error| Failure {
            kind: "not-saved",
            detail: error.to_string(),
        })
    }

    fn saved(&self) -> MutexGuard<'_, Saved> {
        self.saved.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn checks(&self) -> MutexGuard<'_, Checks> {
        self.checks.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Checks {
    fn next(&mut self) {
        let next = self.waiting.pop_front();
        self.running = next.map(|model| Running { model, done: 0, total: 0, stop: false });
    }
}

impl Saved {
    fn model(&mut self, repo: &str, link: &str, root: &Path) -> &mut Model {
        self.entry(repo, link, root, false)
    }

    /// For what something else has brought.
    fn found(&mut self, repo: &str, link: &str, root: &Path) -> &mut Model {
        self.entry(repo, link, root, true)
    }

    /// Where the files of these models are.
    fn places(&self, wanted: impl Fn(&Model) -> bool) -> HashSet<String> {
        let models = self.models.iter().filter(|model| wanted(model));
        let arrived = |model: &Model| {
            let items = model.files.iter().filter(|item| item.has_arrived());
            items.map(|item| key(&item.location(&model.root))).collect::<Vec<_>>()
        };
        models.flat_map(arrived).collect()
    }

    /// Whether the file at this place belongs to a model.
    fn has(&self, place: &Path) -> bool {
        let place = key(place);
        let has = |model: &Model| {
            model.files.iter().any(|item| key(&item.location(&model.root)) == place)
        };
        self.models.iter().any(has)
    }

    fn entry(&mut self, repo: &str, link: &str, root: &Path, found: bool) -> &mut Model {
        let branch = dm_huggingface::branch(link);
        let is_it = |model: &Model| {
            model.found == found
                && model.is_at(repo, root)
                && dm_huggingface::branch(&model.link) == branch
        };
        let at = self.models.iter().position(is_it).unwrap_or_else(|| {
            self.next += 1;
            self.models.push(Model {
                id: self.next,
                repo: repo.into(),
                link: link.into(),
                root: root.into(),
                files: vec![],
                newer: None,
                way: None,
                found,
                kept: vec![],
                unreadable: 0,
            });
            self.models.len() - 1
        });
        let model = &mut self.models[at];
        model.link = link.into();
        model
    }
}

impl Known {
    /// Nothing if it is about other content than this.
    pub fn condition(&self, location: &Path, file: &RepoFile) -> Option<Condition> {
        let item = self.0.get(&file.path).filter(|item| item.checksum == file.checksum)?;
        Some(look(location, item))
    }
}

impl Model {
    fn is_at(&self, repo: &str, root: &Path) -> bool {
        self.repo == repo && key(&self.root) == key(root)
    }

    /// Files that were renamed because something better took their place.
    fn aside(&self) -> Vec<(PathBuf, u64)> {
        if self.found {
            return vec![];
        }
        let names: HashSet<String> =
            self.files.iter().map(|item| key(&item.location(&self.root))).collect();
        let folders: HashSet<PathBuf> = self
            .files
            .iter()
            .filter_map(|item| Some(item.location(&self.root).parent()?.to_owned()))
            .collect();
        let entries = folders.iter().filter_map(|folder| std::fs::read_dir(folder).ok());
        entries
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let end = path.extension()?.to_str()?;
                let is_aside = ASIDE.iter().any(|suffix| {
                    let number = end.strip_prefix(&suffix[1..]);
                    number.is_some_and(|rest| rest.bytes().all(|byte| byte.is_ascii_digit()))
                });
                let is_ours = is_aside && names.contains(&key(&path.with_extension("")));
                // Does not follow links. A folder is never ours.
                let about = entry.metadata().ok().filter(|about| about.is_file())?;
                is_ours.then_some((path, about.len()))
            })
            .chain(self.kept.iter().filter_map(|path| {
                let about = std::fs::symlink_metadata(path).ok().filter(|about| about.is_file())?;
                Some((path.clone(), about.len()))
            }))
            .collect()
    }

    /// What is known about the same content at this place stays known.
    fn put(&mut self, at: Option<usize>, item: Item) {
        match at.map(|at| &mut self.files[at]) {
            Some(known) if known.checksum == item.checksum => {
                known.seen = item.seen.or(known.seen);
                known.from = known.from.or(item.from);
                known.commit = known.commit.take().or(item.commit);
            }
            Some(known) => *known = item,
            None => self.files.push(item),
        }
    }

    /// A download that the user has cancelled is not a missing file.
    fn leave_out_cancelled(&mut self, arriving: &HashSet<String>) {
        let root = &self.root;
        self.files.retain(|item| item.is_ours(root, arriving));
    }

    fn conditions(&self, arriving: &HashSet<String>) -> Vec<Condition> {
        // A disk that is not plugged in is no reason to download everything again.
        if !self.root.ancestors().last().is_some_and(Path::is_dir) {
            return vec![Condition::Away; self.files.len()];
        }
        let condition = |item: &Item| {
            let location = self.root.join(&item.place);
            match look(&location, item) {
                Condition::Missing if arriving.contains(&key(&location)) => Condition::Arriving,
                Condition::Damaged if item.found && !item.proven => Condition::Other,
                condition => condition,
            }
        };
        self.files.iter().map(condition).collect()
    }
}

impl Seen {
    fn good(modified: u64) -> Self {
        Self { good: true, at: now(), modified }
    }
}

impl Item {
    fn new(path: String, place: PathBuf, size: u64, checksum: Checksum) -> Self {
        Self {
            path,
            place,
            size,
            checksum,
            commit: None,
            from: None,
            seen: None,
            found: false,
            proven: false,
        }
    }

    fn of(file: &RepoFile) -> Self {
        let place = file.folder.join(&file.name);
        Self::new(file.path.clone(), place, file.size, file.checksum.clone())
    }

    fn as_file(&self) -> RepoFile {
        RepoFile {
            path: self.path.clone(),
            size: self.size,
            checksum: self.checksum.clone(),
            url: String::new(),
            folder: self.place.parent().map(Path::to_owned).unwrap_or_default(),
            // Here it can have another name, but other programs need the real one.
            name: dm_engine::safe_file_name(self.path.rsplit('/').next().unwrap_or_default()),
        }
    }

    fn has_arrived(&self) -> bool {
        self.found || self.from.is_some() || self.seen.is_some()
    }

    fn is_ours(&self, root: &Path, arriving: &HashSet<String>) -> bool {
        self.has_arrived() || arriving.contains(&key(&self.location(root)))
    }

    /// Whether the last check still says that it is damaged.
    pub fn is_damaged(&self, root: &Path) -> bool {
        look(&self.location(root), self) == Condition::Damaged
    }

    pub fn location(&self, root: &Path) -> PathBuf {
        root.join(&self.place)
    }
}

fn look(location: &Path, item: &Item) -> Condition {
    let file = match std::fs::metadata(location) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Condition::Missing,
        // It is there, but we may not look at it. That is no reason to download it again.
        Err(_) => return Condition::Unchecked,
    };
    if !file.is_file() || file.len() != item.size {
        return Condition::Damaged;
    }
    match item.seen {
        Some(seen) if Some(seen.modified) == written(&file) => {
            if seen.good {
                Condition::Good
            } else {
                Condition::Damaged
            }
        }
        _ => Condition::Unchecked,
    }
}

/// The newest finished download for each place.
fn arrivals(list: &[DownloadInfo]) -> HashMap<String, &DownloadInfo> {
    let finished = list.iter().filter(|info| info.status == Status::Completed);
    let mut found: HashMap<String, &DownloadInfo> = HashMap::new();
    for info in finished {
        let Some(path) = &info.final_path else { continue };
        let newest = found.entry(key(path)).or_insert(info);
        if newest.id < info.id {
            *newest = info;
        }
    }
    found
}

/// Where downloads will put their files.
fn unfinished(list: &[DownloadInfo]) -> HashSet<String> {
    list.iter()
        .filter(|info| info.status != Status::Completed)
        .filter_map(|info| Some(key(&info.directory.join(info.file_name.as_ref()?))))
        .collect()
}

/// Windows does not distinguish between upper and lower case.
pub fn key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

fn checksum(info: &DownloadInfo) -> Option<Checksum> {
    let large = info.sha256.clone().map(Checksum::Sha256);
    large.or_else(|| info.git_blob.clone().map(Checksum::GitBlob))
}

fn is_same(info: &DownloadInfo, wanted: &Checksum) -> bool {
    let (known, wanted) = match wanted {
        Checksum::Sha256(hash) => (&info.sha256, hash),
        Checksum::GitBlob(hash) => (&info.git_blob, hash),
    };
    known.as_ref().is_some_and(|known| known.eq_ignore_ascii_case(wanted))
}

/// The link to the whole repository, also if only a folder of it was opened.
fn whole(link: &str) -> String {
    let has_start = ["datasets/", "modelscope.cn/"].iter().any(|start| link.starts_with(start));
    let parts = if has_start { 5 } else { 4 };
    link.split('/').take(parts).collect::<Vec<_>>().join("/")
}

fn modified(path: &Path) -> Option<u64> {
    written(&std::fs::metadata(path).ok()?)
}

fn written(file: &std::fs::Metadata) -> Option<u64> {
    Some(file.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos() as u64)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn place(folder: &Path) -> PathBuf {
    folder.join("library.json")
}

fn copy(folder: &Path) -> PathBuf {
    folder.join("library.copy.json")
}

#[cfg(test)]
mod tests {
    use dm_engine::{Engine, NewDownload, Options};

    use super::*;

    #[tokio::test]
    async fn an_old_download_gets_the_version_it_was_chosen_in() {
        let folder = folder("pin");
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let site = crate::repository::endpoint();
        let sites = crate::repository::sites();
        let engine = Engine::open(&folder.join("list.db"), Options::default()).unwrap();
        let mut repo = repo(2);
        repo.commit = commit.into();
        let urls = ["000000", "000001"].map(|at| format!("{site}/o/n/resolve/main/data/{at}.bin"));
        for (url, file) in urls.iter().zip(&repo.files) {
            let new = NewDownload {
                url: url.clone(),
                directory: folder.join("data"),
                file_name: Some(file.name.clone()),
                git_blob: file.git_blob().map(Into::into),
                ..NewDownload::default()
            };
            engine.add(new).unwrap();
        }
        let list = engine.list().unwrap();
        let library = Library::open(&folder, sites, &list);
        // Nothing is known about the second one.
        library.want(&list, &repo, &folder, &[&repo.files[0]], &[]).unwrap();
        crate::repository::pin(&engine, &library, &list);
        let now: Vec<_> = engine.list().unwrap().into_iter().map(|info| info.url).collect();
        assert_eq!(now, [urls[0].replace("main", commit), urls[1].clone()]);
    }

    fn repo(files: usize) -> Repo {
        let file = |at: usize| RepoFile {
            path: format!("data/{at:06}.bin"),
            folder: "data".into(),
            name: format!("{at:06}.bin"),
            size: 3,
            checksum: Checksum::GitBlob("0".repeat(40)),
            url: String::new(),
        };
        Repo {
            name: "o/n".into(),
            link: "o/n/tree/main".into(),
            commit: "c".into(),
            needs_login: false,
            by_hand: false,
            license: None,
            task: None,
            tags: vec![],
            files: (0..files).map(file).collect(),
        }
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("dm-library-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn sites() -> Sites {
        Sites { huggingface: "http://x".into(), modelscope: "http://y".into() }
    }

    #[test]
    fn large_repositories_take_no_time() {
        let folder = folder("large");
        let (library, repo) = (Library::open(&folder, &sites(), &[]), repo(70_000));
        let files: Vec<&RepoFile> = repo.files.iter().collect();
        let start = Instant::now();
        for _ in 0..2 {
            library.want(&[], &repo, &folder, &files, &[]).unwrap();
            let known = library.known("o/n", &folder);
            let all = files.iter().filter_map(|f| known.condition(&f.location(&folder), f));
            assert!(all.eq(std::iter::repeat_n(Condition::Missing, 70_000)));
        }
        // Far more than it takes, but far less than looking through all files for each file.
        assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
        // None of them arrived, so nothing of it is left the next time.
        drop(library);
        assert!(Library::open(&folder, &sites(), &[]).saved().models.is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn an_unreadable_record_is_kept() {
        let folder = folder("unreadable");
        for file in [place(&folder), copy(&folder)] {
            std::fs::write(file, "{").unwrap();
        }
        Library::open(&folder, &sites(), &[]);
        assert_eq!(std::fs::read(folder.join("library.json.damaged")).unwrap(), b"{");
        assert_ne!(std::fs::read(place(&folder)).unwrap(), b"{");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn checks_one_after_the_other() {
        let folder = folder("checks");
        let library = Library::open(&folder, &sites(), &[]);
        let repo = repo(3);
        std::fs::create_dir(folder.join("data")).unwrap();
        for file in &repo.files {
            std::fs::write(file.location(&folder), "abc").unwrap();
        }
        let files: Vec<&RepoFile> = repo.files.iter().collect();
        library.want(&[], &repo, &folder, &files, &[]).unwrap();
        for _ in 0..300 {
            library.check(1).unwrap();
            let checks = library.checks();
            assert!(checks.waiting.is_empty() || checks.running.is_some());
            drop(checks);
            // The thread, the test and the one that starts the next thread.
            assert!(Arc::strong_count(&library) <= 3);
        }
        while library.checks().running.is_some() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let known = library.known("o/n", &folder);
        for file in files {
            assert_eq!(known.condition(&file.location(&folder), file), Some(Condition::Damaged));
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
